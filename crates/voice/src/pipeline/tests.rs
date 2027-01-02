use super::encoder::*;
use super::mixer::*;
use super::stream::*;
use super::*;
use crate::codec::{self, Dred, DredDecoder};
use crate::{FRAME, RATE, ctl};
use std::collections::HashMap;
use std::time::Duration;
use web_time::Instant;

fn tone(t0: usize) -> [f32; FRAME] {
    std::array::from_fn(|i| {
        let t = (t0 + i) as f32 / RATE as f32;
        0.3 * (2.0 * std::f32::consts::PI * 220.0 * t).sin()
    })
}

#[test]
fn each_talker_has_their_volume() {
    let (mut enc, _) = VoiceEncoder::new().unwrap();
    let mut mixer = Mixer::<u8>::new(desktop_complexity).unwrap();
    mixer.gains = HashMap::from([(1, 0.5), (2, 0.0)]);
    let mut loudness = |talker: u8| {
        let (mut out, mut sum) = ([0.0; FRAME], 0.0);
        for i in 0..50 {
            let packet = enc.process(&tone(i * FRAME), true, 0).unwrap();
            if let Some((p, _)) = packet {
                mixer.push(talker, i as u64, p.to_vec());
            }
            mixer.mix(&mut out, false);
            sum += rms(&out);
        }
        mixer.streams.clear();
        sum
    };
    let (half, none, full) = (loudness(1), loudness(2), loudness(3));
    assert!((0.4..0.6).contains(&(half / full)), "{half} {full}");
    assert_eq!(none, 0.0);
}

/// Encoder -> mixer round trip with a lost packet in the middle: audio
/// comes out and the loss is recovered rather than played as a gap.
#[test]
fn round_trip_with_loss() {
    let (mut enc, refused) = VoiceEncoder::new().unwrap();
    assert!(refused.is_empty(), "{refused:?}");
    let mut mixer = Mixer::<u8>::new(desktop_complexity).unwrap();
    let mut out = [0f32; FRAME];
    let mut heard = 0f32;
    let t0 = Instant::now();
    for i in 0..60u64 {
        let now = ms(t0, 20 * i);
        let p = enc
            .process(&tone(i as usize * FRAME), true, 10)
            .unwrap()
            .map(|(p, _)| p.to_vec());
        if let Some(p) = p
            && i != 30
        {
            mixer.push_at(now, 1, i, p);
        }
        mixer.mix_at(now, &mut out, false);
        if i > 10 {
            heard += rms(&out);
        }
    }
    assert!(heard > 1.0, "mixed output too quiet: {heard}");
    assert_eq!(
        mixer.recovered.fec + mixer.recovered.dred + mixer.recovered.concealed,
        1,
        "{:?}",
        mixer.recovered
    );
    assert!(enc.level() > 0.1);
}

/// Packets held back for 120 ms then delivered at once (a stalled
/// thread): nothing is dropped as late, the stall is concealed in place,
/// and the extra delay is recovered in the next pause by skipping silence.
#[test]
fn stall_is_absorbed_not_dropped() {
    let (mut enc, _) = VoiceEncoder::new().unwrap();
    let mut mixer = Mixer::<u8>::new(desktop_complexity).unwrap();
    let mut out = [0f32; FRAME];
    let mut held = Vec::new();
    let mut counter = 0u64;
    let t0 = Instant::now();
    for i in 0..200usize {
        let now = ms(t0, 20 * i as u64);
        // 1.2 s of tone, then a quiet pause (low noise, not DTX silence)
        let pcm: [f32; FRAME] = if !(60..120).contains(&i) {
            tone(i * FRAME)
        } else {
            std::array::from_fn(|j| {
                0.0005 * (((i * FRAME + j) * 7919 % 1000) as f32 / 1000.0 - 0.5)
            })
        };
        if let Some((p, _)) = enc.process(&pcm, true, 0).unwrap() {
            held.push((counter, p.to_vec()));
            counter += 1;
        }
        if !(30..36).contains(&i) {
            for (c, p) in held.drain(..) {
                mixer.push_at(now, 1, c, p);
            }
        }
        mixer.mix_at(now, &mut out, false);
    }
    let r = mixer.recovered;
    assert_eq!(r.late, 0, "{r:?}");
    assert_eq!(r.fec + r.dred, 0, "{r:?}");
    assert!((3..=7).contains(&r.concealed), "{r:?}");
    assert!(r.skipped >= 3, "delay not recovered in the pause: {r:?}");
}

/// The default encoder carries Deep Redundancy, so a burst of losses is
/// rebuilt rather than concealed.
#[test]
fn full_rate_packets_carry_dred() {
    let (mut enc, _) = VoiceEncoder::new().unwrap();
    let mut dred_dec = DredDecoder::new().unwrap();
    let mut dred = Dred::new().unwrap();
    let mut covered = 0;
    for i in 0..100 {
        if let Some((p, _)) = enc.process(&tone(i * FRAME), true, 0).unwrap() {
            covered = dred_dec
                .parse(&mut dred, p, 50 * FRAME as i32, RATE as i32)
                .unwrap_or(0);
        }
    }
    assert!(covered >= 2 * FRAME as i32, "DRED covers {covered} samples");
}

