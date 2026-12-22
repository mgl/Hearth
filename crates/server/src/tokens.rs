//! Upload tokens (`hearth_crypto::token`): what each identity may upload is
//! counted when it gets tokens, signed in, and nobody can tell whose they are
//! when an anonymous connection spends them.
//!
//! Tokens last until midnight UTC, when the key changes, so only the day's
//! need remembering. Nothing is saved: after a restart, clients whose tokens
//! are refused ask for others.

use hearth_crypto::token::{Grant, Issuer};
use hearth_proto::{ErrorCode, IdentityKey, TOKEN_BATCH, TOKEN_BYTES, Token};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

const DAY_MS: u64 = 24 * 3600 * 1000;

struct Day {
    number: u64,
    issuer: Arc<Issuer>,
    granted: HashMap<IdentityKey, u64>,
    spent: HashSet<[u8; 32]>,
}

impl Day {
    fn new(number: u64) -> Self {
        Self {
            number,
            issuer: Arc::new(Issuer::generate().expect("random numbers")),
            granted: HashMap::new(),
            spent: HashSet::new(),
        }
    }
}

pub struct Tokens(Mutex<Day>);

impl Tokens {
    pub fn new(now: u64) -> Self {
        Self(Mutex::new(Day::new(now / DAY_MS)))
    }

    fn today<T>(&self, now: u64, f: impl FnOnce(&mut Day) -> T) -> T {
        let mut day = self.0.lock();
        if day.number != now / DAY_MS {
            *day = Day::new(now / DAY_MS);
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

    /// Spend `tokens`. Those before a bad one are spent too, so that checking
    /// them again cannot be asked for.
    pub fn spend(&self, tokens: &[Token], now: u64) -> Result<(), ErrorCode> {
        let issuer = self.today(now, |day| day.issuer.clone());
        for t in tokens {
            let good = issuer.granted(t) && self.today(now, |day| day.spent.insert(t.nonce));
            if !good {
                return Err(ErrorCode::BadToken);
            }
        }
        Ok(())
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

    #[test]
    fn an_identity_gets_its_share_each_day() {
        let tokens = Tokens::new(T0);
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
        let tokens = Tokens::new(T0);
        let mine = get(&tokens, ALICE, 3).unwrap();
        let refused = Err(ErrorCode::BadToken);
        assert_eq!(tokens.spend(&mine[..1], T0), Ok(()));
        assert_eq!(tokens.spend(&mine[..1], T0), refused);
        let twice = [mine[1].clone(), mine[1].clone()];
        assert_eq!(tokens.spend(&twice, T0), refused);
        assert_eq!(tokens.spend(&twice[..1], T0), refused, "it was spent");
        let key = tokens.key(T0);
        assert_eq!(tokens.key(TOMORROW - 1), key);
        assert_eq!(tokens.spend(&mine[2..], TOMORROW), refused);
        let next = tokens.key(TOMORROW);
        assert_ne!(next, key);
        assert_eq!(tokens.key(TOMORROW + 1), next);
    }

    #[test]
    fn a_request_is_of_a_batch_at_most() {
        let tokens = Tokens::new(T0);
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
