//! Connection supervisor: one session to the relay, automatic reconnection
//! with exponential backoff and jitter, request/response correlation and
//! media datagram I/O.
//!
//! A client runs two: one authenticated with the identity key, which
//! receives messages, publishes prekeys, uploads files and carries calls; and
//! an anonymous one, which sends messages, fetches prekey bundles and
//! downloads files, so the relay does not learn who sends what.
//!
//! The session is anything implementing [`link::Link`]: raw QUIC (quinn) on
//! the desktop, the browser's WebTransport on the web. Only connecting and
//! authenticating differ, in `native` and `web`.

pub(crate) mod link;
#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(not(target_arch = "wasm32"))]
mod proxy;
#[cfg(target_arch = "wasm32")]
mod web;
#[cfg(target_arch = "wasm32")]
mod ws;
#[cfg(target_arch = "wasm32")]
mod wt;

use crate::rt::{self, MaybeSend, MaybeSync};
use anyhow::{Context, Result, anyhow};
use bytes::Bytes;
use hearth_crypto::Identity;
use hearth_proto::*;
pub use link::PathStats;
use link::{ByteSink, ByteSource, Link};
use parking_lot::{Mutex, RwLock};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

/// Deadline of a first connection attempt (handshake, hello, welcome).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const PING_EVERY: Duration = Duration::from_secs(10);
const MAX_BACKOFF_MS: u64 = 30_000;

#[derive(Debug)]
pub enum NetEvent {
    Connecting {
        attempt: u32,
    },
    Connected {
        one_time_remaining: u32,
        has_bundle: bool,
        tcp: bool,
    },
    Offline {
        retry_in_ms: u64,
        reason: String,
    },
    Rtt(u32),
    /// Certificate pins to remember for this relay (learned on first use on the
    /// desktop; current + next browser certificate hashes on the web).
    Pins(Vec<[u8; 32]>),
    Msg(Box<ServerMsg>),
}

/// Receives media datagrams (on the network task).
pub trait DatagramSinkFn: Fn(Bytes) + MaybeSend + MaybeSync {}
impl<T: Fn(Bytes) + MaybeSend + MaybeSync> DatagramSinkFn for T {}
pub type DatagramSink = Arc<dyn DatagramSinkFn>;

/// Send side of the live session, type-erased.
trait LiveSession: MaybeSend + MaybeSync {
    fn send_datagram(&self, d: Bytes) -> bool;
    fn close(&self, code: u32, reason: &str);
    fn path(&self) -> PathStats;
}

impl<S: Link> LiveSession for S {
    fn send_datagram(&self, d: Bytes) -> bool {
        Link::send_datagram(self, d)
    }
    fn path(&self) -> PathStats {
        Link::path(self)
    }
    fn close(&self, code: u32, reason: &str) {
        Link::close(self, code, reason)
    }
}

/// The time of the last ping, which says the client is leaving.
const BYE: u64 = u64::MAX;
/// How long a shutdown waits for the relay's answer to it.
const BYE_TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Default)]
pub struct Net {
    /// The relay to connect to; none until one is set.
    target: Mutex<Option<NetConfig>>,
    out: Mutex<Option<mpsc::UnboundedSender<ClientMsg>>>,
    live: RwLock<Option<Box<dyn LiveSession>>>,
    pending: Mutex<HashMap<u32, oneshot::Sender<ServerMsg>>>,
    wake: tokio::sync::Notify,
    stopped: std::sync::atomic::AtomicBool,
    /// The relay answered the last ping of a shutdown ([`BYE`]).
    bye: tokio::sync::Notify,
    /// Latest browser certificate hashes pushed by the relay.
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    web_pins: Mutex<Vec<[u8; 32]>>,
    /// Latest control-stream ping RTT, ms (0: none yet).
    ping_rtt_ms: std::sync::atomic::AtomicU32,
    /// Ping every second rather than every [`PING_EVERY`] (during calls,
    /// where the transport has no RTT of its own to offer).
    fast_ping: std::sync::atomic::AtomicBool,
}

