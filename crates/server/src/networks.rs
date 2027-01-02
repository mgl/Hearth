//! What each network may ask of the relay, whoever is behind it: identities
//! cost nothing to make, addresses do. Nothing of this is written down, and a
//! network that was idle for a day is forgotten.
//!
//! The relays of a cluster count each for itself.

use crate::config::Config;
use crate::limits::TokenBucket;
use hearth_proto::{ErrorCode, TOKEN_BYTES};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr};

const DAY_MS: u64 = 86_400_000;
/// A network opens at once so many times the connections it may have open:
/// everyone behind it comes back after a cut.
const BURST: f64 = 4.0;
/// It opens as many as it may have open in so many seconds.
const REFILL: f64 = 10.0;
/// The part of the free message storage that a network may fill in a day: it
/// always leaves some.
const STORAGE_SHARE: u64 = 8;
/// It may fill that much in any case.
const STORAGE_LEAST: u64 = 1 << 20;
/// Connections being made, all networks together, beyond which an address must
/// show that it is its own.
const PENDING: usize = 32;

/// An IPv4 address, or the 64 bits of an IPv6 one that a provider gives to a
/// home at the least: whoever has them has all the addresses that start so.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Network(IpAddr);

impl From<IpAddr> for Network {
    fn from(ip: IpAddr) -> Self {
        Self(match ip.to_canonical() {
            IpAddr::V6(ip) => Ipv6Addr::from_bits(ip.to_bits() & !u128::from(u64::MAX)).into(),
            v4 => v4,
        })
    }
}

/// What a network used of what it may have in a day.
#[derive(Default)]
struct Today {
    /// The day, from 1970.
    number: u64,
    identities: usize,
    /// To join a private relay.
    requests: usize,
    /// Upload tokens.
    tokens: u64,
    /// Bytes of messages that wait for their recipients.
    stored: u64,
}

struct Usage {
    open: usize,
    connects: TokenBucket,
    /// For how many connections open at once `connects` is.
    per_ip: usize,
    today: Today,
}

impl Usage {
    fn new(per_ip: usize) -> Self {
        let n = per_ip as f64;
        Self {
            open: 0,
            connects: TokenBucket::new(n / REFILL, n * BURST),
            per_ip,
            today: Today::default(),
        }
    }

    /// If it was never used it would be the same.
    fn idle(&mut self, now: u64) -> bool {
        self.open == 0 && self.connects.is_full() && self.today.number != now / DAY_MS
    }
}

#[derive(Default)]
pub struct Networks {
    all: Mutex<HashMap<Network, Usage>>,
}

impl Networks {
    fn with<T>(&self, of: Network, per_ip: usize, f: impl FnOnce(&mut Usage) -> T) -> T {
        let mut all = self.all.lock();
        let usage = all.entry(of).or_insert_with(|| Usage::new(per_ip));
        if usage.per_ip != per_ip {
            // the settings changed
            let open = usage.open;
            let today = std::mem::take(&mut usage.today);
            *usage = Usage {
                open,
                today,
                ..Usage::new(per_ip)
            };
        }
        f(usage)
    }

    fn today<T>(&self, of: Network, now: u64, f: impl FnOnce(&mut Today) -> T) -> T {
        let mut all = self.all.lock();
        // it has a connection
        let usage = all.entry(of).or_insert_with(|| Usage::new(0));
        if usage.today.number != now / DAY_MS {
            usage.today = Today {
                number: now / DAY_MS,
                ..Default::default()
            };
        }
        f(&mut usage.today)
    }

