//! Upload tokens (`hearth_crypto::token`): granted to our identity over the
//! signed-in session, spent over the anonymous one, so that the relay limits
//! uploads without knowing whose they are.

use crate::net::Net;
use crate::transfer::{RESPONSE_TIMEOUT, next_req};
use hearth_crypto::token::{Grant, Request};
use hearth_proto::{ClientMsg, ErrorCode, MAX_BLOB, ServerMsg, TOKEN_BATCH, Token, blob_tokens};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Tokens not spent yet, kept in the profile.
#[derive(Default, Serialize, Deserialize)]
pub struct Stock {
    /// The relay's key that made them; it changes every day.
    key: [u8; 32],
    tokens: Vec<Token>,
}

/// Why there are not enough tokens.
#[derive(Debug, PartialEq, Eq)]
pub enum Short {
    /// The relay grants us no more today.
    Today,
    /// It could not be asked, or its answer made no sense.
    Now,
}

#[derive(Clone)]
pub struct Wallet {
    pub net: Arc<Net>,
    pub anon: Arc<Net>,
    stock: Arc<Mutex<Stock>>,
    /// One request at a time: uploads that wait for it share what it brings.
    refill: Arc<tokio::sync::Mutex<()>>,
}

impl Wallet {
    pub fn new(net: Arc<Net>, anon: Arc<Net>, stock: Arc<Mutex<Stock>>) -> Self {
        Self {
            net,
            anon,
            stock,
            refill: Arc::default(),
        }
    }

    /// `count` tokens to spend.
    pub async fn take(&self, count: usize) -> Result<Vec<Token>, Short> {
        let _one = self.refill.lock().await;
        if self.stock.lock().tokens.len() < count {
            self.ask().await?;
        }
        let tokens = &mut self.stock.lock().tokens;
        let rest = tokens.len().checked_sub(count).ok_or(Short::Today)?;
        Ok(tokens.split_off(rest))
    }

    /// Tokens taken and not spent.
    pub fn put_back(&self, tokens: Vec<Token>) {
        self.stock.lock().tokens.extend(tokens);
    }

    /// The relay refused one: they are all from another day.
    pub fn clear(&self) {
        self.stock.lock().tokens.clear();
    }

    /// Whether we ever needed one.
    pub fn used(&self) -> bool {
        self.stock.lock().key != [0; 32]
    }

    /// Have enough for the largest file before there is one to send, so that
    /// asking says nothing of when there is.
    pub async fn stock_up(&self) {
        let _one = self.refill.lock().await;
        if let Err(e) = self.ask().await {
            tracing::debug!("no upload tokens: {e:?}");
        }
    }

