//! Wayland's `ext-idle-notify` (KDE Plasma, Sway, Hyprland, COSMIC...), or
//! else what GNOME says over D-Bus.

use parking_lot::Mutex;
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry::WlRegistry, wl_seat::WlSeat};
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notification_v1::{
    Event, ExtIdleNotificationV1,
};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notifier_v1::ExtIdleNotifierV1;

/// The desktop says when nobody did anything for this long.
const QUIET: Duration = Duration::from_secs(5);

#[derive(Clone, Copy)]
enum Heard {
    /// The desktop has not answered, or will not.
    Nothing,
    Used,
    UnusedSince(Instant),
}

static HEARD: Mutex<Heard> = Mutex::new(Heard::Nothing);

pub async fn unused() -> Option<Duration> {
    // for as long as the program runs: it only wakes when the user comes or
    // goes
    static LISTENS: LazyLock<bool> = LazyLock::new(|| {
        let listen = || {
            if let Err(e) = listen() {
                tracing::debug!("the desktop does not say when nobody uses it: {e:#}");
            }
            *HEARD.lock() = Heard::Nothing;
        };
        let thread = std::thread::Builder::new().name("hearth-idle".into());
        thread.spawn(listen).is_ok()
    });
    let _ = *LISTENS;
    let heard = *HEARD.lock();
    match heard {
        Heard::Used => Some(Duration::ZERO),
        Heard::UnusedSince(t) => Some(t.elapsed()),
        Heard::Nothing => gnome().await.ok(),
    }
}

async fn gnome() -> zbus::Result<Duration> {
    static BUS: tokio::sync::OnceCell<zbus::Connection> = tokio::sync::OnceCell::const_new();
    let bus = BUS.get_or_try_init(zbus::Connection::session).await?;
    let answer = bus
        .call_method(
            Some("org.gnome.Mutter.IdleMonitor"),
            "/org/gnome/Mutter/IdleMonitor/Core",
            Some("org.gnome.Mutter.IdleMonitor"),
            "GetIdletime",
            &(),
        )
        .await?;
    Ok(Duration::from_millis(answer.body().deserialize()?))
}

struct Listener;

fn listen() -> anyhow::Result<()> {
    let desktop = Connection::connect_to_env()?;
    let (globals, mut events) = registry_queue_init::<Listener>(&desktop)?;
    let queue = events.handle();
    let notifier: ExtIdleNotifierV1 = globals.bind(&queue, 1..=1, ())?;
    let seat: WlSeat = globals.bind(&queue, 1..=1, ())?;
    notifier.get_idle_notification(QUIET.as_millis() as u32, &seat, &queue, ());
    *HEARD.lock() = Heard::Used;
    loop {
        events.blocking_dispatch(&mut Listener)?;
    }
}

impl Dispatch<ExtIdleNotificationV1, ()> for Listener {
    fn event(
        _: &mut Self,
        _: &ExtIdleNotificationV1,
        event: Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        *HEARD.lock() = match event {
            Event::Idled => Instant::now()
                .checked_sub(QUIET)
                .map_or(Heard::Used, Heard::UnusedSince),
            _ => Heard::Used,
        };
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for Listener {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as wayland_client::Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(Listener: ignore WlSeat);
delegate_noop!(Listener: ExtIdleNotifierV1);