/// DRED coverage of the last packet of `frames` 20 ms frames encoded at
/// `bitrate` on a path losing `loss_pct` %.
fn dred_after(frames: usize, bitrate: u32, loss_pct: u32) -> i32 {
    let (mut enc, _) = VoiceEncoder::new().unwrap();
    enc.set_bitrate(bitrate);
    let mut dred_dec = DredDecoder::new().unwrap();
    let mut dred = Dred::new().unwrap();
    let mut covered = 0;
    for i in 0..frames {
        if let Some((p, _)) = enc.process(&tone(i * FRAME), true, loss_pct).unwrap() {
            covered = dred_dec
                .parse(&mut dred, p, 50 * FRAME as i32, RATE as i32)
                .unwrap_or(0);
        }
    }
    covered
}

/// A call starts at 24 kb/s: on a lossy path, its packets carry Deep
/// Redundancy from the first half second (in-band FEC gives way), and on
/// a clean one they keep FEC and no DRED.
#[test]
fn heavy_loss_brings_dred_from_the_start() {
    let covered = dred_after(25, 24_000, 30);
    assert!(covered >= 2 * FRAME as i32, "DRED covers {covered} samples");
    assert_eq!(dred_after(25, 24_000, 0), 0);
}

#[test]
fn fec_gives_way_to_dred_under_heavy_loss_at_mid_rates() {
    assert!(keep_fec(9, 24_000));
    assert!(!keep_fec(10, 24_000));
    assert!(!keep_fec(10, 20_000));
    assert!(keep_fec(10, 19_999));
    assert!(!keep_fec(10, 31_999));
    assert!(keep_fec(10, 32_000));
}

/// Long packets, one of them lost: 60 ms at clear-speech rates and 120 ms
/// at the lifeline floor. The counter advances by the packet's frames,
/// the receiver plays 20 ms at a time and rebuilds the missing frames.
#[test]
fn long_packets_round_trip_with_loss() {
    for (frames, bitrate) in [(3, 12_000), (MAX_PACKET_FRAMES, MIN_BITRATE)] {
        let (mut enc, _) = VoiceEncoder::new().unwrap();
        enc.set_bitrate(bitrate);
        enc.set_packet_frames(frames);
        let mut mixer = Mixer::<u8>::new(desktop_complexity).unwrap();
        let mut out = [0f32; FRAME];
        let (mut counter, mut packets, mut heard) = (0u64, 0, 0f32);
        let t0 = Instant::now();
        for i in 0..150usize {
            let now = ms(t0, 20 * i as u64);
            if let Some((p, n)) = enc.process(&tone(i * FRAME), true, 20).unwrap() {
                assert_eq!(n, frames);
                assert_eq!(codec::packet_frames(p), frames);
                if packets != 10 {
                    mixer.push_at(now, 1, counter, p.to_vec());
                }
                packets += 1;
                counter += n as u64;
            }
            mixer.mix_at(now, &mut out, false);
            if i > 20 {
                heard += rms(&out);
            }
        }
        assert_eq!(packets, 150 / frames, "{frames} frames");
        let r = mixer.recovered;
        assert!(heard > 20.0, "{frames} frames: output too quiet: {heard}");
        assert_eq!(r.fec + r.dred + r.concealed, frames as u64, "{r:?}");
        assert_eq!(r.late, 0, "{r:?}");
    }
}

// ---- deterministic tests: the clock is injected ----

fn ms(t0: Instant, ms: u64) -> Instant {
    t0 + Duration::from_millis(ms)
}

fn sine(t0: usize, amp: f32) -> [f32; FRAME] {
    std::array::from_fn(|i| {
        let t = (t0 + i) as f32 / RATE as f32;
        amp * (2.0 * std::f32::consts::PI * 220.0 * t).sin()
    })
}

/// Quiet, but not silent enough for DTX.
fn hiss(t0: usize) -> [f32; FRAME] {
    std::array::from_fn(|j| 0.0005 * (((t0 + j) * 7919 % 1000) as f32 / 1000.0 - 0.5))
}

/// One packet per frame of `pcm`, from the default encoder with the
/// loss hint for `loss` %, in-band FEC on or off.
fn encode(pcm: impl IntoIterator<Item = [f32; FRAME]>, loss: u32, fec: bool) -> Vec<Vec<u8>> {
    let (mut enc, _) = VoiceEncoder::new().unwrap();
    enc.loss_pct = loss;
    enc.update_hint();
    enc.enc.set(ctl::INBAND_FEC, i32::from(fec)).unwrap();
    pcm.into_iter()
        .map(|f| enc.process(&f, true, loss).unwrap().unwrap().0.to_vec())
        .collect()
}

fn tones(n: usize) -> Vec<Vec<u8>> {
    encode((0..n).map(|i| sine(i * FRAME, 0.3)), 10, true)
}

