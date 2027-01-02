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

mod entries;
pub(crate) mod link;
#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod proxy;
#[cfg(target_arch = "wasm32")]
mod web;
#[cfg(target_arch = "wasm32")]
mod ws;
#[cfg(target_arch = "wasm32")]
mod wt;

use crate::api::ProxySettings;
use crate::rt::{self, MaybeSend, MaybeSync};
use crate::transfer::Pace;
use anyhow::{Context, Result, anyhow};
use bytes::Bytes;
use clos_crypto::Identity;
use clos_proto::*;
use entries::Entries;
pub use link::PathStats;
use link::{ByteSink, ByteSource, Link};
use parking_lot::{Mutex, RwLock};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

/// Deadline of a first connection attempt (handshake, hello, welcome).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
/// How often the relay is pinged over what does not tell how far it is: TCP,
/// and browsers. Twice before it takes us for gone ([`IDLE_SECS`]). QUIC on
/// the desktop tells, and keeps the connection open by itself: the relay is
/// asked nothing.
const PING_EVERY: Duration = Duration::from_secs(KEEP_ALIVE_SECS);
const MAX_BACKOFF_MS: u64 = 30_000;
/// Why a session ended that must not come back by itself: the two devices
/// would cut each other off without end.
/// Too many are on the relay, or of this network.
pub const CROWDED: &str = "the relay takes no more connections from here";
const REPLACED: &str = "this identity connected from another device";

#[derive(Debug)]
pub enum NetEvent {
    Connecting {
        attempt: u32,
    },
    Connected {
        one_time_remaining: u32,
        /// The X25519 key of the signed prekey that the relay has for us.
        signed_prekey: Option<[u8; 32]>,
        /// The pass that it takes for ours.
        pass: Option<clos_proto::Pass>,
        max_file: u64,
        /// Seconds.
        keep_messages: u64,
        keep_files: u64,
        /// What the relay calls itself, as it says it.
        name: String,
        waking: Waking,
        tcp: bool,
        /// Where we stand at a private relay.
        standing: Option<Standing>,
    },
    /// The relay is private, and does not let us in. Until it does
    /// ([`NetEvent::Connected`]), only [`Net::knock`] reaches it.
    Outside {
        name: String,
        state: Outside,
    },
    /// What we said there was refused.
    TurnedAway(ErrorCode),
    /// A private relay gave entries that were not made with the key it told
    /// the anonymous connection, which stays outside.
    EntriesDoubted,
    Offline {
        retry_in_ms: Option<u64>,
        reason: String,
    },
    Rtt(u32),
    /// [`Net::pins`] are to be remembered (learned on first use on the
    /// desktop; current + next browser certificate hashes on the web).
    Pins,
    Msg(Box<ServerMsg>),
}

/// How a relay wakes us when we are away.
#[derive(Debug, Default)]
pub struct Waking {
    /// What an address must be made for; `None` if it wakes nobody.
    pub key: Option<clos_proto::WakeKey>,
    /// The address that it has.
    pub at: Option<Box<clos_proto::WakeAddress>>,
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
    fn queued(&self) -> usize;
}

impl<S: Link> LiveSession for S {
    fn send_datagram(&self, d: Bytes) -> bool {
        Link::send_datagram(self, d)
    }
    fn path(&self) -> PathStats {
        Link::path(self)
    }
    fn queued(&self) -> usize {
        Link::queued(self)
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
    /// How to get to any relay.
    proxy: Mutex<ProxySettings>,
    /// Gives up the attempt under way: it goes the wrong way.
    rerouted: tokio::sync::Notify,
    out: Mutex<Option<mpsc::UnboundedSender<ClientMsg>>>,
    /// The same while a private relay does not let us in.
    door: Mutex<Option<mpsc::UnboundedSender<ClientMsg>>>,
    /// For an anonymous one, what shows that it is a member's.
    entries: Option<Arc<Entries>>,
    live: RwLock<Option<Box<dyn LiveSession>>>,
    pending: Mutex<HashMap<u32, oneshot::Sender<ServerMsg>>>,
    wake: tokio::sync::Notify,
    stopped: std::sync::atomic::AtomicBool,
    /// The relay answered the last ping of a shutdown ([`BYE`]).
    bye: tokio::sync::Notify,
    /// Latest control-stream ping RTT, ms (0: none yet).
    ping_rtt_ms: std::sync::atomic::AtomicU32,
    /// Ping every second rather than every [`PING_EVERY`] (during calls,
    /// where the transport has no RTT of its own to offer).
    fast_ping: std::sync::atomic::AtomicBool,
    /// Of the chunks of files, each way.
    pub uploads: Pace,
    pub downloads: Pace,
}

impl Net {
    pub fn new(proxy: ProxySettings) -> Self {
        Self {
            proxy: Mutex::new(proxy),
            ..Self::default()
        }
    }

    /// For anonymous sessions, beside those of `net`, signed in.
    pub fn anonymous(proxy: ProxySettings, net: Arc<Net>) -> Self {
        Self {
            entries: Some(Arc::new(Entries::new(net))),
            ..Self::new(proxy)
        }
    }

    /// Say `m` to a private relay that does not let us in. Returns false when
    /// there is none.
    pub fn knock(&self, m: ClientMsg) -> bool {
        let door = self.door.lock();
        door.as_ref().is_some_and(|tx| tx.send(m).is_ok())
    }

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
            .is_some_and(|s| s.queued() + d.len() <= max_queued && s.send_datagram(d))
    }

