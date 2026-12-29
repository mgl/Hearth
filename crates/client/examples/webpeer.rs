//! Headless test peer for the browser build:
//! `cargo run -p hearth-client --example webpeer -- <server> <data-dir>`.
//! Prints its identity, answers every direct message with an echo (and
//! accepts whoever writes to it), answers the first one with an image too,
//! downloads every file it receives and prints its size and checksum, and
//! picks up every call: it then sends a
//! voice-like test signal encoded with the same Opus pipeline as the apps, and
//! decodes what it receives, so a browser client can be checked end to end,
//! voice included. It shows a camera and a screen, both made up, and counts
//! the pictures it receives.

use hearth_client::*;
use hearth_voice::pipeline::{Mixer, VoiceEncoder, desktop_complexity, rms};
use hearth_voice::{FRAME, RATE};
use std::time::{Duration, Instant};

/// 20 ms of an amplitude-modulated harmonic tone (vowel-like).
fn test_signal(k: usize) -> [f32; FRAME] {
    std::array::from_fn(|i| {
        let t = (k * FRAME + i) as f32 / RATE as f32;
        let env = 0.5 + 0.5 * (2.0 * std::f32::consts::PI * 2.0 * t).sin();
        env * (1..=5)
            .map(|h| (2.0 * std::f32::consts::PI * 160.0 * h as f32 * t).sin() / h as f32)
            .sum::<f32>()
            * 0.2
    })
}

/// A `w` x `h` RGB gradient as a PNG (uncompressed deflate blocks).
fn gradient_png(w: u32, h: u32) -> Vec<u8> {
    fn crc32(d: &[u8]) -> u32 {
        let mut c = !0u32;
        for &b in d {
            c ^= u32::from(b);
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xedb8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
        }
        !c
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        let crc = crc32(&out[start..]);
        out.extend_from_slice(&crc.to_be_bytes());
    }
    let mut raw = Vec::new();
    for y in 0..h {
        raw.push(0); // no filter
        for x in 0..w {
            raw.extend_from_slice(&[
                (x * 255 / w) as u8,
                (y * 255 / h) as u8,
                200 - (x * 120 / w) as u8,
            ]);
        }
    }
    let mut z = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65_535).collect();
    for (i, b) in blocks.iter().enumerate() {
        z.push(u8::from(i + 1 == blocks.len()));
        let n = b.len() as u16;
        z.extend_from_slice(&n.to_le_bytes());
        z.extend_from_slice(&(!n).to_le_bytes());
        z.extend_from_slice(b);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in &raw {
        a = (a + u32::from(x)) % 65_521;
        b = (b + a) % 65_521;
    }
    z.extend_from_slice(&((b << 16) | a).to_be_bytes());
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

/// FNV-1a, to compare file contents in logs.
/// A 2.5 s voice message: a tone rising from 300 to 600 Hz.
fn voice_note() -> Vec<u8> {
    let mut enc = hearth_voice::note::NoteEncoder::new().unwrap();
    let mut phase = 0f32;
    let pcm: Vec<f32> = (0..120_000)
        .map(|i| {
            phase += std::f32::consts::TAU * (300.0 + 300.0 * i as f32 / 120_000.0) / 48_000.0;
            0.3 * phase.sin()
        })
        .collect();
    enc.push(&pcm).unwrap();
    enc.finish().unwrap()
}

fn fnv(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    })
}

/// What is seen in the call: the pictures of each video so far.
async fn watch(c: ClientHandle) {
    let pictures = c.pictures();
    let mut seen = std::collections::BTreeMap::new();
    loop {
        pictures.wait().await;
        for ((who, source), p) in pictures.take() {
            if who.is_none() {
                continue;
            }
            let n = seen.entry(source).or_insert(0u32);
            *n += 1;
            if *n <= 10 || n.is_multiple_of(20) {
                println!(
                    "webpeer {source:?}: {} x {}, {n} pictures",
                    p.width, p.height
                );
            }
        }
    }
}

