//! Call media encryption: AES-256-GCM per (sender, epoch) key, 64-bit counter
//! nonces, sliding-window replay protection. Each participant generates its own
//! random media key per epoch and sends it E2E to the other participants. Its
//! voice, its video and the sound of its screen each have a key derived from
//! that one, and their own counter: for a voice or a sound, it tells the place
//! of a packet in time. So that it does for both versions of a voice
//! ([`Version`]), each has its own key too; those of a video share one.
//!
//! All the participants hold that key, so it proves a packet comes from one of
//! them, not from which. In a call of more than two, a packet also carries a
//! proof for each of the others: the start of an HMAC of the packet, under a
//! key that only the sender and that one have. Someone in the call who makes a
//! packet in the name of another has to guess it, one chance in 2^32 for each
//! packet sent.

use crate::identity::IdentityKey;
use crate::prims::{Aead, MacKey, hkdf, random, same, sha256};
use crate::replay::ReplayWindow;
use crate::{CryptoError, Result};
use clos_proto::media::{HEADER_LEN, MAX_PROOFS, MediaHeader, MediaKind, PROOF_LEN, Version};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// What a derived key is for: the kinds of packets it may seal, and how many
/// packets back a late one is still taken (a second of video, more than what
/// is asked for again).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Use {
    Voice,
    LightVoice,
    Video,
    /// Of a shared screen.
    Sound,
    LightSound,
}

impl Use {
    const ALL: [Self; 5] = [
        Self::Voice,
        Self::LightVoice,
        Self::Video,
        Self::Sound,
        Self::LightSound,
    ];

    fn context(self) -> &'static [u8] {
        match self {
            Self::Voice => b"hearth-media-v1",
            Self::LightVoice => b"hearth-light-media-v1",
            Self::Video => b"hearth-video-v1",
            Self::Sound => b"hearth-sound-v1",
            Self::LightSound => b"hearth-light-sound-v1",
        }
    }
    /// The one for these packets.
    fn of(kind: MediaKind, version: Version) -> Self {
        match (kind, version.is_light()) {
            (MediaKind::Voice, false) => Self::Voice,
            (MediaKind::Voice, true) => Self::LightVoice,
            (MediaKind::Video | MediaKind::Control, _) => Self::Video,
            (MediaKind::Sound, false) => Self::Sound,
            (MediaKind::Sound, true) => Self::LightSound,
        }
    }
    fn window(self) -> u64 {
        match self {
            Self::Video => 1024,
            _ => 128,
        }
    }
}

/// Our key of an epoch, and what proves to each of the others that a packet
/// is ours. None are needed for a single other: it knows what it did not send.
#[derive(zeroize::ZeroizeOnDrop)]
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
#[derive(Clone, Serialize, Deserialize, zeroize::ZeroizeOnDrop)]
pub struct MediaKey {
    pub secret: [u8; 32],
    pub proof: Option<ProofKey>,
}

/// Checks the proof at `place` among the `of` that end each packet.
#[derive(Clone, Serialize, Deserialize, zeroize::ZeroizeOnDrop)]
pub struct ProofKey {
    pub key: [u8; 32],
    #[zeroize(skip)]
    pub place: u8,
    #[zeroize(skip)]
    pub of: u8,
}

/// Whether it has a proof key, and no key.
impl std::fmt::Debug for MediaKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "MediaKey(.., {:?})", self.proof)
    }
}

/// Its place, and no key.
impl std::fmt::Debug for ProofKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ProofKey(.., {} of {})", self.place, self.of)
    }
}

impl PartialEq for MediaKey {
    fn eq(&self, other: &Self) -> bool {
        same(&self.secret, &other.secret) && self.proof == other.proof
    }
}

impl Eq for MediaKey {}

impl PartialEq for ProofKey {
    fn eq(&self, other: &Self) -> bool {
        same(&self.key, &other.key) && (self.place, self.of) == (other.place, other.of)
    }
}

impl Eq for ProofKey {}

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

/// The counter of a packet that starts at frame `at`: never before `counter`,
/// the one after the last packet.
fn not_before(counter: u64, at: u64) -> u64 {
    counter.max(at)
}

