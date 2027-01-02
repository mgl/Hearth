//! Upload tokens (`hearth_crypto::token`): what each identity may upload is
//! counted when it gets tokens, signed in, and nobody can tell whose they are
//! when an anonymous connection spends them.
//!
//! Tokens last until midnight UTC, when the key changes, so only the day's
//! need remembering. Nothing is saved: after a restart, clients whose tokens
//! are refused ask for others.
//!
//! The relays of a cluster have the same key each day. One of them counts what
//! an identity is granted, and one remembers that a token was spent
//! (`cluster::View::owners`). When it stops, another starts from nothing: until
//! midnight, an identity may get its share again, and a token be spent again.

use crate::cluster::Secret;
use hearth_crypto::token::{Grant, Issuer};
use hearth_proto::{ErrorCode, IdentityKey, TOKEN_BATCH, TOKEN_BYTES, Token};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::*};

const DAY_MS: u64 = 24 * 3600 * 1000;

struct Day {
    /// The day, from 1970, or when the tokens before these became void, ms.
    number: u64,
    issuer: Arc<Issuer>,
    granted: HashMap<IdentityKey, u64>,
    spent: HashSet<[u8; 32]>,
}

impl Day {
    fn new(number: u64, secret: Option<&Secret>, purpose: &str) -> Self {
        let issuer = match secret {
            Some(s) => Issuer::from_seed(&s.key(purpose, number as i64)),
            None => Issuer::generate(),
        };
        Self {
            number,
            issuer: Arc::new(issuer.expect("random numbers")),
            granted: HashMap::new(),
            spent: HashSet::new(),
        }
    }
}

pub struct Tokens {
    day: Mutex<Day>,
    secret: Option<Secret>,
    /// Names the key among those that come from the secret.
    purpose: &'static str,
    /// When those granted until then became void, ms.
    renewed: AtomicU64,
}

impl Tokens {
    /// `secret`: the cluster's, if the relay is in one.
    pub fn new(now: u64, secret: Option<Secret>) -> Self {
        Self::of("upload tokens", now, secret)
    }

    /// Those that open an anonymous connection to a private relay
    /// (`members`).
    pub fn for_entries(now: u64, secret: Option<Secret>) -> Self {
        Self::of("entry tokens", now, secret)
    }

    fn of(purpose: &'static str, now: u64, secret: Option<Secret>) -> Self {
        Self {
            day: Mutex::new(Day::new(now / DAY_MS, secret.as_ref(), purpose)),
            secret,
            purpose,
            renewed: 0.into(),
        }
    }

    /// The tokens granted before `at` are void. Returns false if they were.
    pub fn renew(&self, at: u64) -> bool {
        self.renewed.fetch_max(at, AcqRel) < at
    }

    pub fn renewed(&self) -> u64 {
        self.renewed.load(Acquire)
    }

    fn today<T>(&self, now: u64, f: impl FnOnce(&mut Day) -> T) -> T {
        let mut day = self.day.lock();
        let renewed = self.renewed();
        let number = match renewed / DAY_MS == now / DAY_MS {
            true => renewed,
            false => now / DAY_MS,
        };
        if day.number != number {
            *day = Day::new(number, self.secret.as_ref(), self.purpose);
        }
        f(&mut day)
    }

    /// The key today's tokens are made with, to compare with the one that
    /// made yours.
    pub fn key(&self, now: u64) -> [u8; 32] {
        self.today(now, |day| day.issuer.clone()).public()
    }

    /// Tokens for `identity`, fewer than asked for when it has not enough
    /// left of `daily` bytes. Takes milliseconds.
    pub fn grant(
        &self,
        identity: IdentityKey,
        blinded: &[[u8; 32]],
        daily: u64,
        now: u64,
    ) -> Result<Grant, ErrorCode> {
        if blinded.is_empty() || blinded.len() > TOKEN_BATCH {
            return Err(ErrorCode::BadRequest);
        }
        let (issuer, count) = self.today(now, |day| {
            let granted = day.granted.entry(identity).or_default();
            let left = (daily / TOKEN_BYTES).saturating_sub(*granted);
            let count = left.min(blinded.len() as u64);
            *granted += count;
            (day.issuer.clone(), count as usize)
        });
        if count == 0 {
            return Err(ErrorCode::QuotaExceeded);
        }
        issuer
            .grant(&blinded[..count])
            .map_err(|_| ErrorCode::BadRequest)
    }

    /// The nonces of `tokens` up to the first that is not ours of today, to
    /// [`Self::spend`]: all of them if all are good. Takes milliseconds,
    /// unless one is known here to be spent: none is looked at then.
    pub fn check(&self, tokens: &[Token], now: u64) -> Vec<[u8; 32]> {
        let (issuer, spent) = self.today(now, |day| {
            let spent = tokens.iter().any(|t| day.spent.contains(&t.nonce));
            (day.issuer.clone(), spent)
        });
        if spent {
            return Vec::new();
        }
        let good = tokens.iter().take_while(|t| issuer.granted(t));
        good.map(|t| t.nonce).collect()
    }

