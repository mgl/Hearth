//! Voice over bad networks: a real relay and two clients in a 1:1 call, the
//! caller's connection going through a userspace network emulator (rate
//! limit with a drop-tail queue, delay, jitter, random and bursty loss).
//! The caller sends 12 s of Opus-encoded synthetic speech with the bitrate
//! and packet length the client's rate adaptation picks, as the desktop
//! encoder would; the callee measures one-way latency and delivery and plays
//! the stream through the real jitter buffer (FEC, DRED, concealment).
//!
//! `cargo test --release -p clos-client --test weak_network -- --nocapture`
//! prints one line per scenario; `CLOS_SCENARIO=<part of a name>` runs only
//! the matching ones, `CLOS_FIXED_RATE=1` sends at a fixed 48 kb/s in 20 ms
//! packets (no adaptation) for comparison, `CLOS_HARSH=1` adds very bad
//! networks beyond what the client is built for. `CLOS_BENCH_DIR=<dir>` also
//! writes the results to `<dir>/network.json`, which `scripts/perf-report.cjs`
//! checks against `perf/baseline.json` in CI.

use clos_client::*;
use clos_voice::pipeline::{Mixer, VoiceEncoder};
use clos_voice::{FRAME, RATE};
use parking_lot::Mutex;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;

// ------------------------------------------------------------- emulator

/// One direction of an emulated access link.
#[derive(Clone, Copy, Debug)]
struct Path {
    /// One-way propagation delay.
    delay_ms: u64,
    /// Extra random delay, 0..jitter_ms (packets are not reordered, as in a
    /// queue whose depth varies).
    jitter_ms: u64,
    /// Random loss probability.
    loss: f64,
    /// Bursty loss (Gilbert-Elliott): probability of entering, then of
    /// leaving, a state where every packet is lost.
    burst: Option<(f64, f64)>,
    /// Bottleneck rate; packets wait in a FIFO of `queue_ms` worth of bytes
    /// and are dropped when it is full (a mobile uplink's buffer).
    rate_kbps: Option<u64>,
    queue_ms: u64,
}

const CLEAN: Path = Path {
    delay_ms: 10,
    jitter_ms: 0,
    loss: 0.0,
    burst: None,
    rate_kbps: None,
    queue_ms: 0,
};

/// What a link carries besides the UDP payload (IPv4 + UDP headers).
const IP_UDP_HEADERS: usize = 28;

struct Rng(u64);

impl Rng {
    fn f64(&mut self) -> f64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// Emulated link state for one direction.
struct Shaper {
    path: Arc<Mutex<Path>>,
    rng: Rng,
    in_burst: bool,
    /// When the bottleneck finishes sending what is queued.
    free_at: Instant,
    last_arrival: Instant,
}

impl Shaper {
    fn new(path: Arc<Mutex<Path>>, seed: u64) -> Self {
        Self {
            path,
            rng: Rng(seed),
            in_burst: false,
            free_at: Instant::now(),
            last_arrival: Instant::now(),
        }
    }

