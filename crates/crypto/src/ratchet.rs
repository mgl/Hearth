//! Double Ratchet (Signal specification), with AES-256-GCM message
//! encryption, and an ML-KEM-768 secret mixed in from time to time.
//!
//! Each turn of the conversation brings a fresh X25519 exchange: once a state
//! has leaked, the next turns make the session secret again. A quantum
//! computer would undo that, so every [`KEM_TURNS`] turns the root key also
//! takes a fresh ML-KEM secret:
//!
//! 1. the side that started the session sends an ML-KEM key;
//! 2. the other answers with a ciphertext, and keeps the secret;
//! 3. the first mixes the secret in its next chain, and says so in the header
//!    (`epoch`).
//!
//! What is mixed is the secret hashed with the key and the ciphertext: both
//! sides have the same root key only if they saw the same exchange.
//!
//! Neither mixes in what the other may not have: a lost key or ciphertext
//! only delays the exchange (each goes again at the next turn), and never
//! makes a message unreadable. Together they weigh as much as a few messages,
//! hence not at each turn.
//!
//! Decryption is transactional: the state is only updated if the message
//! authenticates, so forged or corrupted messages can never desynchronise a session.

use crate::prims::{
    KemSecret, XKeyPair, encapsulate, hkdf, hmac256, open_with_message_key, seal_with_message_key,
    sha256,
};
use crate::{CryptoError, Result};
use clos_proto::{KEM_CIPHERTEXT, KEM_PUBLIC};
use serde::{Deserialize, Serialize};
use serde_big_array::BigArray;
use std::collections::VecDeque;
use zeroize::Zeroize;

/// Max message keys skipped within one receiving chain.
pub const MAX_SKIP: u32 = 1000;
/// Max stored skipped message keys overall (oldest evicted first).
pub const MAX_SKIPPED_STORED: usize = 2000;

/// Turns between two ML-KEM exchanges, counted by the side that starts them.
pub const KEM_TURNS: u32 = 16;
const KEM_CONTEXT: &[u8] = b"hearth-ratchet-kem-v1";