/// Real-time playout of 20 ms packets, one push and one pull per 20 ms,
/// `lost` never arriving, at the longest delay (bursts of up to 5 frames
/// are rebuilt): what was played for each frame, and its level.
fn play(packets: &[Vec<u8>], lost: &[usize]) -> (Stream, Vec<(Option<Outcome>, f32)>) {
    let t0 = Instant::now();
    let mut s = Stream::new(7, t0).unwrap();
    s.target = MAX_DELAY;
    let mut dred_dec = DredDecoder::new().unwrap();
    let mut out = [0f32; FRAME];
    let mut played = Vec::new();
    for (i, p) in packets.iter().enumerate() {
        let now = ms(t0, 20 * i as u64);
        if !lost.contains(&i) {
            s.push(i as u64, p.clone(), 1, now);
        }
        if let Some(o) = s.pull(now, &mut dred_dec, &mut out) {
            played.push((Some(o), rms(&out)));
        } else if !played.is_empty() {
            played.push((None, 0.0));
        }
    }
    (s, played)
}

fn outcomes(played: &[(Option<Outcome>, f32)]) -> Vec<Option<Outcome>> {
    played.iter().map(|(o, _)| *o).collect()
}

#[test]
fn packet_budget_fits_a_media_datagram() {
    use hearth_proto::media::{HEADER_LEN, MAX_MEDIA_PACKET, MAX_PROOFS, PROOF_LEN};
    let around = HEADER_LEN + 16 + MAX_PROOFS * PROOF_LEN;
    assert_eq!(MAX_OPUS_BYTES + around, MAX_MEDIA_PACKET);
    // the full rate in the longest packets
    const { assert!(MAX_OPUS_BYTES > MAX_BITRATE as usize / 8 * 120 / 1000) };
}

#[test]
fn rms_of_a_frame() {
    assert!((rms(&[3.0, 4.0]) - 12.5f32.sqrt()).abs() < 1e-6);
    assert!(quiet(&[0.002; 8]) && !quiet(&[0.004; 8]));
}

#[test]
fn loss_hint_follows_the_path() {
    assert_eq!(loss_hint(0, MAX_BITRATE), 15);
    assert_eq!(loss_hint(0, 40_000), 15);
    assert_eq!(loss_hint(0, 39_999), 5);
    assert_eq!(loss_hint(3, MIN_BITRATE), 11);
    assert_eq!(loss_hint(12, MIN_BITRATE), 29);
    assert_eq!(loss_hint(13, MIN_BITRATE), 30);
    assert_eq!(loss_hint(u32::MAX, MIN_BITRATE), 30);
}

#[test]
fn complexity_drops_with_the_number_of_talkers() {
    let c: Vec<i32> = [0, 1, 6, 7, 16, 17, 100]
        .into_iter()
        .map(desktop_complexity)
        .collect();
    assert_eq!(c, [7, 7, 7, 6, 6, 5, 5]);
}

#[test]
fn limiter_is_transparent_then_soft() {
    assert_eq!(limit(0.3), 0.3);
    assert_eq!(limit(-0.5), -0.5);
    let one = 0.5 + 0.5 * 1f32.tanh();
    assert!((limit(1.0) - one).abs() < 1e-6, "{}", limit(1.0));
    assert!((limit(-1.0) + one).abs() < 1e-6);
    assert!(limit(100.0) <= 1.0 && limit(-100.0) >= -1.0);
}

#[test]
fn encoder_level_is_smoothed() {
    let (mut enc, _) = VoiceEncoder::new().unwrap();
    assert_eq!(enc.level(), 0.0);
    enc.process(&[0.5; FRAME], false, 0).unwrap();
    assert!((enc.level() - 0.2).abs() < 1e-6, "{}", enc.level());
    enc.process(&[0.5; FRAME], false, 0).unwrap();
    assert!((enc.level() - 0.32).abs() < 1e-6, "{}", enc.level());
}

#[test]
fn encoder_settings_reach_libopus() {
    const GET: i32 = 1; // OPUS_GET_x = OPUS_SET_x + 1
    let (mut enc, _) = VoiceEncoder::new().unwrap();
    assert_eq!(enc.bitrate(), MAX_BITRATE);
    assert_eq!(enc.enc.get(ctl::PACKET_LOSS_PERC + GET).unwrap(), 15);
    enc.set_bitrate(20_000);
    assert_eq!(enc.bitrate(), 20_000);
    assert_eq!(enc.enc.get(ctl::BITRATE + GET).unwrap(), 20_000);
    // below 40 kb/s the hint falls to its floor
    assert_eq!(enc.enc.get(ctl::PACKET_LOSS_PERC + GET).unwrap(), 5);
    enc.set_bitrate(1);
    assert_eq!(enc.bitrate(), MIN_BITRATE);
    enc.set_bitrate(u32::MAX);
    assert_eq!(enc.bitrate(), MAX_BITRATE);
    assert_eq!(enc.enc.get(ctl::BITRATE + GET).unwrap(), MAX_BITRATE as i32);
    // the observed loss is taken at once
    assert_eq!(enc.enc.get(ctl::INBAND_FEC + GET).unwrap(), 1);
    enc.process(&sine(0, 0.3), true, 10).unwrap();
    assert_eq!(enc.enc.get(ctl::PACKET_LOSS_PERC + GET).unwrap(), 25);
    assert_eq!(enc.enc.get(ctl::INBAND_FEC + GET).unwrap(), 1);
    // under heavy loss at mid rates, FEC gives way to DRED, and comes
    // back with the bitrate
    enc.set_bitrate(24_000);
    assert_eq!(enc.enc.get(ctl::INBAND_FEC + GET).unwrap(), 0);
    enc.set_bitrate(32_000);
    assert_eq!(enc.enc.get(ctl::INBAND_FEC + GET).unwrap(), 1);
}

