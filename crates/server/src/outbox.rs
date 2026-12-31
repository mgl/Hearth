//! What waits to be written to a client's control stream: so many messages
//! and so many bytes at most, whichever comes first.

use crate::limits::{OUTBOX, OUTBOX_BYTES};
use hearth_proto::{MAX_FRAME, ServerMsg};
use std::sync::Arc;
use tokio::sync::{Semaphore, mpsc};

// the largest message finds room in an empty outbox
const _: () = assert!(OUTBOX_BYTES >= MAX_FRAME);

/// No room, or nobody to write it.
#[derive(Debug, PartialEq, Eq)]
pub struct Full;

impl std::fmt::Display for Full {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("outbox full")
    }
}

impl std::error::Error for Full {}

/// Where the messages for a connection are put.
#[derive(Clone)]
pub struct Outbox {
    tx: mpsc::Sender<ServerMsg>,
    /// The bytes that may still wait.
    room: Arc<Semaphore>,
}

/// Where its writer takes them.
pub struct Waiting {
    rx: mpsc::Receiver<ServerMsg>,
    room: Arc<Semaphore>,
}

/// The outbox of a connection.
pub fn outbox() -> (Outbox, Waiting) {
    sized(OUTBOX, OUTBOX_BYTES)
}

/// An outbox for `messages` that take `bytes` together.
pub fn sized(messages: usize, bytes: usize) -> (Outbox, Waiting) {
    let (tx, rx) = mpsc::channel(messages);
    let room = Arc::new(Semaphore::new(bytes));
    let waiting = Waiting {
        rx,
        room: room.clone(),
    };
    (Outbox { tx, room }, waiting)
}

/// What `m` takes of the outbox: its size as it is written.
fn weight(m: &ServerMsg) -> u32 {
    let size = postcard::experimental::serialized_size(m).unwrap_or(MAX_FRAME);
    size.min(MAX_FRAME) as u32
}

impl Outbox {
    /// Put `m` there, unless the client reads too slowly for what waits.
    pub fn try_send(&self, m: ServerMsg) -> Result<(), Full> {
        let room = self.room.try_acquire_many(weight(&m)).map_err(|_| Full)?;
        self.tx.try_send(m).map_err(|_| Full)?;
        // until it is taken
        room.forget();
        Ok(())
    }

    /// Put `m` there once there is room: fails when the connection is gone.
    pub async fn send(&self, m: ServerMsg) -> Result<(), Full> {
        let room = self.room.acquire_many(weight(&m)).await;
        let room = room.map_err(|_| Full)?;
        self.tx.send(m).await.map_err(|_| Full)?;
        room.forget();
        Ok(())
    }
}

impl Waiting {
    /// The next message, which makes room for others. `None` when no
    /// [`Outbox`] is left.
    pub async fn recv(&mut self) -> Option<ServerMsg> {
        let m = self.rx.recv().await?;
        self.room.add_permits(weight(&m) as usize);
        Some(m)
    }

    /// The same, if one waits.
    #[cfg(test)]
    pub fn try_recv(&mut self) -> Result<ServerMsg, mpsc::error::TryRecvError> {
        let m = self.rx.try_recv()?;
        self.room.add_permits(weight(&m) as usize);
        Ok(m)
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        // nobody waits for room that will not come
        self.room.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn deliver(bytes: usize) -> ServerMsg {
        ServerMsg::Deliver {
            id: 1,
            ts: 1,
            tag: [0; 16],
            payload: vec![0; bytes].into(),
        }
    }

    #[test]
    fn a_message_weighs_what_is_written_of_it() {
        for m in [deliver(0), deliver(1000), ServerMsg::Replaced] {
            let written = hearth_proto::encode(&m).unwrap().len();
            assert_eq!(weight(&m) as usize, written);
        }
        assert_eq!(weight(&deliver(1000)) - weight(&deliver(0)), 1001);
    }

    #[test]
    fn the_outbox_is_full_by_its_bytes_or_by_its_messages() {
        let one = weight(&deliver(100)) as usize;
        // room for two and a half
        let (tx, mut rx) = sized(8, 2 * one + one / 2);
        assert_eq!(tx.try_send(deliver(100)), Ok(()));
        assert_eq!(tx.clone().try_send(deliver(100)), Ok(()));
        assert_eq!(tx.try_send(deliver(100)), Err(Full), "bytes");
        assert_eq!(tx.try_send(ServerMsg::Replaced), Ok(()), "a small one");
        // one taken, one more
        assert_eq!(rx.try_recv(), Ok(deliver(100)));
        assert_eq!(tx.try_send(deliver(100)), Ok(()));
        assert_eq!(tx.try_send(deliver(100)), Err(Full));
        let (tx, mut rx) = sized(2, 1000 * one);
        assert_eq!(tx.try_send(deliver(100)), Ok(()));
        assert_eq!(tx.try_send(deliver(100)), Ok(()));
        assert_eq!(tx.try_send(deliver(100)), Err(Full), "messages");
        // what was refused took no room: all of it is there again
        while rx.try_recv().is_ok() {}
        assert_eq!(rx.room.available_permits(), 1000 * one);
    }

    #[tokio::test(start_paused = true)]
    async fn a_message_waits_for_room_until_the_connection_is_gone() {
        let one = weight(&deliver(100)) as usize;
        let (tx, mut rx) = sized(8, one);
        tx.send(deliver(100)).await.unwrap();
        let second = tx.send(deliver(100));
        tokio::pin!(second);
        let waited = tokio::time::timeout(Duration::from_secs(1), &mut second).await;
        assert!(waited.is_err(), "no room yet");
        assert_eq!(rx.recv().await, Some(deliver(100)));
        let sent = tokio::time::timeout(Duration::from_secs(1), &mut second).await;
        assert_eq!(sent, Ok(Ok(())));
        assert_eq!(rx.room.available_permits(), 0, "it took its room");
        let tx = tx.clone();
        let third = tokio::spawn(async move { tx.send(deliver(100)).await });
        tokio::time::sleep(Duration::from_secs(1)).await;
        drop(rx);
        let gone = tokio::time::timeout(Duration::from_secs(1), third).await;
        assert_eq!(gone.unwrap().unwrap(), Err(Full));
    }

    #[tokio::test]
    async fn the_outbox_ends_with_its_last_sender() {
        let (tx, mut rx) = sized(8, 1000);
        tx.try_send(ServerMsg::Replaced).unwrap();
        drop(tx);
        assert_eq!(rx.recv().await, Some(ServerMsg::Replaced));
        assert_eq!(rx.recv().await, None);
    }
}
