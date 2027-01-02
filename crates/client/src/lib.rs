//! Clos client core: everything except the UI.

// The browser build is single-threaded: shared state holds JS handles, which
// are neither Send nor Sync, behind the same `Arc`s as on the desktop.
#![cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]

mod adapt;
mod admins;
pub mod antivirus;
pub mod api;
mod audio;
mod backups;
#[cfg(not(target_arch = "wasm32"))]
pub mod bucket;
mod calls;
pub mod caution;
mod clean;
pub mod commands;
mod congestion;
mod content;
pub mod decoded;
mod delta;
#[cfg(not(target_arch = "wasm32"))]
pub mod desks;
#[cfg(not(target_arch = "wasm32"))]
pub mod desktop;
mod engine;
#[cfg(not(target_arch = "wasm32"))]
pub mod environment;
mod group;
mod idle;
#[cfg(not(target_arch = "wasm32"))]
pub mod instance;
#[cfg(not(target_arch = "wasm32"))]
pub mod logs;
pub mod markup;
mod media;
#[cfg(not(target_arch = "wasm32"))]
pub mod memory;
pub mod mentions;
mod net;
pub mod parts;
mod photo;
mod picture;
#[cfg(any(native_player, target_arch = "wasm32"))]
pub mod player;
#[cfg(not(target_arch = "wasm32"))]
mod preview;
mod profiles;
mod rights;
mod rt;
mod seen;
mod store;
mod text;
mod together;
mod transfer;
#[cfg(not(target_arch = "wasm32"))]
pub mod update;
// phones build without video: what sends it has no use there yet
#[cfg_attr(not(any(native_video, target_arch = "wasm32")), allow(dead_code))]
mod video;
mod wallet;
#[cfg(target_arch = "wasm32")]
mod web;

/// Private functions the fuzz targets call (`fuzz/`).
#[cfg(fuzzing)]
pub mod fuzz {
    pub use crate::admins::Admin;
    pub use crate::content::{
        Beat, Card, Change, DirectContent, FileRef, GroupContent, GroupState, Message, Own, Part,
        Said,
    };
    pub use crate::delta::GroupDelta;
    pub use crate::engine::bench::Bench;
    pub use crate::group::Wish;
    pub use crate::net::proxy::fuzz_answer as proxy_answer;
    pub use crate::rights::BotAccess;
    pub use crate::transfer::{accept, clean_name, sniff};
}

pub use api::*;
#[cfg(native_audio)]
pub use audio::lent;
pub use backups::{join_backups, split_backup};
pub use clos_crypto::safety::safety_number;
pub use clos_crypto::sender_key::GroupId;
pub use clos_crypto::{identity_to_string, parse_identity};
pub use clos_proto::{
    Decision, Health, IdentityKey, MAX_ASKER_NAME, MAX_ASKER_NOTE, Maintenance, MemberInfo,
    Outside, Standing, Trouble, WakeAddress, WakeKey, now_millis, short_code,
};
pub use clos_video::Source;
pub use group::Person;
pub use photo::{Look, look};
pub use picture::{Make, make_picture, preview};
pub use profiles::{MAX_RELAYS, Profiles};
pub use rights::{Access, Channel, ROLE_COLORS, Role, RoleId, Room};
#[cfg(not(target_arch = "wasm32"))]
pub use store::write_backup;
pub use store::{BackupKey, Locked, OtherVersion};
pub use text::{Text, plural};
pub use together::{Settings, Together};
pub use video::{Picture, Pictures, Shown};

use anyhow::Result;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use tokio::sync::mpsc;

#[cfg(target_arch = "wasm32")]
pub use web::{make_aside, picture_worker_main, start_remote, video_worker_main, worker_main};

