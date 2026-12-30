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
    for c in [&alice, &bob, &carol, &dave] {
        c.send(Command::SetSharing(Sharing {
            with: Audience::Groups,
            invisible: false,
        }));
    }
    for (c, text) in [(&bob, "🎲 Playing until seven"), (&carol, "🌴 On holiday")] {
        c.send(Command::SetStatus(Some(Status {
            text: text.into(),
            until: None,
        })));
    }
    dave.send(Command::SetAlerts(AlertSettings {
        do_not_disturb: true,
        ..Default::default()
    }));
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
    // before the others: the app opens on the latest conversation
    dm(&erin, &alice, "Hi! We met at the conference.");
    erin.send(Command::CreateGroup {
        name: "Conference".into(),
        members: vec![alice.me],
    });
    settle().await;
    dm(&bob, &alice, "Are you coming on Saturday?");
    settle().await;
    dm(&alice, &bob, "Yes! I'll bring the board games.");
    settle().await;
    bob.send(Command::SendText {
        conv: ConvId::Direct(alice.me),
        channel: None,
        body: "Perfect, see you at seven 👌".into(),
        reply: last(&bob).map(|(_, id)| id.into()),
    });
    settle().await;
    react(&alice, "🎉");
    settle().await;
    dm(&dave, &alice, "Call me when you are home?");
    settle().await;

    alice.send(Command::CreateGroup {
        name: "Campfire".into(),
        members: vec![bob.me, carol.me, dave.me],
    });
    let g = loop {
        if let Event::Group(g) = alice.events.recv().await? {
            break g.id;
        }
    };
    for name in ["design", "releases"] {
        alice.send(Command::AddChannel {
            group: g,
            name: name.into(),
        });
    }
    settle().await;
    let gm = |from: &ClientHandle, body: &str| {
        from.send(Command::SendText {
            conv: ConvId::Group(g),
            channel: None,
            body: body.into(),
            reply: None,
        })
    };
    gm(&alice, "Welcome! No sign-up, no phone number, just us 🔥");
    settle().await;
    gm(&carol, "So the server can't read any of this?");
    settle().await;
    gm(
        &alice,
        "It can't. Messages, files, calls: all of it is encrypted on our devices.",
    );
    settle().await;
    for c in [&bob, &dave] {
        react(c, "🔒");
    }
    settle().await;
    carol.send(Command::SendFile {
        conv: ConvId::Group(g),
        channel: None,
        name: "logo.png".into(),
        data: include_bytes!("../../app/icons/hearth.png").to_vec(),
        caption: "The new logo: a flame, a speech bubble and a keyhole".into(),
        reply: None,
        original: false,
    });
    tokio::time::sleep(Duration::from_secs(3)).await;
    for c in [&alice, &bob, &dave] {
        react(c, "😍");
    }
    settle().await;
    gm(&dave, "Love it. Join us in the voice room 🎉");
    settle().await;
    alice.send(Command::Shutdown);
    println!("demo ready; peers stay online");
    tokio::time::sleep(Duration::from_secs(1)).await;
    bob.send(Command::JoinVoice(g));
    carol.send(Command::JoinVoice(g));
    tokio::time::sleep(Duration::from_secs(600)).await;
    Ok(())
}
