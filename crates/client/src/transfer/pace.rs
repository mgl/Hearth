//! How many chunks are on their way at once, one way, for all the transfers
//! of a connection together.
//!
//! Messages share the connection and wait behind them. There are more when the
//! network is fast, as answers then come at once, and fewer when chunks queue.

use parking_lot::Mutex;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Chunks on their way at first and at least, one that leaves while another is
/// answered, and at most: 2 MiB, which fill 32 MiB per second at a round trip
/// of 60 ms. The relay lets no more wait for each connection
/// (`FILES_WAITING`).
const FEWEST: usize = 2;
pub const MOST: usize = 32;
/// There are more of them while answers come within this of the fastest one...
const FAST: Duration = Duration::from_millis(250);
/// ...and fewer when they take this much longer.
const SLOW: Duration = Duration::from_millis(500);

pub struct Pace {
    room: Arc<Semaphore>,
    now: Mutex<Now>,
}

struct Now {
    size: usize,
    /// How long the fastest answer took: the way there and back.
    fastest: Duration,
}

/// Room for a chunk, until it is answered.
pub struct Room(OwnedSemaphorePermit);

impl Default for Pace {
    fn default() -> Self {
        Self {
            room: Arc::new(Semaphore::new(FEWEST)),
            now: Mutex::new(Now {
                size: FEWEST,
                fastest: Duration::MAX,
            }),
        }
    }
}

impl Pace {
    /// Room for one more chunk, if there is some now.
    pub fn try_take(&self) -> Option<Room> {
        self.room.clone().try_acquire_owned().ok().map(Room)
    }

    /// The same, waiting for the others in turn.
    pub async fn take(&self) -> Room {
        let room = self.room.clone().acquire_owned().await;
        Room(room.expect("never closed"))
    }

    /// The chunk in `room` was answered after that long.
    pub fn answered(&self, room: Room, took: Duration) {
        let mut now = self.now.lock();
        if now.fastest == Duration::MAX {
            // the first answer tells nothing: no other to compare it with
            now.fastest = took;
            return;
        }
        now.fastest = now.fastest.min(took);
        let waited = took - now.fastest;
        if waited <= FAST && now.size < MOST {
            now.size += 1;
            self.room.add_permits(1);
        } else if waited >= SLOW && now.size > FEWEST {
            now.size -= 1;
            room.0.forget();
        }
    }

    /// The next answers come from another connection, perhaps on another
    /// network.
    pub fn reconnected(&self) {
        self.now.lock().fastest = Duration::MAX;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Pace {
        /// Chunks that may be on their way.
        fn size(&self) -> usize {
            let size = self.now.lock().size;
            assert_eq!(self.room.available_permits(), size);
            size
        }
    }

    #[test]
    fn follows_the_network() {
        let pace = Pace::default();
        let after = |ms, times| {
            for _ in 0..times {
                let room = pace.try_take().unwrap();
                pace.answered(room, Duration::from_millis(ms));
            }
            pace.size()
        };
        assert_eq!(pace.size(), FEWEST);
        // far away, but fast
        assert_eq!(after(600, 1), FEWEST, "nothing to compare it with");
        assert_eq!(after(600, 1), 3);
        assert_eq!(after(850, 1), 4);
        assert_eq!(after(851, 5), 4, "neither fast nor slow");
        assert_eq!(after(1099, 5), 4);
        assert_eq!(after(600, 100), MOST);
        assert_eq!(after(1100, 1), MOST - 1);
        assert_eq!(after(2000, 100), FEWEST);
        // nearer
        assert_eq!(after(100, 1), 3);
        assert_eq!(after(600, 2), FEWEST);
        pace.reconnected();
        assert_eq!(after(600, 1), FEWEST);
        assert_eq!(after(600, 1), 3);
    }

    #[tokio::test]
    async fn who_waits_goes_first() {
        let pace = Arc::new(Pace::default());
        let mut taken: Vec<_> = std::iter::from_fn(|| pace.try_take()).collect();
        assert_eq!(taken.len(), FEWEST);
        let waits = pace.clone();
        let waits = tokio::spawn(async move { waits.take().await });
        tokio::task::yield_now().await;
        drop(taken.pop());
        assert!(pace.try_take().is_none());
        waits.await.unwrap();
        assert!(pace.try_take().is_some());
    }
}
