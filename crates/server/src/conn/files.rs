//! The chunks of files that a connection sends and asks for.
//!
//! They are handled one after the other, apart from the other requests: the
//! disk or the bucket may take seconds, and the pace of files makes them wait
//! too. Messages and calls of the same connection go on meanwhile.

use super::control::answer;
use crate::Shared;
use crate::cluster::front;
use crate::limits::*;
use crate::outbox::Outbox;
use crate::telemetry::METRICS;
use anyhow::{Result, anyhow};
use hearth_proto::*;
use opentelemetry::KeyValue;
use std::sync::Arc;
use tokio::sync::mpsc;
use tracing::Instrument;

/// A chunk to store or to read.
pub(super) enum Chunk {
    Put {
        req: u32,
        blob: BlobId,
        index: u32,
        data: Vec<u8>,
    },
    Get {
        req: u32,
        blob: BlobId,
        index: u32,
    },
}

/// Where the requests for chunks of a connection wait.
pub(super) struct Files(mpsc::Sender<Chunk>);

impl Files {
    /// Answers go to `tx`, and chunks read to `bulk_tx`.
    pub fn start(shared: Arc<Shared>, tx: Outbox, bulk_tx: mpsc::Sender<ServerMsg>) -> Self {
        let (files, waiting) = mpsc::channel(FILES_WAITING);
        // Not a part of the connection's task: one that ends must not leave a
        // chunk half written.
        let work = async move {
            if let Err(e) = work(shared, waiting, tx, bulk_tx).await {
                tracing::debug!("files of a connection: {e:#}");
            }
        };
        tokio::spawn(work.in_current_span());
        Self(files)
    }

    /// Waits when [`FILES_WAITING`] do already, which no client of ours has.
    pub async fn ask(&self, chunk: Chunk) -> Result<()> {
        let asked = self.0.send(chunk).await;
        asked.map_err(|_| anyhow!("answers about files find no room"))
    }
}

async fn work(
    shared: Arc<Shared>,
    mut waiting: mpsc::Receiver<Chunk>,
    tx: Outbox,
    bulk_tx: mpsc::Sender<ServerMsg>,
) -> Result<()> {
    let rate = shared.blobs.limits.read().rate as f64;
    // up and down together
    let mut bytes = TokenBucket::new(rate, rate);
    while let Some(chunk) = waiting.recv().await {
        if waiting.is_closed() {
            break; // nobody waits for the answer
        }
        match chunk {
            Chunk::Put {
                req,
                blob,
                index,
                data,
            } => {
                let len = data.len().min(BLOB_CHUNK);
                bytes.take_when_ready(len.max(1024) as f64).await;
                let stored = front::put_blob(&shared, blob, index, data.into()).await;
                if stored.is_ok() {
                    count(len, "upload");
                }
                answer(&tx, req, stored.map(|()| ServerMsg::BlobStored { req }))?;
            }
            Chunk::Get { req, blob, index } => {
                bytes.take_when_ready(BLOB_CHUNK as f64).await;
                match front::get_blob(&shared, blob, index).await {
                    Ok(data) => {
                        count(data.len(), "download");
                        // waits while the reader is slow
                        bulk_tx.send(ServerMsg::BlobData { req, data }).await?;
                    }
                    Err(code) => {
                        answer(&tx, req, Err(code))?;
                        bytes.take_when_ready(looked_for(code, rate)).await;
                    }
                }
            }
        }
    }
    Ok(())
}

/// What an answer that is no chunk takes of the pace of files. A file that
/// is nowhere was looked for in the bucket, which bills each request, or at
/// the other relays: as much as a second of files, so one such a second.
fn looked_for(code: ErrorCode, rate: f64) -> f64 {
    if code == ErrorCode::NotFound {
        rate
    } else {
        0.0
    }
}

fn count(bytes: usize, direction: &'static str) {
    let direction = KeyValue::new("direction", direction);
    METRICS.blob_bytes.add(bytes as u64, &[direction]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outbox;
    use std::time::Duration;

    #[test]
    fn only_a_file_that_is_nowhere_costs_a_second_of_files() {
        assert_eq!(looked_for(ErrorCode::NotFound, 500.0), 500.0);
        assert_eq!(looked_for(ErrorCode::BadRequest, 500.0), 0.0);
        assert_eq!(looked_for(ErrorCode::Internal, 500.0), 0.0);
    }

    #[tokio::test]
    async fn files_that_are_nowhere_are_looked_for_one_a_second() {
        let relays = crate::cluster::tests::relays(1).await;
        let shared = relays[0].shared.clone();
        let (tx, mut answers) = outbox::outbox();
        let (bulk_tx, _bulk) = mpsc::channel(BULK_OUTBOX);
        let files = Files::start(shared, tx, bulk_tx);
        let started = std::time::Instant::now();
        for req in 1..=3 {
            let (blob, index) = ([req as u8; 16], 0);
            files.ask(Chunk::Get { req, blob, index }).await.unwrap();
        }
        for req in 1..=3 {
            let answer = tokio::time::timeout(Duration::from_secs(10), answers.recv());
            let code = ErrorCode::NotFound;
            assert_eq!(answer.await, Ok(Some(ServerMsg::Error { req, code })));
        }
        // the first took what there was: the third waits a second of files
        let took = started.elapsed();
        assert!(took >= Duration::from_millis(900), "{took:?}");
    }
}