    /// Take one more connection, to give back with [`Self::release`], or say
    /// why not.
    pub fn admit(&self, of: Network, per_ip: usize) -> Result<(), &'static str> {
        if per_ip == 0 {
            return Err("ip_limit");
        }
        self.with(of, per_ip, |u| {
            if u.open >= per_ip {
                return Err("ip_limit");
            }
            if !u.connects.take(1.0) {
                return Err("ip_rate");
            }
            u.open += 1;
            Ok(())
        })
    }

    pub fn release(&self, of: Network) {
        if let Some(u) = self.all.lock().get_mut(&of) {
            u.open = u.open.saturating_sub(1);
        }
    }

    /// Whether someone who writes to us from an address of `of` must first
    /// show that they can read there: `pending` connections are being made,
    /// or this network is close to its limit. Else, whoever puts the address
    /// of another on what they send would use up what that one may have.
    pub fn doubtful(&self, of: Network, per_ip: usize, pending: usize) -> bool {
        let close = |u: &mut Usage| {
            let left = u.connects.left();
            u.open * 2 >= per_ip || left * 2.0 < per_ip as f64 * BURST
        };
        pending > PENDING || self.all.lock().get_mut(&of).is_some_and(close)
    }

    /// Count an identity that comes for the first time, if one more may.
    pub fn new_identity(&self, of: Network, config: &Config, now: u64) -> Result<(), ErrorCode> {
        self.today(of, now, |t| {
            if t.identities >= config.connections.new_per_ip {
                return Err(ErrorCode::NetworkLimit);
            }
            t.identities += 1;
            Ok(())
        })
    }

    /// Count a request to join, if one more may come.
    pub fn new_request(&self, of: Network, config: &Config, now: u64) -> Result<(), ErrorCode> {
        self.today(of, now, |t| {
            if t.requests >= config.connections.requests_per_ip {
                return Err(ErrorCode::NetworkLimit);
            }
            t.requests += 1;
            Ok(())
        })
    }

    /// How many of `count` upload tokens the network may have. They count, but
    /// for those given back with [`Self::untake_tokens`].
    pub fn take_tokens(&self, of: Network, count: usize, config: &Config, now: u64) -> usize {
        self.today(of, now, |t| {
            let left = (config.files.daily_upload_per_ip / TOKEN_BYTES).saturating_sub(t.tokens);
            let count = left.min(count as u64);
            t.tokens += count;
            count as usize
        })
    }

    pub fn untake_tokens(&self, of: Network, count: usize, now: u64) {
        self.today(of, now, |t| {
            t.tokens = t.tokens.saturating_sub(count as u64)
        });
    }

    /// Whether `bytes` more may wait for their recipients, when there is room
    /// for `free`.
    pub fn may_store(&self, of: Network, bytes: u64, free: u64, now: u64) -> bool {
        let most = (free / STORAGE_SHARE).max(STORAGE_LEAST);
        self.today(of, now, |t| t.stored.saturating_add(bytes) <= most)
    }

    /// `bytes` more do.
    pub fn stored(&self, of: Network, bytes: u64, now: u64) {
        self.today(of, now, |t| t.stored = t.stored.saturating_add(bytes));
    }

    /// Forget those that are idle.
    pub fn forget(&self, now: u64) {
        self.all.lock().retain(|_, u| !u.idle(now));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn net(ip: &str) -> Network {
        ip.parse::<IpAddr>().unwrap().into()
    }

    #[test]
    fn an_ipv6_network_is_one_whatever_the_address() {
        assert_eq!(net("2001:db8:1:2::1"), net("2001:db8:1:2:ffff::9"));
        assert_ne!(net("2001:db8:1:2::1"), net("2001:db8:1:3::1"));
        assert_ne!(net("192.0.2.1"), net("192.0.2.2"));
        assert_eq!(net("::ffff:192.0.2.1"), net("192.0.2.1"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_network_has_so_many_connections_and_opens_them_at_a_pace() {
        let all = Networks::default();
        let (a, b) = (net("192.0.2.1"), net("192.0.2.2"));
        assert_eq!(all.admit(a, 0), Err("ip_limit"));
        for _ in 0..10 {
            assert_eq!(all.admit(a, 10), Ok(()));
        }
        assert_eq!(all.admit(a, 10), Err("ip_limit"));
        assert_eq!(all.admit(b, 10), Ok(()), "another is not concerned");
        for _ in 0..30 {
            all.release(a);
            assert_eq!(all.admit(a, 10), Ok(()));
        }
        all.release(a);
        assert_eq!(all.admit(a, 10), Err("ip_rate"));
        // ten in ten seconds
        tokio::time::advance(Duration::from_millis(1001)).await;
        assert_eq!(all.admit(a, 10), Ok(()));
        all.release(a);
        assert_eq!(all.admit(a, 10), Err("ip_rate"));
        // new settings start afresh, but for what is open
        assert_eq!(all.admit(a, 9), Err("ip_limit"));
        assert_eq!(all.admit(a, 11), Ok(()));
    }

    #[tokio::test(start_paused = true)]
    async fn an_address_is_doubted_when_it_costs_something() {
        let all = Networks::default();
        let a = net("192.0.2.1");
        assert!(!all.doubtful(a, 10, PENDING));
        assert!(all.doubtful(a, 10, PENDING + 1));
        for _ in 0..4 {
            all.admit(a, 10).unwrap();
        }
        assert!(!all.doubtful(a, 10, 0));
        all.admit(a, 10).unwrap();
        assert!(all.doubtful(a, 10, 0), "half of what may be open");
        for _ in 0..5 {
            all.release(a);
        }
        assert!(!all.doubtful(a, 10, 0));
        for _ in 0..15 {
            all.admit(a, 10).unwrap();
            all.release(a);
        }
        assert!(!all.doubtful(a, 10, 0), "half is left");
        all.admit(a, 10).unwrap();
        all.release(a);
        assert!(
            all.doubtful(a, 10, 0),
            "less than half of those it opens at once"
        );
    }

    #[test]
    fn a_network_has_its_share_of_the_day() {
        let all = Networks::default();
        let (a, b) = (net("192.0.2.1"), net("192.0.2.2"));
        let mut config = Config::default();
        config.connections.new_per_ip = 2;
        config.files.daily_upload_per_ip = 5 * TOKEN_BYTES;
        let new = |of, now| all.new_identity(of, &config, now);
        assert_eq!([new(a, 1), new(a, 2)], [Ok(()); 2]);
        assert_eq!(new(a, 3), Err(ErrorCode::NetworkLimit));
        assert_eq!([new(b, 3), new(a, DAY_MS)], [Ok(()); 2]);
        let take = |count| all.take_tokens(a, count, &config, DAY_MS);
        assert_eq!([take(3), take(3), take(3)], [3, 2, 0]);
        all.untake_tokens(a, 1, DAY_MS);
        assert_eq!(take(3), 1);
    }

    #[test]
    fn a_network_never_fills_the_storage() {
        let all = Networks::default();
        let a = net("192.0.2.1");
        let most = 100 << 20;
        assert!(all.may_store(a, most, most * 8, 0));
        assert!(!all.may_store(a, most + 1, most * 8, 0));
        all.stored(a, most, 0);
        assert!(!all.may_store(a, 1, most * 8, 0));
        all.admit(a, 1).unwrap();
        all.admit(a, 2).unwrap();
        assert!(!all.may_store(a, 1, most * 8, 0), "whatever the settings");
        assert!(all.may_store(a, most, most * 8, DAY_MS), "the next day");
        // little is left: a little is still taken
        assert!(all.may_store(a, STORAGE_LEAST, 0, DAY_MS));
        assert!(!all.may_store(a, STORAGE_LEAST + 1, 0, DAY_MS));
    }

    #[tokio::test(start_paused = true)]
    async fn what_is_idle_is_forgotten() {
        let all = Networks::default();
        let a = net("192.0.2.1");
        let there = || all.all.lock().contains_key(&a);
        all.admit(a, 10).unwrap();
        all.stored(a, 1, DAY_MS);
        tokio::time::advance(Duration::from_secs(60)).await;
        all.forget(2 * DAY_MS);
        assert!(there(), "it is connected");
        all.release(a);
        all.forget(DAY_MS);
        assert!(there(), "it stored something today");
        all.forget(2 * DAY_MS);
        assert!(!there());
    }
}
