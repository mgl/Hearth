//! Pairwise sessions: the handshake, then the Double Ratchet, and the sealed
//! envelopes that carry both. Several sessions per peer (handles simultaneous
//! initiation), length padding.

use crate::identity::{Identity, IdentityKey, id_of};
use crate::prims::{hmac256, pad, unpad};
use crate::ratchet::{Ratchet, RatchetMessage};
use crate::seal::{SharedSeal, seal_first};
use crate::x3dh::{self, PrekeyHeader, PrekeyStore};
use crate::{CryptoError, Result};
use hearth_proto::{KEM_PUBLIC, PrekeyBundle};
use serde::{Deserialize, Serialize};
use serde_big_array::BigArray;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

const MAX_SESSIONS_PER_PEER: usize = 3;
const PAD_BLOCK: usize = 64;
/// Parts in which sessions are saved ([`SessionStore::shelf`]).
pub const SHELVES: usize = 64;

/// What the first envelopes of a session hold: the handshake goes with each
/// message until the peer answers, or the relay keeps one for it.
#[derive(Serialize, Deserialize)]
struct First {
    prekey: PrekeyHeader,
    msg: RatchetMessage,
}

/// The handshake, and the prekey that its envelopes are sealed to.
#[derive(Clone, Serialize, Deserialize)]
struct Pending {
    header: PrekeyHeader,
    key: [u8; 32],
    #[serde(with = "BigArray")]
    kem: [u8; KEM_PUBLIC],
    /// Since when the relay keeps a message with the handshake: the peer gets
    /// it before the next ones, which do without.
    kept: Option<u64>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Session {
    ratchet: Ratchet,
    /// Sent until the peer answers (initiator side only).
    pending: Option<Box<Pending>>,
    /// Ephemeral key of the handshake that created this session (responder
    /// side), to detect replays of the initial message.
    origin: Option<[u8; 32]>,
    /// Seals what follows the first messages.
    seal: SharedSeal,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct SessionStore {
    peers: HashMap<IdentityKey, Vec<Session>>,
    #[serde(skip)]
    versions: Versions,
}

/// Those of each shelf: another one after each change, never used twice in
/// this process.
#[derive(Clone)]
struct Versions([u64; SHELVES]);

impl Default for Versions {
    fn default() -> Self {
        Self(std::array::from_fn(|_| new_version()))
    }
}

impl Versions {
    /// The sessions with `peer` change.
    fn touch(&mut self, peer: &IdentityKey) {
        self.0[shelf_of(peer)] = new_version();
    }
}

fn new_version() -> u64 {
    // 0 is that of a shelf not read
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Where the sessions with `peer` are. IDs are keys: spread evenly.
fn shelf_of(peer: &IdentityKey) -> usize {
    usize::from(peer[0]) % SHELVES
}

/// The sessions with some peers, to save apart.
#[derive(Clone, Serialize, Deserialize)]
pub struct Shelf(Vec<(IdentityKey, Vec<Session>)>);

/// The key of a session's envelopes, which a leak of its later states does
/// not turn into one of its messages.
fn session_seal(sk: &[u8; 32]) -> SharedSeal {
    SharedSeal::session(&hmac256(sk, b"hearth-session-seal-v1"))
}

fn encode<T: Serialize>(v: &T) -> Result<Vec<u8>> {
    postcard::to_allocvec(v).map_err(|_| CryptoError::Internal)
}

fn decode<'a, T: Deserialize<'a>>(b: &'a [u8]) -> Result<T> {
    postcard::from_bytes(b).map_err(|_| CryptoError::Malformed)
}

impl SessionStore {
    /// How many peers we have sessions with.
    pub fn len(&self) -> usize {
        self.peers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.peers.is_empty()
    }

    /// The version of each shelf that is not empty. The same one means the
    /// same sessions.
    pub fn shelves(&self) -> impl Iterator<Item = (usize, u64)> {
        let used: std::collections::BTreeSet<_> = self.peers.keys().map(shelf_of).collect();
        used.into_iter().map(|n| (n, self.versions.0[n]))
    }

    /// What the shelf `n` holds.
    pub fn shelf(&self, n: usize) -> Shelf {
        let peers = self.peers.iter().filter(|(p, _)| shelf_of(p) == n);
        Shelf(peers.map(|(p, s)| (*p, s.clone())).collect())
    }

    /// Take back what a shelf held. Its version, if it is one: 0 otherwise.
    pub fn put(&mut self, shelf: Shelf) -> u64 {
        let first = shelf.0.first().map(|(p, _)| shelf_of(p));
        self.peers.extend(shelf.0);
        first.map_or(0, |n| self.versions.0[n])
    }

    pub fn has_session(&self, peer: &IdentityKey) -> bool {
        self.peers
            .get(peer)
            .is_some_and(|v| v.iter().any(|s| s.ratchet.can_send()))
    }

    /// The handshake, named by its ephemeral key, that goes with the next
    /// message to `peer`: they may not have it yet.
    pub fn handshake(&self, peer: &IdentityKey) -> Option<[u8; 32]> {
        let mut writes = self.peers.get(peer).into_iter().flatten();
        let session = writes.find(|s| s.ratchet.can_send())?;
        let pending = session.pending.as_ref()?;
        pending.kept.is_none().then_some(pending.header.ephemeral)
    }

    /// The relay keeps a message with this handshake for `peer`, since `now`.
    pub fn handshake_kept(&mut self, peer: &IdentityKey, handshake: [u8; 32], now: u64) {
        let sessions = self.peers.get_mut(peer).into_iter().flatten();
        let mut pending = sessions.filter_map(|s| s.pending.as_mut());
        if let Some(p) = pending.find(|p| p.header.ephemeral == handshake) {
            p.kept = Some(now);
            self.versions.touch(peer);
        }
    }

    /// Send again, with the next message, the handshakes that the relay has
    /// kept since `before` or earlier: it may no longer have them.
    pub fn repeat_handshakes(&mut self, before: u64) {
        for (peer, sessions) in &mut self.peers {
            for p in sessions.iter_mut().filter_map(|s| s.pending.as_mut()) {
                if p.kept.take_if(|t| *t <= before).is_some() {
                    self.versions.touch(peer);
                }
            }
        }
    }

    /// Start a new session from a prekey bundle, once verified (becomes the
    /// active one). With whom.
    pub fn start(&mut self, me: &Identity, bundle: &PrekeyBundle) -> Result<IdentityKey> {
        let r = x3dh::initiate(me, bundle)?;
        let peer = id_of(&bundle.key);
        let to = &bundle.signed_prekey;
        let session = Session {
            seal: session_seal(&r.sk),
            ratchet: Ratchet::init_initiator(r.sk, to.key, r.ad)?,
            pending: Some(Box::new(Pending {
                header: r.header,
                key: to.key,
                kem: to.kem,
                kept: None,
            })),
            origin: None,
        };
        self.insert(peer, session);
        Ok(peer)
    }

    fn insert(&mut self, peer: IdentityKey, s: Session) {
        self.versions.touch(&peer);
        let v = self.peers.entry(peer).or_default();
        v.insert(0, s);
        v.truncate(MAX_SESSIONS_PER_PEER);
    }

    /// An envelope for `peer` with `plaintext` in it.
    pub fn seal(&mut self, peer: &IdentityKey, plaintext: &[u8]) -> Result<Vec<u8>> {
        let sessions = self.peers.get_mut(peer).ok_or(CryptoError::NoSession)?;
        let s = sessions
            .iter_mut()
            .find(|s| s.ratchet.can_send())
            .ok_or(CryptoError::NoSession)?;
        self.versions.touch(peer);
        let msg = s.ratchet.encrypt(&pad(plaintext, PAD_BLOCK))?;
        match &s.pending {
            Some(p) if p.kept.is_none() => {
                let prekey = p.header.clone();
                seal_first(&p.key, &p.kem, &encode(&First { prekey, msg })?)
            }
            _ => Ok(s.seal.seal(&encode(&msg)?)),
        }
    }

    /// Who sent an envelope, and what is in it.
    /// [`CryptoError::NoSession`] if it was sealed for none of our sessions
    /// or prekeys.
    pub fn open(
        &mut self,
        me: &Identity,
        prekeys: &mut PrekeyStore,
        sealed: &[u8],
    ) -> Result<(IdentityKey, Vec<u8>)> {
        for (peer, sessions) in &mut self.peers {
            if let Some(i) = sessions.iter().position(|s| s.seal.matches(sealed)) {
                let msg = decode(&sessions[i].seal.open(sealed)?)?;
                self.versions.touch(peer);
                return Ok((*peer, read(sessions, i, &msg)?));
            }
        }
        let inner = prekeys.open_first(sealed).ok_or(CryptoError::NoSession)?;
        let First { prekey, msg } = decode(&inner)?;
        // several messages may come with the handshake of one session. This
        // one only claims to be from `peer`, but opens in it only if it is
        let peer = id_of(&prekey.key);
        if let Some(sessions) = self.peers.get_mut(&peer) {
            let same = |s: &Session| s.origin == Some(prekey.ephemeral);
            if let Some(i) = sessions.iter().position(same) {
                self.versions.touch(&peer);
                return Ok((peer, read(sessions, i, &msg)?));
            }
        }
        let r = x3dh::respond(me, prekeys, &prekey)?;
        let seal = session_seal(&r.sk);
        let mut ratchet = Ratchet::init_responder(r.sk, r.spk, r.ad);
        let plain = ratchet.decrypt(&msg)?;
        prekeys.consume(&prekey);
        let session = Session {
            ratchet,
            pending: None,
            origin: Some(prekey.ephemeral),
            seal,
        };
        self.insert(r.initiator, session);
        Ok((r.initiator, unpad(plain)?))
    }

    /// What a copy of these sessions may do: read what comes, while only the
    /// original writes on. A new session is needed to send, or a message
    /// from the peer.
    pub fn stop_sending(&mut self) {
        self.versions = Versions::default();
        for s in self.peers.values_mut().flatten() {
            s.ratchet.stop_sending();
            s.pending = None;
        }
    }

    pub fn forget(&mut self, peer: &IdentityKey) {
        self.versions.touch(peer);
        self.peers.remove(peer);
    }
}

/// Read `msg` in the session at `i`, which becomes the one we write in.
fn read(sessions: &mut Vec<Session>, i: usize, msg: &RatchetMessage) -> Result<Vec<u8>> {
    let plain = sessions[i].ratchet.decrypt(msg)?;
    let mut s = sessions.remove(i);
    s.pending = None;
    sessions.insert(0, s);
    unpad(plain)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::seal::{FIRST_OVERHEAD, SHARED_OVERHEAD};
    use hearth_proto::SIGNATURE;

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
                key: self.id.key().clone(),
                signed_prekey: self.pre.signed_prekey(&self.id),
                one_time: with_otk.then(|| self.pre.generate_one_time(1).remove(0)),
            }
        }
        /// Read `m`, which must be from `from`.
        fn recv(&mut self, from: &IdentityKey, m: &[u8]) -> Result<Vec<u8>> {
            let (sender, plain) = self.sess.open(&self.id, &mut self.pre, m)?;
            assert_eq!(sender, *from);
            Ok(plain)
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn a_copy_reads_but_writes_only_with_keys_of_its_own() {
        let (mut a, mut b) = (Party::new(), Party::new());
        let (a_id, b_id) = (a.id.public, b.id.public);
        a.sess.start(&a.id, &b.bundle(true)).unwrap();
        let m = a.sess.seal(&b_id, b"one").unwrap();
        b.recv(&a_id, &m).unwrap();
        let mut copy = Party {
            id: Identity::from_secret(&a.id.to_secret()).unwrap(),
            pre: a.pre.clone(),
            sess: a.sess.clone(),
        };
        copy.sess.stop_sending();
        assert!(a.sess.has_session(&b_id) && !copy.sess.has_session(&b_id));
        assert!(copy.sess.seal(&b_id, b"two").is_err());

        let m = b.sess.seal(&a_id, b"back").unwrap();
        assert_eq!(copy.recv(&b_id, &m).unwrap(), b"back");
        assert_eq!(a.recv(&b_id, &m).unwrap(), b"back");
        let ours = copy.sess.seal(&b_id, b"two").unwrap();
        let theirs = a.sess.seal(&b_id, b"two").unwrap();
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
            let m1 = a.sess.seal(&b.id.public, b"hello").unwrap();
            let m2 = a.sess.seal(&b.id.public, b"again").unwrap();
            // the handshake goes with each, and nothing shows it
            assert!(m1.len() > FIRST_OVERHEAD + SIGNATURE);
            assert!(m2.len() == m1.len() && m2[..32] != m1[..32]);
            // second message arrives first: still establishes the session
            assert_eq!(b.recv(&a.id.public, &m2).unwrap(), b"again");
            assert_eq!(b.recv(&a.id.public, &m1).unwrap(), b"hello");
            assert_eq!(b.pre.one_time_count(), 0);
            let r = b.sess.seal(&a.id.public, b"hi").unwrap();
            assert!(r.len() < SHARED_OVERHEAD + 200);
            assert_eq!(a.recv(&b.id.public, &r).unwrap(), b"hi");
            let m3 = a.sess.seal(&b.id.public, b"x").unwrap();
            assert_eq!(a.sess.handshake(&b.id.public), None);
            assert_eq!(b.recv(&a.id.public, &m3).unwrap(), b"x");
            // replays are refused, whichever envelope they came in
            for old in [&m1, &m2, &m3] {
                assert!(b.recv(&a.id.public, old).is_err());
            }
            assert!(a.recv(&b.id.public, &r).is_err());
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
        let ma = a.sess.seal(&b.id.public, b"from a").unwrap();
        let mb = b.sess.seal(&a.id.public, b"from b").unwrap();
        assert_eq!(b.recv(&a.id.public, &ma).unwrap(), b"from a");
        assert_eq!(a.recv(&b.id.public, &mb).unwrap(), b"from b");
        for i in 0..5u8 {
            let m = a.sess.seal(&b.id.public, &[i]).unwrap();
            assert_eq!(b.recv(&a.id.public, &m).unwrap(), vec![i]);
            let m = b.sess.seal(&a.id.public, &[i]).unwrap();
            assert_eq!(a.recv(&b.id.public, &m).unwrap(), vec![i]);
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn only_the_recipient_opens_an_envelope() {
        let (mut a, mut b, mut eve) = (Party::new(), Party::new(), Party::new());
        let (a_id, b_id) = (a.id.public, b.id.public);
        assert_eq!(a.sess.start(&a.id, &b.bundle(true)), Ok(b_id));
        let first = a.sess.seal(&b_id, b"hello").unwrap();
        let refused = Err(CryptoError::NoSession);
        assert_eq!(eve.recv(&a_id, &first), refused);
        assert_eq!(a.recv(&a_id, &first), refused, "nor who sealed it");
        b.recv(&a_id, &first).unwrap();
        let answer = b.sess.seal(&a_id, b"hi").unwrap();
        assert_eq!(eve.recv(&b_id, &answer), refused);
        assert!(b.recv(&b_id, &answer).is_err());
        // nothing of the sender in clear
        for id in [&a, &b].map(|p| [p.id.public, p.id.key().ed]) {
            for (m, k) in [(&first, id[0]), (&first, id[1]), (&answer, id[0])] {
                assert!(!m.windows(32).any(|w| w == k));
            }
        }
        for sealed in [&first, &answer] {
            for i in (0..sealed.len()).step_by(37) {
                let mut t = sealed.clone();
                t[i] ^= 1;
                assert!(a.sess.open(&a.id, &mut a.pre, &t).is_err(), "byte {i}");
                assert!(b.sess.open(&b.id, &mut b.pre, &t).is_err(), "byte {i}");
            }
        }
        assert_eq!(a.recv(&b_id, &answer).unwrap(), b"hi");
    }

    /// Bob's prekeys are public: anyone can seal to them, but not in the name
    /// of Alice.
    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn impersonation_rejected() {
        let (mut a, mut b, mut eve) = (Party::new(), Party::new(), Party::new());
        let (a_id, b_id) = (a.id.public, b.id.public);
        let bundle = b.bundle(true);
        let spk = bundle.signed_prekey.clone();
        a.sess.start(&a.id, &bundle).unwrap();
        b.recv(&a_id, &a.sess.seal(&b_id, b"hello").unwrap())
            .unwrap();
        eve.sess.start(&eve.id, &b.bundle(true)).unwrap();
        let mut forge = |change: fn(&mut First, &Party)| {
            let sealed = eve.sess.seal(&b_id, b"evil").unwrap();
            let inner = b.pre.open_first(&sealed).unwrap();
            let mut first: First = decode(&inner).unwrap();
            change(&mut first, &a);
            let forged = seal_first(&spk.key, &spk.kem, &encode(&first).unwrap());
            b.sess.open(&b.id, &mut b.pre, &forged.unwrap())
        };
        let claims_alice: fn(&mut First, &Party) = |f, a| f.prekey.key = a.id.key().clone();
        assert_eq!(forge(claims_alice), Err(CryptoError::BadSignature));
        // with the handshake of a session that Alice did start
        let steals: fn(&mut First, &Party) = |f, a| {
            let session = &a.sess.peers.values().next().unwrap()[0];
            f.prekey = session.pending.as_ref().unwrap().header.clone();
        };
        assert_eq!(forge(steals), Err(CryptoError::Decrypt));
        assert_eq!(forge(|_, _| {}).unwrap().1, b"evil", "in her own name");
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
        let spk = &bundle.signed_prekey;
        a.sess.start(&a.id, &bundle).unwrap();
        let m = a.sess.seal(&b.id.public, b"hello").unwrap();
        let mut forged: First = decode(&b.pre.open_first(&m).unwrap()).unwrap();
        forged.prekey.kem_ct = crate::prims::encapsulate(&spk.kem).unwrap().0;
        let forged = seal_first(&spk.key, &spk.kem, &encode(&forged).unwrap()).unwrap();
        assert!(b.recv(&a.id.public, &forged).is_err());
        assert_eq!(b.recv(&a.id.public, &m).unwrap(), b"hello");
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn the_handshake_goes_along_until_they_write_in_the_session() {
        let (mut a, mut b) = (Party::new(), Party::new());
        let (a_id, b_id) = (a.id.public, b.id.public);
        assert_eq!(a.sess.handshake(&b_id), None, "there is none");
        a.sess.start(&a.id, &b.bundle(true)).unwrap();
        let handshake = a.sess.handshake(&b_id);
        assert!(handshake.is_some());
        let m = a.sess.seal(&b_id, b"one").unwrap();
        b.recv(&a_id, &m).unwrap();
        assert_eq!(a.sess.handshake(&b_id), handshake);
        assert_eq!(b.sess.handshake(&a_id), None);
        let m = b.sess.seal(&a_id, b"back").unwrap();
        a.recv(&b_id, &m).unwrap();
        assert_eq!(a.sess.handshake(&b_id), None);
    }

    /// It is most of a short message.
    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn the_handshake_is_not_repeated_while_the_relay_keeps_it() {
        let (mut a, mut b) = (Party::new(), Party::new());
        let (a_id, b_id) = (a.id.public, b.id.public);
        a.sess.start(&a.id, &b.bundle(true)).unwrap();
        let handshake = a.sess.handshake(&b_id).unwrap();
        let first = a.sess.seal(&b_id, b"one").unwrap();
        // that of another session
        a.sess.handshake_kept(&b_id, [1; 32], 5);
        assert_eq!(a.sess.handshake(&b_id), Some(handshake));
        a.sess.handshake_kept(&b_id, handshake, 5);
        assert_eq!(a.sess.handshake(&b_id), None);
        let light = a.sess.seal(&b_id, b"two").unwrap();
        assert!(light.len() < SHARED_OVERHEAD + 200);
        a.sess.repeat_handshakes(4);
        assert_eq!(a.sess.handshake(&b_id), None, "kept since later");
        a.sess.repeat_handshakes(5);
        assert_eq!(a.sess.handshake(&b_id), Some(handshake));
        let again = a.sess.seal(&b_id, b"three").unwrap();
        assert!(again.len() > FIRST_OVERHEAD + SIGNATURE);

        let refused = Err(CryptoError::NoSession);
        assert_eq!(b.recv(&a_id, &light), refused, "without the first");
        assert_eq!(b.recv(&a_id, &first).unwrap(), b"one");
        assert_eq!(b.recv(&a_id, &light).unwrap(), b"two");
        assert_eq!(b.recv(&a_id, &again).unwrap(), b"three");
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn sessions_exist_until_forgotten() {
        let mut a = Party::new();
        let mut b = Party::new();
        assert!(!a.sess.has_session(&b.id.public));
        let bundle = b.bundle(true);
        a.sess.start(&a.id, &bundle).unwrap();
        assert!(a.sess.has_session(&b.id.public));
        // the responder learns it from the first message
        let m = a.sess.seal(&b.id.public, b"x").unwrap();
        b.recv(&a.id.public, &m).unwrap();
        a.sess.forget(&b.id.public);
        assert!(!a.sess.has_session(&b.id.public));
        assert!(a.sess.seal(&b.id.public, b"x").is_err());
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
        let first = a.sess.seal(&b.id.public, b"hello").unwrap();
        assert_eq!(b.recv(&a.id.public, &first).unwrap(), b"hello");
        // newer sessions push the first one out of Bob's store
        for _ in 0..MAX_SESSIONS_PER_PEER {
            a.sess.start(&a.id, &b.bundle(false)).unwrap();
            let m = a.sess.seal(&b.id.public, b"again").unwrap();
            assert_eq!(b.recv(&a.id.public, &m).unwrap(), b"again");
        }
        assert_eq!(b.recv(&a.id.public, &first), Err(CryptoError::Duplicate));
    }

    /// A first message sealed to a prekey since replaced opens as long as we
    /// keep that prekey.
    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn a_first_message_opens_while_its_prekey_is_kept() {
        let (mut a, mut b) = (Party::new(), Party::new());
        a.sess.start(&a.id, &b.bundle(false)).unwrap();
        let [m1, m2] = [b"one", b"two"].map(|t| a.sess.seal(&b.id.public, t).unwrap());
        b.pre.rotate_signed(1);
        b.pre.rotate_signed(2);
        assert_eq!(b.recv(&a.id.public, &m1).unwrap(), b"one");
        b.pre.rotate_signed(3);
        assert_eq!(b.recv(&a.id.public, &m2), Err(CryptoError::NoSession));
    }

    /// Both sides keep the ML-KEM exchanges of the ratchet going, through
    /// their envelopes and saved states.
    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn a_long_conversation_survives_saves() {
        let (mut a, mut b) = (Party::new(), Party::new());
        let (a_id, b_id) = (a.id.public, b.id.public);
        a.sess.start(&a.id, &b.bundle(true)).unwrap();
        let mut heavy = 0;
        for i in 0..40u8 {
            let m = a.sess.seal(&b_id, &[i]).unwrap();
            heavy += usize::from(i > 0 && m.len() > hearth_proto::KEM_PUBLIC);
            assert_eq!(b.recv(&a_id, &m).unwrap(), [i]);
            let m = b.sess.seal(&a_id, &[i]).unwrap();
            assert_eq!(a.recv(&b_id, &m).unwrap(), [i]);
            for p in [&mut a, &mut b] {
                p.sess = decode(&encode(&p.sess).unwrap()).unwrap();
            }
        }
        assert_eq!(heavy, 3, "an ML-KEM key now and then");
    }

    /// What is saved is what the version says: a change that leaves it the
    /// same would be lost.
    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn each_change_gives_a_shelf_another_version() {
        let (mut a, mut b) = (Party::new(), Party::new());
        let (a_id, b_id) = (a.id.public, b.id.public);
        let version = |p: &Party| p.sess.shelves().map(|(_, v)| v).collect::<Vec<_>>();
        assert!(a.sess.is_empty() && version(&a).is_empty());
        let mut seen = vec![version(&a), version(&b)];
        let mut other = |p: &Party, what: &str| {
            let v = version(p);
            assert_eq!(v, version(p));
            assert!(!seen.contains(&v), "{what}");
            seen.push(v);
        };
        a.sess.start(&a.id, &b.bundle(true)).unwrap();
        other(&a, "started");
        assert_eq!((a.sess.len(), a.sess.is_empty()), (1, false));
        let handshake = a.sess.handshake(&b_id).unwrap();
        let one = a.sess.seal(&b_id, b"one").unwrap();
        other(&a, "sealed");
        let two = a.sess.seal(&b_id, b"two").unwrap();
        other(&a, "sealed again");
        a.sess.handshake_kept(&b_id, handshake, 5);
        other(&a, "kept");
        a.sess.repeat_handshakes(5);
        other(&a, "repeated");
        b.recv(&a_id, &one).unwrap();
        other(&b, "a first message");
        b.recv(&a_id, &two).unwrap();
        other(&b, "another with its handshake");
        let answer = b.sess.seal(&a_id, b"hi").unwrap();
        other(&b, "answered");
        a.recv(&b_id, &answer).unwrap();
        other(&a, "heard");

        // on the shelf of the peer, and back
        let (n, v) = a.sess.shelves().next().unwrap();
        assert_eq!(n, shelf_of(&b_id));
        assert!(a.sess.shelf((n + 1) % SHELVES).0.is_empty());
        let mut back = SessionStore::default();
        assert_eq!(back.put(Shelf(vec![])), 0);
        let put = back.put(a.sess.shelf(n));
        assert_eq!(back.shelves().collect::<Vec<_>>(), [(n, put)]);
        assert!(put != v && put != 0);
        a.sess = back;
        let m = a.sess.seal(&b_id, b"still").unwrap();
        assert_eq!(b.recv(&a_id, &m).unwrap(), b"still");

        a.sess.stop_sending();
        other(&a, "stopped");
        a.sess.forget(&b_id);
        assert!(version(&a).is_empty());
        a.sess.start(&a.id, &b.bundle(true)).unwrap();
        other(&a, "started again");
    }

    #[test]
    fn peers_are_spread_over_the_shelves() {
        let mut all = SessionStore::default();
        all.peers.extend((0..=255).map(|n| ([n; 32], Vec::new())));
        assert_eq!(all.len(), 256);
        let shelves: Vec<_> = all.shelves().map(|(n, _)| n).collect();
        assert_eq!(shelves, (0..SHELVES).collect::<Vec<_>>());
        assert!(shelves.iter().all(|n| all.shelf(*n).0.len() == 4));
    }
}
