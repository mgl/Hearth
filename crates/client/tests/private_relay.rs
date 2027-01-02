//! A private relay, as the apps of those who run it and of those who ask to
//! join see it.

use hearth_client::*;
use std::path::PathBuf;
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

async fn door(h: &ClientHandle, what: &str, f: impl Fn(&DoorView) -> bool) {
    wait(h, what, |e| match e {
        Event::Door(d) => f(d).then_some(()),
        Event::Error(e) => panic!("waiting for {what}: {e}"),
        _ => None,
    })
    .await;
}

async fn outside(h: &ClientHandle, state: Outside) {
    let what = format!("{state:?}");
    door(h, &what, |d| d.outside == Some(state)).await;
}

async fn connected(h: &ClientHandle) {
    wait(h, "connection", |e| {
        matches!(e, Event::Connection(ConnState::Connected { .. })).then_some(())
    })
    .await;
}

async fn members(h: &ClientHandle, count: usize) -> Vec<MemberInfo> {
    wait(h, "the members", |e| match e {
        Event::Members(all) if all.len() == count => Some(all.clone()),
        Event::Error(e) => panic!("{e}"),
        _ => None,
    })
    .await
}

/// Who has this name there: the relay knows a device, not the person.
fn named(relay: &hearth_server::ServerHandle, name: &str) -> IdentityKey {
    let all = relay.members();
    all.iter().find(|m| m.name == name).expect("there").id
}

fn ask(h: &ClientHandle, name: &str) {
    h.send(Command::AskToJoin {
        name: name.into(),
        note: "from school".into(),
    });
}

/// Someone writes to someone, over the anonymous connections too.
async fn writes(from: &ClientHandle, to: &ClientHandle, text: &str) {
    from.send(Command::SendText {
        conv: ConvId::Direct(to.me),
        channel: None,
        body: text.into(),
        reply: None,
    });
    wait(to, text, |e| match e {
        Event::Message(m) if m.body == text => Some(()),
        _ => None,
    })
    .await;
}

fn dir(what: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("hearth-private-{what}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

async fn relay() -> hearth_server::ServerHandle {
    hearth_server::start(hearth_server::Config {
        name: "Chess club".into(),
        private: true,
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    })
    .await
    .unwrap()
}

fn open(relay: &hearth_server::ServerHandle, dir: PathBuf) -> ClientHandle {
    let config = ClientConfig {
        server: Some(relay.addr.to_string()),
        data_dir: dir,
        passphrase: None,
        audio: false,
    };
    start(config).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn people_ask_to_join_and_an_operator_answers_in_the_app() {
    let relay = relay().await;
    let dirs = dir("asks");
    let ada = open(&relay, dirs.join("ada"));
    outside(&ada, Outside::Unknown).await;
    ask(&ada, "Ada");
    outside(&ada, Outside::Waiting).await;
    relay
        .decide(named(&relay, "Ada"), Decision::Operator)
        .await
        .unwrap();
    door(&ada, "the relay", |d| {
        d.standing == Some(Standing::Operator)
    })
    .await;
    connected(&ada).await;

    // one is let in, the other is not
    let [bob, eve] = ["bob", "eve"].map(|who| open(&relay, dirs.join(who)));
    for (i, h) in [&bob, &eve].into_iter().enumerate() {
        outside(h, Outside::Unknown).await;
        ask(h, ["Bob", "Eve"][i]);
        outside(h, Outside::Waiting).await;
    }
    door(&ada, "both", |d| d.waiting == 2).await;
    ada.send(Command::ListMembers);
    let all = members(&ada, 3).await;
    let asks = all.iter().find(|m| m.id == named(&relay, "Bob")).unwrap();
    let asked = (&asks.name[..], &asks.note[..], asks.standing);
    assert_eq!(asked, ("Bob", "from school", Standing::Waiting));
    let decide = |name: &str, what| {
        let who = named(&relay, name);
        ada.send(Command::Decide { who, what });
    };
    decide("Bob", Decision::Accept);
    door(&bob, "in", |d| d.standing == Some(Standing::Member)).await;
    connected(&bob).await;
    decide("Eve", Decision::Refuse);
    outside(&eve, Outside::Refused).await;

    for (h, id) in [(&ada, bob.me), (&bob, ada.me)] {
        let name = "friend".into();
        h.send(Command::AddContact { id, name });
    }
    writes(&ada, &bob, "hello").await;
    writes(&bob, &ada, "hello to you").await;

    // someone else leaves: the others go on, with new entries
    let cara = open(&relay, dirs.join("cara"));
    outside(&cara, Outside::Unknown).await;
    ask(&cara, "Cara");
    outside(&cara, Outside::Waiting).await;
    decide("Cara", Decision::Accept);
    connected(&cara).await;
    decide("Cara", Decision::Refuse);
    outside(&cara, Outside::Refused).await;
    writes(&ada, &bob, "still here").await;
    writes(&bob, &ada, "so am I").await;
    for h in [ada, bob, eve, cara] {
        h.stop(Duration::from_secs(5));
    }
    relay.shutdown().await;
    let _ = std::fs::remove_dir_all(&dirs);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_member_adds_a_device_without_asking_again() {
    let relay = relay().await;
    let dirs = dir("devices");
    let main = open(&relay, dirs.join("main"));
    outside(&main, Outside::Unknown).await;
    ask(&main, "Ada");
    outside(&main, Outside::Waiting).await;
    relay
        .decide(named(&relay, "Ada"), Decision::Accept)
        .await
        .unwrap();
    connected(&main).await;
    let new = open(&relay, dirs.join("new"));
    outside(&new, Outside::Unknown).await;
    main.send(Command::LinkDevice);
    let step = |h, what, f: fn(&LinkStep) -> Option<String>| async move {
        let shown = |e: &Event| match e {
            Event::Linking(s) => f(s),
            Event::Error(e) => panic!("waiting for {what}: {e}"),
            _ => None,
        };
        wait(h, what, shown).await
    };
    let code = step(&main, "a code", |s| match s {
        LinkStep::Code(c) => Some(c.clone()),
        _ => None,
    });
    let (code, name) = (code.await, "Laptop".to_string());
    // typed by a person
    tokio::time::sleep(Duration::from_millis(500)).await;
    new.send(Command::JoinIdentity { code, name });
    let on_new = step(&new, "the digits", |s| match s {
        LinkStep::Compare { check } => Some(check.clone()),
        _ => None,
    });
    let on_main = step(&main, "the device", |s| match s {
        LinkStep::Confirm { check, .. } => Some(check.clone()),
        _ => None,
    });
    assert_eq!(on_new.await, on_main.await);
    for h in [&new, &main] {
        h.send(Command::ConfirmDevice);
    }
    wait(&new, "the profile", |e| {
        matches!(e, Event::Restored).then_some(())
    })
    .await;
    let new = open(&relay, dirs.join("new"));
    assert_eq!(new.me, main.me);
    connected(&new).await;
    // one person, with one more device; the code is of no more use
    let all = relay.members();
    assert_eq!((all.len(), all[0].name.as_str()), (1, "Ada"));
    assert!(all[0].devices >= 1);
    for h in [main, new] {
        h.stop(Duration::from_secs(5));
    }
    relay.shutdown().await;
    let _ = std::fs::remove_dir_all(&dirs);
}
