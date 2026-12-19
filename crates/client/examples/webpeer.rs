//! Headless test peer for the browser build:
//! `cargo run -p hearth-client --example webpeer -- <server> <data-dir>`.
//! Prints its identity, answers every direct message with an echo (and
//! accepts whoever writes to it), and picks up every call: it then sends a
//! voice-like test signal encoded with the same Opus pipeline as the apps, and
//! decodes what it receives, so a browser client can be checked end to end,
//! voice included.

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
        server: args[1].clone(),
        data_dir: args[2].clone().into(),
        passphrase: None,
        audio: false,
    })?;
    c.send(Command::SetDisplayName("Bob".into()));
    println!("webpeer id {}", identity_to_string(&c.me));
    let mut talking: Option<tokio::task::JoinHandle<()>> = None;
    loop {
        match c.events.recv().await? {
            Event::Connection(ConnState::Connected { .. }) => println!("webpeer connected"),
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
                        body: format!("écho : {}", m.body),
                    });
                }
            }
            Event::IncomingCall { room, .. } => {
                println!("webpeer: incoming call, accepting");
                c.send(Command::AcceptCall(room));
            }
            Event::Call(Some(v)) if v.phase == CallPhase::Active && talking.is_none() => {
                println!("webpeer: call active");
                talking = Some(tokio::spawn(voice(c.clone())));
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
