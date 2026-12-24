//! Hearth client core: everything except the UI.

// The browser build is single-threaded: shared state holds JS handles, which
// are neither Send nor Sync, behind the same `Arc`s as on the desktop.
#![cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]

pub mod api;
mod audio;
mod calls;
mod congestion;
mod content;
mod engine;
mod group;
#[cfg(not(target_arch = "wasm32"))]
pub mod instance;
mod media;
pub mod mentions;
mod net;
mod picture;
mod rt;
mod store;
mod transfer;
#[cfg(not(target_arch = "wasm32"))]
pub mod update;
mod video;
mod wallet;
#[cfg(target_arch = "wasm32")]
mod web;

/// Private functions the fuzz targets call (`fuzz/`).
#[cfg(fuzzing)]
pub mod fuzz {
    pub use crate::content::{
        Admin, Change, DirectContent, FileRef, GroupContent, GroupState, Message, Own,
    };
    pub use crate::engine::bench::Bench;
    pub use crate::net::proxy::fuzz_answer as proxy_answer;
    pub use crate::transfer::{accept, clean_name, sniff};
}

pub use api::*;
pub use group::Person;
pub use hearth_crypto::safety::safety_number;
pub use hearth_crypto::sender_key::GroupId;
pub use hearth_crypto::{identity_to_string, parse_identity};
pub use hearth_proto::IdentityKey;
pub use hearth_video::Source;
pub use picture::make_picture;
pub use store::Locked;
pub use video::{Picture, Pictures, Shown};

use anyhow::Result;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use tokio::sync::mpsc;

#[cfg(target_arch = "wasm32")]
pub use web::{start_remote, worker_main};

/// Handle owned by the UI. Cheap to clone; all methods are non-blocking.
#[derive(Clone)]
pub struct ClientHandle {
    cmd: mpsc::UnboundedSender<Command>,
    pub events: async_channel::Receiver<Event>,
    pub me: IdentityKey,
    backend: Backend,
}

/// Where the client core runs.
#[derive(Clone)]
enum Backend {
    /// In this process (desktop, tests, and the browser's client worker).
    Local {
        media: Arc<media::MediaShared>,
        net: Arc<net::Net>,
        anon: Arc<net::Net>,
        // waited for by `stop`, which browsers cannot do: they never block
        #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
        stopped: Arc<Stopped>,
        pictures: Arc<Pictures>,
    },
    /// In a Web Worker, behind a message bridge (the browser's page).
    #[cfg(target_arch = "wasm32")]
    Remote(std::rc::Rc<web::remote::Bridge>),
}

/// Set once the engine has saved its state and closed its connection.
#[derive(Default)]
struct Stopped {
    done: std::sync::Mutex<bool>,
    changed: std::sync::Condvar,
}

