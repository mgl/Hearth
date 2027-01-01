// tokio's clock: the same as std's, and tests can pause and advance it
use tokio::time::Instant;

/// Classic token bucket.
pub struct TokenBucket {
    tokens: f64,
    rate: f64,
    burst: f64,
    last: Instant,
}

impl TokenBucket {
    pub fn new(rate: f64, burst: f64) -> Self {
        Self {
            tokens: burst,
            rate,
            burst,
            last: Instant::now(),
        }
    }

    /// Another rate and burst from now on, with no more tokens than before.
    pub fn change(&mut self, rate: f64, burst: f64) {
        self.tokens = self.left().min(burst);
        (self.rate, self.burst) = (rate, burst);
    }

    /// The tokens there are now.
    pub fn left(&mut self) -> f64 {
        self.take(0.0);
        self.tokens
    }

    /// Whether nothing was taken lately: a new one would be the same.
    pub fn is_full(&mut self) -> bool {
        self.left() >= self.burst
    }

    /// Wait until `cost` tokens are there, then take them (`cost` must not
    /// exceed the burst).
    pub async fn take_when_ready(&mut self, cost: f64) {
        debug_assert!(cost <= self.burst);
        while !self.take(cost) {
            let missing = cost - self.tokens;
            tokio::time::sleep(std::time::Duration::from_secs_f64(missing / self.rate)).await;
        }
    }

    pub fn take(&mut self, cost: f64) -> bool {
        self.take_at(cost, Instant::now())
    }

    fn take_at(&mut self, cost: f64, now: Instant) -> bool {
        let dt = now.duration_since(self.last).as_secs_f64();
        self.last = now;
        self.tokens = (self.tokens + dt * self.rate).min(self.burst);
        if self.tokens >= cost {
            self.tokens -= cost;
            true
        } else {
            false
        }
    }
}

/// Control frames per second (burst) per connection. Whoever removes someone
/// from a group of 1,000 gives its new secret to each of the others, and whoever
/// writes there first asks for the devices of each, then for their keys.
pub const CONTROL_RATE: (f64, f64) = (200.0, 3000.0);
/// The longest frame of someone whom the relay does not serve yet: a signed
/// greeting, or a request to join. It decodes nothing longer from them.
pub const STRANGER_FRAME: usize = 8 * 1024;
/// Payload bytes per second (burst) per connection for `Send`.
pub const BYTES_RATE: (f64, f64) = (2.0 * 1024.0 * 1024.0, 8.0 * 1024.0 * 1024.0);
/// Blob chunks buffered for a connection's writer: a slow reader holds back
/// its own downloads, and the relay holds at most this many chunks for it.
pub const BULK_OUTBOX: usize = 4;
/// Requests for chunks of files that a connection may have waiting: past
/// that, none of its requests are read. As many as our client has each way
/// (`MOST` in its `transfer/pace.rs`), which is 2 MiB when all are uploads.
pub const FILES_WAITING: usize = 32;
/// Media datagrams per second (burst) per connection: voice (50/s), the most
/// video (`hearth_proto::rate::MAX_VIDEO`, 450/s) and what is sent again.
pub const DATAGRAM_RATE: (f64, f64) = (700.0, 1400.0);
/// Outgoing control frames buffered per connection before it is considered stuck.
pub const OUTBOX: usize = 4096;
/// And their bytes: what one sender may send at once ([`BYTES_RATE`]), so
/// that a client that does not read holds no more than that.
pub const OUTBOX_BYTES: usize = 8 * 1024 * 1024;

// a message of our apps is never more than it takes in one go
const _: () = assert!(hearth_proto::SEND_COST as f64 <= BYTES_RATE.1);

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn refills_at_the_rate_up_to_the_burst() {
        let t0 = Instant::now();
        let mut b = TokenBucket::new(10.0, 5.0);
        b.last = t0;
        // starts full: the burst, then nothing
        for _ in 0..5 {
            assert!(b.take_at(1.0, t0));
        }
        assert!(!b.take_at(1.0, t0));
        assert!(!b.take_at(0.5, t0));
        // 10 tokens/s: one token after 100 ms, not two
        let t1 = t0 + Duration::from_millis(100);
        assert!(b.take_at(1.0, t1));
        assert!(!b.take_at(1.0, t1));
        // a cost larger than what is there takes nothing
        let t2 = t1 + Duration::from_millis(250);
        assert!(!b.take_at(3.0, t2));
        assert!(b.take_at(2.5, t2));
        assert!(!b.take_at(0.1, t2));
        // a long pause refills the burst only
        let t3 = t2 + Duration::from_secs(60);
        assert!(b.take_at(5.0, t3));
        assert!(!b.take_at(0.1, t3));
    }

    #[tokio::test(start_paused = true)]
    async fn waits_exactly_for_the_missing_tokens() {
        let mut b = TokenBucket::new(10.0, 5.0);
        assert!(b.take(5.0));
        tokio::time::advance(Duration::from_millis(100)).await;
        // one token there, three needed: 200 ms more at 10/s
        let start = Instant::now();
        // (a broken refill would wait forever: the paused clock jumps to
        // the timeout instead)
        tokio::time::timeout(Duration::from_secs(60), b.take_when_ready(3.0))
            .await
            .expect("never ready");
        // (the timer rounds up to the millisecond)
        let waited = start.elapsed();
        assert!(
            waited >= Duration::from_millis(200) && waited <= Duration::from_millis(202),
            "{waited:?}"
        );
        // and they were taken
        assert!(!b.take(0.1));
        // enough already there: no wait
        tokio::time::advance(Duration::from_millis(500)).await;
        let start = Instant::now();
        tokio::time::timeout(Duration::from_secs(60), b.take_when_ready(5.0))
            .await
            .expect("never ready");
        assert_eq!(start.elapsed(), Duration::ZERO);
        assert!(!b.take(0.1));
    }

    #[test]
    fn relay_limits() {
        const MIB: f64 = 1024.0 * 1024.0;
        assert_eq!(CONTROL_RATE, (200.0, 3000.0));
        assert_eq!(BYTES_RATE, (2.0 * MIB, 8.0 * MIB));
        assert_eq!(BYTES_RATE, (2_097_152.0, 8_388_608.0));
        assert_eq!(DATAGRAM_RATE, (700.0, 1400.0));
        assert_eq!(OUTBOX_BYTES as f64, BYTES_RATE.1);
    }
}