/// While a call is up: talk and listen, reporting what was heard each second.
async fn voice(c: ClientHandle) {
    let (mut enc, _) = VoiceEncoder::new().expect("opus encoder");
    let mut mixer = Mixer::<IdentityKey>::new(desktop_complexity).expect("opus decoder");
    let mut out = [0f32; FRAME];
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    let (mut k, mut heard, mut loud, mut last) = (0usize, 0u32, 0u32, Instant::now());
    loop {
        tick.tick().await;
        let (rate, frames, loss) = c.media_tuning();
        enc.set_bitrate(rate);
        enc.set_packet_frames(frames as usize);
        if let Ok(Some((p, n))) = enc.process(&test_signal(k), true, loss) {
            c.send_raw_media_packet(p, n as u32);
        }
        k += 1;
        for (from, counter, payload) in c.take_media_frames() {
            mixer.push(from, counter, payload);
            heard += 1;
        }
        mixer.mix(&mut out, false);
        if rms(&out) > 0.01 {
            loud += 1;
        }
        if last.elapsed() >= Duration::from_secs(1) {
            last = Instant::now();
            println!("webpeer voice: frames {heard}, audible frames {loud}");
        }
    }
}

#[tokio::main(flavor = "multi_thread")]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let c = start_in_runtime(ClientConfig {
        server: Some(args[1].clone()),
        data_dir: args[2].clone().into(),
        passphrase: None,
        audio: false,
    })?;
    c.send(Command::SetDisplayName("Bob".into()));
    println!("webpeer id {}", identity_to_string(&c.me));
    let mut talking: Option<tokio::task::JoinHandle<()>> = None;
    tokio::spawn(watch(c.clone()));
    let mut sent_image = false;
    let mut picture = None;
    let mut voice_ids = std::collections::HashSet::new();
    loop {
        match c.events.recv().await? {
            Event::Connection(ConnState::Connected { .. }) => println!("webpeer connected"),
            Event::Message(m) if !m.outgoing && m.attachment.is_some() => {
                let a = m.attachment.as_ref().unwrap();
                println!(
                    "webpeer got file: {} ({}, {} bytes)",
                    a.name, a.mime, a.size
                );
                if a.is_voice() {
                    voice_ids.insert(m.id);
                }
                c.send(Command::FetchFile {
                    conv: m.conv,
                    id: m.id,
                });
            }
            Event::File { id, data, .. } if voice_ids.remove(&id) => {
                // the browser's recording of its (fake, beeping) microphone
                match hearth_voice::note::decode(&data) {
                    Ok(pcm) => {
                        let audible = pcm
                            .chunks(960)
                            .filter(|f| f.iter().map(|x| x * x).sum::<f32>() / 960.0 > 1e-4)
                            .count();
                        println!(
                            "webpeer voice message: {} ms, {audible} audible frames",
                            pcm.len() / 48
                        );
                    }
                    Err(e) => println!("webpeer voice message failed: {e}"),
                }
            }
            Event::File { data, .. } => {
                println!(
                    "webpeer file: {} bytes, fnv {:016x}",
                    data.len(),
                    fnv(&data)
                );
            }
            Event::FileFailed { reason, .. } => println!("webpeer file failed: {reason}"),
            Event::Message(m) if !m.outgoing => {
                println!("webpeer got: {}", m.body);
                if let ConvId::Direct(from) = m.conv {
                    c.send(Command::AddContact {
                        id: from,
                        name: "Web".into(),
                    });
                    c.send(Command::SendText {
                        conv: m.conv,
                        channel: None,
                        body: format!("echo: {}", m.body),
                        reply: None,
                    });
                    if !std::mem::replace(&mut sent_image, true) {
                        c.send(Command::SendFile {
                            conv: m.conv,
                            channel: None,
                            name: "gradient.png".into(),
                            data: gradient_png(480, 270),
                            caption: "a picture for you".into(),
                            reply: None,
                            original: false,
                        });
                    }
                }
            }
            Event::Message(m) if m.attachment.as_ref().is_some_and(|a| a.is_image()) => {
                picture = Some(m.id);
            }
            // a voice message below the picture: sent together, the first
            // one uploaded would arrive first
            Event::MessageStatus {
                conv,
                id,
                status: MessageStatus::Sent,
            } if picture == Some(id) => c.send(Command::SendVoice {
                conv,
                channel: None,
                data: voice_note(),
                duration_ms: 2500,
            }),
            Event::IncomingCall { call, .. } => {
                println!("webpeer: incoming call, accepting");
                c.send(Command::AcceptCall(call));
            }
            Event::Call(Some(v)) if v.phase == CallPhase::Active && talking.is_none() => {
                println!("webpeer: call active");
                talking = Some(tokio::spawn(voice(c.clone())));
                // made up pictures, without sound devices
                c.send(Command::ShowCamera(true));
                c.send(Command::ShowScreen(Some(ScreenChoice::Ask)));
            }
            Event::Call(None) => {
                if let Some(t) = talking.take() {
                    t.abort();
                    println!("webpeer: call ended");
                }
            }
            _ => {}
        }
    }
}