    /// When a packet of `len` bytes sent now arrives, or `None` if lost.
    fn admit(&mut self, len: usize) -> Option<Instant> {
        let p = *self.path.lock();
        let now = Instant::now();
        if let Some((enter, leave)) = p.burst {
            let flip = if self.in_burst { leave } else { enter };
            if self.rng.f64() < flip {
                self.in_burst = !self.in_burst;
            }
            if self.in_burst {
                return None;
            }
        }
        if self.rng.f64() < p.loss {
            return None;
        }
        let len = len + IP_UDP_HEADERS;
        let mut depart = now;
        if let Some(kbps) = p.rate_kbps {
            let start = self.free_at.max(now);
            if start.duration_since(now) > Duration::from_millis(p.queue_ms) {
                return None; // queue full: tail drop
            }
            depart = start + Duration::from_micros(len as u64 * 8 * 1000 / kbps);
            self.free_at = depart;
        }
        let jitter = (self.rng.f64() * p.jitter_ms as f64 * 1000.0) as u64;
        let arrival = (depart + Duration::from_millis(p.delay_ms) + Duration::from_micros(jitter))
            .max(self.last_arrival);
        self.last_arrival = arrival;
        Some(arrival)
    }
}

/// A UDP relay for one client: `up` shapes client -> server, `down` server ->
/// client. Like a NAT, it gives each of the client's sockets (its signed-in
/// and its anonymous connection) a socket of its own towards the server; the
/// shaping is the client's link, shared by both. Returns the address the
/// client should use as its server.
async fn emulator(
    server: SocketAddr,
    up: Arc<Mutex<Path>>,
    down: Arc<Mutex<Path>>,
    up_bytes: Arc<AtomicU64>,
) -> SocketAddr {
    let front = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let addr = front.local_addr().unwrap();
    let up = Arc::new(Mutex::new(Shaper::new(up, 0x9E37_79B9_7F4A_7C15)));
    let down = Arc::new(Mutex::new(Shaper::new(down, 0xD1B5_4A32_D192_ED03)));
    tokio::spawn(async move {
        let mut flows = std::collections::HashMap::<SocketAddr, Arc<UdpSocket>>::new();
        let mut buf = vec![0u8; 65536];
        while let Ok((n, from)) = front.recv_from(&mut buf).await {
            let back = match flows.get(&from) {
                Some(b) => b.clone(),
                None => {
                    let back = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
                    back.connect(server).await.unwrap();
                    tokio::spawn(downlink(back.clone(), front.clone(), from, down.clone()));
                    flows.insert(from, back.clone());
                    back
                }
            };
            up_bytes.fetch_add((n + IP_UDP_HEADERS) as u64, Ordering::Relaxed);
            let admitted = up.lock().admit(n);
            if let Some(at) = admitted {
                let d = buf[..n].to_vec();
                tokio::spawn(async move {
                    tokio::time::sleep_until(at.into()).await;
                    let _ = back.send(&d).await;
                });
            }
        }
    });
    addr
}

/// Server -> client, for one of the client's sockets.
async fn downlink(
    back: Arc<UdpSocket>,
    front: Arc<UdpSocket>,
    to: SocketAddr,
    shaper: Arc<Mutex<Shaper>>,
) {
    let mut buf = vec![0u8; 65536];
    while let Ok(n) = back.recv(&mut buf).await {
        let admitted = shaper.lock().admit(n);
        if let Some(at) = admitted {
            let (front, d) = (front.clone(), buf[..n].to_vec());
            tokio::spawn(async move {
                tokio::time::sleep_until(at.into()).await;
                let _ = front.send_to(&d, to).await;
            });
        }
    }
}

// ------------------------------------------------------------- clients

fn tmp() -> PathBuf {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(Instant::now().elapsed().as_nanos());
    std::env::temp_dir().join(format!("clos-weak-{:x}", h.finish()))
}

fn client(server: &str) -> (ClientHandle, PathBuf) {
    let dir = tmp();
    let h = start_in_runtime(ClientConfig {
        server: Some(server.into()),
        data_dir: dir.clone(),
        passphrase: None,
        audio: false,
    })
    .unwrap();
    (h, dir)
}

async fn wait<T>(h: &ClientHandle, what: &str, mut f: impl FnMut(&Event) -> Option<T>) -> T {
    let fut = async {
        loop {
            if let Some(t) = f(&h.events.recv().await.expect("events")) {
                return t;
            }
        }
    };
    // at 16 kb/s, two new profiles take up to 30 s to publish their keys and
    // for a first message, about 10 kB, to arrive
    tokio::time::timeout(Duration::from_secs(60), fut)
        .await
        .unwrap_or_else(|_| panic!("timeout waiting for {what}"))
}

/// Synthetic speech: a gliding harmonic voice with syllables and a short
/// pause every 2 s (so DTX and talk spurts happen as in a conversation).
fn speech(n: usize) -> [f32; FRAME] {
    std::array::from_fn(|i| {
        let t = (n * FRAME + i) as f32 / RATE as f32;
        if t % 2.0 > 1.7 {
            return 0.0;
        }
        let f0 = 130.0 + 30.0 * (t * 1.3).sin();
        let env = (0.5 + 0.5 * (t * 2.0 * std::f32::consts::PI * 4.0).sin()).powf(0.7);
        let mut v = 0.0;
        for k in 1..=12 {
            let fk = f0 * k as f32;
            let formant = (-((fk - 700.0) / 400.0).powi(2)).exp()
                + 0.6 * (-((fk - 1200.0) / 500.0).powi(2)).exp()
                + 0.3 * (-((fk - 2600.0) / 700.0).powi(2)).exp();
            v += formant * (2.0 * std::f32::consts::PI * fk * t).sin();
        }
        0.15 * env * v
    })
}

#[derive(Debug, Default)]
struct Report {
    /// Packets sent and delivered.
    sent: usize,
    delivered: usize,
    /// 20 ms frames sent.
    frames: u64,
    /// (seconds into the call it was sent, one-way latency ms) of delivered
    /// packets.
    latency: Vec<(f64, f64)>,
    /// Opus payload bitrate, and everything the uplink carried (headers,
    /// signalling), kb/s.
    kbps: f64,
    wire_kbps: f64,
    /// Lowest and highest encoder bitrate (kb/s), and packet length (ms).
    rate_range: (u32, u32),
    ptime_range: (u32, u32),
    fec: u64,
    dred: u64,
    concealed: u64,
    /// Of the concealed frames, those played while waiting for a packet.
    underruns: u64,
    /// Seconds until both clients were connected to the relay.
    connect_s: f64,
    /// Pictures of the caller's camera shown per second over the last 4 s,
    /// and the longest the callee went without a new one after the first
    /// 4 s, ms.
    pictures: f64,
    freeze_ms: f64,
}

impl Report {
    /// Latency percentile over the packets sent after `from` seconds.
    fn pct_from(&self, from: f64, q: f64) -> f64 {
        let mut v: Vec<f64> = self
            .latency
            .iter()
            .filter(|(t, _)| *t >= from)
            .map(|(_, l)| *l)
            .collect();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        v.get(((v.len() as f64 - 1.0) * q) as usize)
            .copied()
            .unwrap_or(f64::NAN)
    }
    fn pct(&self, q: f64) -> f64 {
        self.pct_from(0.0, q)
    }
    fn delivery(&self) -> f64 {
        100.0 * self.delivered as f64 / self.sent.max(1) as f64
    }
    /// Frames played as concealment (missing audio), per frame sent.
    fn concealed_pct(&self) -> f64 {
        100.0 * self.concealed as f64 / self.frames.max(1) as f64
    }
    /// One JSON object (no serde: plain numbers and a name without quotes).
    fn json(&self, name: &str) -> String {
        let num = |x: f64| {
            if x.is_finite() {
                format!("{x:.1}")
            } else {
                "null".into()
            }
        };
        format!(
            "\"{name}\":{{\"opus_kbps\":{},\"wire_kbps\":{},\"delivered_pct\":{},\
             \"latency_p50_ms\":{},\"latency_p95_ms\":{},\"latency_p95_settled_ms\":{},\
             \"fec\":{},\"dred\":{},\"concealed_pct\":{},\"underruns\":{},\"connect_s\":{}}}",
            num(self.kbps),
            num(self.wire_kbps),
            num(self.delivery()),
            num(self.pct(0.5)),
            num(self.pct(0.95)),
            num(self.pct_from(8.0, 0.95)),
            self.fec,
            self.dred,
            num(self.concealed_pct()),
            self.underruns,
            num(self.connect_s),
        )
    }
}

/// `CLOS_FIXED_RATE=1`: ignore rate adaptation and always send 48 kb/s in
/// 20 ms packets, for comparison.
fn fixed_rate() -> bool {
    std::env::var_os("CLOS_FIXED_RATE").is_some()
}

/// A 1:1 call through the emulator, set up and ready for media.
struct Call {
    _server: clos_server::ServerHandle,
    a: ClientHandle,
    b: ClientHandle,
    dirs: [PathBuf; 2],
    /// The caller's uplink, which a scenario may change during the call.
    up: Arc<Mutex<Path>>,
    /// Bytes the caller sent on the wire.
    up_bytes: Arc<AtomicU64>,
    /// Seconds until both clients were connected.
    connect_s: f64,
}

impl Call {
    /// The caller on `caller_up`, the callee behind `callee_down` (clean
    /// otherwise).
    async fn start(caller_up: Path, callee_down: Option<Path>) -> Self {
        let server = clos_server::start(clos_server::Config {
            listen: "127.0.0.1:0".parse().unwrap(),
            ..Default::default()
        })
        .await
        .unwrap();
        let up = Arc::new(Mutex::new(caller_up));
        let down = Arc::new(Mutex::new(Path {
            delay_ms: caller_up.delay_ms,
            ..CLEAN
        }));
        let up_bytes = Arc::new(AtomicU64::new(0));
        let via = emulator(server.addr, up.clone(), down, up_bytes.clone()).await;
        let (a, da) = client(&via.to_string());
        let b_via = match callee_down {
            Some(p) => {
                let up = Arc::new(Mutex::new(Path {
                    delay_ms: p.delay_ms,
                    ..CLEAN
                }));
                emulator(server.addr, up, Arc::new(Mutex::new(p)), Arc::default()).await
            }
            None => server.addr,
        };
        let (b, db) = client(&b_via.to_string());
        let connecting = Instant::now();
        for h in [&a, &b] {
            wait(h, "connection", |e| {
                matches!(e, Event::Connection(ConnState::Connected { .. })).then_some(())
            })
            .await;
        }
        let connect_s = connecting.elapsed().as_secs_f64();
        a.send(Command::AddContact {
            id: b.me,
            name: "B".into(),
        });
        b.send(Command::AddContact {
            id: a.me,
            name: "A".into(),
        });
        a.send(Command::SendText {
            conv: ConvId::Direct(b.me),
            channel: None,
            body: "hello".into(),
            reply: None,
        });
        wait(&b, "text", |e| {
            matches!(e, Event::Message(m) if !m.outgoing).then_some(())
        })
        .await;
        a.send(Command::StartCall(b.me));
        let call = wait(&b, "incoming call", |e| match e {
            Event::IncomingCall { call, .. } => Some(*call),
            _ => None,
        })
        .await;
        b.send(Command::AcceptCall(call));
        for (h, peer) in [(&a, b.me), (&b, a.me)] {
            wait(h, "call", |e| match e {
                Event::Call(Some(c)) if c.connected(&peer) => Some(()),
                _ => None,
            })
            .await;
        }
        tokio::time::sleep(Duration::from_millis(500)).await; // key switch-over
        Self {
            _server: server,
            a,
            b,
            dirs: [da, db],
            up,
            up_bytes,
            connect_s,
        }
    }

