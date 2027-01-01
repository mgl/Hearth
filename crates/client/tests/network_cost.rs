//! What the apps and their relay say to each other, as the network sees it:
//! the packets and the bytes of each thing that people do, with their IP and
//! UDP headers. Each has a most that it may cost.
//!
//! `cargo test -p hearth-client --test network_cost -- --nocapture` prints them.

use hearth_client::*;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;
use tokio::net::UdpSocket;

/// Of IPv4 and UDP.
const HEADERS: u64 = 28;

/// Packets and bytes, to the relay and from it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Cost {
    up: (u64, u64),
    down: (u64, u64),
}

#[derive(Default)]
struct Counters([AtomicU64; 4]);

impl Counters {
    fn add(&self, way: usize, len: usize) {
        self.0[way].fetch_add(1, Relaxed);
        self.0[way + 1].fetch_add(len as u64 + HEADERS, Relaxed);
    }

    fn now(&self) -> [u64; 4] {
        [0, 1, 2, 3].map(|i| self.0[i].load(Relaxed))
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
                            count.add(2, n);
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
    at: [u64; 4],
}

impl Peer {
    async fn new(relay: SocketAddr, name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("hearth-cost-{}-{name}", std::process::id()));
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
        let d: [u64; 4] = std::array::from_fn(|i| now[i] - self.at[i]);
        self.at = now;
        Cost {
            up: (d[0], d[1]),
            down: (d[2], d[3]),
        }
    }
}

async fn quiet() {
    tokio::time::sleep(Duration::from_secs(4)).await;
}

/// Says what `what` cost each of `peers`, none of whom may have sent more
/// than `up` bytes or received more than `down`.
fn show(what: &str, peers: &mut [&mut Peer], up: u64, down: u64) {
    eprintln!("== {what}");
    let mut most = (0, 0);
    for p in peers {
        let c = p.cost();
        eprintln!(
            "   up {:4} packets {:7} bytes   down {:4} packets {:7} bytes",
            c.up.0, c.up.1, c.down.0, c.down.1
        );
        most = (most.0.max(c.up.1), most.1.max(c.down.1));
    }
    assert!(most.0 <= up, "{what}: {} bytes sent, over {up}", most.0);
    assert!(most.1 <= down, "{what}: {} bytes got, over {down}", most.1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn costs() {
    let relay = hearth_server::start(hearth_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    })
    .await
    .unwrap();
    let mut a = Peer::new(relay.addr, "a").await;
    let mut b = Peer::new(relay.addr, "b").await;
    let mut c = Peer::new(relay.addr, "c").await;
    quiet().await;
    show("new profile", &mut [&mut a, &mut b, &mut c], 37_000, 15_000);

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
    show("contacts", &mut [&mut a, &mut b], 26_000, 37_000);

    a.says(db, "one message");
    b.hears("one message").await;
    quiet().await;
    show("one message", &mut [&mut a, &mut b], 1_700, 1_700);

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
    show("50 messages in turn", &mut [&mut a, &mut b], 13_500, 13_500);

    for i in 0..50 {
        a.says(db, &format!("burst {i}"));
    }
    b.hears("burst 49").await;
    quiet().await;
    show("50 messages at once", &mut [&mut a, &mut b], 13_000, 15_000);

    b.h.send(Command::MarkRead(da));
    quiet().await;
    show("read", &mut [&mut a, &mut b], 300, 300);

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
    show("group of 3", &mut [&mut a, &mut b, &mut c], 28_000, 39_000);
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
    );

    tokio::time::sleep(Duration::from_secs(8)).await;
    a.cost();
    b.cost();
    c.cost();
    tokio::time::sleep(Duration::from_secs(60)).await;
    show("idle 60 s", &mut [&mut a, &mut b, &mut c], 700, 700);

    let mut a = a.again().await;
    quiet().await;
    b.cost();
    show("start again", &mut [&mut a], 16_000, 9_500);
}