    /// Bytes of datagrams that wait to be sent.
    #[cfg(test)]
    pub(crate) fn queued(&self) -> usize {
        self.live.read().as_ref().map_or(0, |s| s.queued())
    }

    /// The live path's statistics; RTT from the control-stream pings when
    /// the transport has none.
    pub fn path(&self) -> PathStats {
        let mut p = self.live.read().as_ref().map_or_default(|s| s.path());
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
            entries: self.entries.clone(),
            pins: Arc::new(Mutex::new(relay.pins.clone())),
            proxy: self.proxy.lock().clone(),
        });
        self.leave_session();
    }

    /// Go through `proxy` from now on: connect again, giving up what is under
    /// way.
    pub fn set_proxy(&self, proxy: ProxySettings) {
        *self.proxy.lock() = proxy.clone();
        if let Some(t) = &mut *self.target.lock() {
            t.proxy = proxy;
            // a session that comes up the old way is then not the one wanted
            let pins = t.pins.lock().clone();
            t.pins = Arc::new(Mutex::new(pins));
        }
        self.rerouted.notify_waiters();
        self.leave_session();
    }

    /// Whether this is the relay to connect to, and the hashes to accept.
    pub fn targets(&self, server: &str, pins: &[[u8; 32]]) -> bool {
        self.target
            .lock()
            .as_ref()
            .is_some_and(|t| t.server == server && *t.pins.lock() == pins)
    }

    /// The certificate hashes the relay is checked against.
    pub fn pins(&self) -> Vec<[u8; 32]> {
        let target = self.target.lock();
        target
            .as_ref()
            .map_or_else(Vec::new, |t| t.pins.lock().clone())
    }

    /// Leave the relay, until the next [`Self::set_target`].
    pub fn clear_target(&self) {
        *self.target.lock() = None;
        self.leave_session();
    }

    /// There is no session any more.
    fn down(&self) {
        *self.out.lock() = None;
        *self.door.lock() = None;
        *self.live.write() = None;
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
    entries: Option<Arc<Entries>>,
    /// Accepted certificate hashes. Desktop: the relay's long-lived certificate
    /// (empty = trust on first use). Browser: short-lived certificate hashes
    /// (empty = Web PKI). The connection updates them, learning the first one
    /// or told the next by the relay.
    pub pins: Pins,
    /// The browser has its own.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub proxy: ProxySettings,
}

impl NetConfig {
    /// What an anonymous session says first.
    fn anonymous(&self) -> ClientMsg {
        ClientMsg::Anonymous {
            version: PROTOCOL_VERSION,
            entry: self.entries.as_ref().and_then(|e| e.left()),
        }
    }
}

type Pins = Arc<Mutex<Vec<[u8; 32]>>>;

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
    // nor what would make it read as another host than the one it reaches
    if addr.contains(|c: char| c.is_whitespace() || c.is_control() || "@/?\\".contains(c)) {
        anyhow::bail!("not a server address: {addr:?}");
    }
    // nor what would make it read as another host to who sees it: a link
    // from anyone may name it
    let passes = crate::caution::target(&format!("https://{addr}"))
        .is_some_and(|to| matches!(to.doubt, Some(crate::caution::Doubt::Letters(_))));
    if passes || addr.contains(crate::clean::deceives) {
        anyhow::bail!("a server address that reads as another: {addr:?}");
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
    /// A welcome, or what a private relay says instead.
    pub first: ServerMsg,
}

