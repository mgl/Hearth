//! Heap across client lifetimes and conversations: a counting allocator
//! tracks the bytes alive in this test process (relay and clients together).
//! Once two clients have stopped, what is left must not depend on how many
//! times they ran nor on how many messages they exchanged.

#![expect(unsafe_code, reason = "a counting allocator")]

use hearth_client::*;
use std::alloc::{GlobalAlloc, Layout, System};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::Duration;

struct Counting;

static LIVE: AtomicIsize = AtomicIsize::new(0);

// SAFETY: every call goes to the allocator of the system, as it came.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: as the caller promises.
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            LIVE.fetch_add(layout.size() as isize, Ordering::Relaxed);
        }
        p
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: as the caller promises.
        let p = unsafe { System.alloc_zeroed(layout) };
        if !p.is_null() {
            LIVE.fetch_add(layout.size() as isize, Ordering::Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: as the caller promises.
        unsafe { System.dealloc(ptr, layout) };
        LIVE.fetch_sub(layout.size() as isize, Ordering::Relaxed);
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: as the caller promises.
        let p = unsafe { System.realloc(ptr, layout, new_size) };
        if !p.is_null() {
            LIVE.fetch_add(
                new_size as isize - layout.size() as isize,
                Ordering::Relaxed,
            );
        }
        p
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

fn live() -> isize {
    LIVE.load(Ordering::Relaxed)
}

fn tmp(what: &str) -> PathBuf {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    );
    std::env::temp_dir().join(format!("hearth-heap-{what}-{:x}", h.finish()))
}

fn client(addr: &str, dir: &Path) -> ClientHandle {
    start_in_runtime(ClientConfig {
        server: Some(addr.into()),
        data_dir: dir.to_path_buf(),
        passphrase: None,
        audio: false,
    })
    .unwrap()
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

async fn stop(h: ClientHandle) {
    h.send(Command::Shutdown);
    let closed = async { while h.events.recv().await.is_ok() {} };
    tokio::time::timeout(Duration::from_secs(10), closed)
        .await
        .expect("the client's tasks still run 10 s after shutdown");
}

async fn say(from: &ClientHandle, to: &ClientHandle, body: String) {
    from.send(Command::SendText {
        conv: ConvId::Direct(to.me),
        channel: None,
        body: body.clone(),
        reply: None,
    });
    wait(to, &body, |e| match e {
        Event::Message(m) if m.body == body => Some(()),
        _ => None,
    })
    .await;
}

/// The live heap once quiet: the lowest of a few readings, so that a buffer
/// in flight at one instant does not count.
async fn settled() -> isize {
    let mut low = isize::MAX;
    for _ in 0..5 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        low = low.min(live());
    }
    low
}

/// Two clients start, connect, exchange `messages` messages and stop: all
/// that is left is the relay's state, and whatever leaked. The relay must
/// hold no message for them: they acknowledged all they received, even what
/// came just before they stopped.
async fn session(
    server: &hearth_server::ServerHandle,
    a_dir: &Path,
    b_dir: &Path,
    messages: usize,
) {
    let addr = &server.addr.to_string();
    let a = client(addr, a_dir);
    let b = client(addr, b_dir);
    connected(&a).await;
    connected(&b).await;
    for i in 0..messages {
        if i % 2 == 0 {
            say(&a, &b, format!("message {i}")).await;
        } else {
            say(&b, &a, format!("message {i}")).await;
        }
    }
    stop(a).await;
    stop(b).await;
    assert_eq!(server.queued_messages(), 0, "messages left on the relay");
}

/// Most a run may leave behind: the relay keeps a few buffers that grow to a
/// steady size, and TLS tickets for resumption (a bounded cache), but nothing
/// per message.
const SLACK: isize = 64 * 1024;
/// Most what the first measured session may leave once: something warm-up
/// did not fill yet (on macOS runners, about 300 KB, then nothing more).
const ONCE: isize = 1024 * 1024;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_heap_does_not_grow() {
    let server = hearth_server::start(hearth_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    })
    .await
    .unwrap();
    let (a_dir, b_dir) = (tmp("a"), tmp("b"));

    // warm up: profiles created, sessions established, caches filled
    for _ in 0..3 {
        session(&server, &a_dir, &b_dir, 4).await;
    }
    let base = settled().await;
    let mut levels = Vec::new();
    for _ in 0..10 {
        session(&server, &a_dir, &b_dir, 4).await;
        levels.push(settled().await - base);
    }
    eprintln!("heap left after each of 10 sessions, over the warm-up: {levels:?}");
    assert!(levels[0] < ONCE, "one session left {} bytes", levels[0]);
    // growth, from one session to the next ten
    let grown = levels[9] - levels[0];
    assert!(grown < SLACK, "9 sessions left {grown} bytes: {levels:?}");

    let base = settled().await;
    session(&server, &a_dir, &b_dir, 300).await;
    let after_300 = settled().await - base;
    session(&server, &a_dir, &b_dir, 300).await;
    let after_600 = settled().await - base;
    eprintln!("heap left after 300 and 600 more messages: {after_300}, {after_600}");
    assert!(
        after_600 - after_300 < SLACK,
        "300 messages left {} bytes",
        after_600 - after_300
    );

    server.shutdown().await;
    for d in [a_dir, b_dir] {
        let _ = std::fs::remove_dir_all(d);
    }
}
