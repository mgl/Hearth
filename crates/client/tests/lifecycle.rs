//! Client lifetimes. A client that shuts down must give back everything it
//! took (tasks, threads, sockets, files), so starting and stopping clients
//! over and over does not grow the process, whether a client runs on the
//! caller's runtime or on its own (Linux only: the counts come from
//! /proc/self). And [`ClientHandle::stop`] must return only once the client
//! has saved its state, as an application that quits relies on it.

use hearth_client::*;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn tmp(what: &str) -> PathBuf {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    );
    std::env::temp_dir().join(format!("hearth-life-{what}-{:x}", h.finish()))
}

#[cfg(target_os = "linux")]
fn count(dir: &str) -> usize {
    std::fs::read_dir(dir).unwrap().count()
}

#[cfg(target_os = "linux")]
fn fds() -> usize {
    count("/proc/self/fd")
}

#[cfg(target_os = "linux")]
fn threads() -> usize {
    count("/proc/self/task")
}

#[cfg(target_os = "linux")]
fn tasks() -> usize {
    tokio::runtime::Handle::current()
        .metrics()
        .num_alive_tasks()
}

async fn wait<T>(h: &ClientHandle, what: &str, mut f: impl FnMut(&Event) -> Option<T>) -> T {
    let fut = async {
        loop {
            let e = h.events.recv().await.expect("event channel closed");
            if let Some(t) = f(&e) {
                return t;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(15), fut)
        .await
        .unwrap_or_else(|_| panic!("timeout waiting for {what}"))
}

async fn connected(h: &ClientHandle) {
    wait(h, "connection", |e| {
        matches!(e, Event::Connection(ConnState::Connected { .. })).then_some(())
    })
    .await;
}

/// The lowest count, over one second, of descriptors, threads and tasks: a
/// client that saves its profile holds one more thread meanwhile, for as long
/// as the disk takes, while a leak never leaves the count.
#[cfg(target_os = "linux")]
async fn held() -> (usize, usize, usize) {
    let mut low = (fds(), threads(), tasks());
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        low.0 = low.0.min(fds());
        low.1 = low.1.min(threads());
        low.2 = low.2.min(tasks());
    }
    low
}

/// One client life: start, talk to `peer`, stop.
#[cfg(target_os = "linux")]
async fn life(addr: &str, dir: &Path, peer: &ClientHandle, i: usize) {
    let h = start_in_runtime(ClientConfig {
        server: Some(addr.into()),
        data_dir: dir.to_path_buf(),
        passphrase: None,
        audio: false,
    })
    .unwrap();
    connected(&h).await;
    let body = format!("life {i}");
    h.send(Command::SendText {
        conv: ConvId::Direct(peer.me),
        channel: None,
        body: body.clone(),
        reply: None,
    });
    wait(peer, &body, |e| match e {
        Event::Message(m) if m.body == body => Some(()),
        _ => None,
    })
    .await;
    stop(h).await;
}

/// Shut a client down and wait until every task that could still emit an
/// event is gone: the event channel then closes.
async fn stop(h: ClientHandle) {
    h.send(Command::Shutdown);
    let closed = async { while h.events.recv().await.is_ok() {} };
    tokio::time::timeout(Duration::from_secs(10), closed)
        .await
        .expect("the client's tasks still run 10 s after shutdown");
}

#[cfg(target_os = "linux")]
#[test]
fn clients_give_back_what_they_took() {
    // idle threads of the blocking pool (file saves) leave after 100 ms
    // rather than 10 s, so that the counts below are not a race
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .thread_keep_alive(Duration::from_millis(100))
        .enable_all()
        .build()
        .unwrap()
        .block_on(give_back());
}

#[cfg(target_os = "linux")]
async fn give_back() {
    let server = hearth_server::start(hearth_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    })
    .await
    .unwrap();
    let addr = server.addr.to_string();
    let peer_dir = tmp("peer");
    let peer = start_in_runtime(ClientConfig {
        server: Some(addr.clone()),
        data_dir: peer_dir.clone(),
        passphrase: None,
        audio: false,
    })
    .unwrap();
    connected(&peer).await;
    let dir = tmp("client");

    // warm up: first-use allocations (TLS, caches, the profile on disk)
    for i in 0..3 {
        life(&addr, &dir, &peer, i).await;
    }
    let before = held().await;
    for i in 3..23 {
        life(&addr, &dir, &peer, i).await;
    }
    let after = held().await;
    eprintln!("fds, threads, tasks: before {before:?}, after 20 lives {after:?}");
    assert!(
        after.0 <= before.0,
        "file descriptors: {before:?} -> {after:?}"
    );
    assert!(after.1 <= before.1, "threads: {before:?} -> {after:?}");
    assert!(after.2 <= before.2, "tasks: {before:?} -> {after:?}");

    // the desktop's way: each client on a runtime of its own
    let before = (after.0, after.1);
    for i in 23..28 {
        let h = start(ClientConfig {
            server: Some(addr.clone()),
            data_dir: dir.clone(),
            passphrase: None,
            audio: false,
        })
        .unwrap();
        connected(&h).await;
        let body = format!("life {i}");
        h.send(Command::SendText {
            conv: ConvId::Direct(peer.me),
            channel: None,
            body: body.clone(),
            reply: None,
        });
        wait(&peer, &body, |e| match e {
            Event::Message(m) if m.body == body => Some(()),
            _ => None,
        })
        .await;
        stop(h).await;
    }
    // their runtimes stop just after the clients do
    let mut after = (fds(), threads());
    for _ in 0..50 {
        if after.0 <= before.0 && after.1 <= before.1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        after = (fds(), threads());
    }
    eprintln!("own runtimes: fds, threads: before {before:?}, after 5 lives {after:?}");
    assert!(
        after.0 <= before.0,
        "file descriptors: {before:?} -> {after:?}"
    );
    assert!(after.1 <= before.1, "threads: {before:?} -> {after:?}");

    stop(peer).await;
    server.shutdown().await;
    for d in [dir, peer_dir] {
        let _ = std::fs::remove_dir_all(d);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_returns_once_the_state_is_saved() {
    let server = hearth_server::start(hearth_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    })
    .await
    .unwrap();
    let cfg = ClientConfig {
        server: Some(server.addr.to_string()),
        data_dir: tmp("stop"),
        passphrase: None,
        audio: false,
    };
    let ready = |h: ClientHandle| async move {
        let name = wait(&h, "ready", |e| match e {
            Event::Ready(s) => Some(s.display_name.clone()),
            _ => None,
        })
        .await;
        (h, name)
    };
    let (mut h, _) = ready(start(cfg.clone()).unwrap()).await;
    let mut fastest = Duration::MAX;
    for i in 0..5 {
        connected(&h).await;
        // changed just before the quit: the final save must hold it
        let name = format!("name {i}");
        h.send(Command::SetDisplayName(name.clone()));
        let (stopped, took) = tokio::task::spawn_blocking(move || {
            let t = std::time::Instant::now();
            (h.stop(Duration::from_secs(5)), t.elapsed())
        })
        .await
        .unwrap();
        fastest = fastest.min(took);
        assert!(stopped, "the client did not stop within 5 s");
        let (next, saved) = ready(start(cfg.clone()).unwrap()).await;
        assert_eq!(saved, name, "the last change was not saved");
        h = next;
    }
    // (the wait for a save still under way, 3 s, is the browser's)
    assert!(
        fastest < Duration::from_secs(2),
        "the client waited for nothing: {fastest:?}"
    );
    assert!(
        tokio::task::spawn_blocking(move || h.stop(Duration::from_secs(5)))
            .await
            .unwrap()
    );
    server.shutdown().await;
    let _ = std::fs::remove_dir_all(&cfg.data_dir);
}
