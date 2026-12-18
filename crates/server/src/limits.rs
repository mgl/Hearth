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
/// Media datagrams per second (burst) per connection (Opus 10 ms frames = 100/s).
pub const DATAGRAM_RATE: (f64, f64) = (150.0, 300.0);
/// Outgoing control frames buffered per connection before it is considered stuck.
pub const OUTBOX: usize = 4096;
