//! Call media encryption: AES-256-GCM per (sender, epoch) key, 64-bit counter
//! nonces, sliding-window replay protection. Each participant generates its own
//! random media key per epoch and sends it E2E to the other participants. Its
//! voice, its video and the sound of its screen each have a key derived from
//! that one, and their own counter: for a voice or a sound, it tells the place
//! of a packet in time.
//!
//! All the participants hold that key, so it proves a packet comes from one of
//! them, not from which. In a call of more than two, a packet also carries a
//! proof for each of the others: the start of an HMAC of the packet, under a
//! key that only the sender and that one have. Someone in the call who makes a
//! packet in the name of another has to guess it, one chance in 2^32 for each
//! packet sent.

use crate::identity::IdentityKey;
use crate::prims::{Aead, MacKey, hkdf, random, sha256};
use crate::{CryptoError, Result};
use hearth_proto::media::{HEADER_LEN, MAX_PROOFS, MediaHeader, MediaKind, PROOF_LEN};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// What a derived key is for: the kinds of packets it may seal, and how many
/// packets back a late one is still taken (a second of video, more than what
/// is asked for again).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Use {
    Voice,
    Video,
    /// Of a shared screen.
    Sound,
}

impl Use {
    fn context(self) -> &'static [u8] {
        match self {
            Use::Voice => b"hearth-media-v1",
            Use::Video => b"hearth-video-v1",
            Use::Sound => b"hearth-sound-v1",
        }
    }
    fn allows(self, kind: MediaKind) -> bool {
        self == match kind {
            MediaKind::Voice => Use::Voice,
            MediaKind::Video | MediaKind::Control => Use::Video,
            MediaKind::Sound => Use::Sound,
        }
    }
    fn window(self) -> u64 {
        match self {
            Use::Voice | Use::Sound => 128,
            Use::Video => 1024,
        }
    }
}

/// Our key of an epoch, and what proves to each of the others that a packet
/// is ours. None are needed for a single other: it knows what it did not send.
pub struct OwnKey {
    pub secret: [u8; 32],
    pub proofs: Vec<[u8; 32]>,
}

impl OwnKey {
    /// A new key for `others` participants, [`MAX_PROOFS`] at most.
    pub fn new(others: usize) -> Self {
        assert!(others <= MAX_PROOFS, "{others} others in a call");
        let proofs = if others > 1 { others } else { 0 };
        Self {
            secret: random(),
            proofs: (0..proofs).map(|_| random()).collect(),
        }
    }

    /// What to give to participant number `place`, and to no one else.
    pub fn given_to(&self, place: usize) -> MediaKey {
        MediaKey {
            secret: self.secret,
            proof: self.proofs.get(place).map(|key| ProofKey {
                key: *key,
                place: place as u8,
                of: self.proofs.len() as u8,
            }),
        }
    }
}

/// The key of a participant for an epoch, as one of the others gets it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaKey {
    pub secret: [u8; 32],
    pub proof: Option<ProofKey>,
}

/// Checks the proof at `place` among the `of` that end each packet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProofKey {
    pub key: [u8; 32],
    pub place: u8,
    pub of: u8,
}

impl ProofKey {
    fn valid(&self) -> bool {
        self.place < self.of && self.of as usize <= MAX_PROOFS
    }
}

/// `digest` is the hash of all that comes before the proofs. A hash, not the
/// AES-GCM tag: who has the AES key can make another packet with the same tag.
fn proof(key: &MacKey, digest: &[u8; 32]) -> [u8; PROOF_LEN] {
    *key.sign(digest).first_chunk().unwrap()
}

/// The AES key, and the tag that names it in the packets: it changes with the
/// key, and tells the relay nothing about whose it is.
fn derive(identity: &IdentityKey, epoch: u32, key: &[u8; 32], of: Use) -> ([u8; 8], Aead) {
    let mut k = [0u8; 40];
    hkdf(
        identity,
        key,
        &[of.context(), &epoch.to_be_bytes()].concat(),
        &mut k,
    );
    let (tag, aes) = k.split_first_chunk().unwrap();
    let derived = (*tag, Aead::new(aes.try_into().unwrap()));
    zeroize::Zeroize::zeroize(&mut k);
    derived
}

