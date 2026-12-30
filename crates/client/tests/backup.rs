//! A profile backed up on a device and restored on another.

use hearth_client::*;
use std::time::Duration;

async fn wait<T>(h: &ClientHandle, what: &str, mut f: impl FnMut(&Event) -> Option<T>) -> T {
    let fut = async {
        loop {
            if let Some(t) = f(&h.events.recv().await.expect("event channel closed")) {
                return t;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(20), fut)
        .await
        .unwrap_or_else(|_| panic!("timeout waiting for {what}"))
}

async fn connected(h: &ClientHandle) {
    wait(h, "connection", |e| {
        matches!(e, Event::Connection(ConnState::Connected { .. })).then_some(())
    })
    .await;
}

async fn hears(h: &ClientHandle, text: &str) {
    wait(h, text, |e| match e {
        Event::Message(m) if m.body == text && !m.outgoing => Some(()),
        _ => None,
    })
    .await;
}

fn say(h: &ClientHandle, conv: ConvId, body: &str) {
    h.send(Command::SendText {
        conv,
        channel: None,
        body: body.into(),
        reply: None,
    });
}

fn pass(p: &str) -> Passphrase {
    Passphrase(p.into())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restored_profile_takes_over() {
    let relay = hearth_server::start(hearth_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    })
    .await
    .unwrap();
    let dirs = std::env::temp_dir().join(format!("hearth-backup-{}", std::process::id()));
    let config = |who: &str, server: bool, passphrase: Option<&str>| ClientConfig {
        server: server.then(|| relay.addr.to_string()),
        data_dir: dirs.join(who),
        passphrase: passphrase.map(Into::into),
        audio: false,
    };
    let old = start(config("old", true, None)).unwrap();
    let bob = start(config("bob", true, None)).unwrap();
    for (h, id) in [(&old, bob.me), (&bob, old.me)] {
        connected(h).await;
        let name = "friend".into();
        h.send(Command::AddContact { id, name });
    }
    let (to_bob, to_us) = (ConvId::Direct(bob.me), ConvId::Direct(old.me));
    say(&old, to_bob, "hello");
    hears(&bob, "hello").await;
    say(&bob, to_us, "hi");
    hears(&old, "hi").await;
    let (name, members) = ("Club".into(), vec![bob.me]);
    old.send(Command::CreateGroup { name, members });
    let group = wait(&bob, "the group", |e| match e {
        Event::Group(g) => Some(g.id),
        _ => None,
    })
    .await;
    let club = ConvId::Group(group);
    say(&bob, club, "in the club");
    hears(&old, "in the club").await;

    old.send(Command::Backup(pass("four words of mine")));
    let backup = wait(&old, "the backup", |e| match e {
        Event::Backup(b) => Some(b.clone()),
        _ => None,
    })
    .await;
    // what the old device does since is not in the backup
    for n in ["one", "two"] {
        say(&old, to_bob, n);
        hears(&bob, n).await;
        say(&bob, to_us, n);
        hears(&old, n).await;
    }

    let new = start(config("new", false, None)).unwrap();
    for (passphrase, refused) in [("wrong", true), ("four words of mine", false)] {
        let (backup, passphrase) = (backup.clone(), pass(passphrase));
        new.send(Command::Restore {
            backup,
            passphrase,
            here: Vec::new(),
        });
        let error = wait(&new, "an answer", |e| match e {
            Event::Error(e) => Some(Some(e.clone())),
            Event::Restored => Some(None),
            _ => None,
        })
        .await;
        assert_eq!(error.is_some(), refused, "{error:?}");
    }
    let locked = start(config("new", false, None)).err().unwrap();
    assert_eq!(
        Locked::of(&locked.to_string()),
        Some(Locked::NeedsPassphrase)
    );
    let new = start(config("new", false, Some("four words of mine"))).unwrap();
    assert_eq!(new.me, old.me);
    let snapshot = wait(&new, "the profile", |e| match e {
        Event::Ready(s) => Some(s.clone()),
        _ => None,
    })
    .await;
    let bodies = |c: ConvId| {
        snapshot
            .history
            .iter()
            .find(|(h, _)| *h == c)
            .unwrap()
            .1
            .len()
    };
    assert_eq!((bodies(to_bob), bodies(club)), (2, 1));

    // the old device leaves the place, for good
    let retry = wait(&old, "the new device", |e| match e {
        Event::Connection(ConnState::Offline { retry_in_ms, .. }) => Some(*retry_in_ms),
        _ => None,
    })
    .await;
    assert_eq!(retry, None);
    say(&new, to_bob, "from the new one");
    hears(&bob, "from the new one").await;
    for (conv, text) in [(to_us, "welcome back"), (club, "all of you")] {
        say(&bob, conv, text);
        hears(&new, text).await;
    }
    say(&new, club, "same here");
    hears(&bob, "same here").await;
    let name = "Crew".to_string();
    new.send(Command::RenameGroup { group, name });
    wait(&bob, "the new name", |e| match e {
        Event::Group(g) => (g.name == "Crew").then_some(()),
        _ => None,
    })
    .await;

    // a profile in use is not replaced
    let passphrase = pass("four words of mine");
    bob.send(Command::Restore {
        backup,
        passphrase,
        here: Vec::new(),
    });
    wait(&bob, "a refusal", |e| {
        matches!(e, Event::Error(_)).then_some(())
    })
    .await;
    let _ = std::fs::remove_dir_all(dirs);
}
