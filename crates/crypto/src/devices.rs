//! One identity on several devices.
//!
//! Each device has keys of its own (an [`Identity`]): to the relay, it is
//! someone by itself. What people share and compare is the public half of a
//! [`Root`] key, which encrypts nothing: it only signs the list of the
//! devices that speak for it.
//!
//! * The ID of a device is made from its keys and from its root
//!   ([`Identity::owned`]), and a list gives the keys only: listed by another
//!   root, the same keys make the ID of a device that does not exist.
//!   Otherwise anyone could list the device of someone else, and pass for the
//!   author of what it sends.
//! * Lists are numbered, and whoever knows one takes only a later one: a
//!   device removed does not come back with an old list.
//! * The relay keeps the list for those who only have the ID, sealed under a
//!   key made from it ([`Root::record`]). The relay is never given the ID: it
//!   sees neither whose list it is nor how many devices are on it.
//!
//! # Who writes where the relay keeps a list
//!
//! An ID is a point of the curve of Ed25519, and its root has the secret
//! number `n` of it ([`crate::identity`]): `ID = n·G`. The record of a list
//! is signed by a key made from that one:
//!
//! ```text
//! h      = SHA-512("hearth-record-v3 blind", ID), as a number
//! writer = h·ID, an Ed25519 public key whose secret number is h·n
//! slot   = SHA-256("hearth-record-v3 slot", writer)
//! ```
//!
//! * Who has the ID computes the writer and the slot, and asks the relay
//!   for what is there ([`record_slot`]).
//! * The relay keeps a record at the slot of the key that signed it
//!   ([`verify_record`]), and nowhere else. So only the root writes at the
//!   slot of its ID: someone else who has the ID knows which key writes
//!   there, and does not have its secret number.
//! * The relay sees the writer, not the ID: to find the ID it would have to
//!   find a point that, multiplied by its own hash, gives the writer. It can
//!   still check a guess, as it could with any slot made from the ID.
//! * A quantum computer finds `n` from an ID, and so can write at its slot.
//!   What it writes there is either a list that the root signed, or bytes
//!   that nobody takes for one: the relay itself can do as much.
//! * An ID that is no point of the curve, or one of its eight points of
//!   small order, has no writer and no slot: there is nothing to ask the
//!   relay for, and the relay takes no record signed by such a key. An ID
//!   with a part of small order beside one of prime order has both, like any
//!   other point; only whoever made such an ID could write there, which
//!   gives them nothing over anyone else.

use crate::backend::ed25519_verify;
use crate::curve::{self, Scalar, SigningKey};
use crate::identity::{Identity, IdentityKey, device_id, id_of, verify_from};
use crate::prims::{Aead, hmac256, pad, random, sha256, unpad};
use crate::{CryptoError, Result};
use clos_proto::{PublicKey, RECORD_LEN, Record, RecordSlot, Signature};
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;
use zeroize::Zeroizing;

const LIST_CONTEXT: &[u8] = b"hearth-device-list-v3";
const RECORD_BLIND_INFO: &[u8] = b"hearth-record-v3 blind";
const RECORD_SLOT_INFO: &[u8] = b"hearth-record-v3 slot";
const RECORD_SIGN_INFO: &[u8] = b"hearth-record-v3 sign";
const RECORD_KEY_INFO: &[u8] = b"hearth-device-record-v2 key";
const RECORD_NONCE_INFO: &[u8] = b"hearth-device-record-v2 nonce";
/// Most devices of one identity: a message is encrypted once for each.
pub const MAX_DEVICES: usize = 8;
/// Every record has this many bytes before it is sealed, whatever the number
/// of devices: 3,871 for a full version number, their count, the public key,
/// the signature and the padding's mark, and 64 for each.
const RECORD_PLAIN: usize = RECORD_LEN - NONCE - 16;
const NONCE: usize = 12;

