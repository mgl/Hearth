//! Entries: what an anonymous connection shows a private relay, to say that
//! it is a member's and not whose ([`clos_crypto::token`]). They are got over
//! the signed-in one, several at once, and the next ones before the last is
//! shown, at a moment drawn at random: most are asked for while no anonymous
//! connection waits for one.
//!
//! The relay tells an anonymous connection the key of the entries it takes,
//! and we keep only entries shown to be made with that key. What does not
//! match is asked for once more, then told to the user, and not asked for
//! again on that connection: a relay gets no answer to "is it this key?"
//! asked key after key.
//!
//! What this does not hide: the first entries, and those that follow a new
//! key, are asked for while a connection waits; a relay that sees few people
//! come at that moment knows whose it is. So does one that compares the
//! addresses of both connections (docs, security/metadata).

use super::Net;
use crate::rt;
use crate::transfer::{RESPONSE_TIMEOUT, next_req};
use clos_crypto::prims::random;
use clos_crypto::token::{Grant, Request};
use clos_proto::{ClientMsg, ServerMsg, Token};
use parking_lot::Mutex;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::mpsc;

/// Got at once. The relay gives 1,440 a day.
const BATCH: usize = 8;
/// With so few left, the next ones are asked for.
const LOW: usize = 2;
/// How long before they are, in seconds: drawn between these.
const AHEAD: (u64, u64) = (5, 60);
/// When the relay did not answer, or gave none.
const AGAIN: Duration = Duration::from_secs(5);
/// Answers that do not match the key told, after which a connection asks no
/// more: the second may come after a key that changed meanwhile.
const TRIES: u32 = 2;

/// Why no entry came.
#[derive(Debug, PartialEq, Eq)]
enum Missing {
    /// The relay did not answer, or gives us no more.
    Unanswered,
    /// What it gave was not made with the key it told.
    OtherKey,
}

pub struct Entries {
    /// The signed-in connection.
    net: Arc<Net>,
    /// The relay's key that made those which are left, and them.
    stock: Mutex<([u8; 32], Vec<Token>)>,
    /// The next ones are on their way.
    ahead: AtomicBool,
}

impl Entries {
    pub fn new(net: Arc<Net>) -> Self {
        Self {
            net,
            stock: Mutex::default(),
            ahead: false.into(),
        }
    }

    /// One that was good when we got it, if any is left.
    pub fn left(&self) -> Option<Token> {
        self.stock.lock().1.pop()
    }

    /// One made with `key`, if we have it, and how many are left. Those made
    /// with another key are of no use any more.
    fn take(&self, key: [u8; 32]) -> (Option<Token>, usize) {
        let mut stock = self.stock.lock();
        if stock.0 != key {
            *stock = (key, Vec::new());
        }
        (stock.1.pop(), stock.1.len())
    }

    /// Some made with `key`.
    async fn ask(&self, key: [u8; 32]) -> Result<Vec<Token>, Missing> {
        let request = Request::new(BATCH).map_err(|_| Missing::Unanswered)?;
        let (req, blinded) = (next_req(), request.blinded.clone());
        let ask = ClientMsg::GetEntries { req, blinded };
        let answer = self.net.request(req, ask, RESPONSE_TIMEOUT).await;
        let Some(ServerMsg::Tokens {
            evaluated, proof, ..
        }) = answer
        else {
            return Err(Missing::Unanswered);
        };
        // or the relay could tell us apart by a key of our own
        let grant = Grant { evaluated, proof };
        let tokens = request.finish(&key, &grant);
        tokens.map_err(|_| Missing::OtherKey)
    }

    /// Keep `tokens`, made with `key`, unless those we keep are of another
    /// key by now.
    fn keep(&self, key: [u8; 32], tokens: Vec<Token>) {
        let mut stock = self.stock.lock();
        if stock.0 == key {
            stock.1.extend(tokens);
        }
    }

