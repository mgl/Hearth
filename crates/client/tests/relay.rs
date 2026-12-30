//! The relay a profile uses: chosen in the app and saved, its certificate
//! pinned on first use.

use hearth_client::*;
use std::net::SocketAddr;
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

/// Connection attempts for `secs`: none may succeed, and some must fail.
async fn refused(h: &ClientHandle, secs: u64) {
    let mut failed = 0;
    let end = tokio::time::Instant::now() + Duration::from_secs(secs);
    while let Ok(e) = tokio::time::timeout_at(end, h.events.recv()).await {
        match e.expect("event channel closed") {
            Event::Connection(ConnState::Connected { .. }) => {
                panic!("connected to an unknown certificate")
            }
            Event::Connection(ConnState::Offline { .. }) => failed += 1,
            _ => {}
        }
    }
    assert!(failed > 0, "no connection attempt failed");
}

async fn relay(listen: SocketAddr) -> hearth_server::ServerHandle {
    hearth_server::start(hearth_server::Config {
        listen,
        ..Default::default()
    })
    .await
    .unwrap()
}

fn profile(what: &str, server: Option<String>) -> ClientConfig {
    ClientConfig {
        server,
        data_dir: std::env::temp_dir().join(format!("hearth-relay-{what}-{}", std::process::id())),
        passphrase: None,
        audio: false,
    }
}

async fn stop(h: ClientHandle) {
    assert!(
        tokio::task::spawn_blocking(move || h.stop(Duration::from_secs(5)))
            .await
            .unwrap()
    );
}