/// Say `hello` on a session just opened, and hear whether the relay lets us in.
async fn greet<S: Link>(
    session: S,
    mut send: S::Send,
    mut recv: S::Recv,
    hello: &ClientMsg,
    buf: &mut Vec<u8>,
) -> Result<Connected<S>> {
    write_msg(&mut send, hello, buf).await?;
    match read_msg::<_, ServerMsg>(&mut recv, buf).await? {
        Some(
            first @ (ServerMsg::Welcome { .. }
            | ServerMsg::Outside { .. }
            | ServerMsg::Entry { .. }),
        ) => Ok(Connected {
            session,
            send,
            recv,
            first,
        }),
        Some(ServerMsg::Error { code, .. }) => anyhow::bail!("server refused: {code:?}"),
        other => anyhow::bail!("unexpected greeting {other:?}"),
    }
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

/// How long to wait before connecting again: longer after each failure, and
/// not the same for every client, or a relay that restarts would see them
/// all at once.
#[derive(Default)]
struct Retry {
    attempt: u32,
}

impl Retry {
    /// The wait in ms, from half of its longest to its longest as `random`
    /// says, after a session (or an attempt) that lasted `lasted`.
    fn after(&mut self, lasted: Duration, random: u16) -> u64 {
        if lasted > Duration::from_secs(20) {
            self.attempt = 0;
        }
        let longest = (500u64 << self.attempt.min(6)).min(MAX_BACKOFF_MS);
        self.attempt = self.attempt.saturating_add(1);
        longest / 2 + u64::from(random) % (longest / 2 + 1)
    }
}

/// Why there is no connection, as last logged: a relay out of reach is tried
/// again for hours, for the same reason.
#[derive(Default)]
struct Logged(String);

impl Logged {
    /// Whether to log this one.
    fn differs(&mut self, reason: &str) -> bool {
        let differs = self.0 != reason;
        if differs {
            self.0 = reason.into();
        }
        differs
    }
}

pub fn spawn(net: Arc<Net>, events: mpsc::UnboundedSender<NetEvent>, dgram: DatagramSink) {
    rt::spawn(async move {
        #[cfg(not(target_arch = "wasm32"))]
        type Connector = native::Connector;
        #[cfg(target_arch = "wasm32")]
        type Connector = web::Connector;
        let mut connector = Connector::default();
        let mut retry = Retry::default();
        let mut deadline = Deadline::default();
        let mut logged = Logged::default();
        while !net.is_stopped() && !events.is_closed() {
            let Some(cfg) = net.target.lock().clone() else {
                net.wake.notified().await;
                continue;
            };
            let _ = events.send(NetEvent::Connecting {
                attempt: retry.attempt,
            });
            let started = rt::Instant::now();
            // each client has one of each
            let which = match cfg.identity {
                Some(_) => "signed-in connection",
                None => "anonymous connection",
            };
            let connected = tokio::select! {
                c = rt::timeout(deadline.get(), connector.connect(&cfg)) => c,
                () = net.rerouted.notified() => Ok(Err(anyhow!("proxy changed"))),
            };
            let reason = match connected {
                Ok(Ok(c)) => {
                    deadline.connected();
                    let took = started.elapsed().as_millis();
                    tracing::info!("net: {which} to {}: up after {took} ms", cfg.server);
                    logged = Logged::default();
                    drive(&net, &cfg, c, &events, &dgram).await
                }
                Ok(Err(e)) => format!("{e:#}"),
                Err(_) => {
                    deadline.timed_out();
                    "connection timed out".into()
                }
            };
            if logged.differs(&reason) {
                tracing::info!("net: {which} to {}: down: {reason}", cfg.server);
            }
            net.down();
            net.pending.lock().clear();
            let random = u16::from_be_bytes(clos_crypto::prims::random());
            let wait = (reason != REPLACED).then(|| retry.after(started.elapsed(), random));
            let _ = events.send(NetEvent::Offline {
                retry_in_ms: wait,
                reason,
            });
            let sleep = async {
                match wait {
                    Some(ms) => rt::sleep(Duration::from_millis(ms)).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                _ = sleep => {}
                _ = net.wake.notified() => retry = Retry::default(),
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
        first,
    } = c;
    *net.live.write() = Some(Box::new(session.clone()));
    // This connection answers the wakes before it. One left behind would have a
    // device that another replaces come back, and take its messages.
    std::pin::pin!(net.wake.notified()).enable();
    let target = net.target.lock().clone();
    if net.is_stopped() || !target.is_some_and(|t| Arc::ptr_eq(&t.pins, &cfg.pins)) {
        // while connecting
        net.wake.notify_one();
        session.close(0, "relay changed");
        return "relay changed".into();
    }

    // what the transport knows by itself of how far the relay is
    let rtt = session.path().rtt_ms;
    let (tx, mut rx) = mpsc::unbounded_channel::<ClientMsg>();
    let tasks = [
        rt::spawn(async move {
            let mut buf = Vec::with_capacity(1024);
            while let Some(m) = rx.recv().await {
                let ok = write_msg(&mut send, &m, &mut buf).await;
                if ok.is_err() {
                    break;
                }
            }
        }),
        rt::spawn({
            let (session, dgram) = (session.clone(), dgram.clone());
            async move {
                while let Ok(d) = session.recv_datagram().await {
                    dgram(d);
                }
            }
        }),
        rt::spawn(ping(net.clone(), tx.clone(), events.clone(), rtt.is_some())),
    ];

    let _ = events.send(NetEvent::Pins);
    let mut entering = None;
    let mut scratch = Vec::with_capacity(8192);
    let mut first = Some(first);
    // whether the relay lets us in
    let mut inside = false;
    let reason = loop {
        let next = match first.take() {
            Some(m) => Ok(Some(m)),
            None => read_msg::<_, ServerMsg>(&mut recv, &mut scratch).await,
        };
        match next {
            Ok(Some(ServerMsg::Replaced)) => break REPLACED.to_string(),
            Ok(Some(ServerMsg::Entry { key })) => {
                if let Some(entries) = cfg.entries.clone() {
                    let (tx, events) = (tx.clone(), events.clone());
                    let doubt = move || drop(events.send(NetEvent::EntriesDoubted));
                    let enter = rt::spawn(async move { entries.enter(key, tx, doubt).await });
                    // one with an older key is of no use
                    let old: Option<rt::Task> = entering.replace(enter);
                    old.inspect(rt::Task::abort);
                }
            }
            Ok(Some(m)) if inside => on_msg(net, cfg, m, events),
            Ok(Some(m)) => {
                inside = at_door(net, m, &tx, session.over_tcp(), events);
                // the first, which tells the user that they are connected
                if let Some(rtt) = session.path().rtt_ms.filter(|_| inside) {
                    let _ = events.send(NetEvent::Rtt(rtt.max(1)));
                }
            }
            Ok(None) => break "server closed the stream".into(),
            Err(e) => break format!("{e:#}"),
        }
    };
    net.down();
    net.ping_rtt_ms
        .store(0, std::sync::atomic::Ordering::Relaxed);
    for t in tasks.into_iter().chain(entering) {
        t.abort();
    }
    Link::close(&session, 0, "bye");
    reason
}

/// Tells how far the relay is every [`PING_EVERY`]: as the transport has it
/// if it `measures`, or else with a ping, every second in a call.
async fn ping(
    net: Arc<Net>,
    tx: mpsc::UnboundedSender<ClientMsg>,
    events: mpsc::UnboundedSender<NetEvent>,
    measures: bool,
) {
    let mut i = rt::Interval::new(Duration::from_secs(1));
    // the first tick pings; a transport that measures has told already
    let mut n = PING_EVERY.as_secs() - u64::from(!measures);
    loop {
        i.tick().await;
        let fast = net.fast_ping.load(std::sync::atomic::Ordering::Relaxed);
        n += 1;
        if !fast && !n.is_multiple_of(PING_EVERY.as_secs()) {
            continue;
        }
        let told = match measures {
            false => tx.send(ClientMsg::Ping { t: now_millis() }).is_ok(),
            // not before the relay lets us in
            true if net.out.lock().is_none() => true,
            true => {
                let rtt = net.path().rtt_ms.unwrap_or(1).max(1);
                events.send(NetEvent::Rtt(rtt)).is_ok()
            }
        };
        if !told {
            break;
        }
    }
}

/// What a relay says until it lets us in. Returns whether it does.
fn at_door(
    net: &Net,
    m: ServerMsg,
    tx: &mpsc::UnboundedSender<ClientMsg>,
    tcp: bool,
    events: &mpsc::UnboundedSender<NetEvent>,
) -> bool {
    let (event, inside) = match m {
        ServerMsg::Welcome {
            one_time_remaining,
            signed_prekey,
            pass,
            max_file,
            keep_messages,
            keep_files,
            name,
            wake_key: key,
            wake: at,
            standing,
        } => {
            net.uploads.reconnected();
            net.downloads.reconnected();
            // it was not told how far the relay is meanwhile
            if net.door.lock().take().is_some() {
                let _ = tx.send(ClientMsg::Ping { t: now_millis() });
            }
            *net.out.lock() = Some(tx.clone());
            let connected = NetEvent::Connected {
                one_time_remaining,
                signed_prekey,
                pass,
                max_file,
                keep_messages,
                keep_files,
                name,
                waking: Waking { key, at },
                tcp,
                standing,
            };
            (connected, true)
        }
        ServerMsg::Outside { name, state } => {
            *net.door.lock() = Some(tx.clone());
            (NetEvent::Outside { name, state }, false)
        }
        ServerMsg::Error { code, .. } => (NetEvent::TurnedAway(code), false),
        _ => return false,
    };
    let _ = events.send(event);
    inside
}

/// Answers go to the request that waits for them, the rest to the engine.
fn on_msg(net: &Net, cfg: &NetConfig, m: ServerMsg, events: &mpsc::UnboundedSender<NetEvent>) {
    match m {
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
        | ServerMsg::Tokens { req, .. }
        | ServerMsg::TokenKey { req, .. }
        | ServerMsg::RecordStored { req }
        | ServerMsg::Record { req, .. }
        | ServerMsg::Members { req, .. }
        | ServerMsg::Decided { req }
            if let Some(tx) = net.pending.lock().remove(&req) =>
        {
            let _ = tx.send(m);
        }
        ServerMsg::WebCerts { hashes } => {
            if hashes.len() <= 8 {
                *cfg.pins.lock() = hashes;
                let _ = events.send(NetEvent::Pins);
            }
        }
        other => {
            let _ = events.send(NetEvent::Msg(Box::new(other)));
        }
    }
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

/// Fill `out`. `Ok(false)` if the stream ended before its first byte.
async fn read_exact<R: ByteSource>(r: &mut R, mut out: &mut [u8]) -> Result<bool> {
    let total = out.len();
    while !out.is_empty() {
        match r.read(out).await.context("read")? {
            Some(n) => out = &mut out[n..],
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
    // what an earlier frame left is written over: no need to zero it first
    scratch.resize(len, 0);
    anyhow::ensure!(read_exact(r, scratch).await?, "stream ended inside a frame");
    Ok(Some(postcard::from_bytes(scratch)?))
}

/// A stand-in for the relay in unit tests: the control messages sent come
/// out of the returned channel and the answers go in through
/// [`Net::answer`].
#[cfg(any(test, fuzzing))]
impl Net {
    pub(crate) fn fake() -> (Self, mpsc::UnboundedReceiver<ClientMsg>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let net = Self::default();
        *net.out.lock() = Some(tx);
        (net, rx)
    }

    /// What we say to a private relay that does not let us in, from now on.
    pub(crate) fn fake_door(&self) -> mpsc::UnboundedReceiver<ClientMsg> {
        let (tx, rx) = mpsc::unbounded_channel();
        *self.door.lock() = Some(tx);
        rx
    }

    /// Whether it was asked to connect at once, since the last call.
    pub(crate) fn hurries(&self) -> bool {
        std::pin::pin!(self.wake.notified()).enable()
    }
}

/// In place of a session: keeps the datagrams, as if they had left.
#[cfg(test)]
#[derive(Clone, Default)]
pub(crate) struct Tap(pub Arc<Mutex<Vec<Bytes>>>);

#[cfg(test)]
impl LiveSession for Tap {
    fn send_datagram(&self, d: Bytes) -> bool {
        self.0.lock().push(d);
        true
    }
    fn close(&self, _code: u32, _reason: &str) {}
    fn path(&self) -> PathStats {
        PathStats::default()
    }
    fn queued(&self) -> usize {
        0
    }
}

#[cfg(test)]
impl Net {
    pub(crate) fn tap(&self) -> Tap {
        let tap = Tap::default();
        *self.live.write() = Some(Box::new(tap.clone()));
        tap
    }

    /// Send datagrams on `session` from now on.
    pub(crate) fn go_live(&self, session: impl Link) {
        *self.live.write() = Some(Box::new(session));
    }

    pub(crate) fn answer(&self, req: u32, m: ServerMsg) {
        if let Some(tx) = self.pending.lock().remove(&req) {
            let _ = tx.send(m);
        }
    }

    /// As a connection does with the certificates of the relay.
    pub(crate) fn learn(&self, pins: Vec<[u8; 32]>) {
        *self.target.lock().as_ref().unwrap().pins.lock() = pins;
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
    fn an_address_names_one_host_and_nothing_else() {
        let (addr, pins) = parse_server(" https://relay.example:4433/ ").unwrap();
        assert_eq!((addr.as_str(), pins.len()), ("relay.example:4433", 0));
        for bad in [
            "",
            "a b:1",
            "a\u{1}b:1",
            "a@b:1",
            "a/b:1",
            "a?b:1",
            "a\\b:1",
        ] {
            assert!(parse_server(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn an_address_does_not_read_as_another_host() {
        for bad in [
            // the first letter is Cyrillic
            "\u{440}elay.example:7443",
            // written backwards from here, and a letter that nobody sees
            "relay.\u{202e}moc.example:7443",
            "relay\u{200b}.example:7443",
            "relay.example\u{2060}",
        ] {
            assert!(parse_server(bad).is_err(), "{bad:?}");
        }
        for good in [
            "relay.example",
            "relais.café.example:7443",
            "реле.рф:7443",
            "192.0.2.7:7443",
            "[2001:db8::7]:7443",
            "localhost:7443",
        ] {
            assert_eq!(parse_server(good).unwrap().0, good);
        }
    }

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

    #[test]
    fn retries_wait_longer_each_time_up_to_half_a_minute() {
        let short = Duration::from_secs(20);
        let waits = |random| {
            let mut r = Retry::default();
            [(); 9].map(|_| r.after(short, random))
        };
        assert_eq!(
            waits(0),
            [250, 500, 1000, 2000, 4000, 8000, 15_000, 15_000, 15_000]
        );
        assert_eq!(waits(250)[..2], [500, 750], "from half to the whole");
        assert_eq!(waits(251)[0], 250);
        assert_eq!(waits(15_000)[6], 30_000);

        let mut r = Retry { attempt: u32::MAX };
        assert_eq!(r.after(short, 0), 15_000);
        let long = short + Duration::from_millis(1);
        assert_eq!(r.after(long, 0), 250, "after a session that held");
        assert_eq!(r.after(short, 0), 500);
    }

    #[test]
    fn a_reason_is_logged_again_once_there_was_another() {
        let mut logged = Logged::default();
        let said = ["a", "a", "b", "a", "a"].map(|r| logged.differs(r));
        assert_eq!(said, [true, false, true, true, false]);
    }

    #[cfg(not(target_arch = "wasm32"))]
    mod sessions {
        use super::*;
        use crate::net::link::{NativeLink, NativeRecv, NativeSend, tcp_pair};

        fn relay(addr: &str) -> crate::api::Relay {
            crate::api::Relay {
                addr: addr.into(),
                pins: Vec::new(),
            }
        }

        /// What a relay has of a session.
        struct Relay {
            link: NativeLink,
            send: NativeSend,
            recv: NativeRecv,
        }

        impl Relay {
            async fn tell(&mut self, m: ServerMsg) {
                write_msg(&mut self.send, &m, &mut Vec::new())
                    .await
                    .unwrap();
            }

            async fn ended(&self) {
                assert!(soon(self.link.recv_datagram()).await.is_err());
            }
        }

        async fn soon<T>(f: impl Future<Output = T>) -> T {
            let limit = Duration::from_secs(5);
            tokio::time::timeout(limit, f).await.expect("in time")
        }

        type Events = mpsc::UnboundedReceiver<NetEvent>;

        /// The engine learns the certificates, then of the connection.
        async fn connected(events: &mut Events) {
            for told in [
                |e: &_| matches!(e, NetEvent::Pins),
                |e: &_| matches!(e, NetEvent::Connected { .. }),
            ] {
                let e = soon(events.recv()).await.unwrap();
                assert!(told(&e), "{e:?}");
            }
        }

        /// A session of `net` with its relay, just connected.
        fn connect(net: &Arc<Net>) -> (Relay, Events, tokio::task::JoinHandle<String>) {
            let cfg = net.target.lock().clone().unwrap();
            connect_to(net, cfg)
        }

        fn welcome() -> ServerMsg {
            ServerMsg::Welcome {
                one_time_remaining: 0,
                signed_prekey: None,
                pass: None,
                max_file: 0,
                keep_messages: 0,
                keep_files: 0,
                name: String::new(),
                wake_key: None,
                wake: None,
                standing: None,
            }
        }

        fn connect_to(
            net: &Arc<Net>,
            cfg: NetConfig,
        ) -> (Relay, Events, tokio::task::JoinHandle<String>) {
            greeted(net, cfg, welcome())
        }

        fn greeted(
            net: &Arc<Net>,
            cfg: NetConfig,
            first: ServerMsg,
        ) -> (Relay, Events, tokio::task::JoinHandle<String>) {
            let [(session, send, recv), (link, s, r)] = tcp_pair(65_536);
            let (tx, events) = mpsc::unbounded_channel();
            let net = net.clone();
            let run = tokio::spawn(async move {
                let c = Connected {
                    session,
                    send,
                    recv,
                    first,
                };
                let sink: DatagramSink = Arc::new(|_| {});
                drive(&net, &cfg, c, &tx, &sink).await
            });
            let relay = Relay {
                link,
                send: s,
                recv: r,
            };
            (relay, events, run)
        }

        #[tokio::test]
        async fn a_session_ends_when_the_relay_changes() {
            let net = Arc::new(Net::default());
            net.set_target(&relay("a"), None);
            let (there, mut events, run) = connect(&net);
            connected(&mut events).await;
            net.set_target(&relay("b"), None);
            there.ended().await;
            soon(run).await.unwrap();
        }

        /// The next but for pings.
        async fn said(there: &mut Relay) -> ClientMsg {
            loop {
                let m = soon(read_msg(&mut there.recv, &mut Vec::new())).await;
                match m.unwrap().unwrap() {
                    ClientMsg::Ping { t } => there.tell(ServerMsg::Pong { t }).await,
                    m => return m,
                }
            }
        }

        #[tokio::test]
        async fn outside_a_private_relay_only_what_it_takes_is_said() {
            let net = Arc::new(Net::default());
            net.set_target(&relay("a"), None);
            let cfg = net.target.lock().clone().unwrap();
            let outside = ServerMsg::Outside {
                name: "Club".into(),
                state: Outside::Unknown,
            };
            let (mut there, mut events, run) = greeted(&net, cfg, outside);
            let e = [soon(events.recv()).await, soon(events.recv()).await];
            assert!(
                matches!(&e[1], Some(NetEvent::Outside { name, .. }) if name == "Club"),
                "{e:?}"
            );
            assert!(!net.send(ClientMsg::GetTokenKey { req: 1 }), "it closes");
            let ticket = [1; 32];
            assert!(net.knock(ClientMsg::Vouched { ticket }));
            assert_eq!(said(&mut there).await, ClientMsg::Vouched { ticket });
            let code = ErrorCode::BadToken;
            there.tell(ServerMsg::Error { req: 0, code }).await;
            let e = soon(events.recv()).await.unwrap();
            assert!(matches!(e, NetEvent::TurnedAway(c) if c == code), "{e:?}");
            there.tell(welcome()).await;
            let e = soon(events.recv()).await.unwrap();
            assert!(matches!(e, NetEvent::Connected { .. }), "{e:?}");
            assert!(!net.knock(ClientMsg::Vouched { ticket }));
            assert!(net.send(ClientMsg::GetTokenKey { req: 1 }));
            drop(there);
            soon(run).await.unwrap();
            assert!(!net.send(ClientMsg::GetTokenKey { req: 2 }), "it is over");
            assert!(net.live.read().is_none());
        }

        #[tokio::test]
        async fn an_anonymous_session_enters_whenever_it_is_asked_to() {
            let (signed, mut asked) = Net::fake();
            let signed = Arc::new(signed);
            let net = Arc::new(Net::anonymous(ProxySettings::default(), signed.clone()));
            net.set_target(&relay("a"), None);
            let cfg = net.target.lock().clone().unwrap();
            let issuer = clos_crypto::token::Issuer::generate().unwrap();
            let key = issuer.public();
            let (mut there, mut events, _run) =
                greeted(&net, cfg.clone(), ServerMsg::Entry { key });
            let Some(ClientMsg::GetEntries { req, blinded }) = soon(asked.recv()).await else {
                panic!("no entry asked for");
            };
            let granted = issuer.grant(&blinded).unwrap();
            let (evaluated, proof) = (granted.evaluated, granted.proof);
            signed.answer(
                req,
                ServerMsg::Tokens {
                    req,
                    evaluated,
                    proof,
                },
            );
            let good = |m| matches!(m, ClientMsg::Enter { token } if issuer.granted(&token));
            assert!(good(said(&mut there).await));
            there.tell(welcome()).await;
            connected(&mut events).await;
            // again, once someone was removed
            there.tell(ServerMsg::Entry { key }).await;
            assert!(good(said(&mut there).await));
            // the next session shows one at once
            let first = cfg.anonymous();
            assert!(
                matches!(first, ClientMsg::Anonymous { entry: Some(t), .. } if issuer.granted(&t))
            );
        }

        #[tokio::test(start_paused = true)]
        async fn an_anonymous_session_says_when_entries_are_not_of_the_key_told() {
            // on the clock of the test: longer than any wait of the entries
            const LONG: Duration = Duration::from_secs(600);
            let (signed, mut asked) = Net::fake();
            let signed = Arc::new(signed);
            let net = Arc::new(Net::anonymous(ProxySettings::default(), signed.clone()));
            net.set_target(&relay("a"), None);
            let cfg = net.target.lock().clone().unwrap();
            let issuer = clos_crypto::token::Issuer::generate().unwrap();
            let told = clos_crypto::token::Issuer::generate().unwrap().public();
            let (_there, mut events, _run) = greeted(&net, cfg, ServerMsg::Entry { key: told });
            for _ in 0..2 {
                let next = tokio::time::timeout(LONG, asked.recv()).await;
                let Ok(Some(ClientMsg::GetEntries { req, blinded })) = next else {
                    panic!("no entry asked for");
                };
                let granted = issuer.grant(&blinded).unwrap();
                let (evaluated, proof) = (granted.evaluated, granted.proof);
                let tokens = ServerMsg::Tokens {
                    req,
                    evaluated,
                    proof,
                };
                signed.answer(req, tokens);
            }
            loop {
                match tokio::time::timeout(LONG, events.recv()).await {
                    Ok(Some(NetEvent::EntriesDoubted)) => break,
                    Ok(Some(NetEvent::Pins)) => {}
                    other => panic!("{other:?}"),
                }
            }
        }

        #[tokio::test]
        async fn a_replaced_device_stays_away() {
            let net = Arc::new(Net::default());
            net.set_target(&relay("a"), None);
            let (mut there, mut events, run) = connect(&net);
            connected(&mut events).await;
            there.tell(ServerMsg::Replaced).await;
            assert_eq!(soon(run).await.unwrap(), REPLACED);
            let again = tokio::time::timeout(Duration::from_millis(50), net.wake.notified());
            assert!(again.await.is_err(), "it connects again");
        }

        #[tokio::test]
        async fn a_session_no_longer_wanted_once_connected_ends_at_once() {
            for stop in [false, true] {
                let net = Arc::new(Net::default());
                net.set_target(&relay("a"), None);
                let cfg = net.target.lock().clone().unwrap();
                // while it was connecting
                if stop {
                    net.shutdown().await;
                } else {
                    net.set_target(&relay("a"), None); // even to the same relay
                }
                let (there, mut events, run) = connect_to(&net, cfg);
                there.ended().await;
                soon(run).await.unwrap();
                assert!(events.recv().await.is_none(), "told as connected");
                soon(net.wake.notified()).await; // no wait before the next one
            }
        }

        #[tokio::test]
        async fn a_session_ends_when_the_proxy_changes() {
            let net = Arc::new(Net::default());
            net.set_target(&relay("a"), None);
            let old = net.target.lock().clone().unwrap();
            let (there, mut events, run) = connect(&net);
            connected(&mut events).await;
            let proxy = ProxySettings {
                mode: crate::ProxyMode::Off,
                ..Default::default()
            };
            net.set_proxy(proxy.clone());
            there.ended().await;
            soon(run).await.unwrap();
            // nor does one that was connecting the old way take its place
            let (there, mut events, run) = connect_to(&net, old);
            there.ended().await;
            soon(run).await.unwrap();
            assert!(events.recv().await.is_none(), "told as connected");
            for _ in 0..2 {
                assert!(net.target.lock().as_ref().unwrap().proxy == proxy);
                net.set_target(&relay("b"), None);
            }
        }

        /// An attempt can last long where the proxy is wrong.
        #[tokio::test]
        async fn a_new_proxy_is_tried_at_once() {
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut proxy = ProxySettings {
                mode: crate::ProxyMode::Manual,
                address: l.local_addr().unwrap().to_string(),
                ..Default::default()
            };
            let net = Arc::new(Net::new(proxy.clone()));
            net.set_target(&relay("relay.invalid:1"), None);
            let (tx, _events) = mpsc::unbounded_channel();
            spawn(net.clone(), tx, Arc::new(|_| {}));
            // never answers
            let _silent = soon(l.accept()).await.unwrap();
            let other = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            proxy.address = other.local_addr().unwrap().to_string();
            net.set_proxy(proxy);
            soon(other.accept()).await.unwrap();
            net.shutdown().await;
        }

        #[tokio::test(start_paused = true)]
        async fn the_relay_is_pinged_at_once_then_every_fifteen_seconds_or_every_second() {
            let net = Arc::new(Net::default());
            net.set_target(&relay("a"), None);
            let start = tokio::time::Instant::now();
            let (mut there, _events, _run) = connect(&net);
            let mut at = Vec::new();
            for n in 0..5 {
                if n == 3 {
                    net.set_fast_ping(true); // a call starts
                }
                let m = read_msg(&mut there.recv, &mut Vec::new()).await;
                assert!(matches!(m, Ok(Some(ClientMsg::Ping { .. }))), "{m:?}");
                at.push(start.elapsed().as_secs());
            }
            assert_eq!(at, [0, 15, 30, 31, 32]);
        }

        #[tokio::test]
        async fn what_the_relay_says_goes_where_it_is_waited_for() {
            let net = Arc::new(Net::default());
            net.set_target(&relay("a"), None);
            let (mut there, mut events, _run) = connect(&net);
            connected(&mut events).await;

            // an answer to a request, then the same with nobody waiting
            let answer = net.begin(7, ClientMsg::Ping { t: 0 }).unwrap();
            there.tell(ServerMsg::BlobStored { req: 7 }).await;
            let m = soon(answer).await.unwrap();
            assert!(matches!(m, ServerMsg::BlobStored { req: 7 }));
            there.tell(ServerMsg::BlobStored { req: 7 }).await;

            // hashes of its next certificates: eight at most
            for n in [9, 8] {
                let hashes = vec![[n; 32]; n.into()];
                there.tell(ServerMsg::WebCerts { hashes }).await;
            }
            let mut got = Vec::new();
            while got.len() < 2 {
                match soon(events.recv()).await.unwrap() {
                    NetEvent::Rtt(_) => {}
                    e => got.push(e),
                }
            }
            assert!(
                matches!(&got[0], NetEvent::Msg(m) if matches!(**m, ServerMsg::BlobStored { .. })),
                "{got:?}"
            );
            assert!(matches!(&got[1], NetEvent::Pins), "{got:?}");
            assert_eq!(net.pins(), [[8; 32]; 8]);
            // the next connection expects them, to this relay only
            assert!(net.targets("a", &[[8; 32]; 8]));
            net.set_target(&relay("b"), None);
            assert!(net.targets("b", &[]));
        }

        #[test]
        fn a_request_given_up_on_is_forgotten() {
            let (net, _relay) = Net::fake();
            let _answer = net.begin(1, ClientMsg::Ping { t: 0 }).unwrap();
            assert_eq!(net.in_flight(), 1);
            net.forget(1);
            assert_eq!(net.in_flight(), 0);
        }

        #[tokio::test(start_paused = true)]
        async fn a_transport_that_measures_is_not_pinged() {
            let net = Arc::new(Net::default());
            let (tx, mut asked) = mpsc::unbounded_channel();
            let (events, mut told) = mpsc::unbounded_channel();
            let start = tokio::time::Instant::now();
            let pings = tokio::spawn(ping(net.clone(), tx.clone(), events, true));
            // nothing is told before the relay lets us in
            tokio::time::sleep(Duration::from_secs(31)).await;
            assert!(told.try_recv().is_err());
            *net.out.lock() = Some(tx);
            for at in [44, 59] {
                let e = tokio::time::timeout(Duration::from_secs(16), told.recv()).await;
                assert!(matches!(e, Ok(Some(NetEvent::Rtt(1)))), "{e:?}");
                assert_eq!(start.elapsed().as_secs(), at);
            }
            assert!(asked.try_recv().is_err(), "no ping of ours");
            // it ends with those who listen
            drop(told);
            let ended = tokio::time::timeout(Duration::from_secs(16), pings);
            ended.await.expect("in time").unwrap();
        }

        #[tokio::test]
        async fn pings_are_fast_only_when_asked_without_another_rtt() {
            let net = Net::default();
            let fast = || net.fast_ping.load(std::sync::atomic::Ordering::Relaxed);
            net.set_fast_ping(true);
            assert!(!fast(), "offline");
            let [(session, ..), _there] = tcp_pair(1024);
            net.go_live(session); // TCP: no RTT
            net.set_fast_ping(true);
            assert!(fast());
            net.set_fast_ping(false);
            assert!(!fast());
        }

        /// A stream that gives its bytes one at a time, then ends.
        struct Bytewise<'a>(&'a [u8]);

        impl ByteSource for Bytewise<'_> {
            async fn read(&mut self, buf: &mut [u8]) -> Result<Option<usize>> {
                Ok(self.0.split_off_first().map(|b| {
                    buf[0] = *b;
                    1
                }))
            }
        }

        #[tokio::test]
        async fn frames_are_read_whole_or_not_at_all() {
            let mut frame = Vec::new();
            let [(_a, mut send, _), _b] = tcp_pair(65_536);
            let pong = ServerMsg::Pong { t: 5 };
            write_msg(&mut send, &pong, &mut frame).await.unwrap();
            for n in 0..=frame.len() {
                let mut stream = Bytewise(&frame[..n]);
                let m = read_msg::<_, ServerMsg>(&mut stream, &mut Vec::new()).await;
                if n == 0 {
                    assert!(matches!(m, Ok(None)), "{m:?}");
                } else if n == frame.len() {
                    assert!(matches!(m, Ok(Some(ServerMsg::Pong { t: 5 }))), "{m:?}");
                } else {
                    let e = m.expect_err("cut").to_string();
                    assert_eq!(e, "stream ended inside a frame", "{n}");
                }
            }
        }

        #[tokio::test]
        async fn the_supervisor_connects_at_once_when_asked() {
            let net = Arc::new(Net::default());
            // refused before any packet is sent
            net.set_target(&relay("no port"), None);
            let (tx, mut events) = mpsc::unbounded_channel();
            spawn(net.clone(), tx, Arc::new(|_| {}));
            let mut attempts = Vec::new();
            while attempts.len() < 5 {
                match soon(events.recv()).await.unwrap() {
                    NetEvent::Connecting { attempt } => attempts.push(attempt),
                    NetEvent::Offline { .. } if attempts.len() == 4 => net.reconnect_now(),
                    _ => {}
                }
            }
            // the second at once too: the relay was just set
            assert_eq!(attempts, [0, 0, 1, 2, 0]);

            // it ends with the client
            drop(events);
            net.reconnect_now();
            soon(async {
                while Arc::strong_count(&net) > 1 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await;
        }
    }
}
