//! What the apps and their relay say to each other, as the network sees it:
//! the packets and the bytes of each thing that people do, with their IP and
//! UDP headers. Each has a most that it may cost.
//!
//! The limits are on what the packets carry. A packet of [`SMALL`] bytes or
//! fewer is an acknowledgement or a keep-alive of QUIC, or carries a few bytes
//! of ours: whether it leaves alone or with the next content depends on the
//! clocks of the system and on how busy the machine is, so these are counted
//! apart and held to a number, loosely. At rest they are all there is.
//!
//! `cargo test -p clos-client --test network_cost -- --nocapture` prints them.

use clos_client::*;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::UdpSocket;

/// Of IPv4 and UDP.
const HEADERS: u64 = 28;

/// The largest packet, with its headers, that counts as small: more than an
/// acknowledgement, a keep-alive, or the 15 bytes of a `Sent` or an `Ack`.
const SMALL: u64 = 100;

/// One way: all packets and their bytes, and those of the small ones.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Way {
    packets: u64,
    bytes: u64,
    small: u64,
    small_bytes: u64,
}

impl Way {
    /// The bytes of the packets that carry content.
    fn content(&self) -> u64 {
        self.bytes - self.small_bytes
    }
}

/// To the relay and from it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Cost {
    up: Way,
    down: Way,
}

#[derive(Default)]
struct Counters([AtomicU64; 8]);

impl Counters {
    /// `way` is 0 to the relay, 4 from it.
    fn add(&self, way: usize, len: usize) {
        let bytes = len as u64 + HEADERS;
        self.0[way].fetch_add(1, Relaxed);
        self.0[way + 1].fetch_add(bytes, Relaxed);
        if bytes <= SMALL {
            self.0[way + 2].fetch_add(1, Relaxed);
            self.0[way + 3].fetch_add(bytes, Relaxed);
        }
    }

    fn now(&self) -> [u64; 8] {
        std::array::from_fn(|i| self.0[i].load(Relaxed))
    }
}

/// The way of one client to `relay`, which counts what passes.
async fn way(relay: SocketAddr, count: Arc<Counters>) -> SocketAddr {
    let front = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let addr = front.local_addr().unwrap();
    tokio::spawn(async move {
        let mut flows = HashMap::<SocketAddr, Arc<UdpSocket>>::new();
        let mut buf = vec![0; 65_536];
        while let Ok((n, from)) = front.recv_from(&mut buf).await {
            let back = match flows.get(&from) {
                Some(back) => back.clone(),
                None => {
                    let back = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
                    back.connect(relay).await.unwrap();
                    flows.insert(from, back.clone());
                    let (front, count, back) = (front.clone(), count.clone(), back.clone());
                    let answers = back.clone();
                    tokio::spawn(async move {
                        let mut buf = vec![0; 65_536];
                        while let Ok(n) = answers.recv(&mut buf).await {
                            count.add(4, n);
                            let _ = front.send_to(&buf[..n], from).await;
                        }
                    });
                    back
                }
            };
            count.add(0, n);
            let _ = back.send(&buf[..n]).await;
        }
    });
    addr
}

struct Peer {
    h: ClientHandle,
    dir: PathBuf,
    server: String,
    count: Arc<Counters>,
    at: [u64; 8],
}