fn nonce(epoch: u32, counter: u64) -> [u8; 12] {
    let mut n = [0u8; 12];
    n[..4].copy_from_slice(&epoch.to_be_bytes());
    n[4..].copy_from_slice(&counter.to_be_bytes());
    n
}

pub struct MediaSender {
    of: Use,
    pub epoch: u32,
    tag: [u8; 8],
    aead: Aead,
    proofs: Vec<MacKey>,
    counter: u64,
}

impl MediaSender {
    pub fn new(me: &IdentityKey, epoch: u32, key: &OwnKey) -> Self {
        Self::with(me, epoch, key, Use::Voice)
    }

    /// The sender of our video, and of what we tell about videos.
    pub fn video(me: &IdentityKey, epoch: u32, key: &OwnKey) -> Self {
        Self::with(me, epoch, key, Use::Video)
    }

    /// The sender of the sound of our screen.
    pub fn sound(me: &IdentityKey, epoch: u32, key: &OwnKey) -> Self {
        Self::with(me, epoch, key, Use::Sound)
    }

    fn with(me: &IdentityKey, epoch: u32, key: &OwnKey, of: Use) -> Self {
        let (tag, aead) = derive(me, epoch, &key.secret, of);
        Self {
            of,
            epoch,
            tag,
            aead,
            proofs: key.proofs.iter().map(MacKey::new).collect(),
            counter: 0,
        }
    }

    /// Bytes of proofs in each packet.
    pub fn proof_bytes(&self) -> usize {
        self.proofs.len() * PROOF_LEN
    }

    /// Seal one encoded audio frame into `out` (cleared first). Zero allocations
    /// when `out` has enough capacity.
    pub fn seal(&mut self, frame: &[u8], out: &mut Vec<u8>) {
        self.seal_frames(frame, 1, out)
    }

    /// Seal a packet holding `frames` 20 ms frames: the counter (and nonce)
    /// advances by that much, so receivers place it on the audio timeline.
    pub fn seal_frames(&mut self, frame: &[u8], frames: u64, out: &mut Vec<u8>) {
        let kind = match self.of {
            Use::Sound => MediaKind::Sound,
            _ => MediaKind::Voice,
        };
        self.seal_kind(kind, frame, frames, out)
    }

    /// Seal a packet of another kind, with a [`Self::video`] sender.
    pub fn seal_as(&mut self, kind: MediaKind, body: &[u8], out: &mut Vec<u8>) {
        self.seal_kind(kind, body, 1, out)
    }

    fn seal_kind(&mut self, kind: MediaKind, frame: &[u8], frames: u64, out: &mut Vec<u8>) {
        assert!(
            self.of.allows(kind),
            "{kind:?} with the key for {:?}",
            self.of
        );
        out.clear();
        let h = MediaHeader {
            kind,
            epoch: self.epoch,
            sender: self.tag,
            counter: self.counter,
        };
        self.counter += frames.max(1);
        h.write(out);
        out.extend_from_slice(frame);
        let mut body = out.split_off(HEADER_LEN);
        self.aead
            .seal(nonce(h.epoch, h.counter), &out[..HEADER_LEN], &mut body);
        out.extend_from_slice(&body);
        if !self.proofs.is_empty() {
            let digest = sha256(&[out]);
            for key in &self.proofs {
                out.extend_from_slice(&proof(key, &digest));
            }
        }
    }
}

/// Sliding replay window over the last `size` packets: a ring of bits.
struct ReplayWindow {
    top: Option<u64>,
    bits: Box<[u64]>,
}

impl ReplayWindow {
    /// `size` is a multiple of 64.
    fn new(size: u64) -> Self {
        Self {
            top: None,
            bits: vec![0; (size / 64) as usize].into(),
        }
    }
    fn size(&self) -> u64 {
        self.bits.len() as u64 * 64
    }
    fn bit(&self, c: u64) -> (usize, u64) {
        let at = c % self.size();
        ((at / 64) as usize, 1 << (at % 64))
    }
    fn check(&self, c: u64) -> bool {
        let (word, bit) = self.bit(c);
        match self.top {
            None => true,
            Some(t) if c > t => true,
            Some(t) => t - c < self.size() && self.bits[word] & bit == 0,
        }
    }
    fn mark(&mut self, c: u64) {
        if let Some(t) = self.top.filter(|t| c > *t) {
            if c - t >= self.size() {
                self.bits.fill(0);
            } else {
                for skipped in t + 1..c {
                    let (word, bit) = self.bit(skipped);
                    self.bits[word] &= !bit;
                }
            }
        }
        self.top = self.top.max(Some(c));
        let (word, bit) = self.bit(c);
        self.bits[word] |= bit;
    }
}