    /// Ask for the next ones in a while, unless they are asked for already.
    fn stock_up(self: &Arc<Self>, key: [u8; 32]) {
        if self.ahead.swap(true, Ordering::AcqRel) {
            return;
        }
        let entries = self.clone();
        let wait = ahead(u64::from_le_bytes(random()));
        // it goes on without us: the stock is there for the next connection
        let _task = rt::spawn(async move {
            rt::sleep(wait).await;
            match entries.ask(key).await {
                Ok(tokens) => entries.keep(key, tokens),
                Err(e) => tracing::debug!("no entries ahead: {e:?}"),
            }
            entries.ahead.store(false, Ordering::Release);
        });
    }

    /// Enter on the connection that `tx` writes to, which wants an entry made
    /// with `key`, for as long as it is there. `doubt` is called, and nothing
    /// more is asked, once the relay gave [`TRIES`] times what was not made
    /// with that key.
    pub async fn enter(
        self: &Arc<Self>,
        key: [u8; 32],
        tx: mpsc::UnboundedSender<ClientMsg>,
        doubt: impl FnOnce(),
    ) {
        let mut others = 0;
        while !tx.is_closed() {
            let (mut token, left) = self.take(key);
            if token.is_none() {
                match self.ask(key).await {
                    Ok(mut tokens) => {
                        token = tokens.pop();
                        self.keep(key, tokens);
                    }
                    Err(Missing::OtherKey) => others += 1,
                    Err(Missing::Unanswered) => {}
                }
            } else if left <= LOW {
                self.stock_up(key);
            }
            if let Some(token) = token {
                let _ = tx.send(ClientMsg::Enter { token });
                return;
            }
            if others == TRIES {
                tracing::warn!("the relay's entries are not of the key it told");
                return doubt();
            }
            rt::sleep(AGAIN).await;
        }
    }
}

