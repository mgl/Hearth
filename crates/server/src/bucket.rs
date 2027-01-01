//! Files in an S3 bucket, which all the relays of a service share.
//!
//! Nothing keeps a list of them. The id of a file starts with the day it was
//! sent, and so does the name of its object, `<day>/<id>`: any relay finds the
//! file from its id, and deletes the days that are over.

use crate::config;
use crate::health::Pace;
use crate::telemetry::stored;
use anyhow::{Context, Result, bail, ensure};
use bytes::Bytes;
use hearth_proto::BlobId;
use parking_lot::Mutex;
use reqwest::{StatusCode, header};
use rusty_s3::actions::{ListObjectsV2, ObjectIdentifier, S3Action};
use rusty_s3::{Credentials, UrlStyle};
use std::collections::VecDeque;
use std::path::Path;
use std::time::Duration;

const DAY_MS: u64 = 24 * 3600 * 1000;
/// Requests are signed just before they leave.
const SIGNED_FOR: Duration = Duration::from_secs(300);
/// Files are read by blocks of this many bytes, and sent on in chunks.
pub const BLOCK: usize = 1 << 20;
/// Blocks kept, as several people often fetch the same file.
const BLOCKS: usize = 64;

/// The day of `now`, in days since 1970.
pub fn day(now: u64) -> u16 {
    (now / DAY_MS) as u16
}

/// `random`, as the id of a file sent on `day`.
pub fn dated(day: u16, mut random: BlobId) -> BlobId {
    random[..2].copy_from_slice(&day.to_be_bytes());
    random
}

fn name(id: &BlobId) -> String {
    let day = u16::from_be_bytes([id[0], id[1]]);
    format!("{day}/{}", hearth_proto::hex(id))
}

pub struct Bucket {
    s3: rusty_s3::Bucket,
    credentials: Credentials,
    http: reqwest::Client,
    /// Read lately, the last one at the end.
    blocks: Mutex<VecDeque<((BlobId, usize), Bytes)>>,
    /// Requests, and those that failed.
    pub asked: Pace,
}