/// A [`ProofKey`] in use.
struct Check {
    key: MacKey,
    /// Where our proof is among them, and how long they are, in bytes.
    at: usize,
    len: usize,
}

struct RecvKey {
    of: Use,
    identity: IdentityKey,
    aead: Aead,
    proof: Option<Check>,
    window: ReplayWindow,
}

impl RecvKey {
    /// `pkt` without its proofs, once ours is checked.
    fn proven<'a>(&self, pkt: &'a [u8]) -> Result<&'a [u8]> {
        let Some(p) = &self.proof else {
            return Ok(pkt);
        };
        let end = pkt.len().checked_sub(p.len);
        let (pkt, proofs) = pkt.split_at(end.ok_or(CryptoError::Malformed)?);
        let given = &proofs[p.at..][..PROOF_LEN];
        let ours = proof(&p.key, &sha256(&[pkt]));
        // without a branch on where they differ
        let differ = given.iter().zip(ours).fold(0, |d, (a, b)| d | (a ^ b));
        if differ != 0 {
            return Err(CryptoError::BadSignature);
        }
        Ok(pkt)
    }
}

pub struct OpenedFrame {
    pub kind: MediaKind,
    pub sender: IdentityKey,
    pub epoch: u32,
    pub counter: u64,
    pub payload: Vec<u8>,
}

#[derive(Default)]
pub struct MediaReceiver {
    keys: HashMap<([u8; 8], u32), RecvKey>,
}

impl MediaReceiver {
    /// The key `sender` gave us. One that makes no sense is left out.
    pub fn add_key(&mut self, sender: IdentityKey, epoch: u32, key: &MediaKey) {
        if key.proof.as_ref().is_some_and(|p| !p.valid()) {
            return;
        }
        let keys = [Use::Voice, Use::Video, Use::Sound]
            .map(|of| (of, derive(&sender, epoch, &key.secret, of)));
        // keep the two most recent epochs for a smooth key transition
        let same = keys.each_ref().map(|(_, (tag, _))| *tag);
        self.keys.retain(|(t, e), k| {
            k.identity != sender
                || (*e == epoch && same.contains(t))
                || (*e != epoch && e.wrapping_add(1) >= epoch)
        });
        for (of, (tag, aead)) in keys {
            self.keys.entry((tag, epoch)).or_insert_with(|| RecvKey {
                of,
                identity: sender,
                aead,
                proof: key.proof.as_ref().map(|p| Check {
                    key: MacKey::new(&p.key),
                    at: p.place as usize * PROOF_LEN,
                    len: p.of as usize * PROOF_LEN,
                }),
                window: ReplayWindow::new(of.window()),
            });
        }
    }

    pub fn remove_sender(&mut self, sender: &IdentityKey) {
        self.keys.retain(|_, k| &k.identity != sender);
    }

    pub fn clear(&mut self) {
        self.keys.clear();
    }