/// How long before the next entries are asked for, from a number drawn at
/// random: between the two of [`AHEAD`], each second as likely.
fn ahead(drawn: u64) -> Duration {
    Duration::from_secs(AHEAD.0 + drawn % (AHEAD.1 - AHEAD.0 + 1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clos_crypto::token::Issuer;

    /// A relay that answers each request for entries with those of `issuer`.
    /// Counts the requests.
    fn relay(issuer: &Arc<Issuer>) -> (Arc<Entries>, Arc<Mutex<usize>>, rt::Scoped) {
        let (net, mut out) = Net::fake();
        let net = Arc::new(net);
        let entries = Arc::new(Entries::new(net.clone()));
        let asked = Arc::new(Mutex::new(0));
        let (issuer, count) = (issuer.clone(), asked.clone());
        let answers = rt::spawn(async move {
            while let Some(m) = out.recv().await {
                let ClientMsg::GetEntries { req, blinded } = m else {
                    panic!("{m:?}")
                };
                assert_eq!(blinded.len(), BATCH);
                *count.lock() += 1;
                let Grant { evaluated, proof } = issuer.grant(&blinded).unwrap();
                let tokens = ServerMsg::Tokens {
                    req,
                    evaluated,
                    proof,
                };
                net.answer(req, tokens);
            }
        });
        (entries, asked, answers.scoped())
    }

    /// Enter with entries of the key told, and not for ever.
    async fn enter(entries: &Arc<Entries>, key: [u8; 32], tx: &mpsc::UnboundedSender<ClientMsg>) {
        let entered = entries.enter(key, tx.clone(), || panic!("they match"));
        let hour = Duration::from_secs(3600);
        tokio::time::timeout(hour, entered).await.expect("it ends");
    }

    #[tokio::test(start_paused = true)]
    async fn entries_are_got_several_at_once_and_only_with_the_key_told() {
        let issuer = Arc::new(Issuer::generate().unwrap());
        let key = issuer.public();
        let (entries, asked, _relay) = relay(&issuer);
        assert_eq!(entries.left(), None);
        let (tx, mut shown) = mpsc::unbounded_channel();
        for _ in 0..BATCH - LOW - 1 {
            enter(&entries, key, &tx).await;
            let Ok(ClientMsg::Enter { token }) = shown.try_recv() else {
                panic!("no entry shown")
            };
            assert!(issuer.granted(&token));
        }
        assert_eq!((*asked.lock(), entries.stock.lock().1.len()), (1, LOW + 1));
        // what comes for a key that is no longer the one is not kept
        entries.keep([7; 32], vec![entries.left().unwrap()]);
        assert_eq!(entries.stock.lock().1.len(), LOW);
        // those of another key are dropped
        let other = Arc::new(Issuer::generate().unwrap());
        assert_eq!(entries.take(other.public()), (None, 0));
        assert_eq!(entries.left(), None);
    }

    #[tokio::test(start_paused = true)]
    async fn the_next_entries_are_asked_for_before_the_last_is_shown() {
        let issuer = Arc::new(Issuer::generate().unwrap());
        let key = issuer.public();
        let (entries, asked, _relay) = relay(&issuer);
        let (tx, mut shown) = mpsc::unbounded_channel();
        for _ in 0..BATCH - LOW {
            enter(&entries, key, &tx).await;
            assert!(shown.try_recv().is_ok());
        }
        // not at once, and no connection waits for them
        assert_eq!((*asked.lock(), entries.stock.lock().1.len()), (1, LOW));
        tokio::time::sleep(Duration::from_secs(AHEAD.0) - Duration::from_millis(1)).await;
        assert_eq!(*asked.lock(), 1);
        tokio::time::sleep(Duration::from_secs(AHEAD.1 - AHEAD.0 + 1)).await;
        assert_eq!(
            (*asked.lock(), entries.stock.lock().1.len()),
            (2, LOW + BATCH)
        );
        // once for those, and again when they run low
        enter(&entries, key, &tx).await;
        tokio::time::sleep(Duration::from_secs(AHEAD.1 + 1)).await;
        assert_eq!(*asked.lock(), 2);
        assert!(!entries.ahead.load(Ordering::Acquire));
    }

    #[tokio::test(start_paused = true)]
    async fn entries_of_another_key_are_asked_for_twice_and_no_more() {
        let issuer = Arc::new(Issuer::generate().unwrap());
        let told = Issuer::generate().unwrap().public();
        let (entries, asked, _relay) = relay(&issuer);
        let (tx, mut shown) = mpsc::unbounded_channel();
        let doubted = AtomicBool::new(false);
        let doubt = || doubted.store(true, Ordering::Release);
        let start = tokio::time::Instant::now();
        let day = Duration::from_secs(24 * 3600);
        let entered = tokio::time::timeout(day, entries.enter(told, tx.clone(), doubt));
        entered.await.expect("it stops");
        assert!(doubted.load(Ordering::Acquire));
        assert_eq!((*asked.lock(), start.elapsed()), (TRIES as usize, AGAIN));
        // nothing was shown, nothing is kept, and nothing more is asked
        assert!(shown.try_recv().is_err());
        assert_eq!(entries.left(), None);
        tokio::time::sleep(Duration::from_secs(3600)).await;
        assert_eq!(*asked.lock(), TRIES as usize);
    }

    #[tokio::test(start_paused = true)]
    async fn a_relay_that_does_not_answer_is_asked_again() {
        let (net, mut out) = Net::fake();
        let entries = Arc::new(Entries::new(Arc::new(net)));
        let (tx, shown) = mpsc::unbounded_channel();
        let enter = entries.enter([1; 32], tx, || panic!("it said nothing"));
        let asked = async {
            for _ in 0..3 {
                assert!(matches!(
                    out.recv().await,
                    Some(ClientMsg::GetEntries { .. })
                ));
            }
            // until the connection is gone
            drop(shown);
        };
        let both = async { tokio::join!(enter, asked) };
        let day = Duration::from_secs(24 * 3600);
        tokio::time::timeout(day, both).await.expect("it stops");
    }

    #[test]
    fn the_wait_before_the_next_entries_is_between_two_bounds() {
        let secs = |drawn| ahead(drawn).as_secs();
        assert_eq!((secs(0), secs(1), secs(55), secs(56)), (5, 6, 60, 5));
        assert_eq!(secs(u64::MAX), 20);
        assert!((0..1000).all(|n| (AHEAD.0..=AHEAD.1).contains(&secs(n * 7919))));
    }
}