    /// Spend checked tokens; false if one was spent before.
    pub fn spend(&self, nonces: &[[u8; 32]], now: u64) -> bool {
        self.today(now, |day| {
            // all of them, whatever the first ones say
            let new = nonces.iter().filter(|n| day.spent.insert(**n)).count();
            new == nonces.len()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hearth_crypto::token::Request;

    const ALICE: IdentityKey = [1; 32];
    const BOB: IdentityKey = [2; 32];
    /// Midnight UTC, and the next.
    const T0: u64 = 1_728_000_000_000;
    const TOMORROW: u64 = 1_728_086_400_000;
    const DAILY: u64 = 3 * TOKEN_BYTES + 1;

    fn get(tokens: &Tokens, who: IdentityKey, n: usize) -> Result<Vec<Token>, ErrorCode> {
        let request = Request::new(n).unwrap();
        let grant = tokens.grant(who, &request.blinded, DAILY, T0)?;
        Ok(request.finish(&tokens.key(T0), &grant).unwrap())
    }

    /// What the relay does with the tokens of an upload.
    fn spend(tokens: &Tokens, mine: &[Token], now: u64) -> bool {
        let good = tokens.check(mine, now);
        tokens.spend(&good, now) && good.len() == mine.len()
    }

    #[test]
    fn an_identity_gets_its_share_each_day() {
        let tokens = Tokens::new(T0, None);
        assert_eq!(get(&tokens, ALICE, 2).unwrap().len(), 2);
        assert_eq!(get(&tokens, ALICE, 2).unwrap().len(), 1, "what is left");
        assert_eq!(get(&tokens, ALICE, 1), Err(ErrorCode::QuotaExceeded));
        assert_eq!(get(&tokens, BOB, 1).unwrap().len(), 1);
        let blinded = Request::new(1).unwrap().blinded;
        let tomorrow = tokens.grant(ALICE, &blinded, DAILY, TOMORROW);
        assert!(tomorrow.is_ok());
    }

    #[test]
    fn a_token_is_spent_once_and_the_day_it_was_granted() {
        let tokens = Tokens::new(T0, None);
        let mine = get(&tokens, ALICE, 3).unwrap();
        assert!(spend(&tokens, &mine[..1], T0));
        assert!(!spend(&tokens, &mine[..1], T0));
        let twice = [mine[1].clone(), mine[1].clone()];
        assert!(!spend(&tokens, &twice, T0));
        assert!(!spend(&tokens, &twice[..1], T0), "it was spent");
        let mut forged = mine[2].clone();
        forged.mac[0] ^= 1;
        let other = get(&tokens, BOB, 1).unwrap().remove(0);
        let mixed = [mine[2].clone(), forged, other];
        assert_eq!(tokens.check(&mixed, T0), [mine[2].nonce]);
        // with one that was spent here, none is looked at
        let again = [mine[2].clone(), mine[0].clone()];
        assert!(tokens.check(&again, T0).is_empty());
        assert_eq!(tokens.check(&mine[2..], T0), [mine[2].nonce]);
        let key = tokens.key(T0);
        assert_eq!(tokens.key(TOMORROW - 1), key);
        assert!(!spend(&tokens, &mine[2..], TOMORROW));
        let next = tokens.key(TOMORROW);
        assert_ne!(next, key);
        assert_eq!(tokens.key(TOMORROW + 1), next);
    }

    #[test]
    fn a_token_is_good_at_every_relay_of_a_cluster() {
        let secret = Secret::new(&hearth_crypto::prims::random::<32>()).unwrap();
        let [a, b] = [(); 2].map(|_| Tokens::new(T0, Some(secret.clone())));
        let mine = get(&a, ALICE, 1).unwrap();
        assert_eq!(b.check(&mine, T0), [mine[0].nonce]);
        assert_eq!(a.key(TOMORROW), b.key(TOMORROW));
        assert_ne!(a.key(TOMORROW), a.key(TOMORROW + DAY_MS));
        assert!(Tokens::new(T0, None).check(&mine, T0).is_empty());
    }

    #[test]
    fn a_request_is_of_a_batch_at_most() {
        let tokens = Tokens::new(T0, None);
        for n in [0, TOKEN_BATCH + 1] {
            let blinded = vec![[0; 32]; n];
            let refused = tokens.grant(ALICE, &blinded, u64::MAX, T0);
            assert_eq!(refused, Err(ErrorCode::BadRequest), "{n}");
        }
        let blinded = Request::new(TOKEN_BATCH).unwrap().blinded;
        let batch = tokens.grant(ALICE, &blinded, u64::MAX, T0).unwrap();
        assert_eq!(batch.evaluated.len(), TOKEN_BATCH);
    }
}