async fn snapshot_relay(h: &ClientHandle) -> Option<String> {
    wait(h, "ready", |e| match e {
        Event::Ready(s) => Some(s.relay.as_ref().map(|r| r.addr.clone())),
        _ => None,
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_relay_is_chosen_in_the_app_and_saved() {
    let server = relay("127.0.0.1:0".parse().unwrap()).await;
    let cfg = profile("chosen", None);
    // a new profile has no relay: it waits for one
    let h = start(cfg.clone()).unwrap();
    assert_eq!(snapshot_relay(&h).await, None);
    h.send(Command::SetRelay(String::new()));
    wait(&h, "an error", |e| {
        matches!(e, Event::Error(_)).then_some(())
    })
    .await;
    let addr = server.addr.to_string();
    h.send(Command::SetRelay(format!(" {addr} ")));
    let set = wait(&h, "the relay", |e| match e {
        Event::Relay(r) => Some(r.clone()),
        _ => None,
    })
    .await;
    assert_eq!(set.addr, addr);
    connected(&h).await;
    stop(h).await;
    // saved: the next start connects to it with no address given
    let h = start(cfg.clone()).unwrap();
    assert_eq!(snapshot_relay(&h).await, Some(addr));
    connected(&h).await;
    stop(h).await;
    server.shutdown().await;
    let _ = std::fs::remove_dir_all(&cfg.data_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_relay_certificate_is_pinned_on_first_use() {
    let first = relay("127.0.0.1:0".parse().unwrap()).await;
    let addr = first.addr;
    let cfg = profile("pinned", Some(addr.to_string()));
    let h = start(cfg.clone()).unwrap();
    connected(&h).await;
    // another relay, with another certificate, takes the address
    first.shutdown().await;
    let other = relay(addr).await;
    refused(&h, 4).await;
    // the pin was saved with the profile
    stop(h).await;
    let h = start(cfg.clone()).unwrap();
    refused(&h, 3).await;
    // a relay chosen in its place is trusted on first use in turn
    let third = relay("127.0.0.1:0".parse().unwrap()).await;
    h.send(Command::SetRelay(third.addr.to_string()));
    connected(&h).await;
    stop(h).await;
    for r in [other, third] {
        r.shutdown().await;
    }
    let _ = std::fs::remove_dir_all(&cfg.data_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_certificate_is_accepted_once_given() {
    let first = relay("127.0.0.1:0".parse().unwrap()).await;
    let addr = first.addr;
    let cfg = profile("renewed", Some(addr.to_string()));
    let h = start(cfg.clone()).unwrap();
    connected(&h).await;
    first.shutdown().await;
    let other = relay(addr).await;
    refused(&h, 3).await;
    // its owner tells its new hash: no restart needed
    let relay = Relay {
        addr: addr.to_string(),
        pins: vec![hearth_crypto::prims::sha256(&[&other.cert_der])],
    };
    h.send(Command::SetRelay(relay.to_string()));
    connected(&h).await;
    stop(h).await;
    other.shutdown().await;
    let _ = std::fs::remove_dir_all(&cfg.data_dir);
}

/// The relay `h` uses once it has connected and pinned its certificate.
async fn pinned(h: &ClientHandle) -> Relay {
    wait(h, "the pinned relay", |e| match e {
        Event::Relay(r) if !r.pins.is_empty() => Some(r.clone()),
        _ => None,
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_invite_joins_its_relay_and_adds_the_contact() {
    let server = relay("127.0.0.1:0".parse().unwrap()).await;
    let alice_cfg = profile("inviter", Some(server.addr.to_string()));
    let alice = start(alice_cfg.clone()).unwrap();
    alice.send(Command::SetDisplayName("Alice".into()));
    let theirs = pinned(&alice).await;
    let link = Invite {
        id: alice.me,
        name: "Alice".into(),
        relay: Some(theirs.clone()),
    }
    .link();

    // a new profile, with no relay: the invite gives it Alice's, pinned
    let bob_cfg = profile("invited", None);
    let bob = start(bob_cfg.clone()).unwrap();
    bob.send(Command::AcceptInvite(Invite::parse(&link).unwrap()));
    let joined = wait(&bob, "the relay", |e| match e {
        Event::Relay(r) => Some(r.clone()),
        _ => None,
    })
    .await;
    assert_eq!(joined, theirs);
    let contact = wait(&bob, "the contact", |e| match e {
        Event::Contact(c) => Some(c.clone()),
        _ => None,
    })
    .await;
    assert_eq!((contact.id, contact.name.as_str()), (alice.me, "Alice"));
    connected(&bob).await;
    // again, now on the same relay: nothing to warn about
    bob.send(Command::AcceptInvite(Invite::parse(&link).unwrap()));
    wait(&bob, "the contact again", |e| match e {
        Event::Error(m) => panic!("{m}"),
        Event::Contact(c) if c.id == alice.me => Some(()),
        _ => None,
    })
    .await;

    // a profile on another relay adds the contact, keeps its relay, and is told
    let other = relay("127.0.0.1:0".parse().unwrap()).await;
    let carol_cfg = profile("elsewhere", Some(other.addr.to_string()));
    let carol = start(carol_cfg.clone()).unwrap();
    pinned(&carol).await;
    carol.send(Command::AcceptInvite(Invite::parse(&link).unwrap()));
    let said = wait(&carol, "an error", |e| match e {
        Event::Error(m) => Some(m.to_string()),
        Event::Relay(r) => panic!("moved to {r}"),
        _ => None,
    })
    .await;
    assert!(
        said.contains(&theirs.addr) && said.contains(&other.addr.to_string()),
        "{said}"
    );
    wait(&carol, "the contact", |e| {
        matches!(e, Event::Contact(c) if c.id == alice.me).then_some(())
    })
    .await;

    for h in [alice, bob, carol] {
        stop(h).await;
    }
    for r in [server, other] {
        r.shutdown().await;
    }
    for c in [alice_cfg, bob_cfg, carol_cfg] {
        let _ = std::fs::remove_dir_all(&c.data_dir);
    }
}

#[tokio::test]
async fn reconnecting_now_does_not_wait_for_the_next_retry() {
    // nothing can listen on port 0: attempts fail at once, each followed by
    // a longer wait
    let cfg = profile("retry", Some("127.0.0.1:0".into()));
    let h = start(cfg.clone()).unwrap();
    wait(&h, "a wait of 2 s or more", |e| match e {
        Event::Connection(ConnState::Offline {
            retry_in_ms: Some(ms),
            ..
        }) if *ms >= 2000 => Some(()),
        _ => None,
    })
    .await;
    h.reconnect_now();
    let retried = std::time::Instant::now();
    wait(&h, "an attempt", |e| {
        matches!(e, Event::Connection(ConnState::Connecting { attempt: 0 })).then_some(())
    })
    .await;
    assert!(retried.elapsed() < Duration::from_millis(1500));
    stop(h).await;
    let _ = std::fs::remove_dir_all(&cfg.data_dir);
}
