//! Populates a busy profile, to see how the app holds many people at once:
//! `cargo run -p hearth-client --example crowd -- <server> <data-dir> <scratch-dir> [contacts] [requests] [groups] [absent]`.
//!
//! The profile gets that many contacts (default 150), strangers who write,
//! some of whom invite it to a group (60), and groups (30), one with
//! everybody in it; and contacts who are never there (0). Then the peers stay online: each time a file named
//! `flood` appears in the scratch directory, it goes, and each of them writes.

use hearth_client::*;
use std::path::PathBuf;
use std::time::Duration;

const NAMES: [&str; 12] = [
    "Alice Martin",
    "Benoît",
    "Chloé de la Rochefoucauld-Montmorency d'Aubigné",
    "Đặng Thị Minh Châu",
    "Εlena",
    "Farid",
    "🔥🔥🔥",
    "山田太郎",
    "محمد العلي",
    "WWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWW",
    "Jo",
    "Карина Смирнова",
];

fn start(server: &str, data_dir: PathBuf) -> anyhow::Result<ClientHandle> {
    start_in_runtime(ClientConfig {
        server: Some(server.into()),
        data_dir,
        passphrase: None,
        audio: false,
    })
}

async fn pause(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

fn name(i: usize) -> String {
    match i / NAMES.len() {
        0 => NAMES[i].into(),
        n => format!(
            "{} {n}",
            NAMES[i % NAMES.len()].chars().take(40).collect::<String>()
        ),
    }
}

fn say(from: &ClientHandle, conv: ConvId, body: String) {
    from.send(Command::SendText {
        conv,
        channel: None,
        body,
        reply: None,
    });
}

/// Waits until `done` was true of `n` events.
async fn wait(c: &ClientHandle, n: usize, done: impl Fn(&Event) -> bool) -> usize {
    let mut seen = 0;
    let all = async {
        while seen < n {
            match c.events.recv().await {
                Ok(e) => seen += usize::from(done(&e)),
                Err(_) => break,
            }
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(60), all).await;
    seen
}

#[tokio::main(flavor = "multi_thread")]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let [_, server, dir, scratch, ..] = &args[..] else {
        anyhow::bail!(
            "usage: crowd <server> <data-dir> <scratch-dir> [contacts] [requests] [groups] [absent]"
        );
    };
    let count = |i: usize, d| args.get(i).and_then(|a| a.parse().ok()).unwrap_or(d);
    let (contacts, requests, groups): (usize, usize, usize) =
        (count(4, 150), count(5, 60), count(6, 30));
    let absent: usize = count(7, 0);
    let scratch = PathBuf::from(scratch);
    let me = start(server, dir.into())?;
    let mut peers = Vec::new();
    for i in 0..contacts + requests {
        peers.push(start(server, scratch.join(i.to_string()))?);
    }
    pause(3000).await;
    me.send(Command::SetDisplayName("Marguerite".into()));
    let sharing = Sharing {
        with: Audience::Groups,
        invisible: false,
    };
    me.send(Command::SetSharing(sharing));
    let (friends, strangers) = peers.split_at(contacts);
    for (i, f) in friends.iter().enumerate() {
        f.send(Command::SetDisplayName(name(i)));
        if i % 3 != 0 {
            f.send(Command::SetSharing(sharing));
        }
        if i % 4 == 0 {
            let text = [
                "🎲 Playing until seven",
                "In a meeting, then on a train without any network at all until late",
            ];
            f.send(Command::SetStatus(Some(Status {
                text: text[i / 4 % 2].into(),
                until: None,
            })));
        }
        f.send(Command::AddContact {
            id: me.me,
            name: "Marguerite".into(),
        });
        me.send(Command::AddContact {
            id: f.me,
            name: name(i),
        });
    }
    for i in 0..absent {
        let mut id = [0; 32];
        id[..8].copy_from_slice(&(i as u64 + 1).to_le_bytes());
        let name = name(contacts + i);
        me.send(Command::AddContact { id, name });
    }
    pause(3000).await;
    for (i, s) in strangers.iter().enumerate() {
        s.send(Command::SetDisplayName(name(i + 5)));
        say(s, ConvId::Direct(me.me), "Hello, do you know me?".into());
        if i % 4 == 0 {
            s.send(Command::CreateGroup {
                name: format!("Crypto gains, free money {i}"),
                members: vec![me.me],
            });
        }
    }
    let everyone: Vec<_> = friends.iter().map(|f| f.me).collect();
    for g in 0..groups {
        let name = match g {
            0 => "Everybody".into(),
            1 => "The very long name of a group that somebody wanted to be complete".into(),
            _ => format!("Team {g}"),
        };
        let members = match g {
            0 => everyone.clone(),
            _ => everyone.iter().skip(g).step_by(g + 2).copied().collect(),
        };
        me.send(Command::CreateGroup { name, members });
    }
    let mut ids = Vec::new();
    while ids.len() < groups {
        if let Event::Group(g) = me.events.recv().await?
            && g.accepted
            && !ids.contains(&g.id)
        {
            ids.push(g.id);
        }
    }
    for name in ["announcements", "a-channel-with-a-really-long-name-in-it"] {
        me.send(Command::AddChannel {
            group: ids[0],
            name: name.into(),
        });
    }
    for n in 0..45 {
        me.send(Command::AddChannel {
            group: ids[1],
            name: format!("topic-{n}"),
        });
    }
    println!("waiting for the groups");
    pause(8000).await;
    let conv = ConvId::Group(ids[0]);
    for (i, f) in friends.iter().enumerate() {
        say(f, ConvId::Direct(me.me), format!("Hi, it is number {i}"));
        say(
            f,
            conv,
            format!("Number {i} is here, and has something to say to @Marguerite"),
        );
    }
    let got = wait(
        &me,
        2 * contacts,
        |e| matches!(e, Event::Message(m) if !m.outgoing),
    )
    .await;
    println!("{got} messages of {}", 2 * contacts);
    me.send(Command::Shutdown);
    pause(1500).await;
    // a voice channel takes 32
    for f in friends.iter().step_by(2).take(28) {
        f.send(Command::JoinVoice(ids[0]));
    }
    println!("crowd ready; peers stay online");
    let flood = scratch.join("flood");
    let mut round = 0;
    loop {
        while std::fs::remove_file(&flood).is_err() {
            pause(300).await;
        }
        println!("flood {round}");
        for (i, p) in peers.iter().enumerate() {
            say(p, ConvId::Direct(me.me), format!("Flood {round} from {i}"));
            if i < contacts {
                say(p, conv, format!("Flood {round} from {i}"));
            }
        }
        round += 1;
    }
}