/// The half of an ML-KEM exchange that a message carries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum KemHalf {
    Key(#[serde(with = "BigArray")] [u8; KEM_PUBLIC]),
    Ciphertext(#[serde(with = "BigArray")] [u8; KEM_CIPHERTEXT]),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Header {
    pub dh: [u8; 32],
    pub pn: u32,
    pub n: u32,
    /// How many ML-KEM secrets the root key of this chain holds.
    pub epoch: u32,
    /// For the next one. On the first message of a chain only.
    pub kem: Option<Box<KemHalf>>,
}

impl Header {
    /// `ad`, then all of the header.
    fn authenticated(&self, ad: &[u8]) -> Vec<u8> {
        let (kind, kem): (u8, &[u8]) = match self.kem.as_deref() {
            None => (0, &[]),
            Some(KemHalf::Key(k)) => (1, k),
            Some(KemHalf::Ciphertext(c)) => (2, c),
        };
        [
            ad,
            &self.dh,
            &self.pn.to_be_bytes(),
            &self.n.to_be_bytes(),
            &self.epoch.to_be_bytes(),
            &[kind],
            kem,
        ]
        .concat()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RatchetMessage {
    pub header: Header,
    #[serde(with = "serde_bytes")]
    pub ciphertext: Vec<u8>,
}

/// Where the present ML-KEM exchange is.
#[derive(Clone, Serialize, Deserialize)]
enum Exchange {
    /// None: the next one starts after this many turns of ours, if it is ours
    /// to start.
    Rest(u32),
    /// We sent the key of this secret.
    Asked(KemSecret),
    /// We answered, and mix `ss` in when the other side does.
    Answered { ct: Box<KemHalf>, ss: Shared },
    /// We got the answer: our next chain has it.
    Ready(Shared),
}

/// What the root key takes of an ML-KEM exchange: its secret, keyed with the
/// hash of the key and of the ciphertext that made it, so that two sides have
/// the same one only if they saw the same exchange.
#[derive(Clone, Serialize, Deserialize, zeroize::ZeroizeOnDrop)]
struct Shared([u8; 32]);

impl Shared {
    fn new(mut secret: [u8; 32], key: &[u8; KEM_PUBLIC], ct: &[u8; KEM_CIPHERTEXT]) -> Self {
        let mut bound = Self([0; 32]);
        hkdf(&sha256(&[key, ct]), &secret, KEM_CONTEXT, &mut bound.0);
        secret.zeroize();
        bound
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Ratchet {
    dhs: XKeyPair,
    dhr: Option<[u8; 32]>,
    rk: [u8; 32],
    cks: Option<[u8; 32]>,
    ckr: Option<[u8; 32]>,
    ns: u32,
    nr: u32,
    pn: u32,
    /// Whether we started the session: ML-KEM exchanges are ours to start.
    initiator: bool,
    epoch: u32,
    exchange: Exchange,
    skipped: VecDeque<([u8; 32], u32, [u8; 32])>,
    ad: Vec<u8>,
}

impl Drop for Ratchet {
    fn drop(&mut self) {
        self.rk.zeroize();
        if let Some(c) = self.cks.as_mut() {
            c.zeroize();
        }
        if let Some(c) = self.ckr.as_mut() {
            c.zeroize();
        }
        for (_, _, mk) in &mut self.skipped {
            mk.zeroize();
        }
    }
}

/// A root key step: the X25519 exchange, and the ML-KEM secret `ss` when
/// this step takes one.
fn kdf_rk(rk: &[u8; 32], dh_out: &[u8; 32], ss: Option<Shared>) -> ([u8; 32], [u8; 32]) {
    let mut okm = [0u8; 64];
    let mut ikm = dh_out.to_vec();
    let info: &[u8] = match ss {
        None => b"hearth-ratchet-root",
        Some(ss) => {
            ikm.extend_from_slice(&ss.0);
            b"hearth-ratchet-root-kem"
        }
    };
    hkdf(rk, &ikm, info, &mut okm);
    let r = (okm[..32].try_into().unwrap(), okm[32..].try_into().unwrap());
    ikm.zeroize();
    okm.zeroize();
    r
}

/// Symmetric chain step: returns (next chain key, message key).
pub(crate) fn kdf_ck(ck: &[u8; 32]) -> ([u8; 32], [u8; 32]) {
    (hmac256(ck, &[0x02]), hmac256(ck, &[0x01]))
}

impl Ratchet {
    /// Initiator side, after X3DH. `remote_ratchet` is the responder's signed prekey.
    pub fn init_initiator(sk: [u8; 32], remote_ratchet: [u8; 32], ad: Vec<u8>) -> Result<Self> {
        let dhs = XKeyPair::generate();
        let (rk, cks) = kdf_rk(&sk, &dhs.dh(&remote_ratchet)?, None);
        Ok(Self {
            dhs,
            dhr: Some(remote_ratchet),
            rk,
            cks: Some(cks),
            ckr: None,
            ns: 0,
            nr: 0,
            pn: 0,
            initiator: true,
            epoch: 0,
            // the session key has one: ask with our second chain, once the
            // other side is there
            exchange: Exchange::Rest(1),
            skipped: VecDeque::new(),
            ad,
        })
    }

    /// Responder side: `own_ratchet` is the signed prekey pair used by the initiator.
    pub fn init_responder(sk: [u8; 32], own_ratchet: XKeyPair, ad: Vec<u8>) -> Self {
        Self {
            dhs: own_ratchet,
            dhr: None,
            rk: sk,
            cks: None,
            ckr: None,
            ns: 0,
            nr: 0,
            pn: 0,
            initiator: false,
            epoch: 0,
            exchange: Exchange::Rest(0),
            skipped: VecDeque::new(),
            ad,
        }
    }

    /// Never encrypt again with the present sending key: a copy of this
    /// state may have, and two messages must not share a key.
    pub(crate) fn stop_sending(&mut self) {
        self.cks.zeroize();
        self.cks = None;
    }

    /// Whether there is a key to encrypt with, and a number left for the
    /// message: otherwise a message from the peer or a new session is needed.
    pub fn can_send(&self) -> bool {
        self.cks.is_some() && self.ns != u32::MAX
    }

    pub fn encrypt(&mut self, plaintext: &[u8]) -> Result<RatchetMessage> {
        let cks = self.cks.as_ref().ok_or(CryptoError::NoSession)?;
        // before anything changes: the last number is left unused, so that
        // the reader counts one past every message
        let after = self.ns.checked_add(1).ok_or(CryptoError::NoSession)?;
        let (next, mut mk) = kdf_ck(cks);
        self.cks = Some(next);
        let header = Header {
            dh: self.dhs.public,
            pn: self.pn,
            n: self.ns,
            epoch: self.epoch,
            kem: (self.ns == 0).then(|| self.kem_half()).flatten(),
        };
        self.ns = after;
        let aad = header.authenticated(&self.ad);
        let ciphertext = seal_with_message_key(&mk, &aad, plaintext);
        mk.zeroize();
        Ok(RatchetMessage { header, ciphertext })
    }

    pub fn decrypt(&mut self, msg: &RatchetMessage) -> Result<Vec<u8>> {
        let mut st = self.clone();
        let pt = st.decrypt_inner(msg)?;
        *self = st;
        Ok(pt)
    }

    fn decrypt_inner(&mut self, msg: &RatchetMessage) -> Result<Vec<u8>> {
        let h = &msg.header;
        let aad = h.authenticated(&self.ad);
        if let Some(pos) = self
            .skipped
            .iter()
            .position(|(dh, n, _)| dh == &h.dh && *n == h.n)
        {
            let (_, _, mut mk) = self.skipped.remove(pos).unwrap();
            self.take_half(h);
            let r = open_with_message_key(&mk, &aad, &msg.ciphertext);
            mk.zeroize();
            return r;
        }
        if self.dhr != Some(h.dh) {
            self.skip(h.pn)?;
            self.dh_ratchet(h)?;
        } else {
            self.take_half(h);
        }
        self.skip(h.n)?;
        let ckr = self.ckr.as_ref().ok_or(CryptoError::Decrypt)?;
        if h.n < self.nr {
            return Err(CryptoError::Duplicate);
        }
        let after = self.nr.checked_add(1).ok_or(CryptoError::Malformed)?;
        let (next, mut mk) = kdf_ck(ckr);
        self.ckr = Some(next);
        self.nr = after;
        let r = open_with_message_key(&mk, &aad, &msg.ciphertext);
        mk.zeroize();
        r
    }

    /// What our next chain says of the ML-KEM exchange. Again at each turn,
    /// until the other side shows that it has it.
    fn kem_half(&self) -> Option<Box<KemHalf>> {
        match &self.exchange {
            Exchange::Asked(secret) => Some(Box::new(KemHalf::Key(secret.public()))),
            Exchange::Answered { ct, .. } => Some(ct.clone()),
            Exchange::Rest(_) | Exchange::Ready(_) => None,
        }
    }

    /// Take the half of an exchange that `h` carries, if it is of the present
    /// one and we do not have it yet.
    fn take_half(&mut self, h: &Header) {
        if h.epoch != self.epoch {
            return;
        }
        let next = match (&self.exchange, h.kem.as_deref()) {
            (Exchange::Rest(_), Some(KemHalf::Key(key))) if !self.initiator => {
                // a key that is not one: they sent it, so it is their loss
                let Ok((ct, ss)) = encapsulate(key) else {
                    return;
                };
                let ss = Shared::new(ss, key, &ct);
                Exchange::Answered {
                    ct: Box::new(KemHalf::Ciphertext(ct)),
                    ss,
                }
            }
            (Exchange::Asked(secret), Some(KemHalf::Ciphertext(ct))) => {
                Exchange::Ready(Shared::new(secret.decapsulate(ct), &secret.public(), ct))
            }
            _ => return,
        };
        self.exchange = next;
    }

    fn skip(&mut self, until: u32) -> Result<()> {
        skip(self, until)
    }

    fn dh_ratchet(&mut self, h: &Header) -> Result<()> {
        self.pn = self.ns;
        self.ns = 0;
        self.nr = 0;
        self.dhr = Some(h.dh);
        let ss = self.receiving_secret(h.epoch)?;
        let (rk, ckr) = kdf_rk(&self.rk, &self.dhs.dh(&h.dh)?, ss);
        self.rk = rk;
        self.ckr = Some(ckr);
        self.take_half(h);
        self.dhs = XKeyPair::generate();
        let ss = self.sending_secret();
        let (rk, cks) = kdf_rk(&self.rk, &self.dhs.dh(&h.dh)?, ss);
        self.rk = rk;
        self.cks = Some(cks);
        Ok(())
    }

    /// The ML-KEM secret that the other side mixed in its new chain, of this
    /// `epoch`.
    fn receiving_secret(&mut self, epoch: u32) -> Result<Option<Shared>> {
        if epoch == self.epoch {
            return Ok(None);
        }
        match &self.exchange {
            Exchange::Answered { ss, .. } if Some(epoch) == self.epoch.checked_add(1) => {
                let ss = ss.clone();
                self.epoch = epoch;
                self.exchange = Exchange::Rest(0);
                Ok(Some(ss))
            }
            _ => Err(CryptoError::Decrypt),
        }
    }

    /// The one that our new chain takes, if there is one. Otherwise, one more
    /// turn has passed.
    fn sending_secret(&mut self) -> Option<Shared> {
        let (next, ss) = match &self.exchange {
            Exchange::Ready(ss) => {
                // no number for one more: the root key takes no other
                self.epoch = self.epoch.checked_add(1)?;
                (Exchange::Rest(KEM_TURNS), Some(ss.clone()))
            }
            Exchange::Rest(turns) if self.initiator => match turns.saturating_sub(1) {
                0 => (Exchange::Asked(KemSecret::generate()), None),
                left => (Exchange::Rest(left), None),
            },
            _ => return None,
        };
        self.exchange = next;
        ss
    }
}

/// [`Ratchet::skip`]. Proved in Lean, from this code: see
/// `formal/README.md`.
fn skip(r: &mut Ratchet, until: u32) -> Result<()> {
    let Some(mut ck) = r.ckr else {
        return Ok(());
    };
    if until <= r.nr {
        return Ok(());
    }
    if until - r.nr > MAX_SKIP {
        return Err(CryptoError::TooManySkipped);
    }
    let dhr = r.dhr.ok_or(CryptoError::Internal)?;
    for n in r.nr..until {
        let (next, mk) = kdf_ck(&ck);
        ck = next;
        r.skipped.push_back((dhr, n, mk));
        if r.skipped.len() > MAX_SKIPPED_STORED {
            r.skipped.pop_front();
        }
    }
    r.nr = until;
    r.ckr = Some(ck);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The numbers of messages and of ML-KEM secrets end: nothing is counted
    /// past the last one, and nothing changes when there is none left.
    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn counters_stop_at_their_last_number() {
        let (mut a, mut b) = pair();
        let first = a.encrypt(b"first").unwrap();
        b.decrypt(&first).unwrap();
        // the last message that a chain holds, and the one after
        a.ns = u32::MAX - 1;
        b.nr = u32::MAX - 1;
        let last = a.encrypt(b"last").unwrap();
        assert_eq!((last.header.n, a.ns), (u32::MAX - 1, u32::MAX));
        assert!(!a.can_send());
        let cks = a.cks;
        assert_eq!(a.encrypt(b"none").err(), Some(CryptoError::NoSession));
        assert_eq!((a.cks, a.ns), (cks, u32::MAX), "nothing changed");
        assert_eq!(b.decrypt(&last).unwrap(), b"last");
        assert_eq!(b.nr, u32::MAX);
        // a message that claims the number that no message has
        let mut beyond = last.clone();
        beyond.header.n = u32::MAX;
        let before = (b.nr, b.ckr);
        assert_eq!(b.decrypt(&beyond), Err(CryptoError::Malformed));
        assert_eq!((b.nr, b.ckr), before);
        // b answers: a has a chain to write in again
        let answer = b.encrypt(b"answer").unwrap();
        a.decrypt(&answer).unwrap();
        assert!(a.can_send() && a.ns == 0);
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn the_last_ml_kem_secret_is_the_last() {
        let (mut a, mut b) = pair();
        talk(&mut a, &mut b, 1);
        assert!(matches!(a.exchange, Exchange::Asked(_)));
        (a.epoch, b.epoch) = (u32::MAX, u32::MAX);
        // b answers, and a keeps the secret: there is no number for it
        assert_eq!(talk(&mut a, &mut b, 3), (1, 3));
        assert!(matches!(a.exchange, Exchange::Ready(_)), "kept, not mixed");
        assert_eq!((a.epoch, b.epoch), (u32::MAX, u32::MAX));
        // a header that claims one more is not read
        let mut m = a.encrypt(b"x").unwrap();
        m.header.epoch = 0;
        assert_eq!(b.decrypt(&m), Err(CryptoError::Decrypt));

        // and one that was to start at once starts
        let (mut a, mut b) = pair();
        a.exchange = Exchange::Rest(0);
        talk(&mut a, &mut b, 1);
        assert!(matches!(
            a.exchange,
            Exchange::Asked(_) | Exchange::Ready(_)
        ));
    }

    fn pair() -> (Ratchet, Ratchet) {
        let sk = crate::prims::random::<32>();
        let bob_spk = XKeyPair::generate();
        let a = Ratchet::init_initiator(sk, bob_spk.public, b"ad".to_vec()).unwrap();
        let b = Ratchet::init_responder(sk, bob_spk, b"ad".to_vec());
        (a, b)
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn ping_pong() {
        let (mut a, mut b) = pair();
        for i in 0..20u32 {
            let m = a.encrypt(&i.to_be_bytes()).unwrap();
            assert_eq!(b.decrypt(&m).unwrap(), i.to_be_bytes());
            let m = b.encrypt(b"pong").unwrap();
            assert_eq!(a.decrypt(&m).unwrap(), b"pong");
        }
    }

    #[test]
    fn out_of_order_and_replay() {
        let (mut a, mut b) = pair();
        let msgs: Vec<_> = (0..10u8).map(|i| a.encrypt(&[i]).unwrap()).collect();
        for i in (0..10).rev() {
            assert_eq!(b.decrypt(&msgs[i]).unwrap(), vec![i as u8]);
        }
        assert!(b.decrypt(&msgs[3]).is_err(), "replay must fail");
        // after a reply, old chain messages delivered late still decrypt
        let late = a.encrypt(b"late").unwrap();
        let r = b.encrypt(b"r").unwrap();
        a.decrypt(&r).unwrap();
        let fresh = a.encrypt(b"fresh").unwrap();
        assert_eq!(b.decrypt(&fresh).unwrap(), b"fresh");
        assert_eq!(b.decrypt(&late).unwrap(), b"late");
    }

    #[test]
    fn forged_message_does_not_corrupt_state() {
        let (mut a, mut b) = pair();
        let mut m = a.encrypt(b"x").unwrap();
        m.ciphertext[0] ^= 0xff;
        assert!(b.decrypt(&m).is_err());
        let mut forged = a.encrypt(b"y").unwrap();
        forged.header.dh = XKeyPair::generate().public;
        assert!(b.decrypt(&forged).is_err());
        let ok = a.encrypt(b"z").unwrap();
        assert_eq!(b.decrypt(&ok).unwrap(), b"z");
    }

    #[test]
    fn skip_limit() {
        let (mut a, mut b) = pair();
        let mut m = a.encrypt(b"x").unwrap();
        m.header.n = MAX_SKIP + 10;
        assert_eq!(b.decrypt(&m), Err(CryptoError::TooManySkipped));
    }

    #[test]
    fn responder_sends_only_after_the_first_message() {
        let (mut a, mut b) = pair();
        assert!(a.can_send());
        assert!(!b.can_send());
        assert_eq!(b.encrypt(b"x"), Err(CryptoError::NoSession));
        b.decrypt(&a.encrypt(b"hi").unwrap()).unwrap();
        assert!(b.can_send());
    }

    #[test]
    fn header_is_authenticated() {
        let (mut a, mut b) = pair();
        b.decrypt(&a.encrypt(b"0").unwrap()).unwrap();
        // pn is not used to pick the key on this chain: only the AAD catches it
        let mut m = a.encrypt(b"1").unwrap();
        m.header.pn ^= 1;
        assert_eq!(b.decrypt(&m), Err(CryptoError::Decrypt));
        m.header.pn ^= 1;
        assert_eq!(b.decrypt(&m).unwrap(), b"1");
        assert_eq!(b.decrypt(&m), Err(CryptoError::Duplicate));
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn skip_limit_is_inclusive_and_counts_from_the_last_message() {
        for (gap, ok) in [(MAX_SKIP, true), (MAX_SKIP + 1, false)] {
            let (mut a, mut b) = pair();
            let msgs: Vec<_> = (0..MAX_SKIP + 3)
                .map(|_| a.encrypt(b"m").unwrap())
                .collect();
            b.decrypt(&msgs[0]).unwrap();
            // nr is 1: message 1 + gap skips exactly `gap` keys
            let r = b.decrypt(&msgs[1 + gap as usize]);
            assert_eq!(r.is_ok(), ok, "gap {gap}");
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn stored_skipped_keys_are_capped() {
        let (mut a, mut b) = pair();
        let msgs: Vec<_> = (0..2 * MAX_SKIP + 2)
            .map(|_| a.encrypt(b"m").unwrap())
            .collect();
        let n = MAX_SKIP as usize;
        b.decrypt(&msgs[n]).unwrap(); // keys 0..n stored
        b.decrypt(&msgs[2 * n + 1]).unwrap(); // keys n+1..=2n stored: 2000 in all
        assert_eq!(b.skipped.len(), MAX_SKIPPED_STORED);
        assert_eq!(b.decrypt(&msgs[0]).unwrap(), b"m", "the oldest is kept");
    }

    /// `turns` turns, each of one message both ways. How often each side
    /// sent a half of an exchange.
    fn talk(a: &mut Ratchet, b: &mut Ratchet, turns: u32) -> (u32, u32) {
        let mut halves = (0, 0);
        for _ in 0..turns {
            let m = a.encrypt(b"ping").unwrap();
            halves.0 += u32::from(matches!(m.header.kem.as_deref(), Some(KemHalf::Key(_))));
            assert_eq!(b.decrypt(&m).unwrap(), b"ping");
            let m = b.encrypt(b"pong").unwrap();
            let half = m.header.kem.as_deref();
            halves.1 += u32::from(matches!(half, Some(KemHalf::Ciphertext(_))));
            assert_eq!(a.decrypt(&m).unwrap(), b"pong");
        }
        halves
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn an_ml_kem_secret_comes_in_every_few_turns() {
        let (mut a, mut b) = pair();
        assert_eq!(talk(&mut a, &mut b, 1), (0, 0));
        assert_eq!(talk(&mut a, &mut b, 1), (1, 1), "once they answered");
        assert_eq!((a.epoch, b.epoch), (1, 0), "a's next chain has it");
        assert_eq!(talk(&mut a, &mut b, KEM_TURNS), (0, 0));
        assert_eq!((a.epoch, b.epoch), (1, 1));
        assert_eq!(talk(&mut a, &mut b, 1), (1, 1));
        assert_eq!((a.epoch, b.epoch), (2, 1));
        assert_eq!(talk(&mut a, &mut b, 3 * (KEM_TURNS + 1)), (3, 3));
        assert_eq!((a.epoch, b.epoch), (5, 4));
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn a_lost_half_only_delays_the_exchange() {
        let (mut a, mut b) = pair();
        talk(&mut a, &mut b, 1);
        // the first message of a chain has the half: lose it
        let key = a.encrypt(b"lost").unwrap();
        assert!(key.header.kem.is_some());
        let next = a.encrypt(b"next").unwrap();
        assert_eq!(next.header.kem, None, "the key goes once in a chain");
        b.decrypt(&next).unwrap();
        a.decrypt(&b.encrypt(b"no answer to give").unwrap())
            .unwrap();
        // again at the next turn; then the ciphertext is lost
        b.decrypt(&a.encrypt(b"again").unwrap()).unwrap();
        let ct = b.encrypt(b"lost too").unwrap();
        assert!(ct.header.kem.is_some());
        a.decrypt(&b.encrypt(b"next").unwrap()).unwrap();
        assert_eq!((a.epoch, b.epoch), (0, 0));
        assert_eq!(talk(&mut a, &mut b, 1), (1, 1));
        assert_eq!(a.epoch, 1);
        talk(&mut a, &mut b, 1);
        assert_eq!(b.epoch, 1);
        // they were late, not lost: read, and too old to count
        assert_eq!(b.decrypt(&key).unwrap(), b"lost");
        assert_eq!(a.decrypt(&ct).unwrap(), b"lost too");
        assert_eq!(talk(&mut a, &mut b, 1), (0, 0));
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn a_half_that_comes_late_still_serves() {
        let (mut a, mut b) = pair();
        talk(&mut a, &mut b, 1);
        let key = a.encrypt(b"late").unwrap();
        b.decrypt(&a.encrypt(b"next").unwrap()).unwrap();
        b.decrypt(&key).unwrap();
        let ct = b.encrypt(b"late").unwrap();
        a.decrypt(&b.encrypt(b"next").unwrap()).unwrap();
        // same chain, first message after the second
        a.decrypt(&ct).unwrap();
        assert_eq!(a.epoch, 0, "from its next chain on");
        assert_eq!(talk(&mut a, &mut b, 1), (0, 1), "b does not know yet");
        assert_eq!((a.epoch, b.epoch), (1, 0));
        talk(&mut a, &mut b, 1);
        assert_eq!(b.epoch, 1);
    }

    /// Whoever has the state of both sides and breaks X25519 reads on, until
    /// an ML-KEM secret made since comes in.
    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn the_root_key_depends_on_the_ml_kem_secret() {
        let (rk, dh) = (crate::prims::random(), [2; 32]);
        let (key, ct) = ([5; KEM_PUBLIC], [6; KEM_CIPHERTEXT]);
        let step = |ss: Option<[u8; 32]>| kdf_rk(&rk, &dh, ss.map(|s| Shared::new(s, &key, &ct)));
        let all = [step(None), step(Some([3; 32])), step(Some([4; 32]))];
        assert!(all[0] != all[1] && all[1] != all[2] && all[0] != all[2]);
        // and on the key and the ciphertext that made it
        let (mut other_key, mut other_ct) = (key, ct);
        (other_key[KEM_PUBLIC - 1], other_ct[0]) = (0, 0);
        for (key, ct) in [(other_key, ct), (key, other_ct)] {
            let other = kdf_rk(&rk, &dh, Some(Shared::new([3; 32], &key, &ct)));
            assert!(other != all[1] && other != all[0]);
        }

        let (mut a, mut b) = pair();
        talk(&mut a, &mut b, 2);
        let before = b.clone();
        let m = a.encrypt(b"with the secret").unwrap();
        assert_eq!((m.header.epoch, before.epoch), (1, 0));
        // the same state, but for the secret
        let mut without = before.clone();
        without.exchange = Exchange::Answered {
            ct: Box::new(KemHalf::Ciphertext([0; KEM_CIPHERTEXT])),
            ss: Shared::new([9; 32], &[0; KEM_PUBLIC], &[0; KEM_CIPHERTEXT]),
        };
        assert_eq!(without.decrypt(&m), Err(CryptoError::Decrypt));
        without.exchange = Exchange::Rest(0);
        assert_eq!(without.decrypt(&m), Err(CryptoError::Decrypt));
        assert_eq!(b.decrypt(&m).unwrap(), b"with the secret");

        // a secret is of the next epoch alone
        let mut b = before;
        for epoch in [2, 3, u32::MAX] {
            let refused = b.receiving_secret(epoch).map(|_| ());
            assert_eq!(refused, Err(CryptoError::Decrypt), "{epoch}");
        }
        assert!(b.receiving_secret(0).unwrap().is_none());
        assert!(b.receiving_secret(1).unwrap().is_some());
        assert_eq!(b.epoch, 1);
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn the_whole_header_is_authenticated() {
        let (mut a, mut b) = pair();
        talk(&mut a, &mut b, 1);
        let m = a.encrypt(b"with a key").unwrap();
        let bad = |change: fn(&mut Header)| {
            let mut m = m.clone();
            change(&mut m.header);
            b.clone().decrypt(&m).is_err()
        };
        assert!(bad(|h| h.kem = None));
        assert!(bad(|h| h.epoch += 1));
        assert!(bad(|h| {
            let other = KemSecret::generate().public();
            h.kem = Some(Box::new(KemHalf::Key(other)));
        }));
        // a key that ML-KEM refuses harms nobody but who signed for it
        let mut broken = m.clone();
        broken.header.kem = Some(Box::new(KemHalf::Key([0xff; KEM_PUBLIC])));
        assert!(b.clone().decrypt(&broken).is_err());
        b.take_half(&broken.header);
        assert_eq!(b.kem_half(), None);
        assert_eq!(b.decrypt(&m).unwrap(), b"with a key");
        assert!(b.kem_half().is_some());
        // and only one side asks
        a.take_half(&m.header);
        assert!(matches!(a.exchange, Exchange::Asked(_)));
        let (mut c, _) = pair();
        c.take_half(&broken.header);
        c.take_half(&Header {
            epoch: 0,
            ..m.header.clone()
        });
        assert_eq!(c.kem_half(), None);
    }
}