impl Bucket {
    /// The bucket of the settings, if they name one.
    pub fn open(c: &config::Bucket) -> Result<Option<Self>> {
        let Some(secret) = &c.secret else {
            return Ok(None);
        };
        let secret = std::fs::read_to_string(secret)
            .with_context(|| format!("bucket.secret {}", secret.display()))?;
        let endpoint = c.endpoint.parse().context("bucket.endpoint")?;
        let (name, region) = (c.name.clone(), c.region.clone());
        let s3 = rusty_s3::Bucket::new(endpoint, UrlStyle::Path, name, region)
            .context("bucket.endpoint")?;
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .read_timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Some(Self {
            s3,
            credentials: Credentials::new(c.key.clone(), secret.trim()),
            http,
            blocks: Mutex::default(),
            asked: Pace::default(),
        }))
    }

    /// Store the content of `file` as `id`. Again is fine.
    pub async fn put(&self, id: &BlobId, file: &Path) -> Result<()> {
        let started = std::time::Instant::now();
        let sent = self.send(id, file).await;
        stored("bucket_write", started, sent.is_ok());
        self.asked.note(sent.is_err());
        sent
    }

    async fn send(&self, id: &BlobId, file: &Path) -> Result<()> {
        let file = tokio::fs::File::open(file).await?;
        let size = file.metadata().await?.len();
        let name = name(id);
        let action = self.s3.put_object(Some(&self.credentials), &name);
        let request = self
            .http
            .put(action.sign(SIGNED_FOR))
            .header(header::CONTENT_LENGTH, size)
            .body(reqwest::Body::from(file));
        answer(request).await?;
        Ok(())
    }

    /// `len` bytes of `id` from `offset`, within one block; fewer at the end
    /// of the file, none if there is no such file.
    pub async fn get(&self, id: &BlobId, offset: usize, len: usize) -> Result<Option<Bytes>> {
        let (n, start) = (offset / BLOCK, offset % BLOCK);
        let Some(block) = self.block((*id, n)).await? else {
            return Ok(None);
        };
        let end = (start + len).min(block.len());
        Ok(Some(block.slice(start.min(end)..end)))
    }

    async fn block(&self, key: (BlobId, usize)) -> Result<Option<Bytes>> {
        let known = |blocks: &mut VecDeque<(_, Bytes)>| {
            let at = blocks.iter().position(|(k, _)| *k == key)?;
            let block = blocks.remove(at)?;
            blocks.push_back(block.clone());
            Some(block.1)
        };
        if let Some(block) = known(&mut self.blocks.lock()) {
            return Ok(Some(block));
        }
        let started = std::time::Instant::now();
        let read = self.read(key).await;
        stored("bucket_read", started, read.is_ok());
        self.asked.note(read.is_err());
        let Some(block) = read? else {
            return Ok(None);
        };
        let mut blocks = self.blocks.lock();
        if known(&mut blocks).is_none() {
            blocks.push_back((key, block.clone()));
            if blocks.len() > BLOCKS {
                blocks.pop_front();
            }
        }
        Ok(Some(block))
    }

    async fn read(&self, key: (BlobId, usize)) -> Result<Option<Bytes>> {
        let (id, first) = (name(&key.0), key.1 * BLOCK);
        let action = self.s3.get_object(Some(&self.credentials), &id);
        let range = format!("bytes={first}-{}", first + BLOCK - 1);
        let request = self.http.get(action.sign(SIGNED_FOR));
        let sent = request.header(header::RANGE, range).send().await;
        let got = sent.map_err(reqwest::Error::without_url)?;
        let block = match got.status() {
            StatusCode::PARTIAL_CONTENT => got.bytes().await?,
            StatusCode::NOT_FOUND => return Ok(None),
            // past the end
            StatusCode::RANGE_NOT_SATISFIABLE => Bytes::new(),
            _ => return Err(refused(got).await),
        };
        ensure!(block.len() <= BLOCK, "more than was asked for");
        Ok(Some(block))
    }

    /// The days of which there are files.
    pub async fn days(&self) -> Result<Vec<u16>> {
        let mut list = self.s3.list_objects_v2(Some(&self.credentials));
        list.with_delimiter("/");
        let got = self.list(list).await?;
        let days = got.common_prefixes.iter();
        // others are not ours
        Ok(days
            .filter_map(|p| p.prefix.strip_suffix('/')?.parse().ok())
            .collect())
    }

    async fn list(
        &self,
        list: ListObjectsV2<'_>,
    ) -> Result<rusty_s3::actions::ListObjectsV2Response> {
        let text = answer(self.http.get(list.sign(SIGNED_FOR))).await?;
        ListObjectsV2::parse_response(&text).context("list of files")
    }

    /// Delete the files of `day`.
    pub async fn forget(&self, day: u16) -> Result<()> {
        loop {
            let mut list = self.s3.list_objects_v2(Some(&self.credentials));
            list.with_prefix(format!("{day}/"));
            let some = self.list(list).await?.contents;
            if some.is_empty() {
                return Ok(());
            }
            let some: Vec<_> = some
                .into_iter()
                .map(|o| ObjectIdentifier::new(o.key))
                .collect();
            let delete = self.s3.delete_objects(Some(&self.credentials), some.iter());
            let url = delete.sign(SIGNED_FOR);
            let (body, md5) = delete.body_with_md5();
            let request = self.http.post(url).header("content-md5", md5).body(body);
            let done = answer(request).await?;
            let done = rusty_s3::actions::DeleteObjectsResponse::parse(&done)?;
            // or this would never end
            if let Some(e) = done.errors.first() {
                bail!("{:?} cannot be deleted: {:?}", e.key, e.message);
            }
        }
    }
}

/// Send a request, and read the answer if it is a success.
async fn answer(request: reqwest::RequestBuilder) -> Result<String> {
    // the address has the signature
    let sent = request.send().await;
    let got = sent.map_err(reqwest::Error::without_url)?;
    if !got.status().is_success() {
        return Err(refused(got).await);
    }
    Ok(got.text().await.map_err(reqwest::Error::without_url)?)
}

