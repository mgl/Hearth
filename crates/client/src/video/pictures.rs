//! The pictures to show: for each video, the latest.

use clos_proto::IdentityKey;
use clos_video::Source;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Whose video, `None` being ours, and which.
pub type Shown = (Option<IdentityKey>, Source);

/// Opaque BGRA, without padding.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// Not what it shows, which is nobody's business in a log.
impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Picture({} x {})", self.width, self.height)
    }
}

/// Where decoders put pictures and the UI takes them. One not taken in time
/// is replaced by the next.
pub struct Pictures {
    latest: Mutex<HashMap<Shown, Picture>>,
    ready: (async_channel::Sender<()>, async_channel::Receiver<()>),
}

impl Default for Pictures {
    fn default() -> Self {
        Self {
            latest: Mutex::default(),
            ready: async_channel::bounded(1),
        }
    }
}

impl Pictures {
    #[cfg_attr(not(any(native_video, target_arch = "wasm32")), allow(dead_code))]
    pub(crate) fn put(&self, of: Shown, p: Picture) {
        self.latest.lock().insert(of, p);
        let _ = self.ready.0.try_send(());
    }

    /// The pictures that came since the last call.
    pub fn take(&self) -> Vec<(Shown, Picture)> {
        self.latest.lock().drain().collect()
    }

    /// Waits until there are some.
    pub async fn wait(&self) {
        let _ = self.ready.1.recv().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::pin::pin;
    use std::task::{Context, Waker};

    #[test]
    fn only_the_latest_picture_of_each_video_is_kept() {
        let p = Pictures::default();
        let one = |n: u8| Picture {
            width: 1,
            height: 1,
            bgra: vec![n; 4],
        };
        let them = (Some([1; 32]), Source::Screen);
        p.put((None, Source::Camera), one(1));
        p.put(them, one(2));
        p.put(them, one(3));
        assert_eq!(p.ready.1.len(), 1, "told once");
        let mut got = p.take();
        got.sort_by_key(|(s, _)| *s);
        let got: Vec<_> = got.iter().map(|(s, p)| (*s, p.bgra[0])).collect();
        assert_eq!(got, [((None, Source::Camera), 1), (them, 3)]);
        assert!(p.take().is_empty());
    }

    #[test]
    fn waits_until_there_is_a_picture() {
        let p = Pictures::default();
        let mut cx = Context::from_waker(Waker::noop());
        let mut wait = pin!(p.wait());
        assert!(wait.as_mut().poll(&mut cx).is_pending());
        let picture = Picture {
            width: 1,
            height: 1,
            bgra: vec![0; 4],
        };
        p.put((None, Source::Camera), picture);
        assert!(wait.as_mut().poll(&mut cx).is_ready());
    }
}
