use std::time::Instant;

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

    /// Wait until `cost` tokens are there, then take them (`cost` must not
    /// exceed the burst).
    pub async fn take_when_ready(&mut self, cost: f64) {
        while !self.take(cost) {
            let missing = cost - self.tokens;
            tokio::time::sleep(std::time::Duration::from_secs_f64(missing / self.rate)).await;
        }
    }

    pub fn take(&mut self, cost: f64) -> bool {
        let now = Instant::now();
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

/// Control frames per second (burst) per connection.
pub const CONTROL_RATE: (f64, f64) = (60.0, 300.0);
/// Payload bytes per second (burst) per connection for `Send`.
pub const BYTES_RATE: (f64, f64) = (2.0 * 1024.0 * 1024.0, 8.0 * 1024.0 * 1024.0);
/// Attachment bytes per second (burst) per connection, uploads and
/// downloads together: requests wait rather than fail.
pub const BLOB_RATE: (f64, f64) = (8.0 * 1024.0 * 1024.0, 32.0 * 1024.0 * 1024.0);
/// Blob chunks buffered for a connection's writer: a slow reader holds back
/// its own downloads, and the relay holds at most this many chunks for it.
pub const BULK_OUTBOX: usize = 4;
/// Media datagrams per second (burst) per connection (Opus 10 ms frames = 100/s).
pub const DATAGRAM_RATE: (f64, f64) = (150.0, 300.0);
/// Outgoing control frames buffered per connection before it is considered stuck.
pub const OUTBOX: usize = 4096;