/// The key behind an ID. Whoever holds it chooses the devices.
#[derive(Clone, Serialize, Deserialize, zeroize::ZeroizeOnDrop)]
pub struct Root {
    seed: [u8; 32],
    #[zeroize(skip)]
    public: IdentityKey,
}

impl Root {
    pub fn generate() -> Self {
        let seed = random();
        let public = Identity::from_seed(seed).expect("fresh root").public;
        Self { seed, public }
    }

    /// The ID that people share.
    pub fn public(&self) -> IdentityKey {
        self.public
    }

    /// Sign the list of `devices`. `version` must be above that of every list
    /// signed before.
    pub fn sign(&self, version: u64, devices: Vec<Device>) -> Result<SignedDevices> {
        let root = Identity::from_seed(self.seed)?;
        let signed = SignedDevices {
            version,
            sig: root.sign(&list_message(version, &devices)),
            devices,
            key: root.key().clone(),
            ids: OnceLock::new(),
        };
        signed.verify(&self.public)?;
        Ok(signed)
    }

    /// `list`, for the relay to keep: only who has the ID opens it. The key
    /// that the ID gives signs it, so that the relay takes one from us alone
    /// where it keeps ours, without learning who we are.
    pub fn record(&self, list: &SignedDevices) -> Result<Record> {
        let data = seal_record(&self.public, list)?;
        let root = Identity::from_seed(self.seed)?;
        let secret = Zeroizing::new(*root.id_secret() * blind(&root.public));
        let nonces = Zeroizing::new(hmac256(&self.seed, RECORD_SIGN_INFO));
        let writer = SigningKey::new(&secret, nonces);
        let mut record = Record {
            writer: writer.public(),
            version: list.version,
            data,
            sig: [0; 64],
        };
        record.sig = writer.sign(&record.message());
        Ok(record)
    }
}

/// What the ID `root` is multiplied by to make the key that writes its
/// record: it tells the relay nothing of the ID.
fn blind(root: &IdentityKey) -> Scalar {
    curve::scalar(&[RECORD_BLIND_INFO, root])
}

/// Where the relay keeps what `writer` signs.
fn writer_slot(writer: &[u8; 32]) -> RecordSlot {
    sha256(&[RECORD_SLOT_INFO, writer])
}

/// Where `record` goes, if its writer signed it and it has the size of all.
pub fn verify_record(record: &Record) -> Result<RecordSlot> {
    if record.data.len() != RECORD_LEN {
        return Err(CryptoError::Malformed);
    }
    ed25519_verify(&record.writer, &record.message(), &record.sig)?;
    Ok(writer_slot(&record.writer))
}

/// The keys of a device on a list, which give its ID once we know the root:
/// the Ed25519 one, and the hash of all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    ed: [u8; 32],
    keys: [u8; 32],
}

impl Device {
    /// Whoever this device belongs to at present.
    pub fn of(device: &Identity) -> Self {
        Self {
            ed: device.key().ed,
            keys: device.keys(),
        }
    }

    /// Its ID, as a device of `root`.
    pub fn id(&self, root: &IdentityKey) -> IdentityKey {
        device_id(root, &self.ed, &self.keys)
    }
}

fn list_message(version: u64, devices: &[Device]) -> Vec<u8> {
    let mut m = [LIST_CONTEXT, &version.to_be_bytes()].concat();
    for d in devices {
        m.extend_from_slice(&d.ed);
        m.extend_from_slice(&d.keys);
    }
    m
}

/// A list of devices as it travels: nothing to rely on before
/// [`SignedDevices::verify`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignedDevices {
    version: u64,
    devices: Vec<Device>,
    /// That of the root.
    key: PublicKey,
    sig: Signature,
    /// What [`SignedDevices::keys`] gave, kept: each ID takes a
    /// multiplication on the curve, and some ask at every message.
    #[serde(skip)]
    ids: OnceLock<Vec<IdentityKey>>,
}