    async fn ask(&self) -> Result<(), Short> {
        let req = next_req();
        let ask = ClientMsg::GetTokenKey { req };
        let reply = self.anon.request(req, ask, RESPONSE_TIMEOUT).await;
        let Some(ServerMsg::TokenKey { key, .. }) = reply else {
            return Err(Short::Now);
        };
        {
            let mut stock = self.stock.lock();
            if stock.key != key {
                (stock.key, stock.tokens) = (key, Vec::new());
            }
            if stock.tokens.len() >= blob_tokens(MAX_BLOB) {
                return Ok(());
            }
        }
        let request = Request::new(TOKEN_BATCH).map_err(|_| Short::Now)?;
        let (req, blinded) = (next_req(), request.blinded.clone());
        let ask = ClientMsg::GetTokens { req, blinded };
        let grant = match self.net.request(req, ask, RESPONSE_TIMEOUT).await {
            Some(ServerMsg::Tokens {
                evaluated, proof, ..
            }) => Grant { evaluated, proof },
            Some(ServerMsg::Error {
                code: ErrorCode::QuotaExceeded | ErrorCode::NetworkLimit,
                ..
            }) => return Err(Short::Today),
            _ => return Err(Short::Now),
        };
        // or the key changed in between: it is midnight, or a trick
        let tokens = request.finish(&key, &grant).map_err(|e| {
            tracing::warn!("upload tokens refused: {e}");
            Short::Now
        })?;
        self.put_back(tokens);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hearth_crypto::token::Issuer;

    /// A relay that grants a batch of tokens a set number of times, then no
    /// more today. Counts how often it was asked for its key.
    #[derive(Clone)]
    struct Relay {
        issuer: Arc<Mutex<Issuer>>,
        asked: Arc<Mutex<usize>>,
    }

    impl Relay {
        fn start(mut batches: usize) -> (Self, Wallet) {
            let (net, mut out) = Net::fake();
            let (anon, mut anon_out) = Net::fake();
            let wallet = Wallet::new(Arc::new(net), Arc::new(anon), Arc::default());
            let relay = Self {
                issuer: Arc::new(Mutex::new(Issuer::generate().unwrap())),
                asked: Arc::default(),
            };
            let (r, w) = (relay.clone(), wallet.clone());
            let refusals = [ErrorCode::QuotaExceeded, ErrorCode::NetworkLimit];
            let mut refusals = refusals.into_iter().cycle();
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        Some(m) = anon_out.recv() => {
                            let ClientMsg::GetTokenKey { req } = m else { panic!("{m:?}") };
                            *r.asked.lock() += 1;
                            let key = r.issuer.lock().public();
                            w.anon.answer(req, ServerMsg::TokenKey { req, key });
                        }
                        Some(m) = out.recv() => {
                            let ClientMsg::GetTokens { req, blinded } = m else { panic!("{m:?}") };
                            let answer = if batches == 0 {
                                let code = refusals.next().unwrap();
                                ServerMsg::Error { req, code }
                            } else {
                                batches -= 1;
                                let Grant { evaluated, proof } =
                                    r.issuer.lock().grant(&blinded).unwrap();
                                ServerMsg::Tokens { req, evaluated, proof }
                            };
                            w.net.answer(req, answer);
                        }
                    }
                }
            });
            (relay, wallet)
        }

        fn asked(&self) -> usize {
            *self.asked.lock()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn tokens_are_asked_for_when_too_few_are_left() {
        let (relay, wallet) = Relay::start(1);
        assert!(!wallet.used());
        let mut taken = wallet.take(1).await.unwrap();
        assert!(wallet.used());
        // as many as there are
        taken.extend(wallet.take(TOKEN_BATCH - 1).await.unwrap());
        assert_eq!((taken.len(), relay.asked()), (TOKEN_BATCH, 1));
        assert!(taken.iter().all(|t| relay.issuer.lock().granted(t)));
        assert_eq!(wallet.take(1).await, Err(Short::Today));
        wallet.put_back(taken);
        assert_eq!(wallet.take(2).await.map(|t| t.len()), Ok(2));
        assert_eq!(relay.asked(), 2);
        wallet.clear();
        assert_eq!(wallet.take(1).await, Err(Short::Today));
    }

    #[tokio::test(start_paused = true)]
    async fn tokens_of_another_day_are_dropped() {
        let (relay, wallet) = Relay::start(2);
        wallet.stock_up().await;
        *relay.issuer.lock() = Issuer::generate().unwrap();
        wallet.stock_up().await;
        let left = wallet.take(TOKEN_BATCH).await.unwrap();
        assert!(left.iter().all(|t| relay.issuer.lock().granted(t)));
        assert_eq!(wallet.take(1).await, Err(Short::Today));
    }

    #[tokio::test(start_paused = true)]
    async fn a_relay_that_does_not_answer_is_asked_again_later() {
        let (net, _out) = Net::fake();
        let (anon, _anon_out) = Net::fake();
        let wallet = Wallet::new(Arc::new(net), Arc::new(anon), Arc::default());
        assert_eq!(wallet.take(1).await, Err(Short::Now));
        assert!(!wallet.used());
    }
}