#[test]
fn packet_length_changes_between_packets() {
    let (mut enc, _) = VoiceEncoder::new().unwrap();
    assert_eq!(enc.packet_frames(), 1);
    enc.set_packet_frames(2);
    assert!(enc.process(&sine(0, 0.3), true, 0).unwrap().is_none());
    assert_eq!(enc.packet_frames(), 2);
    // a request mid-packet waits for the next one
    enc.set_packet_frames(3);
    let (_, n) = enc.process(&sine(FRAME, 0.3), true, 0).unwrap().unwrap();
    assert_eq!((n, enc.packet_frames()), (2, 2));
    // muting drops the frames waiting for a packet
    enc.process(&sine(2 * FRAME, 0.3), true, 0).unwrap();
    enc.process(&sine(3 * FRAME, 0.3), false, 0).unwrap();
    for i in 4..6 {
        assert!(
            enc.process(&sine(i * FRAME, 0.3), true, 0)
                .unwrap()
                .is_none()
        );
    }
    let (_, n) = enc
        .process(&sine(6 * FRAME, 0.3), true, 0)
        .unwrap()
        .unwrap();
    assert_eq!((n, enc.packet_frames()), (3, 3));
}

#[test]
fn buffer_holds_at_most_64_packets() {
    let t0 = Instant::now();
    let mut s = Stream::new(7, t0).unwrap();
    for c in 0..64 {
        assert!(s.push(c, vec![0], 1, t0));
    }
    assert_eq!(s.buf.len(), 64);
    for c in 64..70 {
        s.push(c, vec![0], 1, t0);
    }
    assert_eq!(s.buf.len(), 64);
    assert_eq!(s.buf.keys().next(), Some(&6));
}

#[test]
fn a_counter_near_its_end_is_refused() {
    let p = tones(1).remove(0);
    let t0 = Instant::now();
    let mut out = [0f32; FRAME];
    for (counter, talkers) in [(MAX_COUNTER, 1), (MAX_COUNTER + 1, 0), (u64::MAX, 0)] {
        let mut mixer = Mixer::<u8>::new(desktop_complexity).unwrap();
        mixer.push_at(t0, 1, counter, p.clone());
        mixer.mix_at(ms(t0, 1000), &mut out, false);
        assert_eq!(mixer.streams.len(), talkers, "{counter}");
    }
}

#[test]
fn a_packet_that_starts_in_what_was_played_is_no_sign_of_a_loss() {
    let (mut enc, _) = VoiceEncoder::new().unwrap();
    enc.set_packet_frames(3);
    let frames = (0..3).map(tone).collect::<Vec<_>>();
    let long = frames.iter().find_map(|f| {
        let made = enc.process(f, true, 0).unwrap();
        made.map(|(p, _)| p.to_vec())
    });
    let t0 = Instant::now();
    let mut s = Stream::new(5, t0).unwrap();
    // the two versions of a voice, as it goes from one to the other
    assert!(s.push(0, long.unwrap(), 3, t0));
    assert!(s.push(1, tones(1).remove(0), 1, t0));
    let mut dred = DredDecoder::new().unwrap();
    let mut out = [0.0; FRAME];
    let mut pull = || s.pull(ms(t0, 120), &mut dred, &mut out);
    for _ in 0..3 {
        assert_eq!(pull(), Some(Outcome::Decoded));
    }
    assert_eq!(pull(), Some(Outcome::Underrun));
    assert!(s.buf.is_empty() && s.loss == 0.0);
}

#[test]
fn late_packets_are_refused() {
    let t0 = Instant::now();
    let mut s = Stream::new(7, t0).unwrap();
    s.next = Some(10);
    assert!(!s.push(9, vec![0], 1, t0));
    assert!(s.push(10, vec![0], 1, t0));
}

#[test]
fn delay_grows_with_loss() {
    let mut s = Stream::new(7, Instant::now()).unwrap();
    let mut at = |loss: f32| {
        s.loss = loss;
        s.adapt_delay();
        s.target
    };
    let steps: Vec<usize> = [0.0, 0.01, 0.02, 0.03, 0.05, 0.06, 0.1, 0.12, 0.2, 1.0]
        .into_iter()
        .map(&mut at)
        .collect();
    assert_eq!(steps, [2, 2, 3, 3, 4, 4, 5, 5, 6, 6]);
}