impl Stopped {
    fn set(&self) {
        *self.done.lock().unwrap() = true;
        self.changed.notify_all();
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn wait(&self, limit: std::time::Duration) -> bool {
        let done = self.done.lock().unwrap();
        let (done, _) = self
            .changed
            .wait_timeout_while(done, limit, |d| !*d)
            .unwrap();
        *done
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct MediaStats {
    pub sent: u64,
    pub received: u64,
    pub rejected: u64,
    /// Lost frames rebuilt from in-band FEC of the next packet.
    pub recovered_fec: u64,
    /// Lost frames rebuilt from Deep Redundancy (DRED).
    pub recovered_dred: u64,
    /// Lost frames concealed (neural PLC).
    pub concealed: u64,
}

impl ClientHandle {
    pub fn send(&self, c: Command) {
        let _ = self.cmd.send(c);
    }

    /// Shut the client down and wait, at most `limit`, until it has saved its
    /// state and told the relay which messages it received. Returns whether
    /// it finished in time. This blocks the calling thread, which must not be
    /// one of the client's runtime: it is meant for an application that
    /// quits, whose own wait for quit handlers is shorter than a final save.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn stop(&self, limit: std::time::Duration) -> bool {
        self.send(Command::Shutdown);
        let Backend::Local { stopped, .. } = &self.backend;
        stopped.wait(limit)
    }

    pub fn reconnect_now(&self) {
        match &self.backend {
            Backend::Local { net, anon, .. } => {
                net.reconnect_now();
                anon.reconnect_now();
            }
            #[cfg(target_arch = "wasm32")]
            Backend::Remote(b) => b.reconnect_now(),
        }
    }

    /// The pictures of the call's videos, ours included, as they come.
    pub fn pictures(&self) -> Arc<Pictures> {
        match &self.backend {
            Backend::Local { pictures, .. } => pictures.clone(),
            #[cfg(target_arch = "wasm32")]
            Backend::Remote(b) => b.pictures(),
        }
    }

    fn local_media(&self) -> Option<&Arc<media::MediaShared>> {
        match &self.backend {
            Backend::Local { media, .. } => Some(media),
            #[cfg(target_arch = "wasm32")]
            Backend::Remote(_) => None,
        }
    }

    /// Media counters of the current call (zero when the core runs in a
    /// worker: see the worker's debug log instead).
    pub fn media_stats(&self) -> MediaStats {
        let Some(m) = self.local_media() else {
            return MediaStats::default();
        };
        MediaStats {
            sent: m.frames_sent.load(Ordering::Relaxed),
            received: m.frames_received.load(Ordering::Relaxed),
            rejected: m.frames_rejected.load(Ordering::Relaxed),
            recovered_fec: m.frames_fec.load(Ordering::Relaxed),
            recovered_dred: m.frames_dred.load(Ordering::Relaxed),
            concealed: m.frames_concealed.load(Ordering::Relaxed),
        }
    }

    /// Send one already-encoded audio frame through the E2E media path
    /// (used by tests and tools; the audio engine does this internally).
    #[doc(hidden)]
    pub fn send_raw_media_frame(&self, frame: &[u8]) -> bool {
        let Some(m) = self.local_media() else {
            return false;
        };
        let mut buf = Vec::with_capacity(256);
        m.send_frame(frame, 1, &mut buf)
    }

    /// Like [`Self::send_raw_media_frame`], for a packet of `frames` 20 ms
    /// frames (the media counter advances by that much).
    #[doc(hidden)]
    pub fn send_raw_media_packet(&self, packet: &[u8], frames: u32) -> bool {
        let Some(m) = self.local_media() else {
            return false;
        };
        let mut buf = Vec::with_capacity(512);
        m.send_frame(packet, frames, &mut buf)
    }

    /// Encoder settings chosen by rate adaptation for the current call:
    /// (Opus bitrate b/s, 20 ms frames per packet, expected loss %).
    #[doc(hidden)]
    pub fn media_tuning(&self) -> (u32, u32, u32) {
        let Some(m) = self.local_media() else {
            return (congestion::MAX_BITRATE, 1, 0);
        };
        let t = m.tuning();
        (t.bitrate, t.frames, t.loss_pct)
    }

    /// Take the decrypted audio frames received so far: (sender, counter,
    /// Opus payload). Only meaningful without an audio engine (headless
    /// tools and tests); with one, the mixer consumes them.
    #[doc(hidden)]
    pub fn take_media_frames(&self) -> Vec<(IdentityKey, u64, Vec<u8>)> {
        let Some(m) = self.local_media() else {
            return Vec::new();
        };
        std::mem::take(&mut *m.inbox.lock())
            .into_iter()
            .map(|f| (f.sender, f.counter, f.payload))
            .collect()
    }
}

/// Wire the engine, the network supervisor and the media path together.
fn assemble(
    cfg: &ClientConfig,
    storage: store::Storage,
    mut st: store::State,
) -> Result<(ClientHandle, impl std::future::Future<Output = ()> + use<>)> {
    let identity = Arc::new(hearth_crypto::Identity::from_secret(&st.identity)?);
    if let Some(s) = &cfg.server {
        st.use_relay(s)?;
    }
    let net = Arc::new(net::Net::default());
    let anon = Arc::new(net::Net::default());
    if let Some(r) = st.relay.as_ref().filter(|_| !st.removed) {
        net.set_target(r, Some(identity.clone()));
    }
    let media = media::MediaShared::new(anon.clone());
    let (events_tx, events_rx) = async_channel::unbounded();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (net_tx, net_rx) = mpsc::unbounded_channel();
    let (anon_tx, anon_rx) = mpsc::unbounded_channel();
    let (int_tx, int_rx) = mpsc::unbounded_channel();

    let sink: net::DatagramSink = {
        let media = media.clone();
        Arc::new(move |d| media.on_datagram(d))
    };
    // calls are anonymous
    net::spawn(net.clone(), net_tx, Arc::new(|_| {}));
    net::spawn(anon.clone(), anon_tx, sink);
    rt::spawn(adapt_rate(anon.clone(), media.clone(), events_tx.clone()));
    rt::spawn(video::run(anon.clone(), media.clone()));
    let me = st.me;
    let pictures = Arc::new(Pictures::default());
    let engine = engine::Engine::new(
        st,
        storage,
        identity,
        net.clone(),
        anon.clone(),
        media.clone(),
        events_tx,
        int_tx,
        cfg.audio,
        pictures.clone(),
    );
    let stopped = Arc::new(Stopped::default());
    let run = {
        let stopped = stopped.clone();
        let run = engine.run(cmd_rx, net_rx, anon_rx, int_rx);
        async move {
            run.await;
            stopped.set();
        }
    };
    Ok((
        ClientHandle {
            cmd: cmd_tx,
            events: events_rx,
            me,
            backend: Backend::Local {
                media,
                net,
                anon,
                stopped,
                pictures,
            },
        },
        run,
    ))
}

/// What a call takes with videos of this rate: they come after the voice's.
fn with_voice(video_bps: u32) -> u32 {
    congestion::MAX_WIRE + video_bps
}

/// What to tell the relay of our downlink: [`congestion::MAX_WIRE`] is how it
/// knows that nothing limits it, also when videos have more than that.
fn budget_to_report(unlimited: bool, measured: u32) -> u32 {
    match measured {
        _ if unlimited => congestion::MAX_WIRE,
        congestion::MAX_WIRE => congestion::MAX_WIRE - 1,
        b => b,
    }
}

/// Rate adaptation loop: during calls, turn the transport's statistics into
/// encoder settings ([`congestion`]).
async fn adapt_rate(
    net: Arc<net::Net>,
    media: Arc<media::MediaShared>,
    events: async_channel::Sender<Event>,
) {
    // call quality for the UI, once a second: (tick count, concealed frames)
    let (mut ticks, mut concealed) = (0u32, 0u64);
    use congestion::{MAX_WIRE, RateControl, Sample};
    // our uplink (round-trip times)
    let mut up = RateControl::new(congestion::START_WIRE);
    // our downlink, from the one-way delay of what the relay forwards (its
    // budget goes to the relay, which caps the senders)
    let mut down = RateControl::one_way(MAX_WIRE);
    let (mut owd_base, mut reported) = (None::<u32>, MAX_WIRE);
    let mut received = congestion::Delivered::default();
    let mut video_sent = congestion::Delivered::default();
    let mut tick = rt::Interval::new(congestion::TICK);
    let mut in_call = false;
    let mut last = congestion::Tuning::default();
    while !net.is_stopped() {
        tick.tick().await;
        let active = media.active.load(Ordering::Acquire);
        net.set_fast_ping(active);
        let p = net.path();
        let now = rt::Instant::now();
        if !active {
            if in_call {
                up.pause();
                down = RateControl::one_way(MAX_WIRE);
                (owd_base, reported) = (None, MAX_WIRE);
                received.clear();
                video_sent.clear();
                in_call = false;
            }
            ticks = 0;
            concealed = media.frames_concealed.load(Ordering::Relaxed);
            up.observe(now, p.rtt_ms);
            continue;
        }
        in_call = true;

        // videos need a budget of another size
        let video = &media.video;
        let showing = video.showing();
        up.set_video(showing);
        down.set_video(video.receiving());

        let owd = media.one_way_delay().and_then(|d| {
            let owd = congestion::relative_owd(&mut owd_base, d);
            if owd.is_none() {
                // a new relay clock: start over
                down = RateControl::one_way(MAX_WIRE);
                down.set_video(video.receiving());
            }
            owd
        });
        let delivered_bps = received.push(
            media.bytes_received.load(Ordering::Relaxed),
            media.frames_received.load(Ordering::Relaxed),
        );
        let down_measured = down.update(
            now,
            Sample {
                rtt_ms: owd,
                media_sent: media.frames_received.load(Ordering::Relaxed),
                delivered_bps,
                ..Sample::default()
            },
        );
        let down_budget = budget_to_report(down.unlimited(), down_measured);
        if congestion::worth_reporting(down_budget, reported)
            && net.send(hearth_proto::ClientMsg::DownlinkBudget { bps: down_budget })
        {
            reported = down_budget;
        }

        // the RTT also holds our downlink's queue (the ACKs wait in it):
        // what is left is our uplink's
        let down_queue = down.queue_ms();
        let video_bps = video_sent.push(video.bytes_sent.load(Ordering::Relaxed), 0);
        let own = up.update(
            now,
            Sample {
                rtt_ms: p.rtt_ms.map(|r| r.saturating_sub(down_queue).max(1)),
                min_rtt_ms: p.min_rtt_ms,
                sent_packets: p.sent_packets,
                lost_packets: p.lost_packets,
                drops: media.frames_refused.load(Ordering::Relaxed),
                media_sent: media.packets_sent(),
                delivered_bps: None,
                sent_bps: video_bps.filter(|_| showing).map(with_voice),
            },
        );
        video.set_budget(if showing { own } else { 0 });
        // our uplink, and what the others' downlinks can take (the relay's cap)
        let cap = media.rate_cap();
        let t = media.apply_budgets(own, up.loss_pct() as u64);
        ticks += 1;
        if ticks.is_multiple_of(4) {
            let now_concealed = media.frames_concealed.load(Ordering::Relaxed);
            let concealed_pct = congestion::concealed_pct(now_concealed.saturating_sub(concealed));
            concealed = now_concealed;
            let _ = events.try_send(Event::CallQuality(api::CallQuality {
                bitrate: t.bitrate,
                packet_ms: t.frames * 20,
                rtt_ms: p.rtt_ms,
                loss_pct: media.rx_loss_pct.load(Ordering::Relaxed),
                concealed_pct,
                downlink_queue_ms: down_queue,
                capped: cap.is_some_and(|c| c < own),
                video_bps: video_bps.unwrap_or(0),
            }));
            if showing || video.receiving() {
                tracing::debug!(
                    "video: sending {} kb/s (budget {} kb/s, relay cap {}, {} bytes waiting, rtt {} ms, downlink {} kb/s, {} ms late), {} pieces sent again, {} frames received, {} requests",
                    video_bps.unwrap_or(0) / 1000,
                    own / 1000,
                    cap.map_or("none".into(), |c| format!("{} kb/s", c / 1000)),
                    video.waiting(),
                    p.rtt_ms.map_or("-".into(), |r| r.to_string()),
                    down_budget / 1000,
                    down_queue,
                    video.packets_resent.load(Ordering::Relaxed),
                    video.frames_received.load(Ordering::Relaxed),
                    video.asked.load(Ordering::Relaxed),
                );
            }
        }
        if t.notable_change(&last) {
            tracing::debug!(
                "voice: sending {} kb/s in {} ms packets (rtt {} ms, loss {} %, relay cap {}, downlink {} kb/s)",
                t.bitrate / 1000,
                t.frames * 20,
                p.rtt_ms.map_or("-".into(), |r| r.to_string()),
                t.loss_pct,
                cap.map_or("none".into(), |c| format!("{} kb/s", c / 1000)),
                down_budget / 1000,
            );
            last = t;
        }
    }
}

/// Start the client on the current Tokio runtime (multi-threaded runtime required).
#[cfg(not(target_arch = "wasm32"))]
pub fn start_in_runtime(cfg: ClientConfig) -> Result<ClientHandle> {
    let (handle, run) = prepare(&cfg)?;
    tokio::spawn(run);
    Ok(handle)
}

/// Start the client on its own background Tokio runtime (for UI
/// applications). The runtime runs until the client shuts down, then stops
/// with its threads.
#[cfg(not(target_arch = "wasm32"))]
pub fn start(cfg: ClientConfig) -> Result<ClientHandle> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("hearth-net")
        .enable_all()
        .build()?;
    let prepared = {
        let _g = rt.enter();
        prepare(&cfg)
    };
    let (handle, run) = match prepared {
        Ok(p) => p,
        Err(e) => {
            // dropping a runtime blocks, which panics in an async context
            rt.shutdown_background();
            return Err(e);
        }
    };
    std::thread::Builder::new()
        .name("hearth-runtime".into())
        .spawn(move || {
            rt.block_on(run);
            // the connection and the transfers end with the engine; give
            // them a moment rather than cut them mid-write
            rt.shutdown_timeout(std::time::Duration::from_secs(2));
        })?;
    Ok(handle)
}

/// Open the profile and build the client, ready to run.
#[cfg(not(target_arch = "wasm32"))]
fn prepare(
    cfg: &ClientConfig,
) -> Result<(
    ClientHandle,
    impl std::future::Future<Output = ()> + Send + 'static,
)> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    // prepare the noise suppression networks now, so answering a call does
    // not wait for them
    #[cfg(native_audio)]
    let _ = std::thread::Builder::new()
        .name("hearth-dsp-load".into())
        .spawn(|| {
            if let Err(e) = hearth_dsp::preload() {
                tracing::warn!("noise suppression unavailable: {e:#}");
            }
        });
    let (storage, st) = store::Storage::open(
        &cfg.data_dir,
        cfg.passphrase.as_deref(),
        hearth_proto::now_millis(),
    )?;
    assemble(cfg, storage, st)
}

