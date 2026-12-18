//! Populates a demo profile: `cargo run -p hearth-client --example demo -- <server> <alice-data-dir> <scratch-dir>`.
//! Creates headless peers (Bob, Carol, Dave) that exchange E2E messages with
//! Alice, then stays online so Alice's GUI can be started on her data dir.

use hearth_client::*;
use std::time::Duration;

fn cfg(server: &str, dir: std::path::PathBuf) -> ClientConfig {
    ClientConfig {
        server: server.into(),
        data_dir: dir,
        passphrase: None,
        audio: false,
    }
}

async fn settle() {
    tokio::time::sleep(Duration::from_millis(700)).await;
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
    let alice = start_in_runtime(cfg(server, alice_dir))?;
    settle().await;
    for (c, n) in [(&bob, "Bob"), (&carol, "Carol"), (&dave, "Dave")] {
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
        })
    };
    dm(&bob, &alice, "Salut Alice ! Tu as testé l'appel vocal ?");
    settle().await;
    dm(
        &alice,
        &bob,
        "Oui, Opus 48 kHz avec FEC, la latence est vraiment basse.",
    );
    settle().await;
    dm(
        &bob,
        &alice,
        "Et tout est chiffré de bout en bout, même le vocal 👌",
    );
    settle().await;
    dm(&dave, &alice, "Hello, c'est Dave. On se voit ce soir ?");
    settle().await;

    alice.send(Command::CreateGroup {
        name: "Rust France".into(),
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
        })
    };
    gm(
        &alice,
        "Bienvenue sur le serveur ! Aucun compte, juste des clés 🔑",
    );
    settle().await;
    gm(
        &carol,
        "Trop bien. Le relais ne voit que des blobs chiffrés ?",
    );
    settle().await;
    gm(
        &alice,
        "Exactement : X3DH + Double Ratchet en 1:1, Sender Keys pour les groupes.",
    );
    settle().await;
    gm(
        &bob,
        "Et les clés média tournent à chaque entrée/sortie du vocal.",
    );
    settle().await;
    gm(&dave, "Je rejoins le vocal dans 5 min.");
    settle().await;
    gm(
        &carol,
        "GPUI rend tout ça à 120 fps sans broncher, impressionnant.",
    );
    settle().await;
    alice.send(Command::Shutdown);
    println!("demo ready; peers stay online");
    tokio::time::sleep(Duration::from_secs(1)).await;
    bob.send(Command::JoinVoice(g));
    carol.send(Command::JoinVoice(g));
    tokio::time::sleep(Duration::from_secs(600)).await;
    Ok(())
}