    fn close(self) {
        self.a.send(Command::Shutdown);
        self.b.send(Command::Shutdown);
        for d in self.dirs {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}

/// Run one 1:1 call over the emulated uplink `up` (changed at the given
/// times) and report what the callee got. With a `name` that starts with
/// "camera", the caller shows one.
async fn call(name: &str, schedule: Vec<(u64, Path)>, callee_down: Option<Path>) -> Report {
    let call = Call::start(schedule[0].1, callee_down).await;
    let Call {
        a, b, up, up_bytes, ..
    } = &call;

    let start = Instant::now();
    let wire_start = up_bytes.load(Ordering::Relaxed);
    const SECONDS: u64 = 12;
    let frames = (SECONDS * 50) as usize;

    // caller: encode a frame every 20 ms with the settings the client's rate
    // adaptation asks for, and send packets framed as [seq u32][opus], with
    // the send time kept aside; `seq` counts packets sent (DTX silence is not
    // a loss)
    let sent_at = Arc::new(Mutex::new(vec![None::<Instant>; frames]));
    let sender = {
        let (sent_at, a, up) = (sent_at.clone(), a.clone(), up.clone());
        tokio::spawn(async move {
            let (mut enc, _) = VoiceEncoder::new().unwrap();
            let mut tick = tokio::time::interval(Duration::from_millis(20));
            let (mut bytes, mut next, mut seq, mut sent_frames) = (0usize, 1, 0, 0u64);
            let (mut rate, mut ptime) = ((u32::MAX, 0u32), (u32::MAX, 0u32));
            for n in 0..frames {
                tick.tick().await;
                if next < schedule.len() && start.elapsed() >= Duration::from_secs(schedule[next].0)
                {
                    *up.lock() = schedule[next].1;
                    next += 1;
                }
                let (bitrate, per_packet, loss) = if fixed_rate() {
                    (48_000, 1, 0)
                } else {
                    a.media_tuning()
                };
                enc.set_bitrate(bitrate);
                enc.set_packet_frames(per_packet as usize);
                let Some((p, k)) = enc.process(&speech(n), true, loss).unwrap() else {
                    continue; // DTX, or filling a longer packet
                };
                rate = (rate.0.min(bitrate / 1000), rate.1.max(bitrate / 1000));
                ptime = (ptime.0.min(k as u32 * 20), ptime.1.max(k as u32 * 20));
                let mut f = (seq as u32).to_le_bytes().to_vec();
                f.extend_from_slice(p);
                bytes += p.len();
                sent_frames += k as u64;
                sent_at.lock()[seq] = Some(Instant::now());
                seq += 1;
                a.send_raw_media_packet(&f, k as u32);
            }
            (bytes, rate, ptime, sent_frames)
        })
    };

    let camera = name.starts_with("camera");
    if camera {
        a.send(Command::ShowCamera(true));
    }
    let mut shown = Vec::new();

    // callee: take frames as they arrive, play 20 ms every 20 ms
    let mut mixer = Mixer::<u8>::new(|_| 5).unwrap();
    let mut arrived = vec![None::<Instant>; frames];
    let mut out = [0f32; FRAME];
    let mut next_mix = Instant::now();
    let end = start + Duration::from_secs(SECONDS) + Duration::from_millis(1500);
    while Instant::now() < end {
        for (_, counter, p) in b.take_media_frames() {
            let seq = u32::from_le_bytes(p[..4].try_into().unwrap()) as usize;
            if seq < frames && arrived[seq].is_none() {
                arrived[seq] = Some(Instant::now());
            }
            mixer.push(0, counter, p[4..].to_vec());
        }
        for ((who, _), p) in b.pictures().take() {
            assert!(who == Some(a.me) && p.width > 0);
            shown.push(start.elapsed().as_secs_f64());
        }
        if Instant::now() >= next_mix {
            mixer.mix(&mut out, false);
            next_mix += Duration::from_millis(20);
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    let (bytes, rate_range, ptime_range, sent_frames) = sender.await.unwrap();
    let wire = up_bytes.load(Ordering::Relaxed) - wire_start;
    let sent_at = sent_at.lock();
    let mut r = Report {
        frames: sent_frames,
        kbps: bytes as f64 * 8.0 / SECONDS as f64 / 1000.0,
        wire_kbps: wire as f64 * 8.0 / (SECONDS as f64 + 1.5) / 1000.0,
        rate_range,
        ptime_range,
        fec: mixer.recovered.fec,
        dred: mixer.recovered.dred,
        concealed: mixer.recovered.concealed,
        underruns: mixer.recovered.underruns,
        connect_s: call.connect_s,
        ..Default::default()
    };
    for (s, a) in sent_at.iter().zip(&arrived) {
        if let Some(s) = s {
            r.sent += 1;
            if let Some(a) = a {
                r.delivered += 1;
                r.latency.push((
                    s.duration_since(start).as_secs_f64(),
                    a.duration_since(*s).as_secs_f64() * 1000.0,
                ));
            }
        }
    }
    if camera {
        let end = SECONDS as f64;
        let recent = shown.iter().filter(|t| (end - 4.0..end).contains(*t));
        r.pictures = recent.count() as f64 / 4.0;
        let settled = shown.iter().copied().filter(|t| (4.0..end).contains(t));
        let times: Vec<f64> = [4.0].into_iter().chain(settled).chain([end]).collect();
        let gaps = times.windows(2).map(|w| (w[1] - w[0]) * 1000.0);
        r.freeze_ms = gaps.fold(0.0, f64::max);
        println!(
            "{name:<30} {:>4.1} pictures/s, longest freeze {:.0} ms",
            r.pictures, r.freeze_ms
        );
    }
    println!(
        "{name:<30} opus {:>2.0} kb/s ({:>2}-{:>2}) {:>2}-{:>2} ms | wire {:>3.0} kb/s | delivered {:>5.1}% | latency p50 {:>5.0} p95 {:>5.0} (last 4 s {:>4.0}) ms | fec {:>3} dred {:>3} | concealed {:>4.1}% ({:>3} underruns) | connect {:>4.1} s",
        r.kbps,
        r.rate_range.0,
        r.rate_range.1,
        r.ptime_range.0,
        r.ptime_range.1,
        r.wire_kbps,
        r.delivery(),
        r.pct(0.5),
        r.pct(0.95),
        r.pct_from(SECONDS as f64 - 4.0, 0.95),
        r.fec,
        r.dred,
        r.concealed_pct(),
        r.underruns,
        r.connect_s
    );
    call.close();
    r
}

/// Name, caller's uplink over time (from the given second on), callee's
/// downlink.
type Scenario = (&'static str, Vec<(u64, Path)>, Option<Path>);

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn voice_over_weak_networks() {
    let _shared = shared().await;
    let lossy = |loss| Path {
        delay_ms: 40,
        jitter_ms: 20,
        loss,
        ..CLEAN
    };
    let bottleneck = |kbps| Path {
        delay_ms: 40,
        jitter_ms: 10,
        rate_kbps: Some(kbps),
        queue_ms: 2000,
        ..CLEAN
    };
    // (name, caller's uplink over time, callee's downlink)
    let mut scenarios: Vec<Scenario> = vec![
        ("clean", vec![(0, CLEAN)], None),
        ("5% loss, 40+20 ms jitter", vec![(0, lossy(0.05))], None),
        (
            "15% loss in bursts",
            vec![(
                0,
                Path {
                    burst: Some((0.04, 0.25)),
                    ..lossy(0.0)
                },
            )],
            None,
        ),
        (
            "uplink 64 kb/s, 2 s buffer",
            vec![(0, bottleneck(64))],
            None,
        ),
        (
            "uplink 32 kb/s, 2 s buffer",
            vec![(0, bottleneck(32))],
            None,
        ),
        (
            "uplink 1 Mb/s -> 40 kb/s at 4 s",
            vec![(0, bottleneck(1000)), (4, bottleneck(40))],
            None,
        ),
        (
            "callee downlink 32 kb/s",
            vec![(0, CLEAN)],
            Some(bottleneck(32)),
        ),
        // a 2G-class uplink: a call holds there in the lifeline mode
        ("uplink 16 kb/s, 300 ms", vec![(0, narrow(16, 300))], None),
        // the sender cannot see this loss: the relay measures it and tells
        // the sender, which adds redundancy
        (
            "callee downlink 30% loss",
            vec![(0, CLEAN)],
            Some(Path {
                delay_ms: 80,
                jitter_ms: 60,
                loss: 0.3,
                ..CLEAN
            }),
        ),
    ];
    // Beyond what the client is built for: measured for the study in
    // docs/reference/bad-networks.md, not gated.
    if std::env::var_os("CLOS_HARSH").is_some() {
        scenarios.extend(harsh());
    }
    // one at a time: timings must not depend on the other scenarios' load
    let mut reports = Vec::new();
    let only = std::env::var("CLOS_SCENARIO").ok();
    for (name, up, down) in scenarios {
        if only.as_ref().is_some_and(|o| !name.contains(o.as_str())) {
            continue;
        }
        reports.push((name, call(name, up, down).await));
    }
    if let Some(dir) = std::env::var_os("CLOS_BENCH_DIR")
        && !fixed_rate()
    {
        let rows: Vec<String> = reports.iter().map(|(n, r)| r.json(n)).collect();
        let json = format!(
            "{{\"suite\":\"network\",\"results\":{{\n{}\n}}}}\n",
            rows.join(",\n")
        );
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(std::path::Path::new(&dir).join("network.json"), json).unwrap();
    }
    if fixed_rate() {
        return;
    }
    let get = |n: &str| reports.iter().find(|(name, _)| *name == n).map(|r| &r.1);
    // a clean path is clean
    if let Some(r) = get("clean") {
        assert!(r.delivery() > 99.0, "{r:?}");
        assert!(r.pct(0.95) < 80.0, "{r:?}");
    }
    // bursts are rebuilt from Deep Redundancy
    if let Some(r) = get("15% loss in bursts") {
        assert!(r.dred > 0, "{r:?}");
    }
    // a 16 kb/s uplink: everything arrives, in under a second once settled
    // in the lifeline mode (seconds of queue without it)
    if let Some(r) = get("uplink 16 kb/s, 300 ms") {
        assert!(r.delivery() > 95.0, "{r:?}");
        assert!(r.pct_from(8.0, 0.95) < 1000.0, "{r:?}");
        assert!(r.concealed_pct() < 20.0, "{r:?}");
    }
    // as well protected as the same loss on the caller's uplink (11 %
    // concealed; 16 % when the sender did not know of this loss)
    if let Some(r) = get("callee downlink 30% loss") {
        assert!(r.concealed_pct() < 14.0, "{r:?}");
    }
    // a congested link, the caller's uplink or (through the relay's cap) the
    // callee's downlink, costs bitrate, not seconds of delay: once adapted,
    // latency is back near the path's own (2 s without adaptation)
    for n in [
        "uplink 64 kb/s, 2 s buffer",
        "uplink 32 kb/s, 2 s buffer",
        "uplink 1 Mb/s -> 40 kb/s at 4 s",
        "callee downlink 32 kb/s",
    ] {
        if let Some(r) = get(n) {
            assert!(r.delivery() > 95.0, "{n}: {r:?}");
            assert!(r.pct_from(8.0, 0.95) < 400.0, "{n}: {r:?}");
        }
    }
}

/// The same with a camera beside the voice, which must not suffer from it.
#[cfg(feature = "video")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn voice_over_weak_networks_beside_a_camera() {
    let _shared = shared().await;
    let link = |kbps, loss| Path {
        delay_ms: 30,
        jitter_ms: 10,
        loss,
        rate_kbps: Some(kbps),
        queue_ms: 1000,
        ..CLEAN
    };
    // name, uplink, callee's downlink, least pictures per second at the end
    let scenarios: [(Scenario, f64); 6] = [
        (("camera, clean", vec![(0, CLEAN)], None), 15.0),
        (
            ("camera, 5 Mb/s, 3% loss", vec![(0, link(5000, 0.03))], None),
            10.0,
        ),
        (
            ("camera, uplink 800 kb/s", vec![(0, link(800, 0.0))], None),
            8.0,
        ),
        // no room for a video: it stops
        (
            ("camera, uplink 100 kb/s", vec![(0, link(100, 0.0))], None),
            0.0,
        ),
        (
            (
                "camera, 2 Mb/s to 300 kb/s at 5 s",
                vec![(0, link(2000, 0.0)), (5, link(300, 0.0))],
                None,
            ),
            0.0,
        ),
        (
            (
                "camera, callee downlink 800 kb/s",
                vec![(0, CLEAN)],
                Some(link(800, 0.0)),
            ),
            8.0,
        ),
    ];
    let only = std::env::var("CLOS_SCENARIO").ok();
    let mut failed = Vec::new();
    for ((name, up, down), pictures) in scenarios {
        // a second of video is in the queue when the link narrows
        let concealed = if up.len() > 1 { 15.0 } else { 8.0 };
        if only.as_ref().is_some_and(|o| !name.contains(o.as_str())) {
            continue;
        }
        let r = call(name, up, down).await;
        let sound = r.delivery() > 90.0
            && r.pct(0.5) < 200.0
            && r.pct_from(8.0, 0.95) < 400.0
            && r.concealed_pct() < concealed;
        if !sound || r.pictures < pictures {
            failed.push(format!("{name}: {r:?}"));
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

/// The tests of this file run at once, and the long ones fill every core with
/// calls in real time. What reads the other tests' load as a congested network
/// has its turn alone: the long ones share the machine, and it waits for them.
static MACHINE: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

/// The turn of a long test: after what needs the machine alone, which is
/// short, so that the long ones then run together.
async fn shared() -> tokio::sync::RwLockReadGuard<'static, ()> {
    tokio::time::sleep(Duration::from_millis(200)).await;
    MACHINE.read().await
}

/// What a member of a group got over the last seconds of a call.
#[derive(Debug)]
struct Got {
    /// Opus of the voice, and all of the calls' media, kb/s.
    voice_kbps: f64,
    kbps: f64,
    /// Packets of 20 ms, or longer ones.
    frames_per_packet: f64,
    concealed_pct: f64,
    /// Of the packets of voice, ms.
    latency_p95_ms: f64,
    pictures: f64,
}

/// Alice talks and shows a camera to Bob, whose connection is good, and to
/// Carol behind `poor`: the pictures that Alice's camera makes in a second on
/// this machine, the share of her voice that it is late to make, in %, and
/// what each of the two gets. `before`: Carol's connection is poor before the
/// camera starts.
#[cfg(feature = "video")]
async fn with_a_poor_connection(poor: Path, before: bool) -> ([f64; 2], [Got; 2]) {
    use clos_voice::pipeline::{Packet, Tune, VoiceVersions};
    let config = clos_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    };
    let server = clos_server::start(config).await.unwrap();
    let up = Path {
        delay_ms: poor.delay_ms,
        ..CLEAN
    };
    let down = Arc::new(Mutex::new(CLEAN));
    let up = Arc::new(Mutex::new(up));
    let via = emulator(server.addr, up, down.clone(), Arc::default()).await;
    let near = server.addr.to_string();
    let all = [client(&near), client(&near), client(&via.to_string())];
    let [a, b, c] = all.each_ref().map(|(h, _)| h);
    for h in [a, b, c] {
        wait(h, "connection", |e| {
            matches!(e, Event::Connection(ConnState::Connected { .. })).then_some(())
        })
        .await;
    }
    for (h, other) in [(a, b), (a, c), (b, a), (c, a)] {
        let (id, name) = (other.me, "friend".into());
        h.send(Command::AddContact { id, name });
    }
    a.send(Command::CreateGroup {
        name: "Team".into(),
        members: vec![b.me, c.me],
    });
    let mut group = None;
    for h in [b, c] {
        let g = wait(h, "group", |e| match e {
            Event::Group(g) if g.members.len() == 3 => Some(g.id),
            _ => None,
        });
        group = Some(g.await);
    }
    for h in [a, b, c] {
        h.send(Command::JoinVoice(group.unwrap()));
    }
    wait(a, "the others", |e| match e {
        Event::Call(Some(v)) if v.connected(&b.me) && v.connected(&c.me) => Some(()),
        _ => None,
    })
    .await;
    if before {
        *down.lock() = poor;
    }
    a.send(Command::ShowCamera(true));
    tokio::time::sleep(Duration::from_millis(500)).await;
    *down.lock() = poor;

    const SECONDS: u64 = 16;
    const LAST: u64 = 5;
    let start = Instant::now();
    let over = Duration::from_secs(SECONDS);
    let talk = {
        let a = a.clone();
        tokio::spawn(async move {
            let (mut enc, _) = VoiceVersions::new().unwrap();
            let mut tick = tokio::time::interval(Duration::from_millis(20));
            let mut late = 0;
            for n in 0.. {
                let due = tick.tick().await;
                if start.elapsed() > over {
                    break;
                }
                // a machine that stops for a moment, which everyone hears
                let counts = start.elapsed() + Duration::from_secs(LAST) >= over;
                late += u32::from(counts && due.elapsed() > Duration::from_millis(40));
                let tune = |(bitrate, frames, loss_pct)| Tune {
                    bitrate,
                    frames: frames as usize,
                    loss_pct,
                };
                let light = a.light_media_tuning().map(tune);
                let send = |p: Packet| {
                    let ms = start.elapsed().as_millis() as u32;
                    let data = [&ms.to_le_bytes(), p.data].concat();
                    a.send_raw_voice(p.version, (p.at, p.frames), &data);
                };
                enc.process(&speech(n), true, tune(a.media_tuning()), light, send)
                    .unwrap();
            }
            100.0 * f64::from(late) / (LAST * 50) as f64
        })
    };
    let listen = async |h: &ClientHandle| {
        let mut mixer = Mixer::<u8>::new(|_| 5).unwrap();
        let mut out = [0f32; FRAME];
        let mut next_mix = Instant::now();
        let from = over - Duration::from_secs(LAST);
        let (mut bytes, mut packets, mut frames, mut pictures) = (0, 0u32, 0, 0);
        let mut before = None;
        let mut late = Vec::new();
        while start.elapsed() < over {
            let counts = start.elapsed() >= from;
            if counts && before.is_none() {
                before = Some((h.media_stats().bytes_received, mixer.recovered.concealed));
            }
            for (_, counter, p) in h.take_media_frames() {
                let (sent, opus) = p.split_first_chunk().unwrap();
                if counts {
                    let sent = u64::from(u32::from_le_bytes(*sent));
                    late.push(start.elapsed().as_millis() as u64 - sent);
                    bytes += opus.len();
                    packets += 1;
                    frames += clos_voice::codec::packet_frames(opus);
                }
                mixer.push(0, counter, opus.to_vec());
            }
            pictures += h.pictures().take().len() * usize::from(counts);
            if Instant::now() >= next_mix {
                mixer.mix(&mut out, false);
                next_mix += Duration::from_millis(20);
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        let (all, concealed) = before.unwrap();
        let all = h.media_stats().bytes_received - all;
        let concealed = mixer.recovered.concealed - concealed;
        late.sort_unstable();
        let kbps = |bytes| bytes as f64 * 8.0 / 1000.0 / LAST as f64;
        Got {
            voice_kbps: kbps(bytes as u64),
            kbps: kbps(all),
            frames_per_packet: frames as f64 / f64::from(packets.max(1)),
            concealed_pct: 100.0 * concealed as f64 / (LAST * 50) as f64,
            latency_p95_ms: late
                .get(late.len() * 95 / 100)
                .map_or(f64::NAN, |l| *l as f64),
            pictures: pictures as f64 / LAST as f64,
        }
    };
    let make = async {
        let from = over - Duration::from_secs(LAST);
        let mut made = 0;
        while start.elapsed() < over {
            made += a.pictures().take().len() * usize::from(start.elapsed() >= from);
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        made as f64 / LAST as f64
    };
    let (made, bob, carol) = tokio::join!(make, listen(b), listen(c));
    let late = talk.await.unwrap();
    for (h, dir) in all {
        h.send(Command::Shutdown);
        let _ = std::fs::remove_dir_all(dir);
    }
    println!(
        "{:?} kb/s, {made} pictures/s made, {late} % of the voice late:\n  {bob:?}\n  {carol:?}",
        poor.rate_kbps
    );
    ([made, late], [bob, carol])
}

/// One member with a poor connection takes nothing from the others, and gets
/// what fits that connection.
#[cfg(feature = "video")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_poor_connection_does_not_lower_what_the_others_get() {
    let _alone = MACHINE.write().await;
    let link = |kbps| Path {
        delay_ms: 30,
        jitter_ms: 10,
        rate_kbps: Some(kbps),
        queue_ms: 1000,
        ..CLEAN
    };
    // room for a light video, then for a light voice alone. One call at a
    // time: three cameras at once are too much for some machines
    let video = with_a_poor_connection(link(350), false).await;
    let later = with_a_poor_connection(link(350), true).await;
    let voice = with_a_poor_connection(link(32), false).await;
    for ([made, late], [bob, carol]) in [&video, &later, &voice] {
        assert!(
            bob.voice_kbps > 25.0 && bob.frames_per_packet < 1.1,
            "{bob:?}"
        );
        // most of the pictures that this machine makes (a video that has to
        // slow down sends two out of three), and not the light video: both
        // weigh less on a machine that makes few
        assert!(*made > 5.0, "{made} pictures/s made");
        assert!(bob.pictures > 0.6 * made, "{bob:?} of {made}");
        assert!(bob.kbps > 1.5 * carol.kbps, "{bob:?} {carol:?}");
        assert!(bob.kbps > 2.0 * bob.voice_kbps, "{bob:?} of {made}");
        assert!(bob.concealed_pct < 3.0 + late, "{bob:?}, {late} % late");
    }
    for ([_, late], [_, carol]) in [video, later] {
        assert!(carol.kbps < 350.0 && carol.pictures > 5.0, "{carol:?}");
        assert!(
            carol.latency_p95_ms < 400.0 && carol.concealed_pct < 8.0 + late,
            "{carol:?}"
        );
    }
    let ([_, late], [_, carol]) = voice;
    assert!(carol.kbps < 32.0 && carol.voice_kbps > 4.0, "{carol:?}");
    assert!(
        carol.latency_p95_ms < 600.0 && carol.concealed_pct < 15.0 + late,
        "{carol:?}"
    );
}

/// The caller cannot see what the callee loses on its downlink: the relay
/// measures it and tells the caller, whose encoder adds redundancy.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_caller_learns_the_callees_downlink_loss() {
    let lossy = Path { loss: 0.3, ..CLEAN };
    let call = Call::start(CLEAN, Some(lossy)).await;
    assert_eq!(call.a.media_tuning().2, 0);
    // media to the callee, 50 packets a second, until the caller's encoder
    // expects the loss (about 30 %, averaged)
    let deadline = Instant::now() + Duration::from_secs(20);
    for n in 0u32.. {
        if call.a.media_tuning().2 >= 10 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the caller never learnt the loss"
        );
        assert!(call.a.send_raw_media_packet(&n.to_le_bytes(), 1));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // what did get through is what the caller sent, as it sent it
    let got = call.b.take_media_frames();
    assert!(!got.is_empty());
    for (from, counter, packet) in got {
        assert_eq!(from, call.a.me);
        assert_eq!(packet, (counter as u32).to_le_bytes());
    }
    call.close();
}

/// A large file on a narrow uplink leaves room for messages.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_passes_a_file_on_a_slow_network() {
    let call = Call::start(CLEAN, None).await;
    let (a, b) = (&call.a, &call.b);
    *call.up.lock() = Path {
        delay_ms: 30,
        rate_kbps: Some(1000),
        queue_ms: 500,
        ..CLEAN
    };
    let conv = ConvId::Direct(b.me);
    a.send(Command::SendFile {
        conv,
        channel: None,
        name: "film.bin".into(),
        data: vec![7; 4 << 20],
        caption: String::new(),
        reply: None,
        original: false,
    });
    // from its start, then once it has found its pace
    let mut took = Vec::new();
    for n in 0..5 {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let sent = Instant::now();
        let body = format!("message {n}");
        a.send(Command::SendText {
            conv,
            channel: None,
            body: body.clone(),
            reply: None,
        });
        wait(b, "text", |e| match e {
            Event::Message(m) if m.attachment.is_some() => panic!("the file is there already"),
            Event::Message(m) => (m.body == body).then_some(()),
            _ => None,
        })
        .await;
        took.push(sent.elapsed().as_millis());
    }
    eprintln!("messages during a file at 1 Mb/s: {took:?} ms");
    assert!(took.iter().all(|t| *t < 3000), "{took:?} ms");
    call.close();
}

/// A 2G-class uplink: narrow, slow, with a deep buffer.
fn narrow(kbps: u64, delay_ms: u64) -> Path {
    Path {
        delay_ms,
        jitter_ms: 40,
        rate_kbps: Some(kbps),
        queue_ms: 3000,
        ..CLEAN
    }
}

/// Very bad networks: heavy random loss and long bursts (on the caller's
/// uplink, the callee's downlink, both), a 2G-class uplink, a geostationary
/// satellite hop.
fn harsh() -> Vec<Scenario> {
    let lossy = |loss| Path {
        delay_ms: 80,
        jitter_ms: 60,
        loss,
        ..CLEAN
    };
    let bursts = Path {
        // bursts of 10 packets (200 ms) on average, a third of the time
        burst: Some((0.05, 0.1)),
        ..lossy(0.0)
    };
    let geo = Path {
        delay_ms: 300,
        jitter_ms: 30,
        loss: 0.02,
        ..CLEAN
    };
    vec![
        ("30% loss, 80+60 ms jitter", vec![(0, lossy(0.3))], None),
        ("50% loss, 80+60 ms jitter", vec![(0, lossy(0.5))], None),
        ("33% loss in 200 ms bursts", vec![(0, bursts)], None),
        (
            "2G: uplink 24 kb/s, 300 ms",
            vec![(0, narrow(24, 300))],
            None,
        ),
        (
            "2G: uplink 10 kb/s, 300 ms",
            vec![(0, narrow(10, 300))],
            None,
        ),
        ("satellite: 600 ms RTT, 2% loss", vec![(0, geo)], None),
        (
            "callee downlink 33% in bursts",
            vec![(0, CLEAN)],
            Some(bursts),
        ),
        // both ends on a bad link
        (
            "30% loss both ways",
            vec![(0, lossy(0.3))],
            Some(lossy(0.3)),
        ),
    ]
}
