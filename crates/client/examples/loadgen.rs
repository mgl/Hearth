//! Load generator for a relay: headless peers that chat and talk, for
//! dashboards, capacity tests and soak tests.
//!
//! `cargo run --release -p hearth-client --example loadgen -- <server> [groups] [members] [seconds]`
//!
//! Starts `groups` × `members` peers (default 3 × 4) with fresh identities.
//! Each group's members join its voice room and send 20 ms Opus packets of a
//! test tone (one encoder per group, so the client CPU stays low), and every
//! peer posts a group message every few seconds and a direct message to a
//! neighbour now and then. Runs for `seconds` (default 600), then leaves.

use hearth_client::*;
use hearth_voice::pipeline::VoiceEncoder;
use hearth_voice::{FRAME, RATE};
use std::time::{Duration, Instant};

fn tone(k: usize) -> [f32; FRAME] {
    std::array::from_fn(|i| {
        let t = (k * FRAME + i) as f32 / RATE as f32;
        (2.0 * std::f32::consts::PI * 220.0 * t).sin() * 0.2
    })
}

#[tokio::main(flavor = "multi_thread")]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let Some(server) = args.get(1).cloned() else {
        anyhow::bail!("usage: loadgen <server> [groups] [members] [seconds]");
    };
    let arg = |i: usize, d: usize| args.get(i).and_then(|a| a.parse().ok()).unwrap_or(d);
    let (groups, members, seconds) = (arg(2, 3), arg(3, 4).max(2), arg(4, 600));
    let scratch = std::env::temp_dir().join(format!("hearth-loadgen-{}", std::process::id()));

    let mut peers = Vec::new();
    for i in 0..groups * members {
        peers.push(start_in_runtime(ClientConfig {
            server: Some(server.clone()),
            data_dir: scratch.join(i.to_string()),
            passphrase: None,
            audio: false,
        })?);
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    println!("loadgen: {} peers on {server}", peers.len());

    let mut rooms = Vec::new();
    for (n, team) in peers.chunks(members).enumerate() {
        let owner = &team[0];
        owner.send(Command::CreateGroup {
            name: format!("load {n}"),
            members: team[1..].iter().map(|p| p.me).collect(),
        });
        let g = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Event::Group(g) = owner.events.recv().await? {
                    break anyhow::Ok(g.id);
                }
            }
        })
        .await??;
        rooms.push(g);
    }
    // members can only join a group's voice room once its invitation arrived
    for (team, g) in peers.chunks(members).zip(&rooms) {
        for p in &team[1..] {
            let seen = tokio::time::timeout(Duration::from_secs(20), async {
                loop {
                    if let Event::Group(x) = p.events.recv().await?
                        && x.id == *g
                    {
                        break anyhow::Ok(());
                    }
                }
            })
            .await;
            if !matches!(seen, Ok(Ok(()))) {
                eprintln!("loadgen: a member never received its group invitation");
            }
        }
    }
    for (team, g) in peers.chunks(members).zip(&rooms) {
        for p in team {
            p.send(Command::JoinVoice(*g));
        }
    }
    println!("loadgen: {} groups in voice for {seconds} s", rooms.len());

    let (mut enc, _) = VoiceEncoder::new()?;
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    let (start, mut k) = (Instant::now(), 0usize);
    while start.elapsed() < Duration::from_secs(seconds as u64) {
        tick.tick().await;
        // one talker per group at a time, taking turns every 5 s
        let packet = enc.process(&tone(k), true, 0).ok().flatten();
        for team in peers.chunks(members) {
            let talker = &team[(k / 250) % team.len()];
            if let Some((p, n)) = &packet {
                talker.send_raw_media_packet(p, *n as u32);
            }
            for p in team {
                let _ = p.take_media_frames();
            }
        }
        // a message every ~3 s per peer, spread over the ticks
        if k.is_multiple_of(7) {
            let i = (k / 7) % peers.len();
            let (p, g) = (&peers[i], rooms[i / members]);
            let conv = if (k / 7).is_multiple_of(5) {
                ConvId::Direct(peers[(i + 1) % peers.len()].me)
            } else {
                ConvId::Group(g)
            };
            p.send(Command::SendText {
                conv,
                channel: None,
                body: format!("load message {k}"),
                reply: None,
            });
        }
        for p in &peers {
            while p.events.try_recv().is_ok() {}
        }
        k += 1;
    }
    for p in &peers {
        p.send(Command::Shutdown);
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    let _ = std::fs::remove_dir_all(&scratch);
    println!("loadgen: done");
    Ok(())
}
