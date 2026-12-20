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
        Event::Ready(s) => Some(s.relay.clone()),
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
    h.send(Command::SetRelay("".into()));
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
    assert_eq!(set, addr);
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
