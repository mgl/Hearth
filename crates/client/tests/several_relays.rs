//! One app on two relays: a profile for each, open at once, with an identity
//! of its own and the same settings.

use hearth_client::*;
use std::time::Duration;

async fn wait<T>(h: &ClientHandle, what: &str, mut f: impl FnMut(Event) -> Option<T>) -> T {
    let fut = async {
        loop {
            if let Some(t) = f(h.events.recv().await.expect("event channel closed")) {
                return t;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(20), fut)
        .await
        .unwrap_or_else(|_| panic!("timeout waiting for {what}"))
}

async fn relay(name: &str) -> hearth_server::ServerHandle {
    hearth_server::start(hearth_server::Config {
        name: name.into(),
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    })
    .await
    .unwrap()
}

async fn stop(h: ClientHandle) {
    let stopped = tokio::task::spawn_blocking(move || h.stop(Duration::from_secs(5)));
    assert!(stopped.await.unwrap());
}

/// Open a profile as the app does, and give what it holds.
async fn open(
    all: &Profiles,
    name: &str,
    together: &Together,
    passphrase: Option<&str>,
) -> (ClientHandle, Snapshot) {
    let passphrase = passphrase.map(String::from);
    let h = start(ClientConfig {
        server: None,
        data_dir: all.path(name),
        passphrase: passphrase.clone(),
        audio: false,
    });
    let h = h.unwrap().with(together);
    let s = wait(&h, "ready", |e| match e {
        Event::Ready(s) => Some(*s),
        _ => None,
    })
    .await;
    h.settle(&s, passphrase);
    (h, s)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_app_is_on_two_relays() {
    let relays = [relay("Chess club").await, relay("Family").await];
    let root = std::env::temp_dir().join(format!("hearth-several-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let all = Profiles::new(&root);
    let names = [String::new(), Profiles::fresh()];
    let together = Together::default();
    let mut clients = Vec::new();
    for (name, relay) in names.iter().zip(&relays) {
        let (h, _) = open(&all, name, &together, None).await;
        h.send(Command::SetRelay(relay.addr.to_string()));
        let named = wait(&h, "the name of the relay", |e| match e {
            Event::RelayNames(n) if !n.announced.is_empty() => Some(n),
            _ => None,
        });
        let expected = if name.is_empty() {
            "Chess club"
        } else {
            "Family"
        };
        assert_eq!(named.await.shown(), Some(expected));
        clients.push(h);
    }
    assert_ne!(clients[0].me, clients[1].me, "one identity for each relay");

    // what is set on one is set on both, and what is theirs is not
    let quiet = AlertSettings {
        do_not_disturb: true,
        ..Default::default()
    };
    clients[1].send(Command::SetAlerts(quiet));
    let shared = clients[0].together().settings().unwrap();
    assert_eq!(shared.alerts, quiet);
    clients[1].send_alone(Command::SetDisplayName("Al".into()));
    clients[0].send(Command::SetPassphrase(Some(Passphrase("horse".into()))));
    for h in clients {
        let set = wait(&h, "the passphrase", |e| match e {
            Event::Passphrase(set) => Some(set),
            _ => None,
        });
        assert!(set.await);
        stop(h).await;
    }

    // the next start finds both, and the passphrase of one opens the other
    all.set_order(&[names[1].clone(), names[0].clone()])
        .await
        .unwrap();
    let there = all.list().await.unwrap();
    assert_eq!(there, [names[1].clone(), names[0].clone()]);
    let together = Together::default();
    let (second, s) = open(&all, &there[0], &together, Some("horse")).await;
    assert_eq!((s.alerts, s.display_name.as_str()), (quiet, "Al"));
    assert_eq!(s.relay_names.shown(), Some("Family"), "known while offline");
    let passphrase = together.passphrase();
    let (first, s) = open(&all, &there[1], &together, passphrase.as_deref()).await;
    assert_eq!((s.alerts, s.display_name.as_str()), (quiet, ""));

    // one goes, and the other is as it was
    stop(first).await;
    all.erase(&there[1]).await.unwrap();
    assert_eq!(all.list().await.unwrap(), [names[1].clone()]);
    stop(second).await;
    let (second, s) = open(&all, &names[1], &Together::default(), Some("horse")).await;
    assert_eq!(s.display_name, "Al");
    stop(second).await;
    for r in relays {
        r.shutdown().await;
    }
    let _ = std::fs::remove_dir_all(&root);
}
