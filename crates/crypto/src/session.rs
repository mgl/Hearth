//! Pairwise sessions: X3DH bootstrap + Double Ratchet, multiple sessions per
//! peer (handles simultaneous initiation), length padding.

use crate::identity::{Identity, IdentityKey};
use crate::prims::{pad, unpad};
use crate::ratchet::{Ratchet, RatchetMessage};
use crate::x3dh::{self, PrekeyHeader, PrekeyStore};
use crate::{CryptoError, Result};
use hearth_proto::PrekeyBundle;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

const MAX_SESSIONS_PER_PEER: usize = 3;
const PAD_BLOCK: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectMessage {
    pub prekey: Option<PrekeyHeader>,
    pub msg: RatchetMessage,
}

#[derive(Clone, Serialize, Deserialize)]
struct Session {
    ratchet: Ratchet,
    /// Sent until the peer answers (initiator side only).
    pending_prekey: Option<PrekeyHeader>,
    /// Ephemeral key of the X3DH that created this session (responder side), to
    /// detect replays of the initial message.
    origin: Option<[u8; 32]>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct SessionStore {
    peers: HashMap<IdentityKey, Vec<Session>>,
    /// X25519 identity key of each peer, signed by its identity, which
    /// envelopes to that peer are sealed to ([`crate::seal`]).
    peer_x: HashMap<IdentityKey, [u8; 32]>,
}

impl SessionStore {
    pub fn has_session(&self, peer: &IdentityKey) -> bool {
        self.peers
            .get(peer)
            .is_some_and(|v| v.iter().any(|s| s.ratchet.can_send()))
    }

    /// Whether the session we write in with `peer` is one they have not
    /// answered: they may not have it yet.
    pub fn unanswered(&self, peer: &IdentityKey) -> bool {
        let mut writes = self.peers.get(peer).into_iter().flatten();
        writes
            .find(|s| s.ratchet.can_send())
            .is_some_and(|s| s.pending_prekey.is_some())
    }

    /// The X25519 identity key of `peer`, known once a session exists.
    pub fn peer_x(&self, peer: &IdentityKey) -> Option<[u8; 32]> {
        self.peer_x.get(peer).copied()
    }

    /// Start a new session from a verified prekey bundle (becomes the active one).
    pub fn start(&mut self, me: &Identity, bundle: &PrekeyBundle) -> Result<()> {
        let r = x3dh::initiate(me, bundle)?;
        let ratchet = Ratchet::init_initiator(r.sk, r.remote_spk, r.ad)?;
        self.peer_x.insert(bundle.identity, bundle.identity_x);
        self.insert(
            bundle.identity,
            Session {
                ratchet,
                pending_prekey: Some(r.header),
                origin: None,
            },
        );
        Ok(())
    }

    fn insert(&mut self, peer: IdentityKey, s: Session) {
        let v = self.peers.entry(peer).or_default();
        v.insert(0, s);
        v.truncate(MAX_SESSIONS_PER_PEER);
    }

    pub fn encrypt(&mut self, peer: &IdentityKey, plaintext: &[u8]) -> Result<DirectMessage> {
        let sessions = self.peers.get_mut(peer).ok_or(CryptoError::NoSession)?;
        let s = sessions
            .iter_mut()
            .find(|s| s.ratchet.can_send())
            .ok_or(CryptoError::NoSession)?;
        let msg = s.ratchet.encrypt(&pad(plaintext, PAD_BLOCK))?;
        Ok(DirectMessage {
            prekey: s.pending_prekey.clone(),
            msg,
        })
    }

    /// Decrypt a message from `from` (the sender named by the sealed envelope,
    /// which must match the identity in any prekey header).
    pub fn decrypt(
        &mut self,
        me: &Identity,
        prekeys: &mut PrekeyStore,
        from: &IdentityKey,
        m: &DirectMessage,
    ) -> Result<Vec<u8>> {
        if let Some(sessions) = self.peers.get_mut(from) {
            for i in 0..sessions.len() {
                if let Ok(pt) = sessions[i].ratchet.decrypt(&m.msg) {
                    let mut s = sessions.remove(i);
                    s.pending_prekey = None;
                    sessions.insert(0, s);
                    return unpad(pt);
                }
            }
        }
        let Some(h) = &m.prekey else {
            return Err(CryptoError::NoSession);
        };
        if &h.identity != from {
            return Err(CryptoError::BadSignature);
        }
        if self
            .peers
            .get(from)
            .is_some_and(|v| v.iter().any(|s| s.origin == Some(h.ephemeral)))
        {
            // Session from this X3DH already exists and could not decrypt: replay.
            return Err(CryptoError::Duplicate);
        }
        let r = x3dh::respond(me, prekeys, h)?;
        let mut ratchet = Ratchet::init_responder(r.sk, r.spk, r.ad);
        let pt = ratchet.decrypt(&m.msg)?;
        prekeys.consume(h);
        self.peer_x.insert(*from, h.identity_x);
        self.insert(
            *from,
            Session {
                ratchet,
                pending_prekey: None,
                origin: Some(h.ephemeral),
            },
        );
        unpad(pt)
    }

