//! Sender Keys for group messaging: each member owns a symmetric hash chain per
//! group, distributed to members over pairwise E2E sessions. Rotated whenever
//! group membership changes.
//!
//! All members have the chain, so sealing with it does not say who wrote. Each
//! message carries a tag for each reader: a MAC under a key that only the
//! writer and that reader have, given with the chain. Signatures would do as
//! well, but ones that hold against a quantum computer take 2.4 kB per message,
//! and tags 16 bytes per reader. Readers are people: the devices of one, who
//! may write in each other's name anyway, share a key.

use crate::identity::IdentityKey;
use crate::prims::{
    hmac256, open_with_message_key, pad, random, seal_with_message_key, sha256, unpad,
};
use crate::ratchet::kdf_ck;
use crate::{CryptoError, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use zeroize::Zeroize;

pub type GroupId = [u8; 16];
const MAX_FORWARD: u32 = 2000;
const MAX_SKIPPED: usize = 500;
const CHAINS_PER_SENDER: usize = 2;
const TAG: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SenderKeyDistribution {
    pub group: GroupId,
    pub chain_id: u32,
    pub iteration: u32,
    pub chain_key: [u8; 32],
    /// Proves to this reader who writes. No other reader has it.
    pub reader_key: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupMessage {
    pub group: GroupId,
    pub sender: IdentityKey,
    pub chain_id: u32,
    pub iteration: u32,
    #[serde(with = "serde_bytes")]
    pub ciphertext: Vec<u8>,
    /// One for each reader, who finds theirs by trying: their order says
    /// nothing.
    pub tags: Vec<[u8; TAG]>,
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

/// What tells the reader who has `key` that the writer made this message.
fn tag(key: &[u8; 32], aad: &[u8], ciphertext: &[u8]) -> [u8; TAG] {
    // the length of `aad` is always the same
    *hmac256(key, &sha256(&[aad, ciphertext]))
        .first_chunk()
        .unwrap()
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

    /// `plaintext` from `sender`, one of our devices, to `readers`: others
    /// who have the chain do not take it.
    pub fn encrypt<'a>(
        &mut self,
        group: GroupId,
        sender: IdentityKey,
        readers: impl IntoIterator<Item = &'a IdentityKey>,
        plaintext: &[u8],
    ) -> GroupMessage {
        let (next, mut mk) = kdf_ck(&self.chain_key);
        self.chain_key = next;
        let iteration = self.iteration;
        self.iteration += 1;
        let ad = aad(&group, &sender, self.chain_id, iteration);
        let ciphertext = seal_with_message_key(&mk, &ad, &pad(plaintext, 64));
        mk.zeroize();
        let tag_of = |r| tag(&self.reader_key(r), &ad, &ciphertext);
        let tags = readers.into_iter().map(tag_of).collect();
        GroupMessage {
            group,
            sender,
            chain_id: self.chain_id,
            iteration,
            ciphertext,
            tags,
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
    fn decrypt(&mut self, m: &GroupMessage) -> Result<Vec<u8>> {
        let ad = aad(&m.group, &m.sender, m.chain_id, m.iteration);
        if !m.tags.contains(&tag(&self.reader_key, &ad, &m.ciphertext)) {
            return Err(CryptoError::BadSignature);
        }
        let mut mk = if m.iteration < self.iteration {
            let pos = self
                .skipped
                .iter()
                .position(|(i, _)| *i == m.iteration)
                .ok_or(CryptoError::Duplicate)?;
            self.skipped.remove(pos).unwrap().1
        } else {
            if m.iteration - self.iteration > MAX_FORWARD {
                return Err(CryptoError::TooManySkipped);
            }
            for i in self.iteration..m.iteration {
                let (next, mk) = kdf_ck(&self.chain_key);
                self.skipped.push_back((i, mk));
                if self.skipped.len() > MAX_SKIPPED {
                    self.skipped.pop_front();
                }
                self.chain_key = next;
            }
            self.iteration = m.iteration;
            let (next, mk) = kdf_ck(&self.chain_key);
            self.chain_key = next;
            self.iteration += 1;
            mk
        };
        let r = open_with_message_key(&mk, &ad, &m.ciphertext);
        mk.zeroize();
        unpad(r?)
    }
}

/// Receiving sender keys of all groups / members.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct GroupKeyStore {
    chains: HashMap<(GroupId, IdentityKey), Vec<RecvChain>>,
}

impl GroupKeyStore {
    pub fn add(&mut self, sender: IdentityKey, d: &SenderKeyDistribution) {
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

    pub fn decrypt(&mut self, m: &GroupMessage) -> Result<Vec<u8>> {
        let v = self
            .chains
            .get_mut(&(m.group, m.sender))
            .ok_or(CryptoError::NoSession)?;
        let chain = v
            .iter_mut()
            .find(|c| c.chain_id == m.chain_id)
            .ok_or(CryptoError::NoSession)?;
        let mut tmp = chain.clone();
        let pt = tmp.decrypt(m)?;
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

    #[test]
    fn group_roundtrip_out_of_order() {
        let g = [3u8; 16];
        let alice = [1u8; 32];
        let mut own = OwnSenderKey::generate();
        let mut bob = GroupKeyStore::default();
        bob.add(alice, &own.distribution(g, &BOB));
        let msgs: Vec<_> = (0..5u8)
            .map(|i| own.encrypt(g, alice, &[BOB], &[i]))
            .collect();
        assert_eq!(bob.decrypt(&msgs[4]).unwrap(), vec![4]);
        assert_eq!(bob.decrypt(&msgs[1]).unwrap(), vec![1]);
        assert!(bob.decrypt(&msgs[1]).is_err(), "replay");
        let mut forged = own.encrypt(g, alice, &[BOB], b"evil");
        forged.ciphertext[0] ^= 1;
        assert!(bob.decrypt(&forged).is_err());
        let ok = own.encrypt(g, alice, &[BOB], b"ok");
        assert_eq!(bob.decrypt(&ok).unwrap(), b"ok");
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
        let past = own.encrypt(g, alice, &[BOB], b"secret past");
        let mut carol = GroupKeyStore::default();
        carol.add(alice, &own.distribution(g, &BOB));
        assert!(carol.decrypt(&past).is_err());
        let now = own.encrypt(g, alice, &[BOB], b"now");
        assert_eq!(carol.decrypt(&now).unwrap(), b"now");
    }

    #[test]
    fn redistribution_cannot_rewind() {
        let g = [3u8; 16];
        let alice = [1u8; 32];
        let mut own = OwnSenderKey::generate();
        let d0 = own.distribution(g, &BOB);
        let mut bob = GroupKeyStore::default();
        bob.add(alice, &d0);
        let m = own.encrypt(g, alice, &[BOB], b"a");
        bob.decrypt(&m).unwrap();
        bob.add(alice, &d0);
        assert!(bob.decrypt(&m).is_err());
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
            bob.decrypt(&own.encrypt(g, alice, &[BOB], b"0")).unwrap();
            // the chain is at 1: a message `ahead` further skips that many keys
            for _ in 0..ahead {
                own.encrypt(g, alice, &[BOB], b"skipped");
            }
            let r = bob.decrypt(&own.encrypt(g, alice, &[BOB], b"far"));
            assert_eq!(r.is_ok(), ok, "ahead {ahead}");
        }
        // exactly MAX_SKIPPED stored keys: the oldest still opens
        let mut own = OwnSenderKey::generate();
        let mut bob = GroupKeyStore::default();
        bob.add(alice, &own.distribution(g, &BOB));
        let msgs: Vec<_> = (0..=MAX_SKIPPED)
            .map(|_| own.encrypt(g, alice, &[BOB], b"m"))
            .collect();
        bob.decrypt(&msgs[MAX_SKIPPED]).unwrap();
        assert_eq!(bob.decrypt(&msgs[0]).unwrap(), b"m");
        // one more: the oldest is gone
        let mut own = OwnSenderKey::generate();
        let mut bob = GroupKeyStore::default();
        bob.add(alice, &own.distribution(g, &BOB));
        let msgs: Vec<_> = (0..=MAX_SKIPPED + 1)
            .map(|_| own.encrypt(g, alice, &[BOB], b"m"))
            .collect();
        bob.decrypt(&msgs[MAX_SKIPPED + 1]).unwrap();
        assert!(bob.decrypt(&msgs[0]).is_err());
        assert_eq!(bob.decrypt(&msgs[1]).unwrap(), b"m");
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
        second.encrypt(g, alice, &[BOB], b"advance");
        bob.add(alice, &second.distribution(g, &BOB));
        assert_eq!(
            bob.decrypt(&first.encrypt(g, alice, &[BOB], b"1")).unwrap(),
            b"1"
        );
        assert_eq!(
            bob.decrypt(&second.encrypt(g, alice, &[BOB], b"2"))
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
            bob.decrypt(&keys[0].encrypt(g, alice, &[BOB], b"x")),
            Err(CryptoError::NoSession)
        );
        assert_eq!(
            bob.decrypt(&keys[1].encrypt(g, carol, &[BOB], b"c"))
                .unwrap(),
            b"c"
        );
        bob.remove_group(&g);
        assert!(!bob.has(&g, &carol));
        assert_eq!(
            bob.decrypt(&keys[2].encrypt(h, alice, &[BOB], b"h"))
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
        let forged = GroupMessage {
            group: g,
            sender: alice,
            chain_id: own.chain_id,
            iteration: 0,
            tags: vec![tag(&to_carol.reader_key, &ad, &ciphertext); 2],
            ciphertext,
        };
        assert_eq!(hers.clone().decrypt(&forged).unwrap(), b"forged");
        assert_eq!(bob.decrypt(&forged), Err(CryptoError::BadSignature));

        let both = own.encrypt(g, alice, &[carol, BOB], b"to both");
        assert_eq!(both.tags.len(), 2);
        for reader in [&mut bob, &mut hers] {
            assert_eq!(reader.decrypt(&both).unwrap(), b"to both");
        }
        let one = own.encrypt(g, alice, &[carol], b"not to Bob");
        assert_eq!(hers.decrypt(&one).unwrap(), b"not to Bob");
        assert_eq!(bob.decrypt(&one), Err(CryptoError::BadSignature));
        let none = own.encrypt(g, alice, &[], b"to nobody");
        assert_eq!(hers.decrypt(&none), Err(CryptoError::BadSignature));
    }
}
