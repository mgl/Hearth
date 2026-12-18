//! Minimal runtime facade so the client core runs both on Tokio (desktop) and
//! on the browser's event loop (wasm32): task spawning with abort, sleeping,
//! timeouts and a skip-missed-ticks interval. Channels and `select!` come from
//! `tokio` (`sync`, `macros`), which are runtime-agnostic.

use std::future::Future;
use std::time::Duration;

pub use web_time::Instant;

/// `Send` on native targets, nothing on wasm32 (single-threaded, `!Send` JS handles).
#[cfg(not(target_arch = "wasm32"))]
pub trait MaybeSend: Send {}
#[cfg(not(target_arch = "wasm32"))]
impl<T: Send + ?Sized> MaybeSend for T {}
#[cfg(target_arch = "wasm32")]
pub trait MaybeSend {}
#[cfg(target_arch = "wasm32")]
impl<T: ?Sized> MaybeSend for T {}

/// `Sync` on native targets, nothing on wasm32.
#[cfg(not(target_arch = "wasm32"))]
pub trait MaybeSync: Sync {}
#[cfg(not(target_arch = "wasm32"))]
impl<T: Sync + ?Sized> MaybeSync for T {}
#[cfg(target_arch = "wasm32")]
pub trait MaybeSync {}
#[cfg(target_arch = "wasm32")]
impl<T: ?Sized> MaybeSync for T {}

/// Handle to a spawned task. Dropping it does not stop the task; `abort` does.
pub struct Task(futures_util::future::AbortHandle);

impl Task {
    pub fn abort(&self) {
        self.0.abort();
    }
}

pub fn spawn<F>(f: F) -> Task
where
    F: Future<Output = ()> + MaybeSend + 'static,
{
    let (f, handle) = futures_util::future::abortable(f);
    #[cfg(not(target_arch = "wasm32"))]
    tokio::spawn(async move {
        let _ = f.await;
    });
    #[cfg(target_arch = "wasm32")]
    wasm_bindgen_futures::spawn_local(async move {
        let _ = f.await;
    });
    Task(handle)
}

pub async fn sleep(d: Duration) {
    #[cfg(not(target_arch = "wasm32"))]
    tokio::time::sleep(d).await;
    #[cfg(target_arch = "wasm32")]
    gloo_timers::future::sleep(d).await;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Elapsed;

impl std::fmt::Display for Elapsed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("timed out")
    }
}

impl std::error::Error for Elapsed {}

pub async fn timeout<F: Future>(d: Duration, f: F) -> Result<F::Output, Elapsed> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        tokio::time::timeout(d, f).await.map_err(|_| Elapsed)
    }
    #[cfg(target_arch = "wasm32")]
    {
        tokio::select! {
            v = f => Ok(v),
            _ = sleep(d) => Err(Elapsed),
        }
    }
}

/// Periodic timer; missed ticks are skipped rather than bunched up.
pub struct Interval {
    period: Duration,
    next: Instant,
}

impl Interval {
    /// The first tick completes immediately.
    pub fn new(period: Duration) -> Self {
        Self {
            period,
            next: Instant::now(),
        }
    }

    pub async fn tick(&mut self) {
        let now = Instant::now();
        if self.next > now {
            sleep(self.next - now).await;
        }
        let now = Instant::now();
        self.next += self.period;
        if self.next <= now {
            self.next = now + self.period;
        }
    }
}