impl Peer {
    async fn new(relay: SocketAddr, name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("clos-cost-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let count = Arc::new(Counters::default());
        let server = way(relay, count.clone()).await.to_string();
        Self::open(server, dir, count).await
    }

    async fn open(server: String, dir: PathBuf, count: Arc<Counters>) -> Self {
        let h = start_in_runtime(ClientConfig {
            server: Some(server.clone()),
            data_dir: dir.clone(),
            passphrase: None,
            audio: false,
        })
        .unwrap();
        let at = count.now();
        let p = Self {
            h,
            dir,
            server,
            count,
            at,
        };
        p.wait(|e| matches!(e, Event::Connection(ConnState::Connected { .. })))
            .await;
        p
    }

    async fn again(self) -> Self {
        let Self {
            h,
            dir,
            server,
            count,
            ..
        } = self;
        let stop = tokio::task::spawn_blocking(move || h.stop(Duration::from_secs(10)));
        assert!(stop.await.unwrap());
        Self::open(server, dir, count).await
    }

    async fn wait(&self, f: impl Fn(&Event) -> bool) {
        let heard = async { while !f(&self.h.events.recv().await.expect("events")) {} };
        let limit = Duration::from_secs(20);
        tokio::time::timeout(limit, heard).await.expect("in time");
    }

    async fn hears(&self, text: &str) {
        self.wait(|e| matches!(e, Event::Message(m) if m.body == text && !m.outgoing))
            .await;
    }

    fn says(&self, conv: ConvId, body: &str) {
        self.h.send(Command::SendText {
            conv,
            channel: None,
            body: body.into(),
            reply: None,
        });
    }

    /// Since the last call.
    fn cost(&mut self) -> Cost {
        let now = self.count.now();
        let d: [u64; 8] = std::array::from_fn(|i| now[i] - self.at[i]);
        self.at = now;
        let way = |at: usize| Way {
            packets: d[at],
            bytes: d[at + 1],
            small: d[at + 2],
            small_bytes: d[at + 3],
        };
        Cost {
            up: way(0),
            down: way(4),
        }
    }
}

async fn quiet() {
    tokio::time::sleep(Duration::from_secs(4)).await;
}

/// The limits that were passed: all of them are told at the end, not the
/// first only.
static OVER: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Says what `what` cost each of `peers`. The packets that carry content may
/// not have more than `up` bytes for any of them to the relay or `down` from
/// it, and there may not be more than `small` small packets either way.
fn show(what: &str, peers: &mut [&mut Peer], up: u64, down: u64, small: u64) {
    eprintln!("== {what}");
    let mut most = [0; 3];
    for p in peers {
        let c = p.cost();
        for (name, w) in [("up  ", c.up), ("down", c.down)] {
            eprintln!(
                "   {name} {:4} packets {:7} bytes, of which {:7} of content and {:3} small",
                w.packets,
                w.bytes,
                w.content(),
                w.small
            );
        }
        let now = [
            c.up.content(),
            c.down.content(),
            c.up.small.max(c.down.small),
        ];
        most = std::array::from_fn(|i| most[i].max(now[i]));
    }
    let limits = [
        (up, "bytes of content sent"),
        (down, "bytes of content got"),
        (small, "small packets one way"),
    ];
    for (most, (limit, of)) in most.into_iter().zip(limits) {
        if most > limit {
            let over = format!("{what}: {most} {of}, over {limit}");
            OVER.lock().unwrap().push(over);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn costs() {
    let relay = clos_server::start(clos_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    })
    .await
    .unwrap();
    let mut a = Peer::new(relay.addr, "a").await;
    let mut b = Peer::new(relay.addr, "b").await;
    let mut c = Peer::new(relay.addr, "c").await;
    quiet().await;
    show(
        "new profile",
        &mut [&mut a, &mut b, &mut c],
        37_000,
        15_000,
        40,
    );

    a.h.send(Command::SetDisplayName("Alice".into()));
    b.h.send(Command::SetDisplayName("Bob".into()));
    let (da, db) = (ConvId::Direct(a.h.me), ConvId::Direct(b.h.me));
    a.h.send(Command::AddContact {
        id: b.h.me,
        name: "Bob".into(),
    });
    b.h.send(Command::AddContact {
        id: a.h.me,
        name: "Alice".into(),
    });
    a.says(db, "hi");
    b.hears("hi").await;
    b.says(da, "hello");
    a.hears("hello").await;
    quiet().await;
    // The first envelope to a device carries a handshake of 10 kB, and so does
    // each one sealed before the relay says that it took the first: one more
    // may go either way, as the clocks have it.
    show("contacts", &mut [&mut a, &mut b], 37_000, 48_000, 40);

    a.says(db, "one message");
    b.hears("one message").await;
    quiet().await;
    show("one message", &mut [&mut a, &mut b], 1_700, 1_700, 8);

    for i in 0..50 {
        let (from, to, conv) = if i % 2 == 0 {
            (&a, &b, db)
        } else {
            (&b, &a, da)
        };
        let t = format!("message number {i} of a conversation");
        from.says(conv, &t);
        to.hears(&t).await;
    }
    quiet().await;
    show(
        "50 messages in turn",
        &mut [&mut a, &mut b],
        13_500,
        13_500,
        150,
    );

    for i in 0..50 {
        a.says(db, &format!("burst {i}"));
    }
    b.hears("burst 49").await;
    quiet().await;
    show(
        "50 messages at once",
        &mut [&mut a, &mut b],
        13_000,
        15_000,
        150,
    );

    b.h.send(Command::MarkRead(da));
    quiet().await;
    show("read", &mut [&mut a, &mut b], 300, 300, 4);

    a.h.send(Command::AddContact {
        id: c.h.me,
        name: "Carol".into(),
    });
    a.h.send(Command::CreateGroup {
        name: "Team".into(),
        members: vec![b.h.me, c.h.me],
    });
    let g = Arc::new(std::sync::Mutex::new(None));
    let seen = g.clone();
    c.wait(move |e| match e {
        Event::Group(g) => {
            *seen.lock().unwrap() = Some(g.id);
            true
        }
        _ => false,
    })
    .await;
    let g = ConvId::Group(g.lock().unwrap().unwrap());
    for (p, others) in [(&a, [&b, &c]), (&b, [&a, &c]), (&c, [&a, &b])] {
        let t = format!("first {}", p.h.me[0]);
        p.says(g, &t);
        for o in others {
            o.hears(&t).await;
        }
    }
    quiet().await;
    // as above, with two people who meet
    show(
        "group of 3",
        &mut [&mut a, &mut b, &mut c],
        39_000,
        56_000,
        40,
    );
    for i in 0..50 {
        let t = format!("to the group {i}");
        a.says(g, &t);
        b.hears(&t).await;
    }
    quiet().await;
    show(
        "50 group messages",
        &mut [&mut a, &mut b, &mut c],
        20_000,
        19_500,
        300,
    );

    for _ in 0..1 {
        a.h.send(Command::SendFile {
            conv: db,
            channel: None,
            name: "x.bin".into(),
            data: vec![7; 4 << 20],
            caption: "file".into(),
            reply: None,
            original: true,
        });
    }
    b.hears("file").await;
    quiet().await;
    show(
        "file of 4 MiB, sent and maybe got",
        &mut [&mut a, &mut b],
        4_404_019,
        70_000,
        3_200,
    );

    tokio::time::sleep(Duration::from_secs(8)).await;
    a.cost();
    b.cost();
    c.cost();
    tokio::time::sleep(Duration::from_secs(60)).await;
    // at rest there are only keep-alives, four a minute from each end, each
    // with its acknowledgement; and, where that one is late by a tick of the
    // clock, as it often is on Windows, two probes that ask for it again
    show("idle 60 s", &mut [&mut a, &mut b, &mut c], 0, 0, 16);

    let mut a = a.again().await;
    quiet().await;
    b.cost();
    show("start again", &mut [&mut a], 16_000, 9_500, 30);
    let over = OVER.lock().unwrap();
    assert!(over.is_empty(), "{}", over.join("\n"));
}
