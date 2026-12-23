//! Double Ratchet (Signal specification), with AES-256-GCM message encryption.
//!
//! Decryption is transactional: the state is only updated if the message
//! authenticates, so forged or corrupted messages can never desynchronise a session.

use crate::prims::{XKeyPair, hkdf, hmac256, open_with_message_key, seal_with_message_key};
use crate::{CryptoError, Result};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use zeroize::Zeroize;

/// Max message keys skipped within one receiving chain.
pub const MAX_SKIP: u32 = 1000;
/// Max stored skipped message keys overall (oldest evicted first).
pub const MAX_SKIPPED_STORED: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Header {
    pub dh: [u8; 32],
    pub pn: u32,
    pub n: u32,
}

impl Header {
    fn bytes(&self) -> [u8; 40] {
        let mut b = [0u8; 40];
        b[..32].copy_from_slice(&self.dh);
        b[32..36].copy_from_slice(&self.pn.to_be_bytes());
        b[36..].copy_from_slice(&self.n.to_be_bytes());
        b
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RatchetMessage {
    pub header: Header,
    #[serde(with = "serde_bytes")]
    pub ciphertext: Vec<u8>,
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
        for (_, _, mk) in self.skipped.iter_mut() {
            mk.zeroize();
        }
    }
}

fn kdf_rk(rk: &[u8; 32], dh_out: &[u8; 32]) -> ([u8; 32], [u8; 32]) {
    let mut okm = [0u8; 64];
    hkdf(rk, dh_out, b"hearth-ratchet-root", &mut okm);
    let r = (okm[..32].try_into().unwrap(), okm[32..].try_into().unwrap());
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
        let (rk, cks) = kdf_rk(&sk, &dhs.dh(&remote_ratchet)?);
        Ok(Self {
            dhs,
            dhr: Some(remote_ratchet),
            rk,
            cks: Some(cks),
            ckr: None,
            ns: 0,
            nr: 0,
            pn: 0,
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

    pub fn can_send(&self) -> bool {
        self.cks.is_some()
    }

    pub fn encrypt(&mut self, plaintext: &[u8]) -> Result<RatchetMessage> {
        let cks = self.cks.as_ref().ok_or(CryptoError::NoSession)?;
        let (next, mut mk) = kdf_ck(cks);
        self.cks = Some(next);
        let header = Header {
            dh: self.dhs.public,
            pn: self.pn,
            n: self.ns,
        };
        self.ns = self.ns.checked_add(1).ok_or(CryptoError::Internal)?;
        let aad = [self.ad.as_slice(), &header.bytes()].concat();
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
        let aad = [self.ad.as_slice(), &h.bytes()].concat();
        if let Some(pos) = self
            .skipped
            .iter()
            .position(|(dh, n, _)| dh == &h.dh && *n == h.n)
        {
            let (_, _, mut mk) = self.skipped.remove(pos).unwrap();
            let r = open_with_message_key(&mk, &aad, &msg.ciphertext);
            mk.zeroize();
            return r;
        }
        if self.dhr != Some(h.dh) {
            self.skip(h.pn)?;
            self.dh_ratchet(h)?;
        }
        self.skip(h.n)?;
        let ckr = self.ckr.as_ref().ok_or(CryptoError::Decrypt)?;
        if h.n < self.nr {
            return Err(CryptoError::Duplicate);
        }
        let (next, mut mk) = kdf_ck(ckr);
        self.ckr = Some(next);
        self.nr += 1;
        let r = open_with_message_key(&mk, &aad, &msg.ciphertext);
        mk.zeroize();
        r
    }

    fn skip(&mut self, until: u32) -> Result<()> {
        let Some(mut ck) = self.ckr else {
            return Ok(());
        };
        if until <= self.nr {
            return Ok(());
        }
        if until - self.nr > MAX_SKIP {
            return Err(CryptoError::TooManySkipped);
        }
        let dhr = self.dhr.ok_or(CryptoError::Internal)?;
        for n in self.nr..until {
            let (next, mk) = kdf_ck(&ck);
            ck = next;
            self.skipped.push_back((dhr, n, mk));
            if self.skipped.len() > MAX_SKIPPED_STORED {
                self.skipped.pop_front();
            }
        }
        self.nr = until;
        self.ckr = Some(ck);
        Ok(())
    }

    fn dh_ratchet(&mut self, h: &Header) -> Result<()> {
        self.pn = self.ns;
        self.ns = 0;
        self.nr = 0;
        self.dhr = Some(h.dh);
        let (rk, ckr) = kdf_rk(&self.rk, &self.dhs.dh(&h.dh)?);
        self.rk = rk;
        self.ckr = Some(ckr);
        self.dhs = XKeyPair::generate();
        let (rk, cks) = kdf_rk(&self.rk, &self.dhs.dh(&h.dh)?);
        self.rk = rk;
        self.cks = Some(cks);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
