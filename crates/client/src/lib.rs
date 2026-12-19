//! Hearth client core: everything except the UI.

pub mod api;
mod audio;
mod congestion;
mod content;
mod engine;
mod media;
mod net;
mod rt;
mod store;
#[cfg(target_arch = "wasm32")]
mod web;

pub use api::*;
pub use hearth_crypto::sender_key::GroupId;
pub use hearth_crypto::{identity_to_string, parse_identity};
pub use hearth_proto::{IdentityKey, RoomId};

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
    },
    /// In a Web Worker, behind a message bridge (the browser's page).
    #[cfg(target_arch = "wasm32")]
    Remote(std::rc::Rc<web::remote::Bridge>),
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

    pub fn reconnect_now(&self) {
        match &self.backend {
            Backend::Local { net, .. } => net.reconnect_now(),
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
    let (server, explicit) = net::parse_server(&cfg.server)?;
    let pins = if explicit.is_empty() {
        st.pins(&server)
    } else {
        explicit.clone()
    };
    if !explicit.is_empty() {
        st.set_pins(&server, &explicit);
    }

    let net = Arc::new(net::Net::default());
    let media = media::MediaShared::new(net.clone());
    let (events_tx, events_rx) = async_channel::unbounded();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (net_tx, net_rx) = mpsc::unbounded_channel();
    let (int_tx, int_rx) = mpsc::unbounded_channel();

    let sink: net::DatagramSink = {
        let media = media.clone();
        Arc::new(move |d| media.on_datagram(d))
    };
    net::spawn(
        net.clone(),
        net::NetConfig {
            server: server.clone(),
            identity: identity.clone(),
            pins,
        },
        net_tx,
        sink,
    );
    rt::spawn(adapt_rate(net.clone(), media.clone()));
    let me = identity.public;
    let engine = engine::Engine::new(
        st,
        storage,
        identity,
        net.clone(),
        media.clone(),
        events_tx,
        int_tx,
        cfg.audio,
        server,
    );
    let run = engine.run(cmd_rx, net_rx, int_rx);
    Ok((
        ClientHandle {
            cmd: cmd_tx,
            events: events_rx,
            me,
            backend: Backend::Local { media, net },
        },
        run,
    ))
}

/// Rate adaptation loop: during calls, turn the transport's statistics into
/// encoder settings ([`congestion`]).
async fn adapt_rate(net: Arc<net::Net>, media: Arc<media::MediaShared>) {
    let mut rc = congestion::RateControl::default();
    let mut tick = rt::Interval::new(congestion::TICK);
    let mut in_call = false;
    let mut last = congestion::Tuning::default();
    while !net.is_stopped() {
        tick.tick().await;
        let active = media.active.load(Ordering::Acquire);
        net.set_fast_ping(active);
        let p = net.path();
        if !active {
            if in_call {
                rc.pause();
                in_call = false;
            }
            rc.observe(rt::Instant::now(), p.rtt_ms);
            continue;
        }
        in_call = true;
        let t = rc.update(
            rt::Instant::now(),
            congestion::Sample {
                rtt_ms: p.rtt_ms,
                sent_packets: p.sent_packets,
                lost_packets: p.lost_packets,
                drops: media.frames_refused.load(Ordering::Relaxed),
                media_sent: media.frames_sent.load(Ordering::Relaxed),
            },
        );
        // log steps of 4 kb/s or more, not every tick of a ramp
        if t.frames != last.frames || t.bitrate.abs_diff(last.bitrate) >= 4_000 {
            tracing::debug!(
                "voice: sending {} kb/s in {} ms packets (rtt {} ms, loss {} %)",
                t.bitrate / 1000,
                t.frames * 20,
                p.rtt_ms.map_or("-".into(), |r| r.to_string()),
                t.loss_pct
            );
            last = t;
        }
        media.set_tuning(t);
    }
}

/// Start the client on the current Tokio runtime (multi-threaded runtime required).
#[cfg(not(target_arch = "wasm32"))]
pub fn start_in_runtime(cfg: ClientConfig) -> Result<ClientHandle> {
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
    let (handle, run) = assemble(&cfg, storage, st)?;
    tokio::spawn(run);
    Ok(handle)
}

/// Start the client on its own background Tokio runtime (for UI applications).
#[cfg(not(target_arch = "wasm32"))]
pub fn start(cfg: ClientConfig) -> Result<ClientHandle> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("hearth-net")
        .enable_all()
        .build()?;
    let handle = {
        let _g = rt.enter();
        start_in_runtime(cfg)?
    };
    std::thread::Builder::new()
        .name("hearth-runtime".into())
        .spawn(move || {
            rt.block_on(std::future::pending::<()>());
        })?;
    Ok(handle)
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
