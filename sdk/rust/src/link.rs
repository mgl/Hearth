//! What the bot asks `hearth-bot`, and the answers.

use crate::model::Sent;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tokio::sync::{mpsc, oneshot};

/// Why something that the bot asked is not done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// `hearth-bot` says why.
    Failed { what: String, why: String },
    /// `hearth-bot` stopped, or did not start.
    Stopped,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Failed { what, why } => write!(f, "{what}: {why}"),
            Self::Stopped => f.write_str("hearth-bot stopped"),
        }
    }
}

impl std::error::Error for Error {}

type Answer = Result<Option<String>, String>;

#[derive(Default)]
struct Waiting {
    tag: u64,
    waits: HashMap<u64, oneshot::Sender<Answer>>,
    saves: HashMap<String, Vec<oneshot::Sender<()>>>,
    stopped: bool,
}

/// Shared by all that can ask for something.
#[derive(Clone)]
pub struct Link {
    lines: mpsc::UnboundedSender<String>,
    waiting: Arc<Mutex<Waiting>>,
}

impl fmt::Debug for Link {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Link")
    }
}

impl Link {
    /// And the lines to write.
    pub fn new() -> (Self, mpsc::UnboundedReceiver<String>) {
        let (lines, written) = mpsc::unbounded_channel();
        let waiting = Arc::default();
        (Self { lines, waiting }, written)
    }

    fn waiting(&self) -> MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub async fn ask(&self, mut what: Value) -> Result<Option<String>, Error> {
        let (tell, told) = oneshot::channel();
        let tag = {
            let mut w = self.waiting();
            w.tag += 1;
            let tag = w.tag;
            if !w.stopped {
                w.waits.insert(tag, tell);
            }
            tag
        };
        what["tag"] = json!(tag);
        // once it stopped it is still read, but nothing answers
        self.lines
            .send(what.to_string())
            .map_err(|_| Error::Stopped)?;
        let answer = told.await.map_err(|_| Error::Stopped)?;
        answer.map_err(|why| Error::Failed {
            what: what["do"].as_str().unwrap_or_default().into(),
            why,
        })
    }

    pub async fn done(&self, what: Value) -> Result<(), Error> {
        self.ask(what).await.map(|_| ())
    }

    pub async fn sent(&self, what: Value) -> Result<Sent, Error> {
        let address = self.ask(what).await?.unwrap_or_default();
        Ok(Sent::new(self, address))
    }

    pub async fn save(&self, message: &str, path: &str) -> Result<(), Error> {
        let (tell, told) = oneshot::channel();
        {
            let saves = &mut self.waiting().saves;
            saves.entry(message.into()).or_default().push(tell);
        }
        self.done(json!({"do": "save_file", "message": message, "path": path}))
            .await?;
        told.await.map_err(|_| Error::Stopped)
    }

    /// Whether someone waited for it.
    pub fn answered(&self, tag: Option<u64>, answer: Answer) -> bool {
        let wait = tag.and_then(|t| self.waiting().waits.remove(&t));
        wait.is_some_and(|w| w.send(answer).is_ok())
    }

    pub fn saved(&self, message: &str) {
        let saves = self.waiting().saves.remove(message);
        for s in saves.into_iter().flatten() {
            let _ = s.send(());
        }
    }

    /// Nothing answers any more.
    pub fn stop(&self) {
        let mut w = self.waiting();
        w.stopped = true;
        w.waits.clear();
        w.saves.clear();
    }
}