impl Net {
    /// Queue a control message on the live connection. Returns false when offline.
    pub fn send(&self, m: ClientMsg) -> bool {
        self.out
            .lock()
            .as_ref()
            .is_some_and(|tx| tx.send(m).is_ok())
    }

    /// Send a media datagram (never blocks; dropped when offline, congested,
    /// or when `max_queued` bytes already wait to be sent).
    pub fn send_datagram(&self, d: Bytes, max_queued: usize) -> bool {
        self.live
            .read()
            .as_ref()
            .is_some_and(|s| s.path().queued + d.len() <= max_queued && s.send_datagram(d))
    }

    /// The live path's statistics; RTT from the control-stream pings when
    /// the transport has none.
    pub fn path(&self) -> PathStats {
        let mut p = self
            .live
            .read()
            .as_ref()
            .map(|s| s.path())
            .unwrap_or_default();
        if p.rtt_ms.is_none() {
            p.rtt_ms = match self.ping_rtt_ms.load(std::sync::atomic::Ordering::Relaxed) {
                0 => None,
                r => Some(r),
            };
        }
        p
    }

    /// Ping every second while the transport has no RTT of its own (the
    /// browser) and a call needs one.
    pub fn set_fast_ping(&self, on: bool) {
        let on = on
            && self
                .live
                .read()
                .as_ref()
                .is_some_and(|s| s.path().rtt_ms.is_none());
        self.fast_ping
            .store(on, std::sync::atomic::Ordering::Relaxed);
    }

    /// Stop the supervisor for good and close the live connection.
    /// Close the connection once the relay has handled what we sent (the
    /// last acknowledgements above all, or the messages would come again):
    /// it handles a connection's frames in order, so its answer to a last
    /// ping means everything before it was handled. Waits at most
    /// [`BYE_TIMEOUT`].
    pub async fn shutdown(&self) {
        self.stopped
            .store(true, std::sync::atomic::Ordering::Release);
        if self.send(ClientMsg::Ping { t: BYE }) {
            let _ = rt::timeout(BYE_TIMEOUT, self.bye.notified()).await;
        }
        if let Some(c) = self.live.read().as_ref() {
            c.close(0, "shutdown");
        }
        self.wake.notify_one();
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Send a request and wait for the correlated response.
    pub async fn request(&self, req: u32, m: ClientMsg, timeout: Duration) -> Option<ServerMsg> {
        let rx = self.begin(req, m)?;
        let r = rt::timeout(timeout, rx).await.ok().and_then(|r| r.ok());
        self.forget(req);
        r
    }

    /// Send a request now and return where its response will arrive, so
    /// several can be in flight in a known order. The receiver fails when the
    /// connection drops; call [`Net::forget`] for one given up on.
    pub fn begin(&self, req: u32, m: ClientMsg) -> Option<oneshot::Receiver<ServerMsg>> {
        let (tx, rx) = oneshot::channel();
        self.pending.lock().insert(req, tx);
        if !self.send(m) {
            self.pending.lock().remove(&req);
            return None;
        }
        Some(rx)
    }

    pub fn forget(&self, req: u32) {
        self.pending.lock().remove(&req);
    }

    /// Connect to `relay` from now on, leaving the current one: signed in
    /// with `identity`, or anonymous without one.
    pub fn set_target(&self, relay: &crate::api::Relay, identity: Option<Arc<Identity>>) {
        *self.target.lock() = Some(NetConfig {
            server: relay.addr.clone(),
            identity,
            pins: relay.pins.clone(),
        });
        self.leave_session();
    }

    /// Whether this is the relay to connect to, and the hashes to accept.
    pub fn targets(&self, server: &str, pins: &[[u8; 32]]) -> bool {
        self.target
            .lock()
            .as_ref()
            .is_some_and(|t| t.server == server && t.pins == pins)
    }

    /// Leave the relay, until the next [`Self::set_target`].
    pub fn clear_target(&self) {
        *self.target.lock() = None;
        self.leave_session();
    }

    fn leave_session(&self) {
        if let Some(c) = self.live.read().as_ref() {
            c.close(0, "relay changed");
        }
        self.wake.notify_one();
    }

    /// Skip the current backoff (e.g. user pressed "reconnect" / network came back).
    pub fn reconnect_now(&self) {
        self.wake.notify_one();
    }
}

#[derive(Clone)]
pub struct NetConfig {
    pub server: String,
    /// None: an anonymous session ([`ClientMsg::Anonymous`]).
    pub identity: Option<Arc<Identity>>,
    /// Accepted certificate hashes. Desktop: the relay's long-lived certificate
    /// (empty = trust on first use). Browser: short-lived certificate hashes
    /// (empty = Web PKI).
    pub pins: Vec<[u8; 32]>,
}

/// Parse `host:port[#hex[,hex...]]`.
pub fn parse_server(s: &str) -> Result<(String, Vec<[u8; 32]>)> {
    let (addr, fps) = match s.split_once('#') {
        Some((a, f)) => (a.trim(), f.trim()),
        None => (s.trim(), ""),
    };
    let addr = addr.trim_start_matches("https://").trim_end_matches('/');
    if addr.is_empty() {
        anyhow::bail!("empty server address");
    }
    if addr.contains(|c: char| c.is_whitespace() || c.is_control()) {
        anyhow::bail!("not a server address: {addr:?}");
    }
    let mut pins = Vec::new();
    for f in fps.split(',').map(str::trim).filter(|f| !f.is_empty()) {
        let v: Vec<u8> = (0..f.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(f.get(i..i + 2).unwrap_or("zz"), 16))
            .collect::<Result<_, _>>()
            .context("bad fingerprint")?;
        pins.push(
            v.try_into()
                .map_err(|_| anyhow!("fingerprint must be 32 bytes hex"))?,
        );
    }
    Ok((addr.to_string(), pins))
}

/// A session past its greeting, ready to be driven.
pub(crate) struct Connected<S: Link> {
    pub session: S,
    pub send: S::Send,
    pub recv: S::Recv,
    pub one_time_remaining: u32,
    pub has_bundle: bool,
}

/// How long a connection attempt may take: [`CONNECT_TIMEOUT`], doubled
/// after each attempt that ran out of time, up to four times as long. On a
/// narrow link (16 kb/s) the handshake alone can take longer than 8 s, and an
/// abandoned attempt leaves its packets in the link's queue, ahead of the
/// next one: giving up at the same deadline again would never connect.
#[derive(Default)]
struct Deadline {
    timeouts: u32,
}

impl Deadline {
    fn get(&self) -> Duration {
        CONNECT_TIMEOUT * (1 << self.timeouts.min(2))
    }