/// Handle owned by the UI. Cheap to clone; all methods are non-blocking.
#[derive(Clone)]
pub struct ClientHandle {
    cmd: mpsc::UnboundedSender<Command>,
    pub events: async_channel::Receiver<Event>,
    pub me: IdentityKey,
    backend: Backend,
    /// The other clients of the app.
    together: Together,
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
    pub bytes_received: u64,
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
        self.together.tell(&c, &self.cmd);
        let _ = self.cmd.send(c);
    }

    /// Make it one of the clients of an app: what it is then asked for may
    /// concern the others.
    pub fn with(mut self, together: &Together) -> Self {
        together.join(&self.cmd);
        self.together = together.clone();
        self
    }

    /// The settings of all the clients, now that this one is ready
    /// ([`Event::Ready`]): its own if it is the first. `passphrase` is the one
    /// it was started with.
    pub fn settle(&self, ready: &Snapshot, passphrase: Option<String>) -> Settings {
        // given to a profile that has none, it opens it too
        let passphrase = passphrase.filter(|_| ready.passphrase);
        self.together.opened(passphrase, &self.cmd);
        self.together.settle(ready.into(), &self.cmd)
    }

    /// Do `c` without a word to the others.
    pub fn send_alone(&self, c: Command) {
        let _ = self.cmd.send(c);
    }

    pub fn together(&self) -> &Together {
        &self.together
    }

    /// Shut the client down and wait, at most `limit`, until it has saved its
    /// state and told the relay which messages it received. Returns whether
    /// it finished in time. This blocks the calling thread, which must not be
    /// one of the client's runtime: it is meant for an application that
    /// quits, whose own wait for quit handlers is shorter than a final save.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn stop(&self, limit: std::time::Duration) -> bool {
        self.send(Command::Shutdown);
        self.together.leave(&self.cmd);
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
            bytes_received: m.bytes_received.load(Ordering::Relaxed),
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
        self.send_raw_media_packet(frame, 1)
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

    /// Like [`Self::send_raw_media_packet`], for one of the two versions of a
    /// voice, or the only one: `at` is the place of its first frame.
    #[doc(hidden)]
    pub fn send_raw_voice(
        &self,
        version: clos_proto::media::Version,
        (at, frames): (u64, u32),
        data: &[u8],
    ) -> bool {
        let spoken = media::Spoken {
            version,
            at,
            frames,
            data,
        };
        (self.local_media()).is_some_and(|m| m.send_voice(spoken, &mut Vec::new()))
    }

    /// Like [`Self::media_tuning`], for the light version when there is one.
    #[doc(hidden)]
    pub fn light_media_tuning(&self) -> Option<(u32, u32, u32)> {
        let t = self.local_media()?.light_tuning()?;
        Some((t.bitrate, t.frames, t.loss_pct))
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
        self.take_frames(false)
    }

    /// The same for the sounds of the screens that are shown.
    #[doc(hidden)]
    pub fn take_sound_frames(&self) -> Vec<(IdentityKey, u64, Vec<u8>)> {
        self.take_frames(true)
    }

    fn take_frames(&self, sound: bool) -> Vec<(IdentityKey, u64, Vec<u8>)> {
        let Some(m) = self.local_media() else {
            return Vec::new();
        };
        let mut inbox = m.inbox.lock();
        let taken = inbox.extract_if(.., |f| f.sound == sound);
        taken.map(|f| (f.sender, f.counter, f.payload)).collect()
    }
}

/// Wire the engine, the network supervisor and the media path together.
fn assemble(
    cfg: &ClientConfig,
    storage: store::Storage,
    mut st: store::State,
) -> Result<(ClientHandle, impl std::future::Future<Output = ()> + use<>)> {
    let identity = Arc::new(clos_crypto::Identity::from_secret(&st.identity)?);
    if let Some(s) = &cfg.server {
        st.start_on(s, cfg!(target_arch = "wasm32"))?;
    }
    let net = Arc::new(net::Net::new(st.proxy.clone()));
    let anon = Arc::new(net::Net::anonymous(st.proxy.clone(), net.clone()));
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
    rt::spawn(adapt::run(anon.clone(), media.clone(), events_tx.clone()));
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
            together: Together::default(),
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
        .thread_name("clos-net")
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
        .name("clos-runtime".into())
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
    let (storage, st) = store::Storage::open(
        &cfg.data_dir,
        cfg.passphrase.as_deref(),
        clos_proto::now_millis(),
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
        clos_proto::now_millis(),
    )
    .await?;
    tracing::debug!("profile {profile} loaded");
    let (handle, run) = assemble(&cfg, storage, st)?;
    rt::spawn(run);
    Ok(handle)
}