#[test]
fn delay_covers_the_bursts_seen() {
    let mut s = Stream::new(7, Instant::now()).unwrap();
    let mut at = |loss: f32, burst: f32| {
        (s.loss, s.burst) = (loss, burst);
        s.adapt_delay();
        s.target
    };
    // frequent losses in bursts: wait for the packet after one
    assert_eq!(at(0.2, 9.6), 11);
    assert_eq!(at(0.2, 30.0), MAX_BURST_DELAY);
    // short gaps: the delay for the loss
    assert_eq!(at(0.2, 2.0), MAX_DELAY);
    // rare losses: no longer delay for them
    assert_eq!(at(0.03, 9.6), 3);
}

#[test]
fn each_gap_counts_once_in_the_burst_length() {
    let p = tones(40);
    let lost: Vec<usize> = (10..15).chain(25..30).collect();
    let (s, played) = play(&p, &lost);
    assert!(outcomes(&played).contains(&Some(Outcome::Dred)));
    // two gaps of 5 frames: 5, then the larger of 4.5 and 5
    assert_eq!(s.burst, 5.0);
}

#[test]
fn talk_spurt_starts_at_the_delay_or_after_waiting_for_it() {
    let p = tones(2);
    let mut dred_dec = DredDecoder::new().unwrap();
    let mut out = [0f32; FRAME];
    // one packet: waits for the delay (2 frames, 40 ms), not longer
    let t0 = Instant::now();
    let mut s = Stream::new(7, t0).unwrap();
    s.push(0, p[0].clone(), 1, t0);
    assert_eq!(s.queued(), 1);
    assert!(s.pull(ms(t0, 40), &mut dred_dec, &mut out).is_none());
    assert_eq!(
        s.pull(ms(t0, 41), &mut dred_dec, &mut out),
        Some(Outcome::Decoded)
    );
    // two packets: the delay is reached at once
    let mut s = Stream::new(7, t0).unwrap();
    s.push(0, p[0].clone(), 1, t0);
    s.push(1, p[1].clone(), 1, t0);
    assert_eq!(s.pull(t0, &mut dred_dec, &mut out), Some(Outcome::Decoded));
}

#[test]
fn a_backlog_is_trimmed_to_the_delay() {
    let p = tones(9);
    let mut dred_dec = DredDecoder::new().unwrap();
    let mut out = [0f32; FRAME];
    let t0 = Instant::now();
    let fill = |n: usize| {
        let mut s = Stream::new(7, t0).unwrap();
        for (c, p) in p[..n].iter().enumerate() {
            s.push(c as u64, p.clone(), 1, t0);
        }
        s
    };
    // delay + MAX_EXTRA queued: kept
    let mut s = fill(8);
    s.pull(t0, &mut dred_dec, &mut out).unwrap();
    assert_eq!(s.next, Some(1));
    // one more: dropped down to the delay
    let mut s = fill(9);
    s.pull(t0, &mut dred_dec, &mut out).unwrap();
    assert_eq!(s.next, Some(8));
    assert_eq!(s.buf.keys().copied().collect::<Vec<_>>(), [8]);
    // the last packet is kept even when it is longer than the delay
    let long = encode((0..3).map(|i| sine(i * FRAME, 0.3)), 0, true);
    let (mut enc, _) = VoiceEncoder::new().unwrap();
    enc.set_packet_frames(3);
    let mut three = None;
    for i in 0..3 {
        three = enc
            .process(&sine(i * FRAME, 0.3), true, 0)
            .unwrap()
            .map(|(p, _)| p.to_vec());
    }
    let mut s = Stream::new(7, t0).unwrap();
    s.push(20, three.unwrap(), 3, t0);
    s.push(0, long[0].clone(), 1, t0);
    assert_eq!(s.delay(), 2);
    assert_eq!(s.pull(t0, &mut dred_dec, &mut out), Some(Outcome::Decoded));
    assert_eq!(s.next, Some(23));
    assert_eq!(s.queued(), 2, "rest of the 60 ms packet");
}

#[test]
fn loss_average_moves_with_each_frame() {
    let p = tones(3);
    let mut dred_dec = DredDecoder::new().unwrap();
    let mut out = [0f32; FRAME];
    let t0 = Instant::now();
    let mut s = Stream::new(7, t0).unwrap();
    s.push(0, p[0].clone(), 1, t0);
    s.push(2, p[2].clone(), 1, t0);
    // past the first frames
    s.counted = 1000;
    s.loss = 0.5;
    // played
    s.pull(t0, &mut dred_dec, &mut out).unwrap();
    assert!((s.loss - 0.4975).abs() < 1e-6, "{}", s.loss);
    // lost, rebuilt from the next packet
    s.loss = 0.5;
    s.pull(t0, &mut dred_dec, &mut out).unwrap();
    assert!((s.loss - 0.5025).abs() < 1e-6, "{}", s.loss);
    assert_eq!(s.next, Some(2));
    s.pull(t0, &mut dred_dec, &mut out).unwrap();
    // underrun: concealed in place, waiting for frame 3, which is not
    // lost (yet)
    s.loss = 0.5;
    assert_eq!(s.pull(t0, &mut dred_dec, &mut out), Some(Outcome::Underrun));
    assert_eq!(s.loss, 0.5);
    assert_eq!(s.next, Some(3));
}

