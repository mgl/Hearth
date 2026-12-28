//! Minimal runtime facade so the client core runs both on Tokio (desktop) and
//! on the browser's event loop (wasm32): task spawning with abort, sleeping,
//! timeouts and a skip-missed-ticks interval. Channels and `select!` come from
//! `tokio` (`sync`, `macros`), which are runtime-agnostic.

use std::future::Future;
use std::time::Duration;

pub use web_time::Instant;

/// The clock [`sleep`] follows, which tests can stop.
#[cfg(not(target_arch = "wasm32"))]
pub use tokio::time::Instant as Clock;
#[cfg(target_arch = "wasm32")]
pub use web_time::Instant as Clock;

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

/// A task that stops when this is dropped.
pub struct Scoped(Task);

impl Drop for Scoped {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Task {
    pub fn scoped(self) -> Scoped {
        Scoped(self)
    }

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

/// Run what may wait for the disk, away from the tasks.
pub async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    #[cfg(not(target_arch = "wasm32"))]
    match tokio::task::spawn_blocking(f).await {
        Ok(done) => done,
        Err(e) => std::panic::resume_unwind(e.into_panic()),
    }
    #[cfg(target_arch = "wasm32")]
    f()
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
    next: Clock,
}

impl Interval {
    /// The first tick completes immediately.
    pub fn new(period: Duration) -> Self {
        Self {
            period,
            next: Clock::now(),
        }
    }

    pub async fn tick(&mut self) {
        if let Some(left) = self.next.checked_duration_since(Clock::now()) {
            sleep(left).await;
        }
        let now = Clock::now();
        self.next += self.period;
        if self.next <= now {
            self.next = now + self.period;
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_interval_ticks_at_once_then_every_period_and_skips_missed_ticks() {
        let period = Duration::from_millis(50);
        let mut i = Interval::new(period);
        let t0 = Instant::now();
        i.tick().await;
        assert!(t0.elapsed() < period, "the first tick waited");
        i.tick().await;
        let second = t0.elapsed();
        assert!(second >= period, "{second:?}");
        // late by three periods: one tick at once, not three
        std::thread::sleep(period * 3);
        let late = Instant::now();
        i.tick().await;
        assert!(late.elapsed() < period / 2, "{:?}", late.elapsed());
        i.tick().await;
        assert!(late.elapsed() >= period, "{:?}", late.elapsed());
    }
}