    fn timed_out(&mut self) {
        self.timeouts = self.timeouts.saturating_add(1);
    }

    fn connected(&mut self) {
        self.timeouts = 0;
    }
}

pub fn spawn(net: Arc<Net>, events: mpsc::UnboundedSender<NetEvent>, dgram: DatagramSink) {
    rt::spawn(async move {
        #[cfg(not(target_arch = "wasm32"))]
        type Connector = native::Connector;
        #[cfg(target_arch = "wasm32")]
        type Connector = web::Connector;
        let mut connector: Option<(String, Connector)> = None;
        let mut attempt: u32 = 0;
        let mut deadline = Deadline::default();
        loop {
            if net.is_stopped() {
                return;
            }
            let Some(cfg) = net.target.lock().clone() else {
                net.wake.notified().await;
                continue;
            };
            let connector = match &mut connector {
                Some((server, c)) if *server == cfg.server => c,
                slot => {
                    #[cfg(not(target_arch = "wasm32"))]
                    let c = Connector::new(&cfg);
                    #[cfg(target_arch = "wasm32")]
                    let c = Connector::new(net.clone());
                    &mut slot.insert((cfg.server.clone(), c)).1
                }
            };
            let _ = events.send(NetEvent::Connecting { attempt });
            let started = rt::Instant::now();
            let reason = match rt::timeout(deadline.get(), connector.connect(&cfg, &events)).await {
                Ok(Ok(c)) => {
                    deadline.connected();
                    drive(&net, &cfg, c, &events, &dgram).await
                }
                Ok(Err(e)) => format!("{e:#}"),
                Err(_) => {
                    deadline.timed_out();
                    "connection timed out".into()
                }
            };
            *net.out.lock() = None;
            *net.live.write() = None;
            net.pending.lock().clear();
            if started.elapsed() > Duration::from_secs(20) {
                attempt = 0;
            }
            let base = (500u64 << attempt.min(6)).min(MAX_BACKOFF_MS);
            let jitter =
                u64::from(u16::from_be_bytes(hearth_crypto::prims::random::<2>())) % (base / 2 + 1);
            let wait = base / 2 + jitter;
            let _ = events.send(NetEvent::Offline {
                retry_in_ms: wait,
                reason,
            });
            attempt = attempt.saturating_add(1);
            tokio::select! {
                _ = rt::sleep(Duration::from_millis(wait)) => {}
                _ = net.wake.notified() => { attempt = 0; }
            }
            if events.is_closed() || net.is_stopped() {
                return;
            }
        }
    });
}

/// Run a session until it ends; returns why it ended.
async fn drive<S: Link>(
    net: &Arc<Net>,
    cfg: &NetConfig,
    c: Connected<S>,
    events: &mpsc::UnboundedSender<NetEvent>,
    dgram: &DatagramSink,
) -> String {
    let Connected {
        session,
        mut send,
        mut recv,
        one_time_remaining,
        has_bundle,
    } = c;
    *net.live.write() = Some(Box::new(session.clone()));
    if !net.targets(&cfg.server, &cfg.pins) {
        // it changed while connecting
        session.close(0, "relay changed");
        return "relay changed".into();
    }

    let (tx, mut rx) = mpsc::unbounded_channel::<ClientMsg>();
    let writer = rt::spawn(async move {
        let mut buf = Vec::with_capacity(1024);
        while let Some(m) = rx.recv().await {
            if write_msg(&mut send, &m, &mut buf).await.is_err() {
                break;
            }
        }
    });
    let dgram_task = {
        let session = session.clone();
        let dgram = dgram.clone();
        rt::spawn(async move {
            while let Ok(d) = session.recv_datagram().await {
                dgram(d);
            }
        })
    };
    let ping_task = {
        let (tx, net) = (tx.clone(), net.clone());
        rt::spawn(async move {
            let mut i = rt::Interval::new(Duration::from_secs(1));
            let mut n = PING_EVERY.as_secs() - 1; // the first tick pings
            loop {
                i.tick().await;
                let fast = net.fast_ping.load(std::sync::atomic::Ordering::Relaxed);
                n += 1;
                if (fast || n.is_multiple_of(PING_EVERY.as_secs()))
                    && tx.send(ClientMsg::Ping { t: now_millis() }).is_err()
                {
                    break;
                }
            }
        })
    };

    *net.out.lock() = Some(tx);
    let _ = events.send(NetEvent::Connected {
        one_time_remaining,
        has_bundle,
        tcp: session.over_tcp(),
    });

    let mut scratch = Vec::with_capacity(8192);
    let reason = loop {
        match read_msg::<_, ServerMsg>(&mut recv, &mut scratch).await {
            Ok(Some(m)) => match m {
                ServerMsg::Pong { t: BYE } => net.bye.notify_one(),
                ServerMsg::Pong { t } => {
                    let rtt = now_millis().saturating_sub(t).max(1) as u32;
                    net.ping_rtt_ms
                        .store(rtt, std::sync::atomic::Ordering::Relaxed);
                    let _ = events.send(NetEvent::Rtt(rtt));
                }
                ServerMsg::Bundle { req, .. }
                | ServerMsg::Error { req, .. }
                | ServerMsg::BlobCreated { req, .. }
                | ServerMsg::BlobStored { req }
                | ServerMsg::BlobData { req, .. }
                    if net.pending.lock().contains_key(&req) =>
                {
                    if let Some(tx) = net.pending.lock().remove(&req) {
                        let _ = tx.send(m);
                    }
                }
                ServerMsg::Replaced => {
                    break "this identity connected from another device".to_string();
                }
                ServerMsg::WebCerts { hashes } => {
                    if hashes.len() <= 8 {
                        *net.web_pins.lock() = hashes.clone();
                        let _ = events.send(NetEvent::Pins(hashes));
                    }
                }
                other => {
                    let _ = events.send(NetEvent::Msg(Box::new(other)));
                }
            },
            Ok(None) => break "server closed the stream".into(),
            Err(e) => break format!("{e:#}"),
        }
    };
    *net.out.lock() = None;
    *net.live.write() = None;
    net.ping_rtt_ms
        .store(0, std::sync::atomic::Ordering::Relaxed);
    writer.abort();
    dgram_task.abort();
    ping_task.abort();
    Link::close(&session, 0, "bye");
    reason
}

/// Write one length-prefixed postcard frame.
pub(crate) async fn write_msg<W: ByteSink, T: serde::Serialize>(
    w: &mut W,
    m: &T,
    buf: &mut Vec<u8>,
) -> Result<()> {
    buf.clear();
    buf.extend_from_slice(&[0; 4]);
    let body = postcard::to_extend(m, std::mem::take(buf))?;
    *buf = body;
    let len = buf.len() - 4;
    anyhow::ensure!(len <= MAX_FRAME, "frame too large");
    buf[..4].copy_from_slice(&(len as u32).to_be_bytes());
    w.write_all(buf).await.context("write")
}

async fn read_exact<R: ByteSource>(r: &mut R, mut out: &mut [u8]) -> Result<bool> {
    let total = out.len();
    while !out.is_empty() {
        match r.read(out).await.context("read")? {
            Some(n) if n > 0 => out = &mut out[n..],
            Some(_) => continue,
            None if out.len() == total => return Ok(false),
            None => anyhow::bail!("stream ended inside a frame"),
        }
    }
    Ok(true)
}

/// Read one frame. `Ok(None)` on clean end of stream at a frame boundary.
pub(crate) async fn read_msg<R: ByteSource, T: serde::de::DeserializeOwned>(
    r: &mut R,
    scratch: &mut Vec<u8>,
) -> Result<Option<T>> {
    let mut len = [0u8; 4];
    if !read_exact(r, &mut len).await? {
        return Ok(None);
    }
    let len = u32::from_be_bytes(len) as usize;
    anyhow::ensure!(len <= MAX_FRAME, "frame too large: {len}");
    scratch.clear();
    scratch.resize(len, 0);
    if !read_exact(r, scratch).await? && len > 0 {
        anyhow::bail!("stream ended inside a frame");
    }
    Ok(Some(postcard::from_bytes(scratch)?))
}

/// A stand-in for the relay in unit tests: the control messages sent come
/// out of the returned channel and the answers go in through
/// [`Net::answer`].
#[cfg(any(test, fuzzing))]
impl Net {
    pub(crate) fn fake() -> (Net, mpsc::UnboundedReceiver<ClientMsg>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let net = Net::default();
        *net.out.lock() = Some(tx);
        (net, rx)
    }
}

#[cfg(test)]
impl Net {
    /// Send datagrams on `session` from now on.
    pub(crate) fn go_live(&self, session: impl Link) {
        *self.live.write() = Some(Box::new(session));
    }

    pub(crate) fn answer(&self, req: u32, m: ServerMsg) {
        if let Some(tx) = self.pending.lock().remove(&req) {
            let _ = tx.send(m);
        }
    }

    /// Requests waiting for an answer.
    pub(crate) fn in_flight(&self) -> usize {
        self.pending.lock().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deadline_doubles_after_each_timeout_up_to_four_times() {
        let mut d = Deadline::default();
        let mut seen = vec![d.get()];
        for _ in 0..4 {
            d.timed_out();
            seen.push(d.get());
        }
        let s = Duration::from_secs;
        assert_eq!(seen, [s(8), s(16), s(32), s(32), s(32)]);
        d.connected();
        assert_eq!(d.get(), s(8));
    }

    #[test]
    fn deadline_survives_any_number_of_timeouts() {
        let mut d = Deadline {
            timeouts: u32::MAX - 1,
        };
        d.timed_out();
        d.timed_out();
        assert_eq!(d.get(), Duration::from_secs(32));
    }
}
