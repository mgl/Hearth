//! Sender Keys for group messaging: each member owns a symmetric hash chain and
//! an Ed25519 signing key per group, distributed to members over pairwise E2E
//! sessions. Rotated whenever group membership changes.

use crate::identity::{IdentityKey, ed25519_generate, ed25519_sign, verify};
use crate::prims::{open_with_message_key, pad, random, seal_with_message_key, unpad};
use crate::ratchet::kdf_ck;
use crate::{CryptoError, Result};
use serde::{Deserialize, Serialize};
use serde_big_array::BigArray;
use std::collections::{HashMap, VecDeque};
use zeroize::Zeroize;

pub type GroupId = [u8; 16];
const MAX_FORWARD: u32 = 2000;
const MAX_SKIPPED: usize = 500;
const CHAINS_PER_SENDER: usize = 2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SenderKeyDistribution {
    pub group: GroupId,
    pub chain_id: u32,
    pub iteration: u32,
    pub chain_key: [u8; 32],
    pub signing_pub: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupMessage {
    pub group: GroupId,
    pub sender: IdentityKey,
    pub chain_id: u32,
    pub iteration: u32,
    #[serde(with = "serde_bytes")]
    pub ciphertext: Vec<u8>,
    #[serde(with = "BigArray")]
    pub sig: [u8; 64],
}

fn aad(group: &GroupId, sender: &IdentityKey, chain_id: u32, iteration: u32) -> Vec<u8> {
    [
        b"hearth-group-v1".as_slice(),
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
    signing_seed: [u8; 32],
    #[zeroize(skip)]
    signing_pub: [u8; 32],
}

impl OwnSenderKey {
    pub fn generate() -> Self {
        let (signing_seed, signing_pub) = ed25519_generate();
        Self {
            chain_id: u32::from_be_bytes(random::<4>()),
            iteration: 0,
            chain_key: random::<32>(),
            signing_seed,
            signing_pub,
        }
    }

    /// Distribution message for a member; reveals only future keys.
    pub fn distribution(&self, group: GroupId) -> SenderKeyDistribution {
        SenderKeyDistribution {
            group,
            chain_id: self.chain_id,
            iteration: self.iteration,
            chain_key: self.chain_key,
            signing_pub: self.signing_pub,
        }
    }

    pub fn encrypt(
        &mut self,
        group: GroupId,
        sender: IdentityKey,
        plaintext: &[u8],
    ) -> GroupMessage {
        let (next, mut mk) = kdf_ck(&self.chain_key);
        self.chain_key = next;
        let iteration = self.iteration;
        self.iteration += 1;
        let ad = aad(&group, &sender, self.chain_id, iteration);
        let ciphertext = seal_with_message_key(&mk, &ad, &pad(plaintext, 64));
        mk.zeroize();
        let sig = ed25519_sign(&self.signing_seed, &[ad.as_slice(), &ciphertext].concat());
        GroupMessage {
            group,
            sender,
            chain_id: self.chain_id,
            iteration,
            ciphertext,
            sig,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct RecvChain {
    chain_id: u32,
    iteration: u32,
    chain_key: [u8; 32],
    signing_pub: [u8; 32],
    skipped: VecDeque<(u32, [u8; 32])>,
}

impl Drop for RecvChain {
    fn drop(&mut self) {
        self.chain_key.zeroize();
        for (_, k) in self.skipped.iter_mut() {
            k.zeroize();
        }
    }
}

impl RecvChain {
    fn decrypt(&mut self, m: &GroupMessage) -> Result<Vec<u8>> {
        let ad = aad(&m.group, &m.sender, m.chain_id, m.iteration);
        verify(
            &self.signing_pub,
            &[ad.as_slice(), &m.ciphertext].concat(),
            &m.sig,
        )?;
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
                signing_pub: d.signing_pub,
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

    pub fn remove_group(&mut self, group: &GroupId) {
        self.chains.retain(|(g, _), _| g != group);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_roundtrip_out_of_order() {
        let g = [3u8; 16];
        let alice = [1u8; 32];
        let mut own = OwnSenderKey::generate();
        let mut bob = GroupKeyStore::default();
        bob.add(alice, &own.distribution(g));
        let msgs: Vec<_> = (0..5u8).map(|i| own.encrypt(g, alice, &[i])).collect();
        assert_eq!(bob.decrypt(&msgs[4]).unwrap(), vec![4]);
        assert_eq!(bob.decrypt(&msgs[1]).unwrap(), vec![1]);
        assert!(bob.decrypt(&msgs[1]).is_err(), "replay");
        let mut forged = own.encrypt(g, alice, b"evil");
        forged.ciphertext[0] ^= 1;
        assert!(bob.decrypt(&forged).is_err());
        let ok = own.encrypt(g, alice, b"ok");
        assert_eq!(bob.decrypt(&ok).unwrap(), b"ok");
    }

    #[test]
    fn late_joiner_cannot_read_past() {
        let g = [3u8; 16];
        let alice = [1u8; 32];
        let mut own = OwnSenderKey::generate();
        let past = own.encrypt(g, alice, b"secret past");
        let mut carol = GroupKeyStore::default();
        carol.add(alice, &own.distribution(g));
        assert!(carol.decrypt(&past).is_err());
        let now = own.encrypt(g, alice, b"now");
        assert_eq!(carol.decrypt(&now).unwrap(), b"now");
    }

    #[test]
    fn redistribution_cannot_rewind() {
        let g = [3u8; 16];
        let alice = [1u8; 32];
        let mut own = OwnSenderKey::generate();
        let d0 = own.distribution(g);
        let mut bob = GroupKeyStore::default();
        bob.add(alice, &d0);
        let m = own.encrypt(g, alice, b"a");
        bob.decrypt(&m).unwrap();
        bob.add(alice, &d0);
        assert!(bob.decrypt(&m).is_err());
    }

    #[test]
    fn associated_data_binds_every_field() {
        let base = aad(&[1; 16], &[2; 32], 3, 4);
        assert_eq!(base.len(), 15 + 16 + 32 + 4 + 4);
        assert!(base.starts_with(b"hearth-group-v1"));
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
            bob.add(alice, &own.distribution(g));
            bob.decrypt(&own.encrypt(g, alice, b"0")).unwrap();
            // the chain is at 1: a message `ahead` further skips that many keys
            for _ in 0..ahead {
                own.encrypt(g, alice, b"skipped");
            }
            let r = bob.decrypt(&own.encrypt(g, alice, b"far"));
            assert_eq!(r.is_ok(), ok, "ahead {ahead}");
        }
        // exactly MAX_SKIPPED stored keys: the oldest still opens
        let mut own = OwnSenderKey::generate();
        let mut bob = GroupKeyStore::default();
        bob.add(alice, &own.distribution(g));
        let msgs: Vec<_> = (0..=MAX_SKIPPED)
            .map(|_| own.encrypt(g, alice, b"m"))
            .collect();
        bob.decrypt(&msgs[MAX_SKIPPED]).unwrap();
        assert_eq!(bob.decrypt(&msgs[0]).unwrap(), b"m");
        // one more: the oldest is gone
        let mut own = OwnSenderKey::generate();
        let mut bob = GroupKeyStore::default();
        bob.add(alice, &own.distribution(g));
        let msgs: Vec<_> = (0..=MAX_SKIPPED + 1)
            .map(|_| own.encrypt(g, alice, b"m"))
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
        bob.add(alice, &first.distribution(g));
        bob.add(alice, &second.distribution(g));
        assert!(bob.has(&g, &alice));
        second.encrypt(g, alice, b"advance");
        bob.add(alice, &second.distribution(g));
        assert_eq!(bob.decrypt(&first.encrypt(g, alice, b"1")).unwrap(), b"1");
        assert_eq!(bob.decrypt(&second.encrypt(g, alice, b"2")).unwrap(), b"2");
    }

    #[test]
    fn removed_members_and_groups_are_forgotten() {
        let (g, h) = ([3u8; 16], [4u8; 16]);
        let (alice, carol) = ([1u8; 32], [5u8; 32]);
        let mut keys: Vec<OwnSenderKey> = (0..3).map(|_| OwnSenderKey::generate()).collect();
        let mut bob = GroupKeyStore::default();
        bob.add(alice, &keys[0].distribution(g));
        bob.add(carol, &keys[1].distribution(g));
        bob.add(alice, &keys[2].distribution(h));
        bob.remove_member(&g, &alice);
        assert!(!bob.has(&g, &alice));
        assert_eq!(
            bob.decrypt(&keys[0].encrypt(g, alice, b"x")),
            Err(CryptoError::NoSession)
        );
        assert_eq!(bob.decrypt(&keys[1].encrypt(g, carol, b"c")).unwrap(), b"c");
        bob.remove_group(&g);
        assert!(!bob.has(&g, &carol));
        assert_eq!(bob.decrypt(&keys[2].encrypt(h, alice, b"h")).unwrap(), b"h");
    }
}