/// What the encoder sends for each frame of `pcm`, `None` when nothing.
fn sent(pcm: impl IntoIterator<Item = [f32; FRAME]>) -> Vec<Option<Vec<u8>>> {
    let (mut enc, _) = VoiceEncoder::new().unwrap();
    pcm.into_iter()
        .map(|f| enc.process(&f, true, 0).unwrap().map(|p| p.0.to_vec()))
        .collect()
}

#[test]
fn silence_sends_only_its_first_dtx_packet() {
    let talk = |from: usize| (from..from + 25).map(|i| sine(i * FRAME, 0.3));
    let silence = || std::iter::repeat_n([0f32; FRAME], 50);
    let out = sent(talk(0).chain(silence()).chain(talk(75)));
    let dtx = |p: &Option<Vec<u8>>| p.as_ref().is_some_and(|p| is_dtx(p));
    // speech, libopus's hangover, then a DTX packet; in silence, libopus
    // refreshes the comfort noise every 400 ms, and the DTX packet after
    // that refresh is sent too: never two in a row
    let first = out.iter().position(dtx).unwrap();
    assert!((25..40).contains(&first), "{first}");
    let sent: Vec<&Vec<u8>> = out.iter().flatten().collect();
    assert!(sent.windows(2).all(|w| !(is_dtx(w[0]) && is_dtx(w[1]))));
    assert!(out[first + 1..75].iter().flatten().count() <= 6);
    assert!(out[75..].iter().all(Option::is_some));
}

#[test]
fn a_dtx_packet_ends_the_talk_spurt_at_once() {
    let pcm = (0..10)
        .map(|i| sine(i * FRAME, 0.3))
        .chain(std::iter::repeat_n([0f32; FRAME], 20));
    let mut packets: Vec<Vec<u8>> = sent(pcm).into_iter().flatten().collect();
    assert!(is_dtx(packets.last().unwrap()));
    // then nothing for 200 ms
    let n = packets.len();
    packets.resize(n + 10, Vec::new());
    let (s, played) = play(&packets, &(n..n + 10).collect::<Vec<_>>());
    // played to the end, DTX included, then stopped: no concealment
    assert!(!s.playing && s.next.is_none());
    let o = outcomes(&played);
    assert!(!o.contains(&Some(Outcome::Underrun)), "{o:?}");
    assert_eq!(o.iter().flatten().count(), n);
}

#[test]
fn the_first_frames_count_alike() {
    let mut s = Stream::new(7, Instant::now()).unwrap();
    // one lost in four, from the start: the mean
    for i in 0..200 {
        s.count(i % 4 == 0);
    }
    assert!((s.loss - 0.25).abs() < 1e-5, "{}", s.loss);
    // then each frame moves the average by 0.5 %
    s.count(true);
    assert!((s.loss - (0.25 + 0.005 * 0.75)).abs() < 1e-5, "{}", s.loss);
}

#[test]
fn talker_stops_after_250_ms_without_packets() {
    let p = tones(2);
    let mut dred_dec = DredDecoder::new().unwrap();
    let mut out = [0f32; FRAME];
    let last = Instant::now();
    let mut s = Stream::new(7, last).unwrap();
    s.push(0, p[0].clone(), 1, last);
    s.push(1, p[1].clone(), 1, last);
    for _ in 0..2 {
        assert_eq!(
            s.pull(last, &mut dred_dec, &mut out),
            Some(Outcome::Decoded)
        );
    }
    s.loss = 0.2;
    let at = |ms| last + Duration::from_millis(ms);
    assert_eq!(
        s.pull(at(250), &mut dred_dec, &mut out),
        Some(Outcome::Underrun)
    );
    assert!(s.pull(at(251), &mut dred_dec, &mut out).is_none());
    assert!(!s.playing && s.next.is_none());
    assert_eq!(s.target, 6, "delay re-tuned for the loss seen");
}

