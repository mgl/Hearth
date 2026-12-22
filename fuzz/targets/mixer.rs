//! The audio of a call as peers send it: real packets lost, repeated,
//! reordered and altered, and packets that are nothing of the kind.
#![no_main]

use arbitrary::Arbitrary;
use hearth_voice::FRAME;
use hearth_voice::pipeline::{Mixer, VoiceEncoder};
use libfuzzer_sys::fuzz_target;
use std::sync::LazyLock;

/// Packets of a talker, redundancy included, of 20, 40 and 60 ms.
static PACKETS: LazyLock<Vec<Vec<u8>>> = LazyLock::new(|| {
    let mut enc = VoiceEncoder::new().unwrap().0;
    let mut packets = Vec::new();
    for n in 0..180 {
        enc.set_packet_frames(n / 60 + 1);
        let pcm = std::array::from_fn(|i| (((n * FRAME + i) as f32 * 0.03).sin()) * 0.3);
        if let Some((p, _)) = enc.process(&pcm, true, 20).unwrap() {
            packets.push(p.to_vec());
        }
    }
    packets
});

#[derive(Arbitrary, Debug)]
enum Op<'a> {
    Voice {
        from: bool,
        skip: i8,
        packet: u8,
        alter: Option<(u16, u8)>,
    },
    Raw {
        from: bool,
        counter: u64,
        payload: &'a [u8],
    },
    Mix {
        frames: u8,
        deaf: bool,
    },
}

fuzz_target!(|ops: Vec<Op>| {
    let mut mixer = Mixer::new(|_| 5).unwrap();
    let mut counter = [1u64 << 32; 2];
    let mut out = [0f32; FRAME];
    for op in ops.into_iter().take(32) {
        match op {
            Op::Voice {
                from,
                skip,
                packet,
                alter,
            } => {
                let mut payload = PACKETS[usize::from(packet) % PACKETS.len()].clone();
                if let Some((at, mask)) = alter {
                    let at = usize::from(at) % payload.len();
                    payload[at] ^= mask;
                }
                let c = &mut counter[usize::from(from)];
                *c = c.wrapping_add_signed(skip.into());
                mixer.push(from, *c, payload);
            }
            Op::Raw {
                from,
                counter,
                payload,
            } => mixer.push(from, counter, payload.to_vec()),
            Op::Mix { frames, deaf } => {
                for _ in 0..frames % 16 {
                    mixer.mix(&mut out, deaf);
                    assert!(out.iter().all(|s| s.abs() <= 1.0), "not audio");
                }
            }
        }
    }
    assert!(mixer.loss_pct() <= 100);
});