impl PartialEq for SignedDevices {
    fn eq(&self, other: &Self) -> bool {
        self.said() == other.said()
    }
}

impl Eq for SignedDevices {}

impl SignedDevices {
    /// All that it says, which is all that travels.
    fn said(&self) -> (u64, &[Device], &PublicKey, &Signature) {
        (self.version, &self.devices, &self.key, &self.sig)
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn devices(&self) -> &[Device] {
        &self.devices
    }

    /// The IDs of the devices.
    pub fn keys(&self) -> impl Iterator<Item = IdentityKey> {
        self.ids.get_or_init(|| self.ids()).iter().copied()
    }

    fn ids(&self) -> Vec<IdentityKey> {
        let root = id_of(&self.key);
        self.devices.iter().map(|d| d.id(&root)).collect()
    }

    /// The devices of `root`, if it signed this list.
    pub fn verify(&self, root: &IdentityKey) -> Result<Devices> {
        // worked out again: what is relied on comes from what was signed
        let keys = self.ids();
        let twice = (1..keys.len()).any(|i| keys[..i].contains(&keys[i]));
        if keys.is_empty() || keys.len() > MAX_DEVICES || twice {
            return Err(CryptoError::Malformed);
        }
        let list = list_message(self.version, &self.devices);
        verify_from(root, &self.key, &list, &self.sig)?;
        Ok(Devices {
            root: *root,
            version: self.version,
            keys,
        })
    }
}

/// The devices of an identity, checked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Devices {
    root: IdentityKey,
    version: u64,
    keys: Vec<IdentityKey>,
}

