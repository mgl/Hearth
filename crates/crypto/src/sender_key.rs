//! Sender Keys for group messaging: each member owns a symmetric hash chain per
//! group, distributed to members over pairwise E2E sessions. Rotated whenever
//! group membership changes.
//!
//! All members have the chain, so sealing with it does not say who wrote. Each
//! message comes with a tag for each device that gets it ([`Tag`]): a MAC under
//! a key that only the writer and that reader have, given with the chain. It
//! goes beside the envelope, to that device alone, so that what each one
//! receives does not grow with the group. Signatures would do as well, but ones
//! that hold against a quantum computer take 2.4 kB per message, and prove to
//! anyone who wrote it. Readers are people: the devices of one, who may write
//! in each other's name anyway, share a key, but not a tag, which would tell
//! the relay that they are the same person's.

use crate::identity::IdentityKey;
use crate::prims::{
    hmac256, open_with_message_key, pad, random, same, seal_with_message_key, sha256, unpad,
};
use crate::ratchet::kdf_ck;
use crate::{CryptoError, Result};
use clos_proto::Tag;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use zeroize::Zeroize;

pub type GroupId = [u8; 16];
const MAX_FORWARD: u32 = 2000;
const MAX_SKIPPED: usize = 500;
const CHAINS_PER_SENDER: usize = 2;
/// No message has this number: the one after it could not be counted. A
/// chain that comes to it has ended.
const LAST: u32 = u32::MAX;

#[derive(Clone, Serialize, Deserialize, zeroize::ZeroizeOnDrop)]
pub struct SenderKeyDistribution {
    #[zeroize(skip)]
    pub group: GroupId,
    #[zeroize(skip)]
    pub chain_id: u32,
    #[zeroize(skip)]
    pub iteration: u32,
    pub chain_key: [u8; 32],
    /// Proves to this reader who writes. No other reader has it.
    pub reader_key: [u8; 32],
}

/// Which chain it is of, and no key.
impl std::fmt::Debug for SenderKeyDistribution {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (group, chain, iteration) = (&self.group, self.chain_id, self.iteration);
        write!(
            f,
            "SenderKeyDistribution({group:02x?}, {chain}, {iteration}, ..)"
        )
    }
}

impl PartialEq for SenderKeyDistribution {
    fn eq(&self, other: &Self) -> bool {
        let of = |d: &Self| (d.group, d.chain_id, d.iteration);
        let keys = |d: &Self| [d.chain_key, d.reader_key].concat();
        of(self) == of(other) && same(&keys(self), &keys(other))
    }
}

impl Eq for SenderKeyDistribution {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupMessage {
    pub group: GroupId,
    pub sender: IdentityKey,
    pub chain_id: u32,
    pub iteration: u32,
    #[serde(with = "serde_bytes")]
    pub ciphertext: Vec<u8>,
}

impl GroupMessage {
    fn aad(&self) -> Vec<u8> {
        aad(&self.group, &self.sender, self.chain_id, self.iteration)
    }

    /// Names this message and no other.
    fn digest(&self) -> [u8; 32] {
        // the length of `aad` is always the same
        sha256(&[&self.aad(), &self.ciphertext])
    }
}

/// A message as a device gets it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tagged {
    pub message: GroupMessage,
    pub tag: Tag,
}

/// Makes the tags of a message for the devices of one of its readers.
#[derive(Clone, Serialize, Deserialize, zeroize::ZeroizeOnDrop)]
pub struct Tagger {
    /// That the reader has.
    key: [u8; 32],
    message: [u8; 32],
}

impl Tagger {
    /// What tells `device` that the writer made this message.
    pub fn tag(&self, device: &IdentityKey) -> Tag {
        *hmac256(&self.key, &[self.message, *device].concat())
            .first_chunk()
            .unwrap()
    }
}

