//! Call media encryption: AES-256-GCM per (sender, epoch) key, 64-bit counter
//! nonces, sliding-window replay protection. Each participant generates its own
//! random media key per epoch and sends it E2E to the other participants.

use crate::identity::IdentityKey;
use crate::prims::{Aead, hkdf};
use crate::{CryptoError, Result};
use hearth_proto::media::{HEADER_LEN, MediaHeader};
use std::collections::HashMap;

/// The AES key, and the tag that names it in the packets: it changes with the
/// key, and tells the relay nothing about whose it is.
fn derive(identity: &IdentityKey, epoch: u32, key: &[u8; 32]) -> ([u8; 8], Aead) {
    let mut k = [0u8; 40];
    hkdf(
        identity,
        key,
        &[b"hearth-media-v1".as_slice(), &epoch.to_be_bytes()].concat(),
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
    pub epoch: u32,
    tag: [u8; 8],
    aead: Aead,
    counter: u64,
}

impl MediaSender {
    pub fn new(me: &IdentityKey, epoch: u32, key: &[u8; 32]) -> Self {
        let (tag, aead) = derive(me, epoch, key);
        Self {
            epoch,
            tag,
            aead,
            counter: 0,
        }
    }

    /// Seal one encoded audio frame into `out` (cleared first). Zero allocations
    /// when `out` has enough capacity.
    pub fn seal(&mut self, frame: &[u8], out: &mut Vec<u8>) {
        self.seal_frames(frame, 1, out)
    }

    /// Seal a packet holding `frames` 20 ms frames: the counter (and nonce)
    /// advances by that much, so receivers place it on the audio timeline.
    pub fn seal_frames(&mut self, frame: &[u8], frames: u64, out: &mut Vec<u8>) {
        out.clear();
        let h = MediaHeader {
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
    }
}

/// 128-packet sliding replay window.
#[derive(Default)]
struct ReplayWindow {
    top: Option<u64>,
    bits: u128,
}

impl ReplayWindow {
    fn check(&self, c: u64) -> bool {
        match self.top {
            None => true,
            Some(t) if c > t => true,
            Some(t) => {
                let d = t - c;
                d < 128 && self.bits & (1u128 << d) == 0
            }
        }
    }
    fn mark(&mut self, c: u64) {
        match self.top {
            None => {
                self.top = Some(c);
                self.bits = 1;
            }
            Some(t) if c > t => {
                let s = c - t;
                self.bits = if s >= 128 { 0 } else { self.bits << s };
                self.bits |= 1;
                self.top = Some(c);
            }
            Some(t) => self.bits |= 1u128 << (t - c),
        }
    }
}

struct RecvKey {
    identity: IdentityKey,
    aead: Aead,
    window: ReplayWindow,
}

pub struct OpenedFrame {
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
    pub fn add_key(&mut self, sender: IdentityKey, epoch: u32, key: &[u8; 32]) {
        let (tag, aead) = derive(&sender, epoch, key);
        // keep the two most recent epochs for a smooth key transition
        self.keys.retain(|(t, e), k| {
            k.identity != sender
                || (*t, *e) == (tag, epoch)
                || (*e != epoch && e.wrapping_add(1) >= epoch)
        });
        self.keys.entry((tag, epoch)).or_insert_with(|| RecvKey {
            identity: sender,
            aead,
            window: ReplayWindow::default(),
        });
    }

    pub fn remove_sender(&mut self, sender: &IdentityKey) {
        self.keys.retain(|_, k| &k.identity != sender);
    }

    pub fn clear(&mut self) {
        self.keys.clear();
    }

    pub fn open(&mut self, pkt: &[u8]) -> Result<OpenedFrame> {
        let (h, aad, ct) = MediaHeader::parse(pkt).map_err(|_| CryptoError::Malformed)?;
        let k = self
            .keys
            .get_mut(&(h.sender, h.epoch))
            .ok_or(CryptoError::NoSession)?;
        if !k.window.check(h.counter) {
            return Err(CryptoError::Duplicate);
        }
        let payload = k.aead.open_to_vec(nonce(h.epoch, h.counter), aad, ct)?;
        k.window.mark(h.counter);
        Ok(OpenedFrame {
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

    #[test]
    fn a_new_key_leaves_those_of_others_and_what_was_received() {
        let mut rx = MediaReceiver::default();
        let mut packets = Vec::new();
        for _ in 0..2 {
            let (member, key) = (crate::prims::random(), crate::prims::random());
            let mut packet = Vec::new();
            MediaSender::new(&member, 1, &key).seal(b"voice", &mut packet);
            rx.add_key(member, 1, &key);
            packets.push((member, key, packet));
        }
        for (member, key, packet) in packets {
            assert_eq!(rx.open(&packet).unwrap().sender, member);
            rx.add_key(member, 1, &key);
            assert!(rx.open(&packet).is_err(), "replay, its key given twice");
        }
    }

    #[test]
    fn media_roundtrip_replay_and_rekey() {
        let me = [9u8; 32];
        let key = crate::prims::random::<32>();
        let mut tx = MediaSender::new(&me, 1, &key);
        let mut rx = MediaReceiver::default();
        rx.add_key(me, 1, &key);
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
        let key2 = crate::prims::random::<32>();
        let mut tx2 = MediaSender::new(&me, 2, &key2);
        rx.add_key(me, 2, &key2);
        tx2.seal(b"epoch2", &mut out);
        assert_eq!(rx.open(&out).unwrap().payload, b"epoch2");
        assert_eq!(
            rx.open(&pkts[198]).unwrap().epoch,
            1,
            "previous epoch still accepted"
        );
        rx.add_key(me, 3, &key2);
        assert!(
            rx.open(&pkts[197]).is_err(),
            "epoch 1 dropped after epoch 3"
        );
    }

    #[test]
    fn replay_window_edges() {
        let mut w = ReplayWindow::default();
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
        let key = crate::prims::random::<32>();
        let mut rx = MediaReceiver::default();
        rx.add_key(alice, 1, &key);
        rx.add_key(bob, 1, &key);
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