impl Devices {
    /// The identity they speak for.
    pub fn root(&self) -> &IdentityKey {
        &self.root
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn keys(&self) -> &[IdentityKey] {
        &self.keys
    }

    /// Take `newer` in place of this list, only if it is a later one of the
    /// same identity. Whether it was.
    pub fn update(&mut self, newer: Self) -> bool {
        replace(self, newer)
    }
}

/// [`Devices::update`]. Proved in Lean, from this code: see
/// `formal/README.md`.
fn replace(list: &mut Devices, newer: Devices) -> bool {
    let later = newer.root == list.root && newer.version > list.version;
    if later {
        *list = newer;
    }
    later
}

/// Where the relay keeps the list of `root`: where it keeps what the key
/// made from that ID signs. Nowhere if `root` is no key (`curve::point`), so
/// the ID of nobody.
pub fn record_slot(root: &IdentityKey) -> Option<RecordSlot> {
    let writer = curve::times(root, &blind(root))?;
    Some(writer_slot(&writer))
}

fn record_key(root: &IdentityKey) -> Aead {
    Aead::new(&hmac256(root, RECORD_KEY_INFO))
}

/// The same list always gives the same record: the relay can tell one sent
/// again from another of the same version. So the nonce comes from the list.
fn seal_record(root: &IdentityKey, list: &SignedDevices) -> Result<Vec<u8>> {
    list.verify(root)?;
    let plain = postcard::to_allocvec(list).map_err(|_| CryptoError::Internal)?;
    let digest = hmac256(&hmac256(root, RECORD_NONCE_INFO), &plain);
    let nonce = *digest.first_chunk::<NONCE>().unwrap();
    let mut body = pad(&plain, RECORD_PLAIN);
    let slot = record_slot(root).ok_or(CryptoError::BadKey)?;
    record_key(root).seal(nonce, &slot, &mut body);
    Ok([nonce.as_slice(), &body].concat())
}

/// The list in a record that the relay gave for `root`.
pub fn open_record(root: &IdentityKey, sealed: &[u8]) -> Result<(SignedDevices, Devices)> {
    if sealed.len() != RECORD_LEN {
        return Err(CryptoError::Malformed);
    }
    let (nonce, body) = sealed.split_first_chunk::<NONCE>().unwrap();
    let slot = record_slot(root).ok_or(CryptoError::BadKey)?;
    let plain = unpad(record_key(root).open_to_vec(*nonce, &slot, body)?)?;
    let list: SignedDevices = postcard::from_bytes(&plain).map_err(|_| CryptoError::Malformed)?;
    let devices = list.verify(root)?;
    Ok((list, devices))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn joined(n: usize) -> Vec<Device> {
        (0..n).map(|_| Device::of(&Identity::generate())).collect()
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn a_list_holds_the_devices_its_root_signed() {
        let root = Root::generate();
        for n in [1, MAX_DEVICES] {
            let devices = joined(n);
            let list = root.sign(3, devices.clone()).unwrap();
            let checked = list.verify(&root.public()).unwrap();
            assert_eq!(checked.root(), &root.public());
            assert_eq!(checked.version(), 3);
            let keys: Vec<_> = devices.iter().map(|d| d.id(&root.public())).collect();
            assert_eq!(checked.keys(), keys);
            assert_eq!((list.version(), list.devices()), (3, &devices[..]));
            assert!(list.keys().eq(keys));
        }
        let other = Root::generate();
        let list = root.sign(3, joined(2)).unwrap();
        assert_eq!(list.verify(&other.public()), Err(CryptoError::BadSignature));
    }

    /// Two lists are the same if they say the same, whether or not the IDs
    /// of one were worked out.
    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn a_list_is_what_it_says() {
        let root = Root::generate();
        let list = root.sign(3, joined(2)).unwrap();
        let bytes = postcard::to_allocvec(&list).unwrap();
        let read: SignedDevices = postcard::from_bytes(&bytes).unwrap();
        let keys: Vec<_> = list.keys().collect();
        assert_eq!(read, list);
        assert_eq!(postcard::to_allocvec(&read).unwrap(), bytes);
        assert!(read.keys().eq(keys.clone()) && read.keys().eq(keys));
        let other = |change: fn(&mut SignedDevices)| {
            let mut l = list.clone();
            change(&mut l);
            l != list
        };
        assert!(other(|l| l.version += 1));
        assert!(other(|l| l.devices.swap(0, 1)));
        assert!(other(|l| l.key.owner[5] ^= 1));
        assert!(other(|l| l.sig.0[5] ^= 1));
    }

    #[test]
    fn a_list_nobody_could_use_is_not_signed() {
        let root = Root::generate();
        let refused = |devices| root.sign(1, devices) == Err(CryptoError::Malformed);
        assert!(refused(vec![]));
        assert!(refused(joined(MAX_DEVICES + 1)));
        let mut twice = joined(2);
        twice.push(twice[0].clone());
        assert!(refused(twice));
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn a_changed_list_is_refused() {
        let root = Root::generate();
        let list = root.sign(3, joined(3)).unwrap();
        let bad = |change: fn(&mut SignedDevices)| {
            let mut l = list.clone();
            change(&mut l);
            l.verify(&root.public()) == Err(CryptoError::BadSignature)
        };
        assert!(bad(|l| l.version += 1));
        assert!(bad(|l| l.sig.0[5] ^= 1));
        assert!(bad(|l| l.devices.swap(0, 1)));
        assert!(bad(|l| {
            l.devices.pop();
        }));
        assert!(bad(|l| l.devices[2].keys[5] ^= 1), "the last one too");
        assert!(bad(|l| l.devices[2].ed = l.devices[0].ed));
        assert!(bad(|l| l.key.owner[5] ^= 1));
    }

    /// Bytes that are no point of the curve (`y = 2`).
    const NO_POINT: [u8; 32] = {
        let mut bytes = [0; 32];
        bytes[0] = 2;
        bytes
    };

    /// Mallory may list the keys of Alice's device: it makes another ID, which
    /// nobody answers for.
    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn nobody_lists_the_device_of_someone_else() {
        let (alice, mallory) = (Root::generate(), Root::generate());
        let hers = Identity::generate().owned(&alice.public());
        let on_the_list_of = |r: &Root| {
            let list = r.sign(1, vec![Device::of(&hers)]).unwrap();
            let checked = list.verify(&r.public()).unwrap();
            assert_eq!(checked.keys().len(), 1);
            checked.keys().contains(&hers.public)
        };
        assert!(on_the_list_of(&alice));
        assert!(!on_the_list_of(&mallory));
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn only_a_later_list_of_the_same_identity_replaces_one() {
        let (root, other) = (Root::generate(), Root::generate());
        let list = |r: &Root, version| {
            let l = r.sign(version, joined(1)).unwrap();
            l.verify(&r.public()).unwrap()
        };
        let mut known = list(&root, 5);
        let first = known.clone();
        for old in [list(&root, 4), list(&root, 5), list(&other, 6)] {
            assert!(!known.update(old));
            assert_eq!(known, first);
        }
        let later = list(&root, 6);
        assert!(known.update(later.clone()));
        assert_eq!(known, later);
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn a_record_opens_with_the_id_and_does_not_tell_how_many_devices() {
        let root = Root::generate();
        let id = root.public();
        for (n, version) in [(1, 1), (MAX_DEVICES, u64::MAX)] {
            let list = root.sign(version, joined(n)).unwrap();
            let sealed = seal_record(&id, &list).unwrap();
            assert_eq!(sealed.len(), RECORD_LEN);
            assert_eq!(sealed, seal_record(&id, &list).unwrap(), "sent again");
            let (opened, devices) = open_record(&id, &sealed).unwrap();
            assert_eq!(devices, list.verify(&id).unwrap());
            assert_eq!(opened, list);
            // bound to where the relay keeps it
            let (nonce, body) = sealed.split_first_chunk::<NONCE>().unwrap();
            let slot = record_slot(&id).unwrap();
            let opened = |aad: &[u8]| record_key(&id).open_to_vec(*nonce, aad, body);
            assert!(opened(&slot).is_ok() && opened(&[]).is_err());

            let other = Root::generate().public();
            assert_eq!(open_record(&other, &sealed), Err(CryptoError::Decrypt));
            assert!(seal_record(&other, &list).is_err(), "not its list");
            let short = &sealed[..RECORD_LEN - 1];
            assert_eq!(open_record(&id, short), Err(CryptoError::Malformed));
            let mut bad = sealed;
            bad[NONCE + 3] ^= 1;
            assert_eq!(open_record(&id, &bad), Err(CryptoError::Decrypt));
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn a_record_goes_where_who_has_the_id_looks_for_it() {
        let root = Root::generate();
        let id = root.public();
        let first = root.sign(1, joined(1)).unwrap();
        let second = root.sign(2, joined(2)).unwrap();
        let record = root.record(&first).unwrap();
        let slot = record_slot(&id).unwrap();
        assert_eq!(verify_record(&record), Ok(slot));
        assert_eq!(record.version, 1);
        assert_eq!(open_record(&id, &record.data).unwrap().0, first);
        assert_eq!(root.record(&first).unwrap(), record, "sent again");
        // the writer is the ID multiplied by a number that the ID gives
        assert_eq!(curve::times(&id, &blind(&id)), Some(record.writer));
        assert_ne!(record.writer, id);
        let later = root.record(&second).unwrap();
        assert_eq!(later.writer, record.writer);
        assert_eq!(verify_record(&later), Ok(slot));
        assert_ne!(
            later.data[..NONCE],
            record.data[..NONCE],
            "never used twice"
        );

        let bad = |change: fn(&mut Record)| {
            let mut r = record.clone();
            change(&mut r);
            verify_record(&r).unwrap_err()
        };
        assert_eq!(bad(|r| r.version += 1), CryptoError::BadSignature);
        assert_eq!(bad(|r| r.data[0] ^= 1), CryptoError::BadSignature);
        assert_eq!(bad(|r| r.sig[40] ^= 1), CryptoError::BadSignature);
        assert_eq!(bad(|r| r.data.push(0)), CryptoError::Malformed);
    }

    /// Mallory has the ID of Alice: she knows which key writes where the
    /// relay keeps Alice's list, and cannot sign with it. What she signs with
    /// a key of hers goes elsewhere.
    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn who_only_has_the_id_writes_nothing_at_its_slot() {
        let (alice, mallory) = (Root::generate(), Root::generate());
        let id = alice.public();
        let slot = record_slot(&id).unwrap();
        let writer = curve::times(&id, &blind(&id)).unwrap();
        let hers = mallory
            .record(&mallory.sign(9, joined(1)).unwrap())
            .unwrap();
        let there = verify_record(&hers).unwrap();
        assert_eq!(Some(there), record_slot(&mallory.public()));
        assert_ne!(there, slot);

        // her signature, under the key of Alice
        let mut stolen = hers.clone();
        stolen.writer = writer;
        assert_eq!(verify_record(&stolen), Err(CryptoError::BadSignature));
        // or one made with what she has: the number that the ID is
        // multiplied by, alone or with the secret number of her own ID
        let blind = blind(&id);
        let her_own = Identity::from_seed(mallory.seed).unwrap().id_secret();
        for secret in [blind, *her_own * blind] {
            let key = SigningKey::new(&secret, Zeroizing::new(random()));
            stolen.sig = key.sign(&stolen.message());
            assert_eq!(verify_record(&stolen), Err(CryptoError::BadSignature));
            stolen.writer = key.public();
            assert_ne!(verify_record(&stolen).unwrap(), slot);
            stolen.writer = writer;
        }
    }

    #[test]
    fn a_record_says_nothing_of_the_id() {
        let (a, b) = (Root::generate().public(), Root::generate().public());
        let slot = record_slot(&a).unwrap();
        assert_eq!(record_slot(&a), Some(slot));
        assert_ne!(record_slot(&b), Some(slot));
        assert_ne!(slot, a);
        assert_ne!(slot, hmac256(&a, RECORD_KEY_INFO), "nor its key");
        let writer = curve::times(&a, &blind(&a)).unwrap();
        assert_ne!(writer, a);
        assert_ne!(slot, writer);
        assert_ne!(blind(&a), blind(&b));
    }

    /// The relay keeps nothing signed by a key with which anyone signs, and
    /// nobody looks for a record under such an ID.
    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn a_point_of_small_order_writes_no_record() {
        let neutral: [u8; 32] = std::array::from_fn(|i| u8::from(i == 0));
        assert_eq!(record_slot(&neutral), None);
        assert_eq!(record_slot(&[0; 32]), None, "of order 4");
        // what the neutral point signs for any message: R = r·G, S = r
        let r = curve::scalar(&[b"r"]);
        let commitment = SigningKey::new(&r, Zeroizing::new([0; 32])).public();
        let sig = [commitment, r.to_bytes()].concat();
        let record = Record {
            writer: neutral,
            version: 1,
            data: vec![0; RECORD_LEN],
            sig: sig.try_into().unwrap(),
        };
        assert_eq!(verify_record(&record), Err(CryptoError::BadSignature));
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn bytes_that_are_no_point_have_no_record() {
        assert_eq!(record_slot(&NO_POINT), None);
        let root = Root::generate();
        let list = root.sign(1, joined(1)).unwrap();
        let sealed = seal_record(&root.public(), &list).unwrap();
        assert_eq!(open_record(&NO_POINT, &sealed), Err(CryptoError::BadKey));
        // the root of a profile whose ID was changed signs nothing
        let mut lost = root.clone();
        lost.public = NO_POINT;
        assert_eq!(lost.sign(1, joined(1)), Err(CryptoError::BadSignature));
        assert!(lost.record(&list).is_err());
    }
}