    pub fn open(&mut self, pkt: &[u8]) -> Result<OpenedFrame> {
        let (h, ..) = MediaHeader::parse(pkt).map_err(|_| CryptoError::Malformed)?;
        let k = self
            .keys
            .get_mut(&(h.sender, h.epoch))
            .filter(|k| k.of.allows(h.kind))
            .ok_or(CryptoError::NoSession)?;
        if !k.window.check(h.counter) {
            return Err(CryptoError::Duplicate);
        }
        let (aad, ct) = k
            .proven(pkt)?
            .split_at_checked(HEADER_LEN)
            .ok_or(CryptoError::Malformed)?;
        let payload = k.aead.open_to_vec(nonce(h.epoch, h.counter), aad, ct)?;
        k.window.mark(h.counter);
        Ok(OpenedFrame {
            kind: h.kind,
            sender: k.identity,
            epoch: h.epoch,
            counter: h.counter,
            payload,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sender in a call with `n` others, and the receiver of each of them.
    fn call(n: usize) -> (IdentityKey, OwnKey, Vec<MediaReceiver>) {
        let (sender, key) = (random(), OwnKey::new(n));
        let others = (0..n).map(|i| {
            let mut rx = MediaReceiver::default();
            rx.add_key(sender, 1, &key.given_to(i));
            rx
        });
        let others = others.collect();
        (sender, key, others)
    }

    #[test]
    fn a_participant_cannot_pass_for_another() {
        let (alice, key, mut others) = call(3);
        // Mallory has all that Alice gave her, and tries it on the next one
        let hers = key.given_to(0);
        let guess = |proof: [u8; 32]| OwnKey {
            secret: hers.secret,
            proofs: vec![proof; 3],
        };
        let own = hers.proof.clone().unwrap().key;
        for forged in [
            guess(own),
            guess([0; 32]),
            OwnKey {
                secret: hers.secret,
                proofs: vec![],
            },
        ] {
            let mut p = Vec::new();
            MediaSender::new(&alice, 1, &forged).seal(b"I resign", &mut p);
            assert!(others[1].open(&p).is_err());
            let mut video = MediaSender::video(&alice, 1, &forged);
            for kind in [MediaKind::Video, MediaKind::Control] {
                video.seal_as(kind, b"I resign", &mut p);
                assert!(others[1].open(&p).is_err());
            }
            MediaSender::sound(&alice, 1, &forged).seal(b"I resign", &mut p);
            assert!(others[1].open(&p).is_err());
        }
        // nor change what Alice sent and keep its proofs
        let mut tx = MediaSender::new(&alice, 1, &key);
        let (mut real, mut fake) = (Vec::new(), Vec::new());
        tx.seal(b"yes", &mut real);
        MediaSender::new(&alice, 1, &guess(own)).seal(b"no!", &mut fake);
        let proofs = real.len() - 3 * PROOF_LEN;
        fake.truncate(proofs);
        fake.extend_from_slice(&real[proofs..]);
        assert!(others[1].open(&fake).is_err());
        // what was refused takes no place from what Alice sends
        for rx in &mut others {
            assert_eq!(rx.open(&real).unwrap().payload, b"yes");
        }
    }

    #[test]
    fn each_of_the_others_checks_its_own_proof() {
        for n in [2, MAX_PROOFS] {
            let (alice, key, mut others) = call(n);
            let mut tx = MediaSender::new(&alice, 1, &key);
            assert_eq!(tx.proof_bytes(), n * PROOF_LEN);
            let mut p = Vec::new();
            let frame = [7; hearth_proto::media::MAX_FRAME];
            for (i, rx) in others.iter_mut().enumerate() {
                tx.seal(&frame, &mut p);
                assert!(p.len() <= hearth_proto::media::MAX_MEDIA_PACKET);
                let at = p.len() - (n - i) * PROOF_LEN;
                for byte in at..at + PROOF_LEN {
                    let mut bad = p.clone();
                    bad[byte] ^= 1;
                    let refused = rx.open(&bad).err().unwrap();
                    assert!(matches!(refused, CryptoError::BadSignature));
                }
                // two differences do not make up for each other
                let mut bad = p.clone();
                bad[at] ^= 1;
                bad[at + 1] ^= 1;
                assert!(rx.open(&bad).is_err());
                assert_eq!(rx.open(&p).unwrap().payload, frame);
            }
        }
    }

    #[test]
    fn two_need_no_proof() {
        for n in [0, 1] {
            let key = OwnKey::new(n);
            assert_eq!(key.given_to(0).proof, None);
            assert_eq!(MediaSender::new(&random(), 1, &key).proof_bytes(), 0);
        }
    }

    #[test]
    fn proofs_that_make_no_sense_are_refused() {
        let (alice, key, _) = call(2);
        let mut p = Vec::new();
        MediaSender::new(&alice, 1, &key).seal(b"", &mut p);
        let with = |place, of| {
            let mut k = key.given_to(0);
            let proof = k.proof.as_mut().unwrap();
            (proof.place, proof.of) = (place, of);
            let mut rx = MediaReceiver::default();
            rx.add_key(alice, 1, &k);
            rx
        };
        assert!(with(0, 2).open(&p).is_ok());
        let most = MAX_PROOFS as u8;
        for (place, of, taken) in [
            (0, 0, false),
            (2, 2, false),
            (1, 2, true),
            (most - 1, most, true),
            (most, most + 1, false),
            (0, most + 1, false),
        ] {
            let mut rx = with(place, of);
            assert_eq!(rx.keys.is_empty(), !taken, "{place} of {of}");
            // too short for so many proofs, or not where they are
            assert!(rx.open(&p).is_err());
        }
        // proofs that would start inside the header
        let of = (p.len() / PROOF_LEN) as u8;
        assert!(with(0, of).open(&p).is_err());
    }

    #[test]
    fn a_new_key_leaves_those_of_others_and_what_was_received() {
        let mut rx = MediaReceiver::default();
        let mut packets = Vec::new();
        for _ in 0..2 {
            let (member, key) = (random(), OwnKey::new(1));
            let mut packet = Vec::new();
            MediaSender::new(&member, 1, &key).seal(b"voice", &mut packet);
            rx.add_key(member, 1, &key.given_to(0));
            packets.push((member, key, packet));
        }
        for (member, key, packet) in packets {
            assert_eq!(rx.open(&packet).unwrap().sender, member);
            rx.add_key(member, 1, &key.given_to(0));
            assert!(rx.open(&packet).is_err(), "replay, its key given twice");
        }
    }

    #[test]
    fn another_key_for_the_same_epoch_replaces_the_first() {
        let mut rx = MediaReceiver::default();
        let member = random();
        let packets = [(); 2].map(|_| {
            let (key, mut packet) = (OwnKey::new(1), Vec::new());
            MediaSender::new(&member, 1, &key).seal(b"voice", &mut packet);
            rx.add_key(member, 1, &key.given_to(0));
            packet
        });
        assert!(rx.open(&packets[0]).is_err());
        assert_eq!(rx.open(&packets[1]).unwrap().sender, member);
        assert_eq!(rx.keys.len(), 3, "for voice, video and sound");
    }

    #[test]
    fn media_roundtrip_replay_and_rekey() {
        let me = [9u8; 32];
        let key = OwnKey::new(1);
        let mut tx = MediaSender::new(&me, 1, &key);
        let mut rx = MediaReceiver::default();
        rx.add_key(me, 1, &key.given_to(0));
        let mut out = Vec::new();
        let mut pkts = vec![];
        for i in 0..200u8 {
            tx.seal(&[i; 60], &mut out);
            pkts.push(out.clone());
        }
        // reordered delivery inside the window works
        assert_eq!(rx.open(&pkts[5]).unwrap().payload, vec![5; 60]);
        assert_eq!(rx.open(&pkts[3]).unwrap().payload, vec![3; 60]);
        assert!(rx.open(&pkts[3]).is_err(), "replay");
        assert_eq!(rx.open(&pkts[199]).unwrap().counter, 199);
        assert!(rx.open(&pkts[10]).is_err(), "too old");
        let mut bad = pkts[198].clone();
        *bad.last_mut().unwrap() ^= 1;
        assert!(rx.open(&bad).is_err());
        // new epoch
        let key2 = OwnKey::new(1);
        let mut tx2 = MediaSender::new(&me, 2, &key2);
        rx.add_key(me, 2, &key2.given_to(0));
        tx2.seal(b"epoch2", &mut out);
        assert_eq!(rx.open(&out).unwrap().payload, b"epoch2");
        assert_eq!(
            rx.open(&pkts[198]).unwrap().epoch,
            1,
            "previous epoch still accepted"
        );
        rx.add_key(me, 3, &key2.given_to(0));
        assert!(
            rx.open(&pkts[197]).is_err(),
            "epoch 1 dropped after epoch 3"
        );
    }

    #[test]
    fn voice_and_video_have_keys_and_counters_of_their_own() {
        let (me, key) = (random(), OwnKey::new(1));
        let mut rx = MediaReceiver::default();
        rx.add_key(me, 1, &key.given_to(0));
        let (mut voice, mut video) = (
            MediaSender::new(&me, 1, &key),
            MediaSender::video(&me, 1, &key),
        );
        let (mut a, mut b, mut c) = (Vec::new(), Vec::new(), Vec::new());
        voice.seal(b"same", &mut a);
        video.seal_as(MediaKind::Video, b"same", &mut b);
        video.seal_as(MediaKind::Control, b"same", &mut c);
        assert_ne!(a[HEADER_LEN..], b[HEADER_LEN..]);
        // the kind is authenticated, even between those of one key
        let mut other = b.clone();
        other[0] = MediaKind::Control as u8;
        assert!(rx.open(&other).is_err());
        other = a.clone();
        other[0] = MediaKind::Video as u8;
        assert!(rx.open(&other).is_err());
        for (p, kind, counter) in [
            (&a, MediaKind::Voice, 0),
            (&b, MediaKind::Video, 0),
            (&c, MediaKind::Control, 1),
        ] {
            let f = rx.open(p).unwrap();
            assert_eq!((f.kind, f.counter, f.sender), (kind, counter, me));
        }
        // a video packet asked for again may come much later than a voice one
        let mut late = Vec::new();
        video.seal_as(MediaKind::Video, b"late", &mut late);
        for _ in 0..1023 {
            video.seal_as(MediaKind::Video, b"", &mut b);
        }
        rx.open(&b).unwrap();
        assert_eq!(rx.open(&late).unwrap().payload, b"late");
        assert!(rx.open(&late).is_err());
        rx.remove_sender(&me);
        video.seal_as(MediaKind::Video, b"", &mut b);
        assert!(rx.open(&b).is_err(), "both keys are gone");
    }

    #[test]
    #[should_panic(expected = "with the key for Voice")]
    fn a_voice_key_seals_no_video() {
        let mut tx = MediaSender::new(&random(), 1, &OwnKey::new(1));
        tx.seal_as(MediaKind::Video, b"", &mut Vec::new());
    }

    #[test]
    fn the_replay_window_remembers_exactly_what_came() {
        let mut w = ReplayWindow::new(128);
        let mut seen = std::collections::HashSet::new();
        let (mut top, mut noise) = (0u64, 1u32);
        for _ in 0..5_000 {
            noise ^= noise << 13;
            noise ^= noise >> 17;
            noise ^= noise << 5;
            // up to 140 behind the last one, or a little ahead of it
            let c = (top + u64::from(noise % 150)).saturating_sub(140);
            let new = top.saturating_sub(c) < 128 && !seen.contains(&c);
            assert_eq!(w.check(c), new, "{c}, the last one being {top}");
            if new {
                w.mark(c);
                seen.insert(c);
                top = top.max(c);
            }
        }
        assert!(top > 1000, "{top}");
    }

    #[test]
    fn replay_window_edges() {
        let mut w = ReplayWindow::new(128);
        w.mark(200);
        assert!(!w.check(200), "the newest counter again");
        assert!(w.check(201));
        assert!(w.check(73), "127 behind: inside the window");
        assert!(!w.check(72), "128 behind: outside");
        w.mark(202);
        assert!(!w.check(202));
        assert!(!w.check(200), "still marked after the window moved");
        assert!(w.check(201));
        w.mark(201);
        assert!(!w.check(201));
        w.mark(1000);
        assert!(
            !w.check(202),
            "a jump past the window forgets everything older"
        );
        assert!(w.check(999));
    }

    #[test]
    fn senders_are_removed_alone() {
        let (alice, bob) = ([1u8; 32], [2u8; 32]);
        let key = OwnKey::new(1);
        let mut rx = MediaReceiver::default();
        rx.add_key(alice, 1, &key.given_to(0));
        rx.add_key(bob, 1, &key.given_to(0));
        let mut out = Vec::new();
        let (mut ta, mut tb) = (
            MediaSender::new(&alice, 1, &key),
            MediaSender::new(&bob, 1, &key),
        );
        rx.remove_sender(&alice);
        ta.seal(b"a", &mut out);
        assert!(rx.open(&out).is_err());
        tb.seal(b"b", &mut out);
        assert_eq!(rx.open(&out).unwrap().sender, bob);
        rx.clear();
        tb.seal(b"b", &mut out);
        assert!(rx.open(&out).is_err());
    }
}
