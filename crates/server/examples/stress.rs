//! Stress tests of a relay, or of several that make one service: how many
//! people, messages and calls they take, and what happens when one is killed.
//!
//! `cargo build --release -p hearth-server`, then
//! `cargo run --release -p hearth-server --example stress -- <scenario>`
//!
//! It starts the relays itself, as processes of their own with a folder each,
//! so that what they use of the processor, memory and disk can be told from
//! what the clients use. The clients speak the protocol without encrypting
//! anything: one machine plays thousands of them. `--at` tests relays that
//! run elsewhere instead.

use anyhow::{Context, Result, bail, ensure};
use clap::{Parser, Subcommand};
use hearth_crypto::identity::Identity;
use hearth_crypto::x3dh::PrekeyStore;
use hearth_proto::frame::{read_frame, write_frame};
use hearth_proto::*;
use std::collections::{BTreeMap, HashSet};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};
use tokio::task::JoinSet;

#[path = "../tests/common/mod.rs"]
mod common;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[derive(Parser)]
struct Args {
    /// Relays to start, on this machine.
    #[arg(long, global = true, default_value_t = 1)]
    relays: usize,
    /// Test these relays instead of starting some.
    #[arg(long, global = true, value_delimiter = ',')]
    at: Vec<SocketAddr>,
    /// The program of the relays; by default the one built beside this one.
    #[arg(long, global = true)]
    program: Option<PathBuf>,
    /// Settings for the relays, KEY=VALUE.
    #[arg(long, global = true)]
    set: Vec<String>,
    /// Add the results to `stress.json` in this folder.
    #[arg(long, global = true, env = "HEARTH_BENCH_DIR")]
    out: Option<PathBuf>,
    #[command(subcommand)]
    scenario: Scenario,
}

#[derive(Subcommand, Clone)]
enum Scenario {
    /// People who sign in and stay.
    Connections {
        #[arg(long, default_value_t = 5000)]
        count: usize,
    },
    /// Messages between people who are all there.
    Messages {
        #[arg(long, default_value_t = 1000)]
        clients: usize,
        /// Messages sent per second, all senders together.
        #[arg(long, default_value_t = 5000)]
        rate: usize,
        /// Recipients of each.
        #[arg(long, default_value_t = 1)]
        fanout: usize,
        #[arg(long, default_value_t = 512)]
        size: usize,
        #[arg(long, default_value_t = 20)]
        seconds: u64,
    },
    /// The same while messages wait for many people who are away.
    Backlog {
        /// People who are away.
        #[arg(long, default_value_t = 100_000)]
        away: usize,
        /// Messages for each.
        #[arg(long, default_value_t = 4)]
        each: usize,
        /// People who left their prekeys, and nothing else.
        #[arg(long, default_value_t = 20_000)]
        accounts: usize,
        #[arg(long, default_value_t = 1024)]
        size: usize,
        /// Messages sent per second meanwhile, to people who are there.
        #[arg(long, default_value_t = 500)]
        rate: usize,
        #[arg(long, default_value_t = 60)]
        seconds: u64,
    },
    /// Voice: one packet every 20 ms from one member of each room.
    Calls {
        #[arg(long, default_value_t = 100)]
        rooms: usize,
        #[arg(long, default_value_t = 5)]
        members: usize,
        #[arg(long, default_value_t = 15)]
        seconds: u64,
    },
    /// Files sent, then fetched by someone else.
    Files {
        /// People who send one at the same time.
        #[arg(long, default_value_t = 20)]
        clients: usize,
        /// MiB of each.
        #[arg(long, default_value_t = 32)]
        size: usize,
    },
    /// Messages while a relay is killed, then comes back. Needs two or more.
    Failover {
        #[arg(long, default_value_t = 500)]
        clients: usize,
        #[arg(long, default_value_t = 1000)]
        rate: usize,
        #[arg(long, default_value_t = 512)]
        size: usize,
    },
}

/// Microseconds since the start.
fn now() -> u64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed().as_micros() as u64
}

// ---- relays ----

struct Relay {
    addr: SocketAddr,
    child: Child,
    args: Vec<String>,
}

/// What a process used since it started.
#[derive(Default, Clone, Copy)]
struct Usage {
    cpu: f64,
    memory: f64,
    peak: f64,
    written: f64,
}

const MIB: f64 = 1024.0 * 1024.0;

impl Relay {
    fn start(program: &PathBuf, addr: SocketAddr, args: Vec<String>) -> Result<Self> {
        let child = Command::new(program)
            .args(&args)
            .stdout(Stdio::null())
            .spawn()
            .with_context(|| format!("start {}", program.display()))?;
        Ok(Self { addr, child, args })
    }