/// The counter of a packet of `frames` frames; `counter` is then past it.
fn count(counter: &mut u64, frames: u64) -> u64 {
    let of_packet = *counter;
    *counter += frames.max(1);
    of_packet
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

    /// The sender of the light version of our voice.
    pub fn light_voice(me: &IdentityKey, epoch: u32, key: &OwnKey) -> Self {
        Self::with(me, epoch, key, Use::LightVoice)
    }

    /// The sender of our video, and of what we tell about videos.
    pub fn video(me: &IdentityKey, epoch: u32, key: &OwnKey) -> Self {
        Self::with(me, epoch, key, Use::Video)
    }

    /// The sender of the sound of our screen.
    pub fn sound(me: &IdentityKey, epoch: u32, key: &OwnKey) -> Self {
        Self::with(me, epoch, key, Use::Sound)
    }

    /// The sender of the light version of that sound.
    pub fn light_sound(me: &IdentityKey, epoch: u32, key: &OwnKey) -> Self {
        Self::with(me, epoch, key, Use::LightSound)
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
        let version = match self.of {
            Use::LightVoice | Use::LightSound => Version::Light,
            _ => Version::Only,
        };
        self.seal_audio(version, frame, frames, out)
    }

    /// Seal a packet of voice or sound that starts at frame `at` of its
    /// timeline, which the two versions share, so that who goes from one to
    /// the other goes on at the same place. Never before the last one sealed.
    pub fn seal_at(
        &mut self,
        (version, at): (Version, u64),
        frame: &[u8],
        frames: u64,
        out: &mut Vec<u8>,
    ) {
        self.counter = not_before(self.counter, at);
        self.seal_audio(version, frame, frames, out)
    }

    fn seal_audio(&mut self, version: Version, frame: &[u8], frames: u64, out: &mut Vec<u8>) {
        let kind = match self.of {
            Use::Sound | Use::LightSound => MediaKind::Sound,
            _ => MediaKind::Voice,
        };
        self.seal_kind((kind, version), frame, frames, out)
    }

    /// The first frame that [`Self::seal_at`] takes as it is.
    pub fn next(&self) -> u64 {
        self.counter
    }

    /// Seal a packet of another kind, with a [`Self::video`] sender.
    pub fn seal_as(&mut self, what: (MediaKind, Version), body: &[u8], out: &mut Vec<u8>) {
        self.seal_kind(what, body, 1, out)
    }

    fn seal_kind(
        &mut self,
        (kind, version): (MediaKind, Version),
        frame: &[u8],
        frames: u64,
        out: &mut Vec<u8>,
    ) {
        assert!(
            self.of == Use::of(kind, version),
            "{kind:?}, {version:?} with the key for {:?}",
            self.of
        );
        out.clear();
        let h = MediaHeader {
            kind,
            version,
            epoch: self.epoch,
            sender: self.tag,
            counter: count(&mut self.counter, frames),
        };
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
        if !same(given, &ours) {
            return Err(CryptoError::BadSignature);
        }
        Ok(pkt)
    }
}

pub struct OpenedFrame {
    pub kind: MediaKind,
    pub version: Version,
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
        let keys = Use::ALL.map(|of| (of, derive(&sender, epoch, &key.secret, of)));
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

