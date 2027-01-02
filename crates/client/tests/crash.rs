//! What survives when a client, the relay, or both, are killed at any moment
//! while they work: no message that a client shows is lost, none comes twice,
//! and everything starts again.
//!
//! The one killed runs in a process of its own: this test binary, asked to be
//! it by an environment variable.

#![cfg(unix)]

use clos_client::*;
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command as Process, Stdio};
use std::time::{Duration, Instant};

const ROLE: &str = "CLOS_CRASH_ROLE";
/// The silence that ends a connection: clients must notice before that the
/// relay they knew is gone. They do at their next keep-alive, after
/// [`clos_proto::KEEP_ALIVE_SECS`] at most, and are back a little later.
const TIMEOUT: Duration = Duration::from_secs(clos_proto::IDLE_SECS);

fn random() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let h = std::collections::hash_map::RandomState::new();
    h.build_hasher().finish()
}

/// Removed at the end, unless the test fails.
struct Dir(PathBuf);

impl Dir {
    fn new(what: &str) -> Self {
        let name = format!("clos-crash-{what}-{:x}", random());
        Self(std::env::temp_dir().join(name))
    }

    fn display(&self) -> String {
        self.0.display().to_string()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

/// A process that can be killed, killed when dropped.
struct Killed(Child);

impl Killed {
    /// This test binary in `role`, with its first word.
    fn start(role: &str, args: &[&str]) -> (Self, String) {
        let mut child = Process::new(std::env::current_exe().unwrap())
            .args(["--exact", "role", "--nocapture", "--test-threads=1"])
            .env(ROLE, [&[role], args].concat().join("\n"))
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let word = lines.find_map(|l| Some(l.ok()?.split_once("ready ")?.1.to_owned()));
        // what it writes from now on goes nowhere, but goes
        std::thread::spawn(move || lines.for_each(drop));
        (Self(child), word.expect("it did not start"))
    }

    /// SIGKILL: it can do nothing about it.
    fn kill(mut self) {
        let ended = self.0.try_wait().unwrap();
        assert!(ended.is_none(), "it stopped by itself: {ended:?}");
        self.0.kill().unwrap();
        self.0.wait().unwrap();
    }
}

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Not a test, but what the killed processes run.
#[test]
fn role() {
    let Ok(role) = std::env::var(ROLE) else {
        return;
    };
    let role: Vec<&str> = role.split('\n').collect();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    match role[..] {
        ["relay", listen, dir] => runtime.block_on(async {
            let relay = relay(listen, Path::new(dir)).await;
            println!("\nready {}", relay.addr);
            std::future::pending::<()>().await
        }),
        ["writer", server, dir, peer] => runtime.block_on(write(server, Path::new(dir), peer)),
        _ => panic!("{role:?}"),
    }
}

async fn relay(listen: &str, dir: &Path) -> clos_server::ServerHandle {
    let start = Instant::now();
    loop {
        let config = clos_server::Config {
            listen: listen.parse().unwrap(),
            data: Some(dir.to_path_buf()),
            ..Default::default()
        };
        match clos_server::start(config).await {
            Ok(relay) => return relay,
            // the port of the last one takes a moment to be free
            Err(e) if start.elapsed() > Duration::from_secs(20) => panic!("{e:#}"),
            Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
}

fn client(server: &str, dir: &Path) -> ClientHandle {
    start(ClientConfig {
        server: Some(server.into()),
        data_dir: dir.to_path_buf(),
        passphrase: None,
        audio: false,
    })
    .unwrap()
}

async fn wait<T>(h: &ClientHandle, what: &str, mut f: impl FnMut(Event) -> Option<T>) -> T {
    let found = async {
        loop {
            if let Some(t) = f(h.events.recv().await.expect("the client stopped")) {
                return t;
            }
        }
    };
    let found = tokio::time::timeout(TIMEOUT, found).await;
    found.unwrap_or_else(|_| panic!("timeout: {what}"))
}

async fn snapshot(h: &ClientHandle) -> Box<Snapshot> {
    wait(h, "ready", |e| match e {
        Event::Ready(s) => Some(s),
        _ => None,
    })
    .await
}

fn text(conv: ConvId, body: String) -> Command {
    Command::SendText {
        conv,
        channel: None,
        body,
        reply: None,
    }
}

/// Write to `peer` without end, numbering the messages after those of the
/// profile.
async fn write(server: &str, dir: &Path, peer: &str) {
    let h = client(server, dir);
    let snapshot = snapshot(&h).await;
    let conv = ConvId::Direct(parse_identity(peer).unwrap());
    let last = bodies(&snapshot, &conv).last().copied();
    let mut n = last.map_or(0, |n| n + 1);
    println!("\nready {}", identity_to_string(&h.me));
    loop {
        h.send(text(conv, n.to_string()));
        n += 1;
        tokio::time::sleep(Duration::from_millis(random() % 40)).await;
    }
}

/// The numbers written in a conversation.
fn bodies(s: &Snapshot, conv: &ConvId) -> Vec<u64> {
    let of = s.history.iter().filter(|(c, _)| c == conv);
    let messages = of.flat_map(|(_, messages)| messages);
    messages.map(|m| m.body.parse().unwrap()).collect()
}

/// The next number from anyone.
async fn received(h: &ClientHandle) -> u64 {
    wait(h, "a message", |e| match e {
        Event::Message(m) if !m.outgoing => Some(m.body.parse().unwrap()),
        _ => None,
    })
    .await
}

async fn stop(h: ClientHandle) {
    let stopped = tokio::task::spawn_blocking(move || h.stop(Duration::from_secs(10)));
    assert!(stopped.await.unwrap());
}

/// Each life of the writer goes on from the messages its profile has. One sent
/// but not saved would come again with the same number, one saved but not sent
/// would be missing, and one encrypted with a key used before would be dropped.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_killed_while_it_writes_loses_nothing() {
    let (dir, reader_dir) = (Dir::new("writer"), Dir::new("reader"));
    let relay = clos_server::start(clos_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    });
    let relay = relay.await.unwrap();
    let server = relay.addr.to_string();
    let reader = client(&server, &reader_dir.0);
    let me = identity_to_string(&reader.me);
    let mut read = Vec::new();
    for _ in 0..10 {
        let args = [server.clone(), dir.display(), me.clone()];
        let role = tokio::task::spawn_blocking(move || {
            let [server, dir, me] = &args;
            Killed::start("writer", &[server, dir, me])
        });
        let (writer, _) = role.await.unwrap();
        // it works: one more came
        read.push(received(&reader).await);
        tokio::time::sleep(Duration::from_millis(random() % 500)).await;
        writer.kill();
    }
    let h = client(&server, &dir.0);
    let mut written = bodies(&*snapshot(&h).await, &ConvId::Direct(reader.me));
    // and it writes on
    written.push(written.len() as u64);
    let last = written.last().unwrap();
    h.send(text(ConvId::Direct(reader.me), last.to_string()));
    while read.last() != Some(last) {
        read.push(received(&reader).await);
    }
    assert_eq!(written, (0..=*last).collect::<Vec<_>>());
    assert_eq!(read, written);
    stop(h).await;
    stop(reader).await;
    relay.shutdown().await;
}

/// The relay said that it had each message that `a` stopped sending, so it
/// must still have it once killed, whether `b` is there or not.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_relay_killed_while_clients_talk_loses_nothing() {
    let (dir, a_dir, b_dir) = (Dir::new("relay"), Dir::new("a"), Dir::new("b"));
    let start = |listen: String| {
        let dir = dir.display();
        tokio::task::spawn_blocking(move || Killed::start("relay", &[&listen, &dir]))
    };
    let (mut relay, addr) = start("127.0.0.1:0".into()).await.unwrap();
    let (a, mut b) = (client(&addr, &a_dir.0), Some(client(&addr, &b_dir.0)));
    let conv = ConvId::Direct(b.as_ref().unwrap().me);
    let mut read = Vec::new();
    let mut sent = BTreeSet::new();
    let mut n: u64 = 0;
    for there in [true, false, true, false, true, false] {
        // they know each other from the first round on
        if !there {
            stop(b.take().unwrap()).await;
        }
        for _ in 0..1 + random() % 20 {
            a.send(text(conv, n.to_string()));
            n += 1;
            tokio::time::sleep(Duration::from_millis(random() % 20)).await;
        }
        if !there {
            // nobody else has them any more
            while sent.len() < n as usize {
                let id = wait(&a, "sent", |e| match e {
                    Event::MessageStatus { id, status, .. } => {
                        (status != MessageStatus::Pending).then_some(id)
                    }
                    _ => None,
                });
                sent.insert(id.await);
            }
        }
        relay.kill();
        relay = start(addr.clone()).await.unwrap().0;
        let b = b.get_or_insert_with(|| client(&addr, &b_dir.0));
        while read.last() != Some(&(n - 1)) {
            read.push(received(b).await);
        }
    }
    assert_eq!(read, (0..n).collect::<Vec<_>>());
    stop(a).await;
    stop(b.unwrap()).await;
    relay.kill();
}
