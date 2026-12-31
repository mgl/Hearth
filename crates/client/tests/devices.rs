//! One person on two devices.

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

async fn hears(h: &ClientHandle, from: &ClientHandle, text: &str) {
    wait(h, text, |e| match e {
        Event::Message(m) if m.body == text && m.from == from.me => Some(()),
        _ => None,
    })
    .await;
}

async fn step(h: &ClientHandle, what: &str, f: impl Fn(&LinkStep) -> bool) {
    wait(h, what, |e| match e {
        Event::Linking(s) => f(s).then_some(()),
        Event::Error(e) => panic!("waiting for {what}: {e}"),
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

#[tokio::test(flavor = "multi_thread")]
async fn a_device_joins_an_identity_and_leaves_it() {
    let relay = hearth_server::start(hearth_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    })
    .await
    .unwrap();
    let dirs = std::env::temp_dir().join(format!("hearth-devices-{}", std::process::id()));
    let config = |who: &str| ClientConfig {
        server: Some(relay.addr.to_string()),
        data_dir: dirs.join(who),
        passphrase: None,
        audio: false,
    };
    let main = start(config("main")).unwrap();
    let bob = start(config("bob")).unwrap();
    let new = start(config("new")).unwrap();
    for h in [&main, &bob, &new] {
        connected(h).await;
    }
    let (us, name) = (ConvId::Direct(main.me), "friend");
    let to_bob = ConvId::Direct(bob.me);
    for (h, id) in [(&main, bob.me), (&bob, main.me)] {
        let name = name.into();
        h.send(Command::AddContact { id, name });
    }
    say(&main, to_bob, "hello");
    hears(&bob, &main, "hello").await;
    let (club, members) = ("Club".into(), vec![bob.me]);
    main.send(Command::CreateGroup {
        name: club,
        members,
    });
    let group = wait(&bob, "the group", |e| match e {
        Event::Group(g) => Some(g.id),
        _ => None,
    })
    .await;
    let club = ConvId::Group(group);

    // refused, then accepted
    for accepted in [false, true] {
        main.send(Command::LinkDevice);
        let code = wait(&main, "a code", |e| match e {
            Event::Linking(LinkStep::Code(c)) => Some(c.clone()),
            _ => None,
        })
        .await;
        let name = "Laptop".to_string();
        new.send(Command::JoinIdentity { code, name });
        let digits = |h, own: fn(&LinkStep) -> Option<String>| async move {
            let shown = |e: &Event| match e {
                Event::Linking(s) => own(s),
                Event::Error(e) => panic!("waiting for the digits: {e}"),
                _ => None,
            };
            wait(h, "the digits", shown).await
        };
        let on_new = digits(&new, |s| match s {
            LinkStep::Compare { check } => Some(check.clone()),
            _ => None,
        });
        let on_main = digits(&main, |s| match s {
            LinkStep::Confirm { name, check } if name == "Laptop" => Some(check.clone()),
            _ => None,
        });
        assert_eq!(on_new.await, on_main.await);
        main.send(match accepted {
            true => Command::ConfirmDevice,
            false => Command::CancelLinking,
        });
        if accepted {
            // nothing is taken before the user of the new device agrees too
            step(&main, "the copy given", |s| *s == LinkStep::Idle).await;
            new.send(Command::ConfirmDevice);
        }
        if !accepted {
            wait(&new, "the refusal", |e| {
                matches!(e, Event::Error(_)).then_some(())
            })
            .await;
        }
    }
    wait(&new, "the profile", |e| {
        matches!(e, Event::Restored).then_some(())
    })
    .await;
    let id = new.me;
    let new = start(config("new")).unwrap();
    assert!(new.me == main.me && new.me != id);
    let snapshot = wait(&new, "the profile", |e| match e {
        Event::Ready(s) => Some(s.clone()),
        _ => None,
    })
    .await;
    let devices: Vec<_> = snapshot
        .own_devices
        .iter()
        .map(|d| (d.name.as_str(), d.main, d.this))
        .collect();
    assert_eq!(devices, [("", true, false), ("Laptop", false, true)]);
    assert_eq!(snapshot.contacts[0].name, "friend");
    let (_, history) = snapshot
        .history
        .iter()
        .find(|(c, _)| *c == to_bob)
        .expect("the conversation");
    assert_eq!(history[0].body, "hello");
    connected(&new).await;

    // what bob says reaches both, and both are the same person to him
    for (conv, text) in [(us, "to both of you"), (club, "in the club")] {
        say(&bob, conv, text);
        hears(&main, &bob, text).await;
        hears(&new, &bob, text).await;
    }
    // and what one of them does shows on the other
    for (conv, text) in [(to_bob, "from the laptop"), (club, "here too")] {
        say(&new, conv, text);
        hears(&bob, &main, text).await;
        hears(&main, &new, text).await;
        let text = format!("{text}, from the main one");
        say(&main, conv, &text);
        hears(&bob, &main, &text).await;
        hears(&new, &main, &text).await;
    }
    let alerts = ConvAlerts {
        messages: Some(Tell::Nothing),
        everyone: None,
    };
    let conv = to_bob;
    new.send(Command::SetConvAlerts { conv, alerts });
    wait(&main, "the setting", |e| match e {
        Event::Contact(c) => c.muted.then_some(()),
        _ => None,
    })
    .await;

    // a call rings on both, until one of them answers
    bob.send(Command::StartCall(main.me));
    let mut calls = Vec::new();
    for h in [&main, &new] {
        let rings = |e: &Event| match e {
            Event::IncomingCall { call, from } if *from == bob.me => Some(*call),
            _ => None,
        };
        calls.push(wait(h, "the call", rings).await);
    }
    assert_eq!(calls[0], calls[1]);
    new.send(Command::AcceptCall(calls[0]));
    wait(&main, "the end of the ringing", |e| {
        matches!(e, Event::IncomingCallCancelled { .. }).then_some(())
    })
    .await;
    wait(&bob, "the answer", |e| match e {
        Event::Call(Some(c)) => (c.phase == CallPhase::Active).then_some(()),
        _ => None,
    })
    .await;
    new.send(Command::LeaveCall);
    wait(&bob, "the end", |e| {
        matches!(e, Event::Call(None)).then_some(())
    })
    .await;

    // it leaves: bob writes to the main device only
    let laptop = snapshot.own_devices[1].key;
    main.send(Command::RemoveDevice(laptop));
    wait(&main, "the list", |e| match e {
        Event::OwnDevices(d) => (d.len() == 1).then_some(()),
        _ => None,
    })
    .await;
    wait(&new, "its removal", |e| {
        matches!(e, Event::Removed).then_some(())
    })
    .await;
    say(&main, club, "it left");
    hears(&bob, &main, "it left").await;
    // a slow save can hold what bob sent it during the call: the relay has
    // that once it has something he sent later
    say(&bob, us, "did it leave?");
    hears(&main, &bob, "did it leave?").await;
    // what it did not acknowledge as it left
    let queued = relay.queued_for(&laptop).await;
    for (conv, text) in [(us, "one of you"), (club, "one in the club")] {
        say(&bob, conv, text);
        hears(&main, &bob, text).await;
    }
    assert_eq!(
        relay.queued_for(&laptop).await,
        queued,
        "nothing more for it"
    );

    // and stays offline once started again
    assert!(new.stop(Duration::from_secs(30)));
    drop(new);
    let new = start(config("new")).unwrap();
    let removed = wait(&new, "its profile", |e| match e {
        Event::Ready(s) => Some(s.removed),
        _ => None,
    });
    assert!(removed.await);
    let back = tokio::time::timeout(Duration::from_secs(2), connected(&new));
    assert!(back.await.is_err(), "it reached the relay");
    let _ = std::fs::remove_dir_all(dirs);
}