    /// Forget the keys of `sender` for other epochs than this one.
    pub fn keep_only(&mut self, sender: &IdentityKey, epoch: u32) {
        self.keys
            .retain(|(_, e), k| &k.identity != sender || *e == epoch);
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
            .filter(|k| k.of == Use::of(h.kind, h.version))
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
            version: h.version,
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
    #[test]
    fn what_is_printed_of_a_key_has_no_key() {
        let own = OwnKey {
            secret: [0xab; 32],
            proofs: vec![[0xcd; 32]; 3],
        };
        let given = own.given_to(1);
        let printed = format!("{given:?}");
        assert_eq!(printed, "MediaKey(.., Some(ProofKey(.., 1 of 3)))");
        assert_eq!(
            format!("{:?}", OwnKey::new(1).given_to(0)),
            "MediaKey(.., None)"
        );
        assert_eq!(given, own.given_to(1));
        let mut other = given.clone();
        other.secret[31] ^= 1;
        assert_ne!(other, given);
        let changes: [fn(&mut ProofKey); 3] = [|p| p.key[0] ^= 1, |p| p.place = 2, |p| p.of = 4];
        for change in changes {
            let mut other = given.clone();
            change(other.proof.as_mut().unwrap());
            assert_ne!(other, given);
        }
        assert_ne!(own.given_to(5), given, "with no proof");
    }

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
                video.seal_as((kind, Version::Only), b"I resign", &mut p);
                assert!(others[1].open(&p).is_err());
            }
            let others_of = [
                MediaSender::sound,
                MediaSender::light_voice,
                MediaSender::light_sound,
            ];
            for of in others_of {
                of(&alice, 1, &forged).seal(b"I resign", &mut p);
                assert!(others[1].open(&p).is_err());
            }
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
            let frame = [7; clos_proto::media::MAX_FRAME];
            for (i, rx) in others.iter_mut().enumerate() {
                tx.seal(&frame, &mut p);
                assert!(p.len() <= clos_proto::media::MAX_MEDIA_PACKET);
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
        assert_eq!(rx.keys.len(), Use::ALL.len());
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
        let (other, theirs) = (random(), OwnKey::new(1));
        rx.add_key(other, 1, &theirs.given_to(0));
        rx.keep_only(&me, 2);
        assert!(rx.open(&pkts[197]).is_err(), "epoch 1 forgotten");
        tx2.seal(b"still", &mut out);
        assert_eq!(rx.open(&out).unwrap().payload, b"still");
        MediaSender::new(&other, 1, &theirs).seal(b"mine", &mut out);
        assert_eq!(rx.open(&out).unwrap().sender, other);
        rx.add_key(me, 1, &key.given_to(0));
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
        video.seal_as((MediaKind::Video, Version::Only), b"same", &mut b);
        video.seal_as((MediaKind::Control, Version::Only), b"same", &mut c);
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
        video.seal_as((MediaKind::Video, Version::Only), b"late", &mut late);
        for _ in 0..1023 {
            video.seal_as((MediaKind::Video, Version::Only), b"", &mut b);
        }
        rx.open(&b).unwrap();
        assert_eq!(rx.open(&late).unwrap().payload, b"late");
        assert!(rx.open(&late).is_err());
        rx.remove_sender(&me);
        video.seal_as((MediaKind::Video, Version::Only), b"", &mut b);
        assert!(rx.open(&b).is_err(), "both keys are gone");
    }

    #[test]
    fn two_versions_share_a_timeline() {
        let (me, key) = (random(), OwnKey::new(1));
        let mut rx = MediaReceiver::default();
        rx.add_key(me, 1, &key.given_to(0));
        let mut p = Vec::new();
        type New = fn(&IdentityKey, u32, &OwnKey) -> MediaSender;
        let all: [(New, New, MediaKind); 2] = [
            (MediaSender::new, MediaSender::light_voice, MediaKind::Voice),
            (
                MediaSender::sound,
                MediaSender::light_sound,
                MediaKind::Sound,
            ),
        ];
        for (full, light, kind) in all {
            let (mut full, mut light) = (full(&me, 1, &key), light(&me, 1, &key));
            let mut opened = |s: &mut MediaSender, version, at, frames| {
                s.seal_at((version, at), b"same", frames, &mut p);
                let f = rx.open(&p).unwrap();
                assert_eq!((f.kind, f.version), (kind, version));
                // the relay cannot pass one version for another
                let as_is = p[0];
                p[0] = clos_proto::media::kind_byte(kind, Version::Only);
                assert!(as_is == p[0] || rx.open(&p).is_err());
                f.counter
            };
            assert_eq!(opened(&mut full, Version::Only, 0, 1), 0);
            assert_eq!(opened(&mut full, Version::Full, 1, 1), 1);
            assert_eq!(opened(&mut light, Version::Light, 1, 3), 1);
            assert_eq!(opened(&mut light, Version::Light, 4, 3), 4);
            assert_eq!(opened(&mut full, Version::Full, 9, 2), 9);
            assert_eq!(full.next(), 11);
            // the same number twice would be the same nonce
            assert_eq!(opened(&mut full, Version::Full, 9, 1), 11);
        }
        // those of a video share a counter
        let mut video = MediaSender::video(&me, 1, &key);
        for (n, version) in [Version::Full, Version::Light].into_iter().enumerate() {
            video.seal_as((MediaKind::Video, version), b"piece", &mut p);
            let f = rx.open(&p).unwrap();
            assert_eq!((f.counter, f.version), (n as u64, version));
        }
    }

    #[test]
    #[should_panic(expected = "with the key for Voice")]
    fn a_voice_key_seals_no_video() {
        let mut tx = MediaSender::new(&random(), 1, &OwnKey::new(1));
        tx.seal_as((MediaKind::Video, Version::Only), b"", &mut Vec::new());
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