    /// From /proc: zeros on another system than Linux.
    fn usage(&self) -> Usage {
        let read = |f: &str| std::fs::read_to_string(format!("/proc/{}/{f}", self.child.id()));
        let field = |text: &str, name: &str| -> f64 {
            let line = text.lines().find_map(|l| l.strip_prefix(name));
            line.and_then(|l| l.split_whitespace().next()?.parse().ok())
                .unwrap_or(0.0)
        };
        let status = read("status").unwrap_or_default();
        let stat = read("stat").unwrap_or_default();
        let after = stat.rsplit(')').next().unwrap_or_default();
        let ticks = after.split_whitespace().skip(11).take(2);
        Usage {
            // the kernel counts in hundredths of a second for everyone
            cpu: ticks.filter_map(|t| t.parse::<f64>().ok()).sum::<f64>() / 100.0,
            memory: field(&status, "VmRSS:") / 1024.0,
            peak: field(&status, "VmHWM:") / 1024.0,
            written: field(&read("io").unwrap_or_default(), "write_bytes:") / MIB,
        }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Relays {
    program: PathBuf,
    dir: PathBuf,
    ours: Vec<Relay>,
    addrs: Vec<SocketAddr>,
}

impl Relays {
    async fn start(args: &Args) -> Result<Self> {
        let beside = std::env::current_exe()?;
        let beside = beside.ancestors().nth(2).context("no folder")?;
        let program = args.program.clone();
        let mut all = Self {
            program: program.unwrap_or_else(|| beside.join("hearth-server")),
            // not the folder for temporary files, which may be in memory
            dir: beside.join(format!("stress-{}", std::process::id())),
            ours: Vec::new(),
            addrs: args.at.clone(),
        };
        if !args.at.is_empty() {
            return Ok(all);
        }
        std::fs::create_dir_all(&all.dir)?;
        while all.addrs.len() < args.relays.max(1) {
            let port = 10_000 + u16::from_be_bytes(hearth_crypto::prims::random()) % 20_000;
            let addr = ([127, 0, 0, 1], port).into();
            let free = std::net::UdpSocket::bind(addr).is_ok()
                && std::net::TcpListener::bind(addr).is_ok();
            if free && !all.addrs.contains(&addr) {
                all.addrs.push(addr);
            }
        }
        let secret = all.dir.join("secret");
        std::fs::write(&secret, "only for this stress test, on this machine")?;
        let nodes: Vec<_> = all.addrs.iter().map(ToString::to_string).collect();
        for (n, addr) in all.addrs.iter().enumerate() {
            let mut set = vec![
                format!("listen={addr}"),
                format!("data={}", all.dir.join(n.to_string()).display()),
                "connections.max=1000000".into(),
                // all of them are on this machine
                "connections.per_ip=1000000".into(),
                "connections.new_per_ip=1000000".into(),
                "files.daily_upload_per_ip=1 TiB".into(),
                "messages.storage=1 TiB".into(),
                "log.level=error".into(),
            ];
            if nodes.len() > 1 {
                set.push(format!("cluster.nodes={}", nodes.join(",")));
                set.push(format!("cluster.node={addr}"));
                set.push(format!("cluster.secret={}", secret.display()));
            }
            set.extend(args.set.iter().cloned());
            let set = set.into_iter().flat_map(|s| ["--set".into(), s]).collect();
            all.ours.push(Relay::start(&all.program, *addr, set)?);
        }
        all.answer(0).await?;
        Ok(all)
    }

    /// Wait until relay `n` takes clients.
    async fn answer(&self, n: usize) -> Result<Duration> {
        let (start, ends) = (Instant::now(), Endpoints::new(1)?);
        while start.elapsed() < Duration::from_secs(300) {
            let client = ends.client(self.addrs[n], None);
            if let Ok(Ok(_)) = tokio::time::timeout(Duration::from_secs(5), client).await {
                return Ok(start.elapsed());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        bail!("relay {n} does not answer")
    }

    fn usage(&self) -> Usage {
        let all = self.ours.iter().map(Relay::usage);
        all.fold(Usage::default(), |a, b| Usage {
            cpu: a.cpu + b.cpu,
            memory: a.memory + b.memory,
            peak: a.peak + b.peak,
            written: a.written + b.written,
        })
    }

    /// The relay that client `i` connects to.
    fn of(&self, i: usize) -> SocketAddr {
        self.addrs[i % self.addrs.len()]
    }
}

impl Drop for Relays {
    fn drop(&mut self) {
        self.ours.clear();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

// ---- clients ----

/// A few sockets that all clients share.
struct Endpoints(Vec<quinn::Endpoint>, AtomicUsize);

struct Client {
    conn: quinn::Connection,
    send: quinn::SendStream,
    recv: quinn::RecvStream,
}

impl Endpoints {
    fn new(count: usize) -> Result<Self> {
        let one = |_| {
            let udp = std::net::UdpSocket::bind("0.0.0.0:0")?;
            // or the losses of this side would count too
            socket2::SockRef::from(&udp).set_recv_buffer_size(8 << 20)?;
            let runtime = quinn::default_runtime().context("no runtime")?;
            let mut e = quinn::Endpoint::new(Default::default(), None, udp, runtime)?;
            let tls = quinn::crypto::rustls::QuicClientConfig::try_from(common::tls(ALPN))?;
            let mut config = quinn::ClientConfig::new(Arc::new(tls));
            let mut t = quinn::TransportConfig::default();
            t.max_idle_timeout(Some(Duration::from_secs(30).try_into()?))
                .keep_alive_interval(Some(Duration::from_secs(10)));
            config.transport_config(Arc::new(t));
            e.set_default_client_config(config);
            Ok(e)
        };
        let all: Result<Vec<_>> = (0..count).map(one).collect();
        Ok(Self(all?, AtomicUsize::new(0)))
    }

    /// Sign in as `who`; `None`: an anonymous connection.
    async fn client(&self, relay: SocketAddr, who: Option<&Identity>) -> Result<Client> {
        let e = &self.0[self.1.fetch_add(1, Relaxed) % self.0.len()];
        let conn = e.connect(relay, "localhost")?.await?;
        let version = PROTOCOL_VERSION;
        let hello = match who {
            None => ClientMsg::Anonymous {
                version,
                entry: None,
            },
            Some(id) => {
                let mut binding = [0; 32];
                conn.export_keying_material(&mut binding, AUTH_EXPORTER_LABEL, b"")
                    .map_err(|_| anyhow::anyhow!("exporter"))?;
                ClientMsg::Hello {
                    version,
                    key: Box::new(id.key().clone()),
                    sig: Box::new(id.sign(&[AUTH_SIGN_CONTEXT, &binding].concat())),
                }
            }
        };
        let (mut send, mut recv) = conn.open_bi().await?;
        write_frame(&mut send, &hello).await?;
        match read_frame(&mut recv, &mut Vec::new()).await? {
            Some(ServerMsg::Welcome { .. }) => Ok(Client { conn, send, recv }),
            m => bail!("no welcome: {m:?}"),
        }
    }
}

/// Run `make` for 0..count, so many at once.
async fn many<T: Send + 'static, F>(
    count: usize,
    at_once: usize,
    make: impl Fn(usize) -> F,
) -> Result<Vec<T>>
where
    F: Future<Output = Result<T>> + Send + 'static,
{
    let (mut tasks, mut done) = (JoinSet::new(), Vec::with_capacity(count));
    for i in 0..count {
        if tasks.len() >= at_once {
            done.push(tasks.join_next().await.expect("some")??);
        }
        tasks.spawn(make(i));
    }
    while let Some(t) = tasks.join_next().await {
        done.push(t??);
    }
    Ok(done)
}

// ---- results ----

#[derive(Default)]
struct Times(Mutex<Vec<u64>>);

impl Times {
    fn add(&self, micros: u64) {
        self.0.lock().unwrap().push(micros);
    }

    /// Median, 99th percentile and maximum, in milliseconds.
    fn show(&self, r: &mut Results, name: &str) {
        let mut all = std::mem::take(&mut *self.0.lock().unwrap());
        all.sort_unstable();
        let at = |p: f64| {
            let i = (all.len() as f64 * p) as usize;
            let i = i.min(all.len().saturating_sub(1));
            all.get(i).map_or(f64::NAN, |v| *v as f64 / 1000.0)
        };
        r.add(&format!("{name}_p50_ms"), at(0.5));
        r.add(&format!("{name}_p99_ms"), at(0.99));
        r.add(&format!("{name}_max_ms"), at(1.0));
    }
}

struct Results {
    scenario: String,
    values: BTreeMap<String, f64>,
}

impl Results {
    fn add(&mut self, name: &str, value: f64) {
        println!("{name:>32}  {value:.2}");
        if value.is_finite() {
            self.values.insert(name.into(), value);
        }
    }

    fn usage(&mut self, (before, after, elapsed): (Usage, Usage, Duration)) {
        let cores = (after.cpu - before.cpu) / elapsed.as_secs_f64();
        self.add("relay_cpu_cores", cores);
        self.add("relay_memory_mib", after.memory);
        self.add("relay_memory_peak_mib", after.peak);
        self.add("relay_disk_mib", after.written - before.written);
    }

    fn save(self, dir: &PathBuf) -> Result<()> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join("stress.json");
        // what scripts/perf-report.cjs reads
        let mut all = match std::fs::read(&path) {
            Ok(old) => serde_json::from_slice(&old)?,
            Err(_) => serde_json::json!({ "suite": "stress", "results": {} }),
        };
        all["results"][&self.scenario] = serde_json::to_value(self.values)?;
        Ok(std::fs::write(path, serde_json::to_vec_pretty(&all)?)?)
    }
}

// ---- messages ----

/// What the messages of a test became.
#[derive(Default)]
struct Traffic {
    /// Number of the next one.
    next: AtomicU64,
    /// Those the relay said it has, once for each recipient.
    accepted: Mutex<HashSet<(u64, IdentityKey)>>,
    received: Mutex<HashSet<(u64, IdentityKey)>>,
    again: AtomicU64,
    refused: AtomicU64,
    /// Until `Sent`, and until each recipient has it.
    sent: Times,
    delivered: Times,
}

/// Read what arrives for `who`, and acknowledge it, until the relay is gone.
async fn receive(c: &mut Client, who: IdentityKey, t: &Traffic) -> Result<()> {
    let mut scratch = Vec::new();
    while let Some(m) = read_frame(&mut c.recv, &mut scratch).await? {
        let ServerMsg::Deliver { id, payload, .. } = m else {
            continue;
        };
        let (head, _) = payload.split_first_chunk::<16>().context("short")?;
        let sent = u64::from_be_bytes(head[..8].try_into()?);
        let number = u64::from_be_bytes(head[8..].try_into()?);
        if t.received.lock().unwrap().insert((number, who)) {
            t.delivered.add(now().saturating_sub(sent));
        } else {
            t.again.fetch_add(1, Relaxed);
        }
        write_frame(&mut c.send, &ClientMsg::Ack { ids: vec![id] }).await?;
    }
    Ok(())
}

/// Send one message and wait for the answer.
async fn send_one(c: &mut Client, to: Vec<IdentityKey>, size: usize, t: &Traffic) -> Result<()> {
    let (start, number) = (now(), t.next.fetch_add(1, Relaxed));
    let mut payload = vec![0; size.max(16)];
    payload[..8].copy_from_slice(&start.to_be_bytes());
    payload[8..16].copy_from_slice(&number.to_be_bytes());
    let (req, all) = (number as u32, to.clone());
    let to = to.into_iter().map(Into::into).collect();
    write_frame(&mut c.send, &ClientMsg::Send { req, to, payload }).await?;
    match read_frame(&mut c.recv, &mut Vec::new()).await? {
        Some(ServerMsg::Sent { .. }) => {
            t.sent.add(now() - start);
            let mut accepted = t.accepted.lock().unwrap();
            accepted.extend(all.into_iter().map(|w| (number, w)));
        }
        Some(_) => {
            t.refused.fetch_add(1, Relaxed);
        }
        None => bail!("closed"),
    }
    Ok(())
}

/// The relay lets a connection send this many messages per second.
const PER_SENDER: usize = 40;

/// People who receive, and others who send to them `rate` messages per second
/// for `seconds`. All of them come back when their relay stops.
async fn traffic(
    relays: &Arc<Relays>,
    (clients, rate, fanout, size): (usize, usize, usize, usize),
    seconds: u64,
    t: &Arc<Traffic>,
) -> Result<(Usage, Usage, Duration)> {
    let ends = Arc::new(Endpoints::new(4)?);
    let there = Arc::new(AtomicUsize::new(0));
    let (mut readers, mut keys) = (JoinSet::new(), Vec::new());
    for i in 0..clients {
        let id = Identity::generate();
        keys.push(id.public);
        let (relays, ends, t) = (relays.clone(), ends.clone(), t.clone());
        let there = there.clone();
        readers.spawn(async move {
            let mut first = true;
            let mut attempt = i;
            loop {
                let c = ends.client(relays.of(attempt), Some(&id));
                attempt += 1;
                if let Ok(Ok(mut c)) = tokio::time::timeout(Duration::from_secs(5), c).await {
                    if std::mem::take(&mut first) {
                        there.fetch_add(1, Relaxed);
                    }
                    let _ = receive(&mut c, id.public, &t).await;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        });
    }
    while there.load(Relaxed) < clients {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let keys = Arc::new(keys);
    let senders = rate.div_ceil(PER_SENDER);
    let every = Duration::from_secs_f64(senders as f64 / rate as f64);
    let end = Instant::now() + Duration::from_secs(seconds);
    let (before, start) = (relays.usage(), Instant::now());
    let mut tasks = JoinSet::new();
    for i in 0..senders {
        let (relays, ends, t) = (relays.clone(), ends.clone(), t.clone());
        let keys = keys.clone();
        tasks.spawn(async move {
            // spread over the period
            tokio::time::sleep(every.mul_f64(i as f64 / senders as f64)).await;
            let mut tick = tokio::time::interval(every);
            let mut turn = i * 7919;
            for attempt in i.. {
                if Instant::now() >= end {
                    return;
                }
                let c = ends.client(relays.of(attempt), None);
                let Ok(Ok(mut c)) = tokio::time::timeout(Duration::from_secs(5), c).await else {
                    continue;
                };
                while Instant::now() < end {
                    tick.tick().await;
                    let to = (0..fanout).map(|k| keys[(turn + k) % keys.len()]).collect();
                    turn += fanout;
                    if send_one(&mut c, to, size, &t).await.is_err() {
                        break;
                    }
                }
            }
        });
    }
    while let Some(s) = tasks.join_next().await {
        s?;
    }
    let used = (before, relays.usage(), start.elapsed());
    // what is on its way
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(20) && missing(t) > 0 {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    readers.shutdown().await;
    Ok(used)
}

/// Messages that the relay took and that did not arrive.
fn missing(t: &Traffic) -> usize {
    let received = t.received.lock().unwrap();
    let accepted = t.accepted.lock().unwrap();
    accepted.difference(&received).count()
}

fn show_traffic(r: &mut Results, t: &Traffic, seconds: u64) {
    let received = t.received.lock().unwrap().len();
    r.add("delivered_per_s", received as f64 / seconds as f64);
    r.add("lost", missing(t) as f64);
    r.add("again", t.again.load(Relaxed) as f64);
    r.add("refused", t.refused.load(Relaxed) as f64);
    t.sent.show(r, "sent");
    t.delivered.show(r, "delivered");
}

// ---- scenarios ----

async fn connections(relays: &Relays, count: usize, r: &mut Results) -> Result<()> {
    let ends = Arc::new(Endpoints::new(4)?);
    let (before, start) = (relays.usage(), Instant::now());
    let times = Arc::new(Times::default());
    let there = Arc::new(Mutex::new(Vec::new()));
    let held = many(count, 256, |i| {
        let (ends, times, relay) = (ends.clone(), times.clone(), relays.of(i));
        let there = there.clone();
        async move {
            let id = Identity::generate();
            let began = now();
            let c = ends.client(relay, Some(&id)).await?;
            times.add(now() - began);
            there.lock().unwrap().push(start.elapsed());
            Ok(c)
        }
    })
    .await?;
    let after = relays.usage();
    // Without the last in a hundred: one that loses packets waits for seconds
    // to send them again, whatever the relay does.
    let most = count - count / 100;
    let mut there = std::mem::take(&mut *there.lock().unwrap());
    there.sort_unstable();
    r.add(
        "sign_ins_per_s",
        most as f64 / there[most - 1].as_secs_f64(),
    );
    let cpu = (after.cpu - before.cpu) * 1000.0 / count as f64;
    r.add("sign_in_cpu_ms", cpu);
    times.show(r, "sign_in");
    let each = (after.memory - before.memory) * 1024.0 / count as f64;
    r.add("memory_per_client_kib", each);
    // and what they cost doing nothing
    tokio::time::sleep(Duration::from_secs(5)).await;
    let (before, start) = (relays.usage(), Instant::now());
    tokio::time::sleep(Duration::from_secs(15)).await;
    r.usage((before, relays.usage(), start.elapsed()));
    let alive = held.iter().filter(|c| c.conn.close_reason().is_none());
    ensure!(alive.count() == count, "the relay lost some");
    Ok(())
}

/// `count` people publish their prekeys, and leave.
async fn sign_up(relays: &Relays, count: usize) -> Result<()> {
    let ends = Arc::new(Endpoints::new(4)?);
    many(count, 128, |i| {
        let (ends, relay) = (ends.clone(), relays.of(i));
        async move {
            let id = Identity::generate();
            let mut c = ends.client(relay, Some(&id)).await?;
            let prekeys = PrekeyStore::new(0);
            let bundle = ClientMsg::PublishBundle {
                key: Box::new(id.key().clone()),
                signed_prekey: Box::new(prekeys.signed_prekey(&id)),
                pass: hearth_crypto::prims::random(),
                wake: None,
            };
            write_frame(&mut c.send, &bundle).await?;
            let one = |id| OneTimePrekey {
                id,
                key: hearth_crypto::prims::random(),
            };
            let keys = (0..100).map(one).collect();
            write_frame(&mut c.send, &ClientMsg::UploadOneTime { keys }).await?;
            write_frame(&mut c.send, &ClientMsg::Ping { t: 1 }).await?;
            let mut scratch = Vec::new();
            loop {
                match read_frame(&mut c.recv, &mut scratch).await? {
                    Some(ServerMsg::Pong { .. }) => break,
                    Some(ServerMsg::Error { code, .. }) => bail!("{code:?}"),
                    Some(_) => {}
                    None => bail!("closed"),
                }
            }
            c.conn.close(0u32.into(), b"");
            Ok(())
        }
    })
    .await?;
    Ok(())
}

/// Recipients of each message that waits: some are for one person, others
/// for a group.
const WAITING_FANOUT: usize = 8;

/// Queue `each` messages for each of `away` people nobody ever sees.
async fn fill(relays: &Relays, away: usize, each: usize, size: usize) -> Result<()> {
    let ends = Arc::new(Endpoints::new(4)?);
    let batches = (away * each).div_ceil(WAITING_FANOUT);
    let next = Arc::new(AtomicUsize::new(0));
    many(256, 256, |i| {
        let (ends, next, relay) = (ends.clone(), next.clone(), relays.of(i));
        async move {
            let mut c = ends.client(relay, None).await?;
            let mut scratch = Vec::new();
            loop {
                let n = next.fetch_add(1, Relaxed);
                if n >= batches {
                    return Ok(());
                }
                let key = |k: usize| {
                    let who = ((n * WAITING_FANOUT + k) % away) as u64;
                    hearth_crypto::prims::sha256(&[&who.to_be_bytes()]).into()
                };
                let to: Vec<_> = (0..WAITING_FANOUT).map(key).collect();
                let payload = vec![7; size];
                loop {
                    let (to, payload) = (to.clone(), payload.clone());
                    write_frame(
                        &mut c.send,
                        &ClientMsg::Send {
                            req: 1,
                            to,
                            payload,
                        },
                    )
                    .await?;
                    match read_frame(&mut c.recv, &mut scratch).await? {
                        Some(ServerMsg::Sent { .. }) => break,
                        Some(ServerMsg::Error { .. }) => {
                            tokio::time::sleep(Duration::from_millis(100)).await;
                        }
                        m => bail!("{m:?}"),
                    }
                }
            }
        }
    })
    .await?;
    Ok(())
}

/// Upload tokens for `count` MiB.
async fn tokens(me: &mut Client, anon: &mut Client, count: usize) -> Result<Vec<Token>> {
    use hearth_crypto::token::{Grant, Request};
    let mut scratch = Vec::new();
    write_frame(&mut anon.send, &ClientMsg::GetTokenKey { req: 1 }).await?;
    let Some(ServerMsg::TokenKey { key, .. }) = read_frame(&mut anon.recv, &mut scratch).await?
    else {
        bail!("no key");
    };
    let request = Request::new(count)?;
    let blinded = request.blinded.clone();
    write_frame(&mut me.send, &ClientMsg::GetTokens { req: 1, blinded }).await?;
    loop {
        match read_frame(&mut me.recv, &mut scratch).await? {
            Some(ServerMsg::Tokens {
                evaluated, proof, ..
            }) => return Ok(request.finish(&key, &Grant { evaluated, proof })?),
            Some(ServerMsg::Error { code, .. }) => bail!("tokens: {code:?}"),
            Some(_) => {}
            None => bail!("closed"),
        }
    }
}

/// Ask for something about each chunk of a file, a few at once as the apps do.
async fn chunks(
    c: &mut Client,
    count: u32,
    ask: impl Fn(u32) -> ClientMsg,
    mut done: impl FnMut(u32, ServerMsg) -> Result<()>,
) -> Result<()> {
    let (mut asked, mut scratch) = (0, Vec::new());
    for index in 0..count {
        while asked < count.min(index + 8) {
            write_frame(&mut c.send, &ask(asked)).await?;
            asked += 1;
        }
        let answer = read_frame(&mut c.recv, &mut scratch).await?;
        done(index, answer.context("closed")?)?;
    }
    Ok(())
}

async fn files(relays: &Relays, clients: usize, size: usize, r: &mut Results) -> Result<()> {
    let ends = Arc::new(Endpoints::new(4)?);
    let total = (clients * size) as f64;
    let byte = |blob: &BlobId, index: u32| blob[15] ^ index as u8;
    let (before, start) = (relays.usage(), Instant::now());
    let sent = many(clients, clients, |i| {
        let (ends, relay) = (ends.clone(), relays.of(i));
        async move {
            let mut me = ends.client(relay, Some(&Identity::generate())).await?;
            let mut anon = ends.client(relay, None).await?;
            let tokens = tokens(&mut me, &mut anon, size).await?;
            let size = (size as u64) << 20;
            write_frame(
                &mut anon.send,
                &ClientMsg::BlobCreate {
                    req: 1,
                    size,
                    tokens,
                },
            )
            .await?;
            let blob = match read_frame(&mut anon.recv, &mut Vec::new()).await? {
                Some(ServerMsg::BlobCreated { blob, .. }) => blob,
                m => bail!("{m:?}"),
            };
            let put = |index| ClientMsg::BlobPut {
                req: 2,
                blob,
                index,
                data: vec![byte(&blob, index); BLOB_CHUNK],
            };
            let stored = |_, m| match m {
                ServerMsg::BlobStored { .. } => Ok(()),
                m => bail!("{m:?}"),
            };
            chunks(&mut anon, blob_chunks(size), put, stored).await?;
            Ok((i, blob))
        }
    })
    .await?;
    r.add("sent_mib_per_s", total / start.elapsed().as_secs_f64());
    r.usage((before, relays.usage(), start.elapsed()));
    let start = Instant::now();
    let sent = Arc::new(sent);
    many(clients, clients, |n| {
        let (i, blob) = sent[n];
        // from another relay than its sender's, if there are several
        let (ends, relay) = (ends.clone(), relays.of(i + 1));
        async move {
            let mut anon = ends.client(relay, None).await?;
            let get = |index| ClientMsg::BlobGet {
                req: 1,
                blob,
                index,
            };
            let good = |index, m| match m {
                ServerMsg::BlobData { data, .. } => {
                    ensure!(data == vec![byte(&blob, index); BLOB_CHUNK], "damaged");
                    Ok(())
                }
                m => bail!("{m:?}"),
            };
            chunks(&mut anon, blob_chunks((size as u64) << 20), get, good).await
        }
    })
    .await?;
    r.add("fetched_mib_per_s", total / start.elapsed().as_secs_f64());
    Ok(())
}

async fn calls(
    relays: &Relays,
    (rooms, members): (usize, usize),
    seconds: u64,
    r: &mut Results,
) -> Result<()> {
    let ends = Arc::new(Endpoints::new(4)?);
    let all = many(rooms * members, 128, |i| {
        let (ends, relay) = (ends.clone(), relays.of(i));
        async move {
            let mut c = ends.client(relay, None).await?;
            let (n, member) = (i / members, i % members);
            let mut room = [0; 16];
            room[..8].copy_from_slice(&(n as u64).to_be_bytes());
            let member = [member as u8; 32];
            let seat = hearth_crypto::prims::random();
            write_frame(&mut c.send, &ClientMsg::JoinRoom { room, member, seat }).await?;
            Ok((i, c))
        }
    })
    .await?;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let delay = Arc::new(Times::default());
    let (before, start) = (relays.usage(), Instant::now());
    let end = start + Duration::from_secs(seconds);
    let (mut listeners, mut talkers) = (JoinSet::new(), JoinSet::new());
    for (i, mut c) in all {
        let (delay, conn) = (delay.clone(), c.conn.clone());
        listeners.spawn(async move {
            // all of it: the relay takes a closed stream for a client that left
            let _send = c.send;
            let control = async {
                let mut scratch = Vec::new();
                while let Ok(Some(_)) = read_frame::<_, ServerMsg>(&mut c.recv, &mut scratch).await
                {
                }
            };
            let media = async {
                while let Ok(d) = c.conn.read_datagram().await {
                    let packet = &d[media::STAMP_LEN..];
                    let sent = packet[media::HEADER_LEN..].first_chunk().expect("ours");
                    let sent = u64::from_be_bytes(*sent);
                    delay.add(now().saturating_sub(sent));
                }
            };
            tokio::join!(control, media);
        });
        if i % members == 0 {
            talkers.spawn(async move {
                let phase = Duration::from_micros((i * 7919 % 20_000) as u64);
                tokio::time::sleep(phase).await;
                let mut tick = tokio::time::interval(Duration::from_millis(20));
                let mut sent = 0;
                while Instant::now() < end {
                    tick.tick().await;
                    let mut packet = vec![0; 160];
                    packet[0] = media::MediaKind::Voice as u8;
                    packet[media::HEADER_LEN..][..8].copy_from_slice(&now().to_be_bytes());
                    sent += usize::from(conn.send_datagram(packet.into()).is_ok());
                }
                sent
            });
        }
    }
    let mut sent = 0;
    while let Some(n) = talkers.join_next().await {
        sent += n?;
    }
    let after = relays.usage();
    let took = start.elapsed();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let expected = sent * (members - 1);
    let got = delay.0.lock().unwrap().len();
    r.add("packets_per_s", got as f64 / took.as_secs_f64());
    r.add("arrived_pct", got as f64 * 100.0 / expected.max(1) as f64);
    delay.show(r, "packet");
    r.usage((before, after, took));
    Ok(())
}

async fn run(args: &Args, r: &mut Results) -> Result<()> {
    let mut relays = Relays::start(args).await?;
    let t = Arc::new(Traffic::default());
    match args.scenario.clone() {
        Scenario::Connections { count } => connections(&relays, count, r).await?,
        Scenario::Messages {
            clients,
            rate,
            fanout,
            size,
            seconds,
        } => {
            let relays = Arc::new(relays);
            let used = traffic(&relays, (clients, rate, fanout, size), seconds, &t).await?;
            show_traffic(r, &t, seconds);
            r.usage(used);
        }
        Scenario::Backlog {
            away,
            each,
            accounts,
            size,
            rate,
            seconds,
        } => {
            sign_up(&relays, accounts).await?;
            let start = Instant::now();
            fill(&relays, away, each, size).await?;
            let filled = (away * each) as f64 / start.elapsed().as_secs_f64();
            r.add("queued_per_s", filled);
            let shared = Arc::new(relays);
            let used = traffic(&shared, (200, rate, 1, 512), seconds, &t).await?;
            show_traffic(r, &t, seconds);
            r.usage(used);
            // killed, and started again: until it takes clients
            relays = Arc::into_inner(shared).context("still in use")?;
            if let Some(first) = relays.ours.pop() {
                let (addr, args) = (first.addr, first.args.clone());
                drop(first);
                let n = relays.ours.len();
                relays.ours.push(Relay::start(&relays.program, addr, args)?);
                let took = relays.answer(n).await?;
                r.add("restart_s", took.as_secs_f64());
            }
        }
        Scenario::Calls {
            rooms,
            members,
            seconds,
        } => calls(&relays, (rooms, members), seconds, r).await?,
        Scenario::Files { clients, size } => files(&relays, clients, size, r).await?,
        Scenario::Failover {
            clients,
            rate,
            size,
        } => {
            ensure!(relays.ours.len() > 1, "--relays 2 or more");
            let last = relays.ours.pop().expect("some");
            let program = relays.program.clone();
            let shared = Arc::new(relays);
            let kill = async {
                tokio::time::sleep(Duration::from_secs(10)).await;
                let (addr, args) = (last.addr, last.args.clone());
                drop(last);
                tokio::time::sleep(Duration::from_secs(10)).await;
                Relay::start(&program, addr, args)
            };
            let sizes = (clients, rate, 1, size);
            let (done, back) = tokio::join!(traffic(&shared, sizes, 40, &t), kill);
            done?;
            drop(back?);
            show_traffic(r, &t, 40);
        }
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let name = match &args.scenario {
        Scenario::Connections { count } => format!("{count} connections"),
        Scenario::Messages { rate, fanout, .. } => format!("{rate} messages per s x {fanout}"),
        Scenario::Backlog { away, each, .. } => format!("{each} waiting for {away}"),
        Scenario::Calls { rooms, members, .. } => format!("{rooms} calls of {members}"),
        Scenario::Files { clients, size } => format!("{clients} files of {size} MiB"),
        Scenario::Failover { .. } => "a relay is killed".into(),
    };
    let relays = args.at.len().max(args.relays.max(1));
    let mut r = Results {
        scenario: format!(
            "{relays} relay{}, {name}",
            if relays == 1 { "" } else { "s" }
        ),
        values: BTreeMap::new(),
    };
    println!("{}", r.scenario);
    run(&args, &mut r).await?;
    if let Some(dir) = &args.out {
        r.save(dir)?;
    }
    Ok(())
}
