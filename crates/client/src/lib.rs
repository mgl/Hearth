//! Hearth client core: everything except the UI.

// The browser build is single-threaded: shared state holds JS handles, which
// are neither Send nor Sync, behind the same `Arc`s as on the desktop.
#![cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]

pub mod api;
mod audio;
mod congestion;
mod content;
mod engine;
#[cfg(not(target_arch = "wasm32"))]
pub mod instance;
mod media;
mod net;
mod rt;
mod store;
mod transfer;
#[cfg(target_arch = "wasm32")]
mod web;

/// Private functions the fuzz targets call (`fuzz/`).
#[cfg(fuzzing)]
pub mod fuzz {
    pub use crate::content::FileRef;
    pub use crate::transfer::{accept, clean_name, sniff};
}

pub use api::*;
pub use hearth_crypto::sender_key::GroupId;
pub use hearth_crypto::{identity_to_string, parse_identity};
pub use hearth_proto::{IdentityKey, RoomId};
pub use store::Locked;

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
    if let Some(r) = &st.relay {
        net.set_target(r, Some(identity.clone()));
        anon.set_target(r, None);
    }
    let media = media::MediaShared::new(net.clone());
    let (events_tx, events_rx) = async_channel::unbounded();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (net_tx, net_rx) = mpsc::unbounded_channel();
    let (anon_tx, anon_rx) = mpsc::unbounded_channel();
    let (int_tx, int_rx) = mpsc::unbounded_channel();

    let sink: net::DatagramSink = {
        let media = media.clone();
        Arc::new(move |d| media.on_datagram(d))
    };
    net::spawn(net.clone(), net_tx, sink);
    // the relay forwards media only to signed-in members of a room
    net::spawn(anon.clone(), anon_tx, Arc::new(|_| {}));
    rt::spawn(adapt_rate(net.clone(), media.clone(), events_tx.clone()));
    let me = identity.public;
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
            },
        },
        run,
    ))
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
    // (bytes, datagrams) received over the last ticks, for the delivered rate
    let mut received: std::collections::VecDeque<(u64, u64)> = Default::default();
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
                in_call = false;
            }
            ticks = 0;
            concealed = media.frames_concealed.load(Ordering::Relaxed);
            up.observe(now, p.rtt_ms);
            continue;
        }
        in_call = true;

        // one-way delays relative to the first one of the call, kept positive
        // (the relay's clock and ours have an arbitrary offset); a jump of a
        // minute is a new relay clock (reconnection): start over
        let owd = media.one_way_delay().and_then(|d| {
            let base = *owd_base.get_or_insert(d);
            let rel = d.wrapping_sub(base) as i32;
            if rel.unsigned_abs() > 60_000 {
                owd_base = Some(d);
                down = RateControl::one_way(MAX_WIRE);
                return None;
            }
            Some((rel + 10_000).max(0) as u32)
        });
        // delivered rate over the last 500 ms, as it went on the wire: each
        // datagram also carried QUIC and UDP/IP headers
        received.push_back((
            media.bytes_received.load(Ordering::Relaxed),
            media.frames_received.load(Ordering::Relaxed),
        ));
        if received.len() > 3 {
            received.pop_front();
        }
        let delivered_bps = match (received.front(), received.back()) {
            (Some(a), Some(b)) if received.len() == 3 => {
                let bytes = b.0.saturating_sub(a.0)
                    + b.1.saturating_sub(a.1) * congestion::TRANSPORT_OVERHEAD_BYTES as u64;
                let secs = 2.0 * congestion::TICK.as_secs_f64();
                Some((bytes as f64 * 8.0 / secs) as u32)
            }
            _ => None,
        };
        let down_budget = down.update(
            now,
            Sample {
                rtt_ms: owd,
                media_sent: media.frames_received.load(Ordering::Relaxed),
                delivered_bps,
                ..Sample::default()
            },
        );
        if (down_budget.abs_diff(reported) >= 2_000
            || (down_budget == MAX_WIRE) != (reported == MAX_WIRE))
            && net.send(hearth_proto::ClientMsg::DownlinkBudget { bps: down_budget })
        {
            reported = down_budget;
        }

        // the RTT also holds our downlink's queue (the ACKs wait in it):
        // what is left is our uplink's
        let down_queue = down.queue_ms();
        let own = up.update(
            now,
            Sample {
                rtt_ms: p.rtt_ms.map(|r| r.saturating_sub(down_queue).max(1)),
                min_rtt_ms: p.min_rtt_ms,
                sent_packets: p.sent_packets,
                lost_packets: p.lost_packets,
                drops: media.frames_refused.load(Ordering::Relaxed),
                media_sent: media.frames_sent.load(Ordering::Relaxed),
                delivered_bps: None,
            },
        );
        // our uplink, and what the others' downlinks can take (the relay's cap)
        let cap = media.rate_cap();
        let t = media.apply_budgets(own, up.loss_pct() as u64);
        ticks += 1;
        if ticks.is_multiple_of(4) {
            let now_concealed = media.frames_concealed.load(Ordering::Relaxed);
            // 20 ms frames over the last second
            let lost_ms = now_concealed.saturating_sub(concealed) * 20;
            concealed = now_concealed;
            let _ = events.try_send(Event::CallQuality(api::CallQuality {
                bitrate: t.bitrate,
                packet_ms: t.frames * 20,
                rtt_ms: p.rtt_ms,
                loss_pct: media.rx_loss_pct.load(Ordering::Relaxed),
                concealed_pct: (lost_ms / 10).min(100) as u32,
                downlink_queue_ms: down_queue,
                capped: cap.is_some_and(|c| c < own),
            }));
        }
        // log steps of 4 kb/s or more, not every tick of a ramp
        if t.frames != last.frames || t.bitrate.abs_diff(last.bitrate) >= 4_000 {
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
