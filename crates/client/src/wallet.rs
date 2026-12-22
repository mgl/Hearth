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

    /// Whether we ever sent a file: others need no tokens.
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
                code: ErrorCode::QuotaExceeded,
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