#[test]
fn quiet_frames_are_skipped_to_cut_the_delay() {
    let p = encode((0..5).map(|i| hiss(i * FRAME)), 0, true);
    let mut dred_dec = DredDecoder::new().unwrap();
    let mut out = [0f32; FRAME];
    let t0 = Instant::now();
    let fill = |n: usize| {
        let mut s = Stream::new(7, t0).unwrap();
        for (c, p) in p[..n].iter().enumerate() {
            s.push(c as u64, p.clone(), 1, t0);
        }
        s
    };
    // 3 frames left after this one: delay + 1, kept
    let mut s = fill(4);
    s.pull(t0, &mut dred_dec, &mut out).unwrap();
    assert!(quiet(&out));
    assert_eq!((s.next, s.skipped), (Some(1), 0));
    // 4 left: one quiet frame skipped
    let mut s = fill(5);
    s.pull(t0, &mut dred_dec, &mut out).unwrap();
    assert_eq!((s.next, s.skipped), (Some(2), 1));
    // never in the middle of a word
    let p = tones(5);
    let mut s = Stream::new(7, t0).unwrap();
    for (c, p) in p.iter().enumerate() {
        s.push(c as u64, p.clone(), 1, t0);
    }
    s.pull(t0, &mut dred_dec, &mut out).unwrap();
    assert_eq!((s.next, s.skipped), (Some(1), 0));
}

#[test]
fn single_loss_is_rebuilt_from_fec() {
    let p = tones(30);
    assert!(!codec::packet_has_lbrr(&p[0]), "nothing before the first");
    assert!(codec::packet_has_lbrr(&p[2]) && codec::packet_has_lbrr(&p[22]));
    let (_, played) = play(&p, &[1]);
    assert_eq!(outcomes(&played)[1], Some(Outcome::Fec));
    // two in a row: DRED for the first, FEC for the second
    let (_, played) = play(&p, &[20, 21]);
    let o = outcomes(&played);
    assert_eq!(
        o[20..22],
        [Some(Outcome::Dred), Some(Outcome::Fec)],
        "{o:?}"
    );
}

#[test]
fn without_fec_a_loss_is_rebuilt_from_dred() {
    let p = encode((0..30).map(|i| sine(i * FRAME, 0.3)), 10, false);
    assert!(p.iter().all(|p| !codec::packet_has_lbrr(p)));
    let (_, played) = play(&p, &[20]);
    let o = outcomes(&played);
    assert_eq!(o[20], Some(Outcome::Dred), "{o:?}");
}

/// DRED rebuilds each lost frame from its own point in the history,
/// with the redundancy of the packet that follows that burst: a loud
/// burst, then a quiet one ending on a loud frame, each come back at
/// their own level.
#[test]
fn dred_rebuilds_each_frame_of_a_burst() {
    // loud, quiet 40..44, loud from 44 on
    let amp = |i: usize| if (40..44).contains(&i) { 0.01 } else { 0.3 };
    let p = encode((0..60).map(|i| sine(i * FRAME, amp(i))), 10, false);
    let lost = [30, 31, 32, 41, 42, 43, 44];
    let (_, played) = play(&p, &lost);
    for &i in &lost {
        assert_eq!(played[i].0, Some(Outcome::Dred), "frame {i}: {played:?}");
    }
    // levels from the neural decoder vary a little with the CPU: compare
    let loud = played[31].1.min(played[32].1);
    let quiet = played[42].1.max(played[43].1);
    assert!(quiet < 0.06, "quiet burst played loud: {played:?}");
    assert!(loud > 2.0 * quiet, "bursts at the same level: {played:?}");
}

// ---- mixer ----

static TALKERS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn counting(n: usize) -> i32 {
    TALKERS.store(n, std::sync::atomic::Ordering::Relaxed);
    7
}

#[test]
fn mixer_sizes_complexity_for_the_new_talker_count() {
    let p = tones(1);
    let mut mixer = Mixer::<u8>::new(counting).unwrap();
    let t0 = Instant::now();
    mixer.push_at(t0, 1, 0, p[0].clone());
    assert_eq!(TALKERS.load(std::sync::atomic::Ordering::Relaxed), 1);
    mixer.push_at(t0, 2, 0, p[0].clone());
    assert_eq!(TALKERS.load(std::sync::atomic::Ordering::Relaxed), 2);
    // not a playable packet: no stream
    mixer.push_at(t0, 3, 0, vec![]);
    assert_eq!(mixer.streams.len(), 2);
}

#[test]
fn mixer_counts_late_packets_and_recoveries() {
    let p = tones(8);
    let t0 = Instant::now();
    let mut mixer = Mixer::<u8>::new(desktop_complexity).unwrap();
    let mut out = [0f32; FRAME];
    for (i, p) in p.iter().enumerate() {
        let now = ms(t0, 20 * i as u64);
        if i != 2 && i != 4 {
            mixer.push_at(now, 1, i as u64, p.clone());
        }
        mixer.mix_at(now, &mut out, false);
    }
    mixer.push_at(ms(t0, 160), 1, 2, p[2].clone());
    let r = mixer.recovered;
    assert_eq!((r.fec, r.dred, r.concealed, r.late), (2, 0, 0, 1), "{r:?}");

    let p = encode((0..30).map(|i| sine(i * FRAME, 0.3)), 10, false);
    let mut mixer = Mixer::<u8>::new(desktop_complexity).unwrap();
    for (i, p) in p.iter().enumerate() {
        let now = ms(t0, 20 * i as u64);
        if i != 20 {
            mixer.push_at(now, 1, i as u64, p.clone());
        }
        mixer.mix_at(now, &mut out, false);
    }
    let r = mixer.recovered;
    assert_eq!((r.fec, r.dred, r.concealed), (0, 1, 0), "{r:?}");
    // nothing more arrives: once the buffer is played out, concealed
    // while waiting
    for i in 30..40 {
        mixer.mix_at(ms(t0, 20 * i), &mut out, false);
    }
    let r = mixer.recovered;
    assert!(r.underruns > 0 && r.concealed == r.underruns, "{r:?}");
}