fn aad(group: &GroupId, sender: &IdentityKey, chain_id: u32, iteration: u32) -> Vec<u8> {
    [
        b"hearth-group-v2".as_slice(),
        group,
        sender,
        &chain_id.to_be_bytes(),
        &iteration.to_be_bytes(),
    ]
    .concat()
}

#[derive(Clone, Serialize, Deserialize, zeroize::ZeroizeOnDrop)]
pub struct OwnSenderKey {
    #[zeroize(skip)]
    pub chain_id: u32,
    #[zeroize(skip)]
    iteration: u32,
    chain_key: [u8; 32],
    /// The keys of the readers come from it.
    readers: [u8; 32],
}

impl OwnSenderKey {
    pub fn generate() -> Self {
        Self {
            chain_id: u32::from_be_bytes(random::<4>()),
            iteration: 0,
            chain_key: random::<32>(),
            readers: random::<32>(),
        }
    }

    fn reader_key(&self, reader: &IdentityKey) -> [u8; 32] {
        hmac256(&self.readers, reader)
    }

    /// Distribution message for `reader`, a member, and nobody else; reveals
    /// only future keys.
    pub fn distribution(&self, group: GroupId, reader: &IdentityKey) -> SenderKeyDistribution {
        SenderKeyDistribution {
            group,
            chain_id: self.chain_id,
            iteration: self.iteration,
            chain_key: self.chain_key,
            reader_key: self.reader_key(reader),
        }
    }

    /// Whether the chain has given all its keys: [`Self::encrypt`] makes no
    /// more message, and another key is to be made in its place.
    pub fn ended(&self) -> bool {
        self.iteration == LAST
    }

    /// `plaintext` from `sender`, one of our devices, to those who are given a
    /// tag with it ([`Self::taggers`]): others who have the chain do not take
    /// it. [`CryptoError::Internal`] once the chain has [`Self::ended`].
    pub fn encrypt(
        &mut self,
        group: GroupId,
        sender: IdentityKey,
        plaintext: &[u8],
    ) -> Result<GroupMessage> {
        if self.ended() {
            return Err(CryptoError::Internal);
        }
        let (next, mut mk) = kdf_ck(&self.chain_key);
        self.chain_key = next;
        let iteration = self.iteration;
        self.iteration += 1;
        let ad = aad(&group, &sender, self.chain_id, iteration);
        let ciphertext = seal_with_message_key(&mk, &ad, &pad(plaintext, 64));
        mk.zeroize();
        Ok(GroupMessage {
            group,
            sender,
            chain_id: self.chain_id,
            iteration,
            ciphertext,
        })
    }

