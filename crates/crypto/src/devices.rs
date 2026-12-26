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

use crate::backend::{Signer, ed25519_verify};
use crate::identity::{Identity, IdentityKey, device_id, id_of, verify_from};
use crate::prims::{Aead, hmac256, pad, random, unpad};
use crate::{CryptoError, Result};
use hearth_proto::{PublicKey, RECORD_LEN, Record, RecordSlot, Signature};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

const LIST_CONTEXT: &[u8] = b"hearth-device-list-v2";
const RECORD_SLOT_INFO: &[u8] = b"hearth-device-record-v2 slot";
const RECORD_WRITER_INFO: &[u8] = b"hearth-device-record-v2 writer";
const RECORD_KEY_INFO: &[u8] = b"hearth-device-record-v2 key";
const RECORD_NONCE_INFO: &[u8] = b"hearth-device-record-v2 nonce";
/// Most devices of one identity: a message is encrypted once for each.
pub const MAX_DEVICES: usize = 8;
/// Every record has this many bytes before it is sealed, whatever the number
/// of devices: 3,871 for a full version number, their count, the public key,
/// the signature and the padding's mark, and 32 for each.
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
        };
        signed.verify(&self.public)?;
        Ok(signed)
    }

    /// `list`, for the relay to keep: only who has the ID opens it. A key
    /// made for that signs it, so that the relay takes a later one from us
    /// alone, without learning who we are.
    pub fn record(&self, list: &SignedDevices) -> Result<Record> {
        let data = seal_record(&self.public, list)?;
        let seed = Zeroizing::new(hmac256(&self.seed, RECORD_WRITER_INFO));
        let writer = Signer::from_seed(&seed)?;
        let mut record = Record {
            slot: record_slot(&self.public),
            writer: writer.public(),
            version: list.version,
            data,
            sig: [0; 64],
        };
        record.sig = writer.sign(&record.message());
        Ok(record)
    }
}

/// Whether the writer of `record` signed it, and it has the size of all.
pub fn verify_record(record: &Record) -> Result<()> {
    if record.data.len() != RECORD_LEN {
        return Err(CryptoError::Malformed);
    }
    ed25519_verify(&record.writer, &record.message(), &record.sig)
}

/// The keys of a device on a list: their hash, which gives its ID once we
/// know the root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device([u8; 32]);

impl Device {
    /// Whoever this device belongs to at present.
    pub fn of(device: &Identity) -> Self {
        Self(device.keys())
    }

    /// Its ID, as a device of `root`.
    pub fn id(&self, root: &IdentityKey) -> IdentityKey {
        device_id(root, &self.0)
    }
}

fn list_message(version: u64, devices: &[Device]) -> Vec<u8> {
    let mut m = [LIST_CONTEXT, &version.to_be_bytes()].concat();
    for d in devices {
        m.extend_from_slice(&d.0);
    }
    m
}

/// A list of devices as it travels: nothing to rely on before
/// [`SignedDevices::verify`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedDevices {
    version: u64,
    devices: Vec<Device>,
    /// That of the root.
    key: PublicKey,
    sig: Signature,
}

impl SignedDevices {
    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn devices(&self) -> &[Device] {
        &self.devices
    }

    /// The IDs of the devices.
    pub fn keys(&self) -> impl Iterator<Item = IdentityKey> {
        let root = id_of(&self.key);
        self.devices.iter().map(move |d| d.id(&root))
    }

    /// The devices of `root`, if it signed this list.
    pub fn verify(&self, root: &IdentityKey) -> Result<Devices> {
        let keys: Vec<IdentityKey> = self.keys().collect();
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
    pub fn update(&mut self, newer: Devices) -> bool {
        let later = newer.root == self.root && newer.version > self.version;
        if later {
            *self = newer;
        }
        later
    }
}

/// Where the relay keeps the list of `root`.
pub fn record_slot(root: &IdentityKey) -> RecordSlot {
    hmac256(root, RECORD_SLOT_INFO)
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
    record_key(root).seal(nonce, &record_slot(root), &mut body);
    Ok([nonce.as_slice(), &body].concat())
}

/// The list in a record that the relay gave for `root`.
pub fn open_record(root: &IdentityKey, sealed: &[u8]) -> Result<(SignedDevices, Devices)> {
    if sealed.len() != RECORD_LEN {
        return Err(CryptoError::Malformed);
    }
    let (nonce, body) = sealed.split_first_chunk::<NONCE>().unwrap();
    let plain = unpad(record_key(root).open_to_vec(*nonce, &record_slot(root), body)?)?;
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
        assert!(bad(|l| l.devices[2].0[5] ^= 1), "the last one too");
        assert!(bad(|l| l.key.owner[5] ^= 1));
    }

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
    fn a_record_is_signed_by_a_key_that_is_not_the_id() {
        let root = Root::generate();
        let first = root.sign(1, joined(1)).unwrap();
        let second = root.sign(2, joined(2)).unwrap();
        let record = root.record(&first).unwrap();
        assert_eq!(verify_record(&record), Ok(()));
        assert_eq!(
            (record.version, record.slot),
            (1, record_slot(&root.public()))
        );
        assert_eq!(open_record(&root.public(), &record.data).unwrap().0, first);
        assert_ne!(record.writer, root.public());
        let later = root.record(&second).unwrap();
        assert_eq!(later.writer, record.writer);
        assert_ne!(
            later.data[..NONCE],
            record.data[..NONCE],
            "never used twice"
        );
        let other = Root::generate();
        let theirs = other.sign(1, joined(1)).unwrap();
        assert_ne!(other.record(&theirs).unwrap().writer, record.writer);

        let bad = |change: fn(&mut Record)| {
            let mut r = record.clone();
            change(&mut r);
            verify_record(&r).unwrap_err()
        };
        assert_eq!(bad(|r| r.version += 1), CryptoError::BadSignature);
        assert_eq!(bad(|r| r.slot[0] ^= 1), CryptoError::BadSignature);
        assert_eq!(bad(|r| r.data[0] ^= 1), CryptoError::BadSignature);
        assert_eq!(bad(|r| r.data.push(0)), CryptoError::Malformed);
    }

    #[test]
    fn a_record_says_nothing_of_the_id() {
        let (a, b) = (Root::generate().public(), Root::generate().public());
        assert_eq!(record_slot(&a), record_slot(&a));
        assert_ne!(record_slot(&a), record_slot(&b));
        assert_ne!(record_slot(&a), a);
        assert_ne!(record_slot(&a), hmac256(&a, RECORD_KEY_INFO), "nor its key");
    }
}
