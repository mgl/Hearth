//! Populates a demo profile: `cargo run -p hearth-client --example demo -- <server> <alice-data-dir> <scratch-dir>`.
//! Creates headless peers (Bob, Carol, Dave) that exchange E2E messages with
//! Alice, and a stranger (Erin) who writes and invites her to a group, then stays online so Alice's GUI can be started on her data dir.

use hearth_client::*;
use std::time::Duration;

fn cfg(server: &str, dir: std::path::PathBuf) -> ClientConfig {
    ClientConfig {
        server: Some(server.into()),
        data_dir: dir,
        passphrase: None,
        audio: false,
    }
}

async fn settle() {
    tokio::time::sleep(Duration::from_millis(700)).await;
}

/// The last message a client sent or received.
fn last(c: &ClientHandle) -> Option<(ConvId, MsgId)> {
    let events = std::iter::from_fn(|| c.events.try_recv().ok());
    let messages = events.filter_map(|e| match e {
        Event::Message(m) => Some((m.conv, m.id)),
        _ => None,
    });
    messages.last()
}

fn react(c: &ClientHandle, emoji: &str) {
    if let Some((conv, id)) = last(c) {
        let (emoji, on) = (emoji.into(), true);
        c.send(Command::React {
            conv,
            id,
            emoji,
            on,
        });
    }
}

#[tokio::main(flavor = "multi_thread")]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let (server, alice_dir, scratch) = (
        &args[1],
        std::path::PathBuf::from(&args[2]),
        std::path::PathBuf::from(&args[3]),
    );
    let bob = start_in_runtime(cfg(server, scratch.join("bob")))?;
    let carol = start_in_runtime(cfg(server, scratch.join("carol")))?;
    let dave = start_in_runtime(cfg(server, scratch.join("dave")))?;
    let erin = start_in_runtime(cfg(server, scratch.join("erin")))?;
    let alice = start_in_runtime(cfg(server, alice_dir))?;
    settle().await;
    for (c, n) in [
        (&bob, "Bob"),
        (&carol, "Carol"),
        (&dave, "Dave"),
        (&erin, "Erin"),
    ] {
        c.send(Command::SetDisplayName(n.into()));
        c.send(Command::AddContact {
            id: alice.me,
            name: "Alice".into(),
        });
    }
    alice.send(Command::SetDisplayName("Alice".into()));
    for (c, n) in [(&bob, "Bob"), (&carol, "Carol"), (&dave, "Dave")] {
        alice.send(Command::AddContact {
            id: c.me,
            name: n.into(),
        });
    }
    settle().await;
    let dm = |from: &ClientHandle, to: &ClientHandle, body: &str| {
        from.send(Command::SendText {
            conv: ConvId::Direct(to.me),
            channel: None,
            body: body.into(),
            reply: None,
        })
    };
    dm(&bob, &alice, "Hi Alice! Have you tried the voice calls?");
    settle().await;
    dm(
        &alice,
        &bob,
        "Yes, Opus at 48 kHz with FEC, the latency is really low.",
    );
    settle().await;
    bob.send(Command::SendText {
        conv: ConvId::Direct(alice.me),
        channel: None,
        body: "And everything is end-to-end encrypted, voice too 👌".into(),
        reply: last(&bob).map(|(_, id)| id),
    });
    settle().await;
    react(&alice, "🎉");
    settle().await;
    dm(&dave, &alice, "Hey, it's Dave. See you tonight?");
    settle().await;

    alice.send(Command::CreateGroup {
        name: "Rust Club".into(),
        members: vec![bob.me, carol.me, dave.me],
    });
    let g = loop {
        if let Event::Group(g) = alice.events.recv().await? {
            break g.id;
        }
    };
    alice.send(Command::AddChannel {
        group: g,
        name: "audio".into(),
    });
    settle().await;
    let gm = |from: &ClientHandle, body: &str| {
        from.send(Command::SendText {
            conv: ConvId::Group(g),
            channel: None,
            body: body.into(),
            reply: None,
        })
    };
    gm(&alice, "Welcome! No accounts, just keys 🔑");
    settle().await;
    gm(&carol, "Nice. So the relay only sees encrypted blobs?");
    settle().await;
    gm(
        &alice,
        "Exactly: X3DH + Double Ratchet for 1:1, Sender Keys for groups.",
    );
    settle().await;
    gm(
        &bob,
        "And media keys rotate whenever someone joins or leaves voice.",
    );
    settle().await;
    for c in [&alice, &carol] {
        react(c, "👍");
    }
    settle().await;
    gm(&dave, "Joining voice in 5 min.");
    settle().await;
    gm(
        &carol,
        "GPUI renders all of this at 120 fps without breaking a sweat.",
    );
    settle().await;
    dm(&erin, &alice, "Hi! We met at the conference.");
    erin.send(Command::CreateGroup {
        name: "Conference".into(),
        members: vec![alice.me],
    });
    settle().await;
    alice.send(Command::Shutdown);
    println!("demo ready; peers stay online");
    tokio::time::sleep(Duration::from_secs(1)).await;
    bob.send(Command::JoinVoice(g));
    carol.send(Command::JoinVoice(g));
    tokio::time::sleep(Duration::from_secs(600)).await;
    Ok(())
}