/// Start the client core on the current event loop of a browser context (the
/// client worker: the page uses `start_remote`). `cfg.data_dir` names the
/// profile in IndexedDB.
#[cfg(target_arch = "wasm32")]
pub async fn start_web(cfg: ClientConfig) -> Result<ClientHandle> {
    let profile = cfg.data_dir.to_string_lossy().into_owned();
    let (storage, st) = store::Storage::open(
        &profile,
        cfg.passphrase.as_deref(),
        hearth_proto::now_millis(),
    )
    .await?;
    tracing::debug!("profile {profile} loaded");
    let (handle, run) = assemble(&cfg, storage, st)?;
    rt::spawn(run);
    Ok(handle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use congestion::{MAX_WIRE, START_WIRE};
    use hearth_crypto::media::{MediaSender, OwnKey};
    use hearth_crypto::prims::random;
    use hearth_proto::ClientMsg;
    use std::time::Duration;

    #[test]
    fn a_downlink_at_the_limit_of_voice_is_still_a_limit() {
        let max = congestion::MAX_WIRE;
        assert_eq!(budget_to_report(true, 5 * max), max);
        assert_eq!(budget_to_report(true, max), max);
        assert_eq!(budget_to_report(false, max), max - 1);
        assert_eq!(budget_to_report(false, max + 1), max + 1);
        assert_eq!((with_voice(0), with_voice(5)), (max, max + 5));
    }

    /// A call in progress, with its rate adaptation running.
    struct Call {
        net: Arc<net::Net>,
        media: Arc<media::MediaShared>,
        events: async_channel::Receiver<Event>,
        sent: tokio::sync::mpsc::UnboundedReceiver<ClientMsg>,
    }

    impl Call {
        fn start() -> Self {
            let (net, sent) = net::Net::fake();
            let net = Arc::new(net);
            let media = media::MediaShared::new(net.clone());
            media.active.store(true, Ordering::Release);
            let (tx, events) = async_channel::unbounded();
            rt::spawn(adapt_rate(net.clone(), media.clone(), tx));
            Self {
                net,
                media,
                events,
                sent,
            }
        }

        async fn quality(&self) -> api::CallQuality {
            match self.events.recv().await {
                Ok(Event::CallQuality(q)) => q,
                e => panic!("{e:?}"),
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_call_quality_tells_what_is_sent_and_whether_a_peer_limits_it() {
        let call = Call::start();
        call.media.set_rate_cap(20_000, 0);
        let q = call.quality().await;
        let t = congestion::Tuning::for_budget(20_000, 0, 0);
        assert!(t.frames > 1);
        assert_eq!((q.bitrate, q.packet_ms), (t.bitrate, t.frames * 20));
        assert!(q.capped, "our uplink could take more");
        let said = tokio::time::Instant::now();
        call.media.set_rate_cap(START_WIRE, 0);
        assert!(!call.quality().await.capped, "no less than our uplink");
        assert_eq!(said.elapsed().as_secs(), 1, "once a second");
        call.net.shutdown().await;
    }

    /// What the relay forwards starts to queue on our downlink, then no
    /// longer: the budget told to the relay falls below what gets through,
    /// then rises again.
    #[tokio::test]
    async fn the_relay_is_told_what_our_downlink_can_take() {
        let mut call = Call::start();
        let (peer, key) = (random(), OwnKey::new(1));
        let mut talker = MediaSender::new(&peer, 1, &key);
        call.media
            .receiver
            .lock()
            .add_key(peer, 1, &key.given_to(0));
        let start = rt::Instant::now();
        let mut packet = Vec::new();
        let mut told = Vec::new();
        // about 20 kb/s on the wire, headers included
        let mut pace = tokio::time::interval(Duration::from_millis(50));
        pace.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        while told.len() < 2 {
            pace.tick().await;
            let at = start.elapsed();
            assert!(at < Duration::from_secs(20), "told {told:?}");
            // 200 ms late from the second second on, until the relay knows
            let late = if at.as_secs() >= 1 && told.is_empty() {
                200
            } else {
                0
            };
            let relay_ms = (at.as_millis() as u32).wrapping_sub(late);
            talker.seal(&[0; 30], &mut packet);
            let d = hearth_proto::media::stamp(relay_ms, &packet);
            call.media.on_datagram(d.into());
            while let Ok(m) = call.sent.try_recv() {
                if let ClientMsg::DownlinkBudget { bps } = m {
                    assert!(at.as_secs() >= 1, "nothing queues yet");
                    told.push(bps);
                }
            }
        }
        assert!(told[0] < MAX_WIRE / 2, "{told:?}");
        assert!(told[1] > told[0], "{told:?}");
        call.net.shutdown().await;
    }
}
