//! Entries: what an anonymous connection shows a private relay, to say that
//! it is a member's and not whose ([`hearth_crypto::token`]). They are got over
//! the signed-in one, several at once: when one was asked for says little of
//! when it is used.

use super::Net;
use crate::rt;
use crate::transfer::{RESPONSE_TIMEOUT, next_req};
use hearth_crypto::token::{Grant, Request};
use hearth_proto::{ClientMsg, ServerMsg, Token};
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

/// Got at once. The relay gives 1,440 a day.
const BATCH: usize = 8;
/// When the relay did not answer, or gave none.
const AGAIN: Duration = Duration::from_secs(5);

pub struct Entries {
    /// The signed-in connection.
    net: Arc<Net>,
    /// The relay's key that made those which are left, and them.
    stock: Mutex<([u8; 32], Vec<Token>)>,
}

impl Entries {
    pub fn new(net: Arc<Net>) -> Self {
        Self {
            net,
            stock: Mutex::default(),
        }
    }

    /// One that was good when we got it, if any is left.
    pub fn left(&self) -> Option<Token> {
        self.stock.lock().1.pop()
    }

    /// One made with `key`.
    async fn get(&self, key: [u8; 32]) -> Option<Token> {
        {
            let mut stock = self.stock.lock();
            if stock.0 != key {
                *stock = (key, Vec::new());
            }
            if let Some(token) = stock.1.pop() {
                return Some(token);
            }
        }
        let request = Request::new(BATCH).ok()?;
        let (req, blinded) = (next_req(), request.blinded.clone());
        let ask = ClientMsg::GetEntries { req, blinded };
        let answer = self.net.request(req, ask, RESPONSE_TIMEOUT).await;
        let Some(ServerMsg::Tokens {
            evaluated, proof, ..
        }) = answer
        else {
            return None;
        };
        // or the relay could tell us apart by a key of our own
        let grant = Grant { evaluated, proof };
        let mut tokens = request.finish(&key, &grant).ok()?;
        let one = tokens.pop();
        *self.stock.lock() = (key, tokens);
        one
    }

    /// Enter on the connection that `tx` writes to, which wants an entry made
    /// with `key`, for as long as it is there.
    pub async fn enter(&self, key: [u8; 32], tx: mpsc::UnboundedSender<ClientMsg>) {
        while !tx.is_closed() {
            if let Some(token) = self.get(key).await {
                let _ = tx.send(ClientMsg::Enter { token });
                return;
            }
            rt::sleep(AGAIN).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hearth_crypto::token::Issuer;

    #[tokio::test]
    async fn entries_are_got_several_at_once_and_only_with_the_key_told() {
        let (net, mut out) = Net::fake();
        let net = Arc::new(net);
        let entries = Arc::new(Entries::new(net.clone()));
        assert_eq!(entries.left(), None);
        let issuer = Arc::new(Issuer::generate().unwrap());
        let key = issuer.public();
        let (relay, asked) = (issuer.clone(), net.clone());
        let mut answer = async move || {
            let asks = tokio::time::timeout(RESPONSE_TIMEOUT, out.recv()).await;
            let Ok(Some(ClientMsg::GetEntries { req, blinded })) = asks else {
                panic!("nothing asked");
            };
            let Grant { evaluated, proof } = relay.grant(&blinded).unwrap();
            asked.answer(
                req,
                ServerMsg::Tokens {
                    req,
                    evaluated,
                    proof,
                },
            );
        };
        let (one, ()) = tokio::join!(entries.get(key), answer());
        assert!(issuer.granted(&one.unwrap()));
        for _ in 1..BATCH {
            assert!(issuer.granted(&entries.get(key).await.unwrap()));
        }
        // a key that is not the one it grants with
        let (none, ()) = tokio::join!(entries.get([1; 32]), answer());
        assert_eq!(none, None);
        assert_eq!(entries.left(), None);
    }
}