    /// What a copy of these sessions may do: read what comes, while only the
    /// original writes on. A new session is needed to send, or a message
    /// from the peer.
    pub fn stop_sending(&mut self) {
        for s in self.peers.values_mut().flatten() {
            s.ratchet.stop_sending();
            s.pending_prekey = None;
        }
    }

    pub fn forget(&mut self, peer: &IdentityKey) {
        self.peers.remove(peer);
        self.peer_x.remove(peer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Party {
        id: Identity,
        pre: PrekeyStore,
        sess: SessionStore,
    }

    impl Party {
        fn new() -> Self {
            Self {
                id: Identity::generate(),
                pre: PrekeyStore::new(0),
                sess: SessionStore::default(),
            }
        }
        fn bundle(&mut self, with_otk: bool) -> PrekeyBundle {
            PrekeyBundle {
                identity: self.id.public,
                identity_x: self.id.x.public,
                identity_x_sig: self.id.x_sig,
                signed_prekey: self.pre.signed_prekey(&self.id),
                one_time: with_otk.then(|| self.pre.generate_one_time(1).remove(0)),
            }
        }
        fn recv(&mut self, from: &IdentityKey, m: &DirectMessage) -> Result<Vec<u8>> {
            self.sess.decrypt(&self.id, &mut self.pre, from, m)
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn a_copy_reads_but_writes_only_with_keys_of_its_own() {
        let (mut a, mut b) = (Party::new(), Party::new());
        let (a_id, b_id) = (a.id.public, b.id.public);
        a.sess.start(&a.id, &b.bundle(true)).unwrap();
        let m = a.sess.encrypt(&b_id, b"one").unwrap();
        b.recv(&a_id, &m).unwrap();
        let mut copy = Party {
            id: Identity::from_secret(&a.id.to_secret()).unwrap(),
            pre: a.pre.clone(),
            sess: a.sess.clone(),
        };
        copy.sess.stop_sending();
        assert!(a.sess.has_session(&b_id) && !copy.sess.has_session(&b_id));
        assert!(copy.sess.encrypt(&b_id, b"two").is_err());
        assert_eq!(copy.sess.peer_x(&b_id), Some(b.id.x.public));

        let m = b.sess.encrypt(&a_id, b"back").unwrap();
        assert_eq!(copy.recv(&b_id, &m).unwrap(), b"back");
        assert_eq!(a.recv(&b_id, &m).unwrap(), b"back");
        let ours = copy.sess.encrypt(&b_id, b"two").unwrap();
        let theirs = a.sess.encrypt(&b_id, b"two").unwrap();
        assert_ne!(ours, theirs, "keys of their own");
        assert_eq!(b.recv(&a_id, &ours).unwrap(), b"two");
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn full_handshake_and_conversation() {
        for otk in [true, false] {
            let mut a = Party::new();
            let mut b = Party::new();
            let bundle = b.bundle(otk);
            a.sess.start(&a.id, &bundle).unwrap();
            let m1 = a.sess.encrypt(&b.id.public, b"hello").unwrap();
            let m2 = a.sess.encrypt(&b.id.public, b"again").unwrap();
            assert!(m1.prekey.is_some());
            // second message arrives first: still establishes the session
            assert_eq!(b.recv(&a.id.public, &m2).unwrap(), b"again");
            assert_eq!(b.recv(&a.id.public, &m1).unwrap(), b"hello");
            assert_eq!(b.pre.one_time_count(), 0);
            let r = b.sess.encrypt(&a.id.public, b"hi").unwrap();
            assert!(r.prekey.is_none());
            assert_eq!(a.recv(&b.id.public, &r).unwrap(), b"hi");
            let m3 = a.sess.encrypt(&b.id.public, b"x").unwrap();
            assert!(m3.prekey.is_none(), "prekey header dropped after reply");
            assert_eq!(b.recv(&a.id.public, &m3).unwrap(), b"x");
            // replay of the first message is rejected
            assert!(b.recv(&a.id.public, &m1).is_err());
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn simultaneous_initiation_converges() {
        let mut a = Party::new();
        let mut b = Party::new();
        let ba = b.bundle(true);
        let ab = a.bundle(true);
        a.sess.start(&a.id, &ba).unwrap();
        b.sess.start(&b.id, &ab).unwrap();
        let ma = a.sess.encrypt(&b.id.public, b"from a").unwrap();
        let mb = b.sess.encrypt(&a.id.public, b"from b").unwrap();
        assert_eq!(b.recv(&a.id.public, &ma).unwrap(), b"from a");
        assert_eq!(a.recv(&b.id.public, &mb).unwrap(), b"from b");
        for i in 0..5u8 {
            let m = a.sess.encrypt(&b.id.public, &[i]).unwrap();
            assert_eq!(b.recv(&a.id.public, &m).unwrap(), vec![i]);
            let m = b.sess.encrypt(&a.id.public, &[i]).unwrap();
            assert_eq!(a.recv(&b.id.public, &m).unwrap(), vec![i]);
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn impersonation_rejected() {
        let mut a = Party::new();
        let mut b = Party::new();
        let mallory = Identity::generate();
        let bundle = b.bundle(true);
        a.sess.start(&a.id, &bundle).unwrap();
        let m = a.sess.encrypt(&b.id.public, b"hello").unwrap();
        // server claims the message came from mallory
        assert!(b.recv(&mallory.public, &m).is_err());
        // tampered bundle signature
        let mut bad = b.bundle(false);
        bad.signed_prekey.key[0] ^= 1;
        assert!(a.sess.start(&a.id, &bad).is_err());
    }

    /// The ML-KEM half of the key agreement is signed and counts: neither the
    /// key in the bundle nor the ciphertext in the header can be swapped.
    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn kem_is_bound_to_the_session() {
        let mut a = Party::new();
        let mut b = Party::new();
        let mut bad = b.bundle(false);
        bad.signed_prekey.kem = crate::prims::KemSecret::generate().public();
        assert_eq!(
            a.sess.start(&a.id, &bad).err(),
            Some(CryptoError::BadSignature)
        );
        let bundle = b.bundle(false);
        a.sess.start(&a.id, &bundle).unwrap();
        let m = a.sess.encrypt(&b.id.public, b"hello").unwrap();
        let mut forged = m.clone();
        let header = forged.prekey.as_mut().unwrap();
        header.kem_ct = crate::prims::encapsulate(&bundle.signed_prekey.kem)
            .unwrap()
            .0;
        assert!(b.recv(&a.id.public, &forged).is_err());
        assert_eq!(b.recv(&a.id.public, &m).unwrap(), b"hello");
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn a_session_is_unanswered_until_they_write_in_it() {
        let (mut a, mut b) = (Party::new(), Party::new());
        let (a_id, b_id) = (a.id.public, b.id.public);
        assert!(!a.sess.unanswered(&b_id), "there is none");
        a.sess.start(&a.id, &b.bundle(true)).unwrap();
        assert!(a.sess.unanswered(&b_id));
        let m = a.sess.encrypt(&b_id, b"one").unwrap();
        b.recv(&a_id, &m).unwrap();
        assert!(a.sess.unanswered(&b_id) && !b.sess.unanswered(&a_id));
        let m = b.sess.encrypt(&a_id, b"back").unwrap();
        a.recv(&b_id, &m).unwrap();
        assert!(!a.sess.unanswered(&b_id));
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn sessions_exist_until_forgotten() {
        let mut a = Party::new();
        let mut b = Party::new();
        assert!(!a.sess.has_session(&b.id.public));
        assert_eq!(a.sess.peer_x(&b.id.public), None);
        let bundle = b.bundle(true);
        a.sess.start(&a.id, &bundle).unwrap();
        assert!(a.sess.has_session(&b.id.public));
        assert_eq!(a.sess.peer_x(&b.id.public), Some(b.id.x.public));
        // the responder learns it from the first message
        let m = a.sess.encrypt(&b.id.public, b"x").unwrap();
        assert_eq!(b.sess.peer_x(&a.id.public), None);
        b.recv(&a.id.public, &m).unwrap();
        assert_eq!(b.sess.peer_x(&a.id.public), Some(a.id.x.public));
        a.sess.forget(&b.id.public);
        assert!(!a.sess.has_session(&b.id.public));
        assert_eq!(a.sess.peer_x(&b.id.public), None);
        assert!(a.sess.encrypt(&b.id.public, b"x").is_err());
    }

    /// A first message is taken once, even after its session has made
    /// way for newer ones: without a one-time prekey, nothing else in it
    /// is used up (formal/proverif/pqxdh.pv, formal/README.md).
    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn a_first_message_is_never_taken_twice() {
        let mut a = Party::new();
        let mut b = Party::new();
        let bundle = b.bundle(false);
        a.sess.start(&a.id, &bundle).unwrap();
        let first = a.sess.encrypt(&b.id.public, b"hello").unwrap();
        assert_eq!(b.recv(&a.id.public, &first).unwrap(), b"hello");
        // newer sessions push the first one out of Bob's store
        for _ in 0..MAX_SESSIONS_PER_PEER {
            a.sess.start(&a.id, &b.bundle(false)).unwrap();
            let m = a.sess.encrypt(&b.id.public, b"again").unwrap();
            assert_eq!(b.recv(&a.id.public, &m).unwrap(), b"again");
        }
        assert_eq!(b.recv(&a.id.public, &first), Err(CryptoError::Duplicate));
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn identity_x_must_be_certified() {
        let mut a = Party::new();
        let mut b = Party::new();
        // a bundle whose X25519 identity key the identity did not sign
        let mut bad = b.bundle(true);
        bad.identity_x = Identity::generate().x.public;
        assert!(a.sess.start(&a.id, &bad).is_err());
        // the same in the prekey header of a first message
        let bundle = b.bundle(true);
        a.sess.start(&a.id, &bundle).unwrap();
        let mut m = a.sess.encrypt(&b.id.public, b"hello").unwrap();
        m.prekey.as_mut().unwrap().identity_x = Identity::generate().x.public;
        assert!(b.recv(&a.id.public, &m).is_err());
    }
}