async fn refused(got: reqwest::Response) -> anyhow::Error {
    let status = got.status();
    let why = got.text().await.unwrap_or_default();
    let why: String = why.chars().take(300).collect();
    anyhow::anyhow!("the bucket answers {status}: {why}")
}

#[cfg(test)]
#[path = "../tests/common/s3.rs"]
mod s3;

#[cfg(test)]
pub(crate) mod tests {
    pub use super::s3::Fake;
    use super::*;
    use std::sync::atomic::Ordering::Relaxed;

    /// The settings of an operator for this server.
    pub fn bucket(fake: &Fake) -> Bucket {
        let (endpoint, secret) = fake.access();
        let c = config::Bucket {
            endpoint,
            name: "files".into(),
            region: "here".into(),
            key: "id".into(),
            secret: Some(secret),
        };
        Bucket::open(&c).unwrap().unwrap()
    }

    fn file(data: &[u8]) -> std::path::PathBuf {
        let name = format!(
            "hearth-file-{:x}",
            u64::from_le_bytes(hearth_crypto::prims::random())
        );
        let path = std::env::temp_dir().join(name);
        std::fs::write(&path, data).unwrap();
        path
    }

    #[tokio::test]
    async fn blocks_are_read_once() {
        let fake = Fake::start().await;
        let b = bucket(&fake);
        let id = dated(7, [9; 16]);
        let data: Vec<u8> = (0..BLOCK + 10).map(|i| (i % 251) as u8).collect();
        let path = file(&data);
        b.put(&id, &path).await.unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(fake.names(), ["7/00070909090909090909090909090909"]);
        for _ in 0..2 {
            assert_eq!(b.get(&id, 0, 5).await.unwrap().unwrap(), data[..5]);
            let end = b.get(&id, BLOCK, 100).await.unwrap().unwrap();
            assert_eq!(end, data[BLOCK..], "what there is");
        }
        assert_eq!(fake.reads.load(Relaxed), 2);
        let past = b.get(&id, 2 * BLOCK, 5).await.unwrap().unwrap();
        assert!(past.is_empty());
        assert!(b.get(&dated(8, [9; 16]), 0, 5).await.unwrap().is_none());
        // those read lately stay
        for n in 3..BLOCKS + 2 {
            b.get(&id, 0, 5).await.unwrap();
            b.get(&id, n * BLOCK, 5).await.unwrap();
        }
        let before = fake.reads.load(Relaxed);
        b.get(&id, 0, 5).await.unwrap();
        assert_eq!(fake.reads.load(Relaxed), before);
        assert_eq!(b.blocks.lock().len(), BLOCKS);
        b.get(&id, BLOCK, 5).await.unwrap();
        assert_eq!(fake.reads.load(Relaxed), before + 1);
    }

    #[tokio::test]
    async fn a_day_is_deleted_whole() {
        let fake = Fake::start().await;
        let b = bucket(&fake);
        let path = file(b"x");
        for n in 0..5 {
            b.put(&dated(1, [n; 16]), &path).await.unwrap();
        }
        b.put(&dated(12, [0; 16]), &path).await.unwrap();
        b.put(&dated(2, [0; 16]), &path).await.unwrap();
        fake.objects.lock().insert("notes/ours".into(), vec![]);
        std::fs::remove_file(path).unwrap();
        let mut days = b.days().await.unwrap();
        days.sort_unstable();
        assert_eq!(days, [1, 2, 12]);
        b.forget(1).await.unwrap();
        assert_eq!(b.days().await.unwrap().len(), 2);
        assert_eq!(fake.names().len(), 3);
        fake.fail(true);
        let e = format!("{:#}", b.forget(2).await.unwrap_err());
        assert!(e.contains("503") && e.contains("later"), "{e}");
    }

    #[test]
    fn a_day_starts_at_midnight() {
        assert_eq!(day(DAY_MS - 1), 0);
        assert_eq!(day(1_766_620_800_000), 20_447);
    }
}