#[test]
fn mixer_output_and_levels() {
    let p = tones(4);
    let t0 = Instant::now();
    let mut mixer = Mixer::<u8>::new(desktop_complexity).unwrap();
    let mut out = [0f32; FRAME];
    mixer.push_at(t0, 1, 0, p[0].clone());
    // waiting for the delay: the level decays
    mixer.streams.get_mut(&1).unwrap().level = 0.5;
    mixer.mix_at(t0, &mut out, false);
    assert_eq!(mixer.levels().collect::<Vec<_>>(), [(1, 0.3)]);
    assert!(out.iter().all(|&x| x == 0.0));
    mixer.streams.get_mut(&1).unwrap().level = 0.0;
    let mut expected = 0.0;
    for i in 1..4 {
        mixer.push_at(t0, 1, i, p[i as usize].clone());
        mixer.mix_at(t0, &mut out, false);
        assert_eq!(out, mixer.tmp, "under the limiter: the talker as is");
        expected = expected * 0.6 + rms(&out) * 0.4;
        let (_, level) = mixer.levels().next().unwrap();
        assert!((level - expected).abs() < 1e-6, "{level} != {expected}");
    }
    assert!(expected > 0.05);
    // deaf: silence, but the stream still plays
    mixer.mix_at(t0, &mut out, true);
    assert!(out.iter().all(|&x| x == 0.0));
    assert!(mixer.tmp.iter().any(|&x| x != 0.0));
}

#[test]
fn mixer_writes_silence_without_talkers() {
    // the audio callback hands the frame on as is: a stale one would replay
    let mut mixer = Mixer::<u8>::new(desktop_complexity).unwrap();
    let mut out = [1f32; FRAME];
    mixer.mix(&mut out, false);
    assert!(out.iter().all(|&x| x == 0.0));
}

#[test]
fn mixer_forgets_talkers_after_10_s_but_not_their_skips() {
    let p = tones(1);
    let t0 = Instant::now();
    let mut mixer = Mixer::<u8>::new(desktop_complexity).unwrap();
    let mut out = [0f32; FRAME];
    mixer.push_at(t0, 1, 0, p[0].clone());
    mixer.push_at(t0, 2, 0, p[0].clone());
    mixer.streams.get_mut(&1).unwrap().skipped = 3;
    mixer.streams.get_mut(&2).unwrap().skipped = 2;
    mixer.push_at(ms(t0, 1), 2, 1, p[0].clone());
    mixer.mix_at(ms(t0, 9_999), &mut out, false);
    assert_eq!((mixer.streams.len(), mixer.skipped_gone), (2, 0));
    assert_eq!(mixer.recovered.skipped, 5);
    mixer.mix_at(ms(t0, 10_000), &mut out, false);
    assert_eq!((mixer.streams.len(), mixer.skipped_gone), (1, 3));
    mixer.mix_at(ms(t0, 10_000), &mut out, false);
    assert_eq!(mixer.recovered.skipped, 5);
}

#[test]
fn mixer_loss_is_the_worst_recent_talker() {
    let p = tones(1);
    let t0 = Instant::now();
    let mut mixer = Mixer::<u8>::new(desktop_complexity).unwrap();
    assert_eq!(mixer.loss_pct_at(t0), 0);
    mixer.push_at(t0, 1, 0, p[0].clone());
    mixer.push_at(ms(t0, 1_000), 2, 0, p[0].clone());
    mixer.streams.get_mut(&1).unwrap().loss = 0.123;
    mixer.streams.get_mut(&2).unwrap().loss = 0.05;
    assert_eq!(mixer.loss_pct_at(ms(t0, 2_999)), 12);
    // talker 1 not heard for 3 s: no longer counted
    assert_eq!(mixer.loss_pct_at(ms(t0, 3_000)), 5);
    // on the real clock, both were just heard
    let mut mixer = Mixer::<u8>::new(desktop_complexity).unwrap();
    mixer.push(1, 0, p[0].clone());
    mixer.streams.get_mut(&1).unwrap().loss = 0.123;
    assert_eq!(mixer.loss_pct(), 12);
}

#[test]
fn a_louder_sound_stays_within_what_a_sample_holds() {
    let mut pcm = [0.25, -0.75, 0.75];
    amplify(&mut pcm, 1.0);
    assert_eq!(pcm, [0.25, -0.75, 0.75]);
    amplify(&mut pcm, 2.0);
    assert_eq!(pcm, [0.5, -1.0, 1.0]);
    amplify(&mut pcm, 0.0);
    assert!(pcm.iter().all(|v| *v == 0.0));
}
