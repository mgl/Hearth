//! A small S3 server, for the tests of the relay's bucket.

use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::*};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

/// A server with one bucket, `files`, that answers what is asked here as
/// S3 does.
#[derive(Default)]
pub struct Fake {
    port: u16,
    pub objects: Mutex<BTreeMap<String, Vec<u8>>>,
    fails: AtomicBool,
    /// How long it takes to answer.
    pub delay: Mutex<Duration>,
    pub reads: AtomicUsize,
    /// Objects in one answer.
    page: usize,
}

impl Fake {
    pub async fn start() -> Arc<Self> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let fake = Arc::new(Self {
            port,
            page: 2,
            ..Default::default()
        });
        let serve = fake.clone();
        tokio::spawn(async move {
            while let Ok((mut c, _)) = listener.accept().await {
                let serve = serve.clone();
                tokio::spawn(async move { serve.answer(&mut c).await });
            }
        });
        fake
    }

    /// Its address, and the file with the secret for the key `id`.
    pub fn access(&self) -> (String, std::path::PathBuf) {
        let secret = std::env::temp_dir().join(format!("hearth-key-{}", self.port));
        std::fs::write(&secret, "secret\n").unwrap();
        (format!("http://127.0.0.1:{}", self.port), secret)
    }

    pub fn fail(&self, fails: bool) {
        self.fails.store(fails, Relaxed);
    }

    pub fn names(&self) -> Vec<String> {
        self.objects.lock().keys().cloned().collect()
    }

    async fn answer(&self, c: &mut tokio::net::TcpStream) {
        let mut c = BufReader::new(c);
        let mut head = Vec::new();
        loop {
            let mut line = String::new();
            c.read_line(&mut line).await.unwrap();
            match line.trim_end() {
                "" => break,
                l => head.push(l.to_string()),
            }
        }
        let of = |name: &str| {
            let all = head.iter().filter_map(|l| l.split_once(": "));
            let mut all = all.filter(|(k, _)| k.eq_ignore_ascii_case(name));
            all.next().map(|(_, v)| v.to_string())
        };
        let len = of("content-length").map_or(0, |n| n.parse().unwrap());
        let mut body = vec![0; len];
        c.read_exact(&mut body).await.unwrap();
        let delay = *self.delay.lock();
        tokio::time::sleep(delay).await;
        let mut first = head.first().unwrap().split(' ');
        let (method, target) = (first.next().unwrap(), first.next().unwrap());
        let url = url::Url::parse(&format!("http://host{target}")).unwrap();
        let query: BTreeMap<_, _> = url.query_pairs().into_owned().collect();
        let (status, body) = if self.fails.load(Relaxed) {
            (503, b"later".to_vec())
        } else if !query["X-Amz-Credential"].starts_with("id/") {
            (403, vec![])
        } else {
            let object = url.path().strip_prefix("/files/").unwrap();
            self.act(method, object, &query, of("range"), body)
        };
        let head = format!(
            "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            body.len()
        );
        c.write_all(&[head.as_bytes(), &body].concat())
            .await
            .unwrap();
    }

    fn act(
        &self,
        method: &str,
        object: &str,
        query: &BTreeMap<String, String>,
        range: Option<String>,
        body: Vec<u8>,
    ) -> (u16, Vec<u8>) {
        let mut objects = self.objects.lock();
        match (method, object) {
            ("PUT", name) => {
                objects.insert(name.into(), body);
                (200, vec![])
            }
            ("POST", "") => {
                let body = String::from_utf8(body).unwrap();
                let names = body.split("<Key>").skip(1);
                for name in names.map(|n| n.split('<').next().unwrap()) {
                    objects.remove(name);
                }
                let done = "<DeleteResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"/>";
                (200, done.into())
            }
            ("GET", "") => {
                let prefix = query.get("prefix").map_or("", |p| p);
                let names = objects.keys().filter(|n| n.starts_with(prefix));
                let mut list = String::new();
                if query.get("delimiter").is_some() {
                    let days = names.map(|n| n.split_inclusive('/').next().unwrap());
                    let days: std::collections::BTreeSet<_> = days.collect();
                    for d in days {
                        list += &format!("<CommonPrefixes><Prefix>{d}</Prefix></CommonPrefixes>");
                    }
                } else {
                    for n in names.take(self.page) {
                        list += &format!("<Contents><Key>{n}</Key></Contents>");
                    }
                }
                let list = format!(
                    "<ListBucketResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">\
                     {list}</ListBucketResult>"
                );
                (200, list.into())
            }
            ("GET", name) => {
                self.reads.fetch_add(1, Relaxed);
                let Some(all) = objects.get(name) else {
                    return (404, vec![]);
                };
                let range = range.expect("a range");
                let range = range.strip_prefix("bytes=").unwrap();
                let (from, to) = range.split_once('-').unwrap();
                let (from, to): (usize, usize) = (from.parse().unwrap(), to.parse().unwrap());
                if from >= all.len() {
                    return (416, vec![]);
                }
                (206, all[from..=to.min(all.len() - 1)].to_vec())
            }
            _ => (405, vec![]),
        }
    }
}