    /// For each reader of `m`, which this key made.
    pub fn taggers(&self, m: &GroupMessage) -> impl Fn(&IdentityKey) -> Tagger + use<> {
        let (own, message) = (self.clone(), m.digest());
        move |reader| Tagger {
            key: own.reader_key(reader),
            message,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct RecvChain {
    chain_id: u32,
    iteration: u32,
    chain_key: [u8; 32],
    reader_key: [u8; 32],
    skipped: VecDeque<(u32, [u8; 32])>,
}

impl Drop for RecvChain {
    fn drop(&mut self) {
        self.chain_key.zeroize();
        self.reader_key.zeroize();
        for (_, k) in &mut self.skipped {
            k.zeroize();
        }
    }
}

impl RecvChain {
    fn decrypt(&mut self, me: &IdentityKey, tagged: &Tagged) -> Result<Vec<u8>> {
        step(self, me, tagged)
    }
}

/// The key kept for `iteration`, which is not kept any more. The proofs of
/// [`step`] take this for what it does.
fn kept(skipped: &mut VecDeque<(u32, [u8; 32])>, iteration: u32) -> Option<[u8; 32]> {
    let pos = skipped.iter().position(|(i, _)| *i == iteration)?;
    Some(skipped.remove(pos).unwrap().1)
}

/// [`RecvChain::decrypt`]. Proved in Lean, from this code: see
/// `formal/README.md`.
fn step(
    chain: &mut RecvChain,
    me: &IdentityKey,
    Tagged { message: m, tag }: &Tagged,
) -> Result<Vec<u8>> {
    let ours = Tagger {
        key: chain.reader_key,
        message: m.digest(),
    };
    if !same(&ours.tag(me), tag) {
        return Err(CryptoError::BadSignature);
    }
    // before anything changes
    if m.iteration == LAST {
        return Err(CryptoError::Malformed);
    }
    let ad = m.aad();
    let mut mk = if m.iteration < chain.iteration {
        kept(&mut chain.skipped, m.iteration).ok_or(CryptoError::Duplicate)?
    } else {
        if m.iteration - chain.iteration > MAX_FORWARD {
            return Err(CryptoError::TooManySkipped);
        }
        for i in chain.iteration..m.iteration {
            let (next, mk) = kdf_ck(&chain.chain_key);
            chain.skipped.push_back((i, mk));
            if chain.skipped.len() > MAX_SKIPPED {
                chain.skipped.pop_front();
            }
            chain.chain_key = next;
        }
        chain.iteration = m.iteration;
        let (next, mk) = kdf_ck(&chain.chain_key);
        chain.chain_key = next;
        chain.iteration += 1;
        mk
    };
    let r = open_with_message_key(&mk, &ad, &m.ciphertext);
    mk.zeroize();
    unpad(r?)
}

/// Receiving sender keys of all groups / members.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct GroupKeyStore {
    chains: HashMap<(GroupId, IdentityKey), Vec<RecvChain>>,
}

impl GroupKeyStore {
    /// Take the chain that `sender` gave us. One that has ended already, in
    /// which no message could be read, is left out: what `sender` writes
    /// next finds no key, as if none had come.
    pub fn add(&mut self, sender: IdentityKey, d: &SenderKeyDistribution) {
        if d.iteration == LAST {
            return;
        }
        let v = self.chains.entry((d.group, sender)).or_default();
        if let Some(existing) = v.iter().find(|c| c.chain_id == d.chain_id) {
            // never let a re-sent distribution rewind an existing chain
            if existing.iteration >= d.iteration {
                return;
            }
            v.retain(|c| c.chain_id != d.chain_id);
        }
        v.insert(
            0,
            RecvChain {
                chain_id: d.chain_id,
                iteration: d.iteration,
                chain_key: d.chain_key,
                reader_key: d.reader_key,
                skipped: VecDeque::new(),
            },
        );
        v.truncate(CHAINS_PER_SENDER);
    }

    pub fn has(&self, group: &GroupId, sender: &IdentityKey) -> bool {
        self.chains.contains_key(&(*group, *sender))
    }

    /// `m` came to `me`, this device.
    pub fn decrypt(&mut self, me: &IdentityKey, tagged: &Tagged) -> Result<Vec<u8>> {
        let m = &tagged.message;
        let v = self
            .chains
            .get_mut(&(m.group, m.sender))
            .ok_or(CryptoError::NoSession)?;
        let chain = v
            .iter_mut()
            .find(|c| c.chain_id == m.chain_id)
            .ok_or(CryptoError::NoSession)?;
        let mut tmp = chain.clone();
        let pt = tmp.decrypt(me, tagged)?;
        *chain = tmp;
        Ok(pt)
    }

    pub fn remove_member(&mut self, group: &GroupId, member: &IdentityKey) {
        self.chains.remove(&(*group, *member));
    }

    /// The groups we have a key of `sender` for.
    pub fn groups_of(&self, sender: &IdentityKey) -> impl Iterator<Item = &GroupId> {
        let all = self.chains.keys().filter(move |(_, s)| s == sender);
        all.map(|(g, _)| g)
    }

    pub fn remove_sender(&mut self, sender: &IdentityKey) {
        self.chains.retain(|(_, s), _| s != sender);
    }

    pub fn remove_group(&mut self, group: &GroupId) {
        self.chains.retain(|(g, _), _| g != group);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOB: IdentityKey = [2; 32];

    /// `text` as it comes to `reader`, whose only device has the same name.
    fn to(
        own: &mut OwnSenderKey,
        group: GroupId,
        from: IdentityKey,
        reader: &IdentityKey,
        text: &[u8],
    ) -> Tagged {
        let message = own.encrypt(group, from, text).unwrap();
        let tag = own.taggers(&message)(reader).tag(reader);
        Tagged { message, tag }
    }

    #[test]
    fn group_roundtrip_out_of_order() {
        let g = [3u8; 16];
        let alice = [1u8; 32];
        let mut own = OwnSenderKey::generate();
        let mut bob = GroupKeyStore::default();
        bob.add(alice, &own.distribution(g, &BOB));
        let msgs: Vec<_> = (0..5u8)
            .map(|i| to(&mut own, g, alice, &BOB, &[i]))
            .collect();
        assert_eq!(bob.decrypt(&BOB, &msgs[4]).unwrap(), vec![4]);
        assert_eq!(bob.decrypt(&BOB, &msgs[1]).unwrap(), vec![1]);
        assert!(bob.decrypt(&BOB, &msgs[1]).is_err(), "replay");
        let mut forged = to(&mut own, g, alice, &BOB, b"evil");
        forged.message.ciphertext[0] ^= 1;
        assert!(bob.decrypt(&BOB, &forged).is_err());
        let ok = to(&mut own, g, alice, &BOB, b"ok");
        assert_eq!(bob.decrypt(&BOB, &ok).unwrap(), b"ok");
    }

    /// A key as it is after `sent` messages.
    fn after(own: &OwnSenderKey, sent: u32) -> OwnSenderKey {
        OwnSenderKey {
            iteration: sent,
            ..own.clone()
        }
    }

    /// A chain holds the messages 0 to 2^32 - 2: the number after the last
    /// one is still a number.
    #[test]
    fn a_chain_ends_before_its_numbers_do() {
        let (g, alice) = ([3u8; 16], [1u8; 32]);
        let mut own = after(&OwnSenderKey::generate(), LAST - 1);
        let mut bob = GroupKeyStore::default();
        bob.add(alice, &own.distribution(g, &BOB));
        assert!(!own.ended());
        let last = to(&mut own, g, alice, &BOB, b"last");
        assert_eq!(last.message.iteration, LAST - 1);
        assert_eq!(bob.decrypt(&BOB, &last).unwrap(), b"last");
        assert_eq!(bob.decrypt(&BOB, &last), Err(CryptoError::Duplicate));
        // the key writes no more, and does not change
        assert!(own.ended());
        let key = own.chain_key;
        assert_eq!(own.encrypt(g, alice, b"x"), Err(CryptoError::Internal));
        assert_eq!((own.chain_key, own.iteration), (key, LAST));
        // nobody takes a chain in which nothing can be read
        let mut carol = GroupKeyStore::default();
        carol.add(alice, &own.distribution(g, &BOB));
        assert!(!carol.has(&g, &alice));
        carol.add(alice, &after(&own, LAST - 1).distribution(g, &BOB));
        assert!(carol.has(&g, &alice));
    }

    /// A message that claims the number that none has, with a good tag, as
    /// who has the key of the chain could make: refused, and nothing changes.
    #[test]
    fn a_message_with_a_number_that_none_has_is_refused() {
        let (g, alice) = ([3u8; 16], [1u8; 32]);
        let own = OwnSenderKey::generate();
        let mut bob = GroupKeyStore::default();
        for start in [LAST - 1, LAST - MAX_FORWARD, 0] {
            bob.add(alice, &after(&own, start).distribution(g, &BOB));
            let message = GroupMessage {
                group: g,
                sender: alice,
                chain_id: own.chain_id,
                iteration: LAST,
                ciphertext: vec![0; 80],
            };
            let tag = own.taggers(&message)(&BOB).tag(&BOB);
            let claimed = Tagged { message, tag };
            let chain = &bob.chains[&(g, alice)][0];
            let before = (chain.iteration, chain.chain_key, chain.skipped.len());
            assert_eq!(bob.decrypt(&BOB, &claimed), Err(CryptoError::Malformed));
            // by itself too, without the copy that the store works on
            let mut chain = bob.chains[&(g, alice)][0].clone();
            assert_eq!(
                step(&mut chain, &BOB, &claimed),
                Err(CryptoError::Malformed)
            );
            let now = (chain.iteration, chain.chain_key, chain.skipped.len());
            assert_eq!(now, before);
            bob.remove_sender(&alice);
        }
    }

    #[test]
    fn what_is_printed_of_a_chain_has_no_key() {
        let own = OwnSenderKey::generate();
        let given = own.distribution([3; 16], &BOB);
        let printed = format!("{given:?}");
        assert!(printed.contains(&given.chain_id.to_string()), "{printed}");
        for key in [given.chain_key, given.reader_key] {
            let digits = format!("{:?}", &key[..4]);
            assert!(
                !printed.contains(digits.trim_matches(['[', ']'])),
                "{printed}"
            );
        }
        assert_eq!(given, own.distribution([3; 16], &BOB));
        let others = [
            own.distribution([4; 16], &BOB),
            own.distribution([3; 16], &[9; 32]),
            after(&own, 1).distribution([3; 16], &BOB),
            OwnSenderKey {
                chain_key: [0; 32],
                ..own.clone()
            }
            .distribution([3; 16], &BOB),
            OwnSenderKey {
                chain_id: own.chain_id ^ 1,
                ..own.clone()
            }
            .distribution([3; 16], &BOB),
        ];
        assert!(others.iter().all(|other| *other != given));
    }

    #[test]
    fn a_sender_is_forgotten_in_all_groups_and_nobody_else() {
        let (alice, carol) = ([1u8; 32], [4u8; 32]);
        let mut bob = GroupKeyStore::default();
        for (who, group) in [(alice, 3), (alice, 5), (carol, 3)] {
            let own = OwnSenderKey::generate();
            bob.add(who, &own.distribution([group; 16], &BOB));
        }
        let of = |b: &GroupKeyStore, who| {
            let mut all: Vec<_> = b.groups_of(who).map(|g| g[0]).collect();
            all.sort_unstable();
            all
        };
        assert_eq!(of(&bob, &alice), [3, 5]);
        assert_eq!(of(&bob, &carol), [3]);
        bob.remove_sender(&alice);
        assert!(of(&bob, &alice).is_empty());
        assert_eq!(of(&bob, &carol), [3]);
    }

    #[test]
    fn late_joiner_cannot_read_past() {
        let g = [3u8; 16];
        let alice = [1u8; 32];
        let mut own = OwnSenderKey::generate();
        let past = to(&mut own, g, alice, &BOB, b"secret past");
        let mut carol = GroupKeyStore::default();
        carol.add(alice, &own.distribution(g, &BOB));
        assert!(carol.decrypt(&BOB, &past).is_err());
        let now = to(&mut own, g, alice, &BOB, b"now");
        assert_eq!(carol.decrypt(&BOB, &now).unwrap(), b"now");
    }

    #[test]
    fn redistribution_cannot_rewind() {
        let g = [3u8; 16];
        let alice = [1u8; 32];
        let mut own = OwnSenderKey::generate();
        let d0 = own.distribution(g, &BOB);
        let mut bob = GroupKeyStore::default();
        bob.add(alice, &d0);
        let m = to(&mut own, g, alice, &BOB, b"a");
        bob.decrypt(&BOB, &m).unwrap();
        bob.add(alice, &d0);
        assert!(bob.decrypt(&BOB, &m).is_err());
    }

    #[test]
    fn associated_data_binds_every_field() {
        let base = aad(&[1; 16], &[2; 32], 3, 4);
        assert_eq!(base.len(), 15 + 16 + 32 + 4 + 4);
        assert!(base.starts_with(b"hearth-group-v2"));
        for other in [
            aad(&[9; 16], &[2; 32], 3, 4),
            aad(&[1; 16], &[9; 32], 3, 4),
            aad(&[1; 16], &[2; 32], 9, 4),
            aad(&[1; 16], &[2; 32], 3, 9),
        ] {
            assert_ne!(base, other);
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "minutes under Miri")]
    fn forward_and_stored_key_limits() {
        let g = [3u8; 16];
        let alice = [1u8; 32];
        for (ahead, ok) in [(MAX_FORWARD, true), (MAX_FORWARD + 1, false)] {
            let mut own = OwnSenderKey::generate();
            let mut bob = GroupKeyStore::default();
            bob.add(alice, &own.distribution(g, &BOB));
            bob.decrypt(&BOB, &to(&mut own, g, alice, &BOB, b"0"))
                .unwrap();
            // the chain is at 1: a message `ahead` further skips that many keys
            for _ in 0..ahead {
                to(&mut own, g, alice, &BOB, b"skipped");
            }
            let r = bob.decrypt(&BOB, &to(&mut own, g, alice, &BOB, b"far"));
            assert_eq!(r.is_ok(), ok, "ahead {ahead}");
        }
        // exactly MAX_SKIPPED stored keys: the oldest still opens
        let mut own = OwnSenderKey::generate();
        let mut bob = GroupKeyStore::default();
        bob.add(alice, &own.distribution(g, &BOB));
        let msgs: Vec<_> = (0..=MAX_SKIPPED)
            .map(|_| to(&mut own, g, alice, &BOB, b"m"))
            .collect();
        bob.decrypt(&BOB, &msgs[MAX_SKIPPED]).unwrap();
        assert_eq!(bob.decrypt(&BOB, &msgs[0]).unwrap(), b"m");
        // one more: the oldest is gone
        let mut own = OwnSenderKey::generate();
        let mut bob = GroupKeyStore::default();
        bob.add(alice, &own.distribution(g, &BOB));
        let msgs: Vec<_> = (0..=MAX_SKIPPED + 1)
            .map(|_| to(&mut own, g, alice, &BOB, b"m"))
            .collect();
        bob.decrypt(&BOB, &msgs[MAX_SKIPPED + 1]).unwrap();
        assert!(bob.decrypt(&BOB, &msgs[0]).is_err());
        assert_eq!(bob.decrypt(&BOB, &msgs[1]).unwrap(), b"m");
    }

    #[test]
    fn newer_distribution_replaces_only_its_chain() {
        let g = [3u8; 16];
        let alice = [1u8; 32];
        let (mut first, mut second) = (OwnSenderKey::generate(), OwnSenderKey::generate());
        let mut bob = GroupKeyStore::default();
        assert!(!bob.has(&g, &alice));
        bob.add(alice, &first.distribution(g, &BOB));
        bob.add(alice, &second.distribution(g, &BOB));
        assert!(bob.has(&g, &alice));
        to(&mut second, g, alice, &BOB, b"advance");
        bob.add(alice, &second.distribution(g, &BOB));
        assert_eq!(
            bob.decrypt(&BOB, &to(&mut first, g, alice, &BOB, b"1"))
                .unwrap(),
            b"1"
        );
        assert_eq!(
            bob.decrypt(&BOB, &to(&mut second, g, alice, &BOB, b"2"))
                .unwrap(),
            b"2"
        );
    }

    #[test]
    fn removed_members_and_groups_are_forgotten() {
        let (g, h) = ([3u8; 16], [4u8; 16]);
        let (alice, carol) = ([1u8; 32], [5u8; 32]);
        let mut keys: Vec<OwnSenderKey> = (0..3).map(|_| OwnSenderKey::generate()).collect();
        let mut bob = GroupKeyStore::default();
        bob.add(alice, &keys[0].distribution(g, &BOB));
        bob.add(carol, &keys[1].distribution(g, &BOB));
        bob.add(alice, &keys[2].distribution(h, &BOB));
        bob.remove_member(&g, &alice);
        assert!(!bob.has(&g, &alice));
        assert_eq!(
            bob.decrypt(&BOB, &to(&mut keys[0], g, alice, &BOB, b"x")),
            Err(CryptoError::NoSession)
        );
        assert_eq!(
            bob.decrypt(&BOB, &to(&mut keys[1], g, carol, &BOB, b"c"))
                .unwrap(),
            b"c"
        );
        bob.remove_group(&g);
        assert!(!bob.has(&g, &carol));
        assert_eq!(
            bob.decrypt(&BOB, &to(&mut keys[2], h, alice, &BOB, b"h"))
                .unwrap(),
            b"h"
        );
    }

    /// Carol has the chain of Alice, as every member: she cannot pass for her
    /// to Bob, nor give him a message that was not for him.
    #[test]
    fn a_member_cannot_write_as_another() {
        let g = [3u8; 16];
        let (alice, carol) = ([1u8; 32], [5u8; 32]);
        let mut own = OwnSenderKey::generate();
        let (to_bob, to_carol) = (own.distribution(g, &BOB), own.distribution(g, &carol));
        assert_eq!(to_bob.chain_key, to_carol.chain_key);
        assert_ne!(to_bob.reader_key, to_carol.reader_key);
        let (mut bob, mut hers) = (GroupKeyStore::default(), GroupKeyStore::default());
        bob.add(alice, &to_bob);
        hers.add(alice, &to_carol);

        // all she can make: a message of the chain, with the tag she has
        let ad = aad(&g, &alice, own.chain_id, 0);
        let mk = kdf_ck(&to_carol.chain_key).1;
        let ciphertext = seal_with_message_key(&mk, &ad, &pad(b"forged", 64));
        let message = GroupMessage {
            group: g,
            sender: alice,
            chain_id: own.chain_id,
            iteration: 0,
            ciphertext,
        };
        let tagger = Tagger {
            key: to_carol.reader_key,
            message: message.digest(),
        };
        let forged = |to| Tagged {
            message: message.clone(),
            tag: tagger.tag(to),
        };
        let read = hers.clone().decrypt(&carol, &forged(&carol));
        assert_eq!(read.unwrap(), b"forged");
        let refused = Err(CryptoError::BadSignature);
        assert_eq!(bob.decrypt(&BOB, &forged(&BOB)), refused);
        assert_eq!(bob.decrypt(&BOB, &forged(&carol)), refused);

        let to_her = to(&mut own, g, alice, &carol, b"not to Bob");
        assert_eq!(bob.decrypt(&BOB, &to_her), refused);
        assert_eq!(hers.decrypt(&carol, &to_her).unwrap(), b"not to Bob");
    }

    /// Two devices of one person: neither takes what was sent to the other,
    /// and the relay cannot tell that they are the same person's.
    #[test]
    fn each_device_of_a_reader_has_its_own_tag() {
        let (g, alice, laptop, phone) = ([3; 16], [1; 32], [6; 32], [7; 32]);
        let mut own = OwnSenderKey::generate();
        let mut bob = GroupKeyStore::default();
        bob.add(alice, &own.distribution(g, &BOB));
        let message = own.encrypt(g, alice, b"to both").unwrap();
        let tagger = own.taggers(&message)(&BOB);
        let [one, other] = [laptop, phone].map(|d| tagger.tag(&d));
        assert_ne!(one, other);
        let mut read = |device, tag| {
            let message = message.clone();
            bob.decrypt(device, &Tagged { message, tag })
        };
        assert_eq!(read(&laptop, other), Err(CryptoError::BadSignature));
        assert_eq!(read(&laptop, one).unwrap(), b"to both");
        assert_ne!(
            own.taggers(&own.clone().encrypt(g, alice, b"to both").unwrap())(&BOB).tag(&laptop),
            one
        );
    }
}
