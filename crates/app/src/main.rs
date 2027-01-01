//! Hearth desktop client (GPUI + gpui-component, GPU-rendered).

// else Windows opens a terminal with the app, and closing it stops the app
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use gpui::{
    App, Bounds, TitlebarOptions, WindowBounds, WindowDecorations, WindowOptions, px, size,
};
use gpui_component::TitleBar;
use hearth_app::autostart;
use hearth_client::{
    Appearance, ClientConfig, ClientHandle, Command, Link, Locked, Profiles, desktop, instance,
    logs, memory, update,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// The profile was opened, or waits for its passphrase.
static HEALTHY: AtomicBool = AtomicBool::new(false);
/// How long a new version must then run to be kept.
const TRIAL: Duration = Duration::from_secs(10);

/// What the app was started with.
struct Launch {
    /// The first argument as the app already open would take it: an invite
    /// link, or nothing. It is followed once the profiles are open.
    message: String,
    cfg: ClientConfig,
    passphrase: Option<String>,
    theme: Option<Appearance>,
}

impl Launch {
    /// The argument: an invite link (`hearth://add/...`, `https://.../#join/...`),
    /// or a relay, which replaces the one saved in the first profile. Without either, the app asks for one.
    fn new(arg: Option<String>, passphrase: Option<String>) -> Result<Self, &'static str> {
        let scheme = |a: &String| {
            a.get(..7)
                .is_some_and(|s| s.eq_ignore_ascii_case("hearth:"))
        };
        let link = arg.clone();
        let link = link.filter(|a| scheme(a) || a.contains('#') && Link::parse(a).is_some());
        if link.as_deref().is_some_and(|l| Link::parse(l).is_none()) {
            return Err("not a valid invite link");
        }
        // an option, a file or a link of another kind is not a relay
        let path = |a: &str| {
            a.trim_start_matches("https://")
                .trim_end_matches('/')
                .contains('/')
        };
        if link.is_none()
            && arg
                .as_deref()
                .is_some_and(|a| a.starts_with('-') || path(a))
        {
            return Err("not an invite link nor the address of a relay");
        }
        let server = arg
            .filter(|_| link.is_none())
            .or_else(|| std::env::var("HEARTH_SERVER").ok());
        let cfg = ClientConfig {
            server,
            data_dir: std::env::var_os("HEARTH_DATA")
                .map_or_else(ClientConfig::default_data_dir, Into::into),
            passphrase: None,
            audio: std::env::var_os("HEARTH_NO_AUDIO").is_none(),
        };
        Ok(Self {
            message: link.unwrap_or_default(),
            cfg,
            passphrase,
            theme: match std::env::var("HEARTH_THEME").as_deref() {
                Ok("light") => Some(Appearance::Light),
                Ok("dark") => Some(Appearance::Dark),
                _ => None,
            },
        })
    }
}

/// The client of each profile, once it is open (it may wait for its
/// passphrase): the app's end stops them.
type Clients = Rc<RefCell<HashMap<String, ClientHandle>>>;
/// How long they may take together to save and stop.
const LAST_SAVE: Duration = Duration::from_secs(3);

/// Links opened while the app runs: forwarded by later launches, or given by
/// macOS, which opens them in the running app.
struct Links {
    sender: async_channel::Sender<String>,
    opened: async_channel::Receiver<String>,
}

fn main() {
    // before any thread starts: nothing that the app starts inherits it
    let passphrase = hearth_client::environment::take_passphrase();
    // also how the installer finds out whether the app can run
    if std::env::args().nth(1).as_deref() == Some("--version") {
        desktop::use_terminal();
        println!("{}", env!("CARGO_PKG_VERSION"));
        return;
    }
    logs::start();
    let arg = std::env::args().nth(1);
    // as the computer starts
    let hidden = arg.as_deref() == Some(autostart::ARGUMENT);
    let launch = Launch::new(arg.filter(|_| !hidden), passphrase).unwrap_or_else(|e| {
        desktop::use_terminal();
        eprintln!("Hearth: {e}");
        std::process::exit(2);
    });
    if hidden && instance::runs(&launch.cfg.data_dir) {
        return; // the user was faster
    }
    // Hand the invite to the app already open on this profile, if any.
    if instance::forward(&launch.cfg.data_dir, &launch.message) {
        return;
    }
    logs::keep(&launch.cfg.data_dir);
    // Not when an invite link was opened: it would be lost.
    if update::start(&launch.cfg.data_dir, launch.message.is_empty()) {
        return;
    }
    let (sender, opened) = async_channel::unbounded::<String>();
    let app = platform().with_assets(hearth_app::Assets);
    let tx = sender.clone();
    // a click on the icon in the dock: a link that leads nowhere
    app.on_reopen(move |_| _ = tx.try_send(String::new()));
    let tx = sender.clone();
    app.on_open_urls(move |urls| {
        for u in urls {
            let _ = tx.try_send(u);
        }
    });
    app.run(move |cx| open(launch, Links { sender, opened }, hidden, cx));
}

/// On Linux, one that can leave the display while no window is open.
#[cfg(target_os = "linux")]
fn platform() -> gpui::Application {
    gpui_platform::linux(gpui::WindowingModes::WAYLAND | gpui::WindowingModes::HEADLESS)
}

#[cfg(not(target_os = "linux"))]
fn platform() -> gpui::Application {
    gpui_platform::application()
}

fn open(launch: Launch, links: Links, hidden: bool, cx: &mut App) {
    hearth_app::init(std::env::var("HEARTH_LANG").ok(), cx);
    let clients = Clients::default();
    let Links { sender, opened } = links;
    if !launch.message.is_empty() {
        let _ = sender.try_send(launch.message.clone());
    }
    stop_at_the_end(clients.clone(), cx);
    let profiles = Profiles::new(launch.cfg.data_dir.clone());
    let launch = hearth_app::Launch {
        on_start: on_start(clients, launch.cfg.data_dir.clone(), sender),
        start: starter(launch.cfg, profiles.clone(), launch.message),
        profiles,
        passphrase: launch.passphrase,
        theme: launch.theme,
        links: opened,
    };
    let setup = hearth_app::Setup {
        launch,
        window: window_options,
        trim,
        hidden,
    };
    hearth_app::run(setup, cx);
}

/// Give back to the system the memory that nothing uses any more.
fn trim() {
    mimalloc::collect(true);
    memory::trim();
}

fn window_options(cx: &App) -> WindowOptions {
    let bounds = Bounds::centered(None, size(px(1200.), px(760.)), cx);
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("Hearth".into()),
            ..TitleBar::title_bar_options()
        }),
        window_decorations: Some(WindowDecorations::Client),
        window_min_size: Some(size(px(360.), px(480.))),
        // Wayland app id: matches the installed app.hearth.Hearth.desktop,
        // which gives the window its name and icon in the shell
        app_id: Some("app.hearth.Hearth".into()),
        ..TitleBar::window_options()
    }
}

/// Starts the client of a profile, with its passphrase if it has one.
fn starter(cfg: ClientConfig, profiles: Profiles, message: String) -> hearth_app::Starter {
    Rc::new(move |profile, passphrase, cx| {
        // where another app listens, whatever the profile
        let data_dir = cfg.data_dir.clone();
        let cfg = ClientConfig {
            passphrase,
            data_dir: profiles.path(profile),
            // the others have the relay they were made for
            server: cfg.server.clone().filter(|_| profile.is_empty()),
            ..cfg.clone()
        };
        let message = message.clone();
        cx.background_executor().spawn(async move {
            let started = hearth_client::start(cfg).map_err(|e| {
                let e = format!("{e:#}");
                // another app may be starting on this profile: it took the
                // profile, its listener is not up yet
                if Locked::of(&e).is_none() {
                    for _ in 0..20 {
                        std::thread::sleep(Duration::from_millis(100));
                        if instance::forward(&data_dir, &message) {
                            std::process::exit(0);
                        }
                    }
                }
                e
            });
            if started
                .as_ref()
                .err()
                .is_none_or(|e| Locked::of(e).is_some())
            {
                HEALTHY.store(true, Ordering::Relaxed);
                std::thread::spawn(|| {
                    std::thread::sleep(TRIAL);
                    update::works();
                });
            }
            started
        })
    })
}

/// What follows each start of a client. The first one also listens to later
/// launches.
fn on_start(
    clients: Clients,
    data_dir: PathBuf,
    sender: async_channel::Sender<String>,
) -> hearth_app::OnStart {
    let mut once = Some(sender);
    Rc::new(RefCell::new(
        move |profile: &str, c: &ClientHandle, _: &mut App| {
            clients.borrow_mut().insert(profile.to_string(), c.clone());
            let Some(sender) = once.take() else { return };
            if let Err(e) = instance::serve(&data_dir, move |m| {
                let _ = sender.try_send(m);
            }) {
                tracing::warn!("links opened later will start another app: {e}");
            }
        },
    ))
}

fn stop_at_the_end(clients: Clients, cx: &mut App) {
    let shut_down = |clients: &Clients| {
        for c in clients.borrow().values() {
            c.send(Command::Shutdown);
        }
    };
    // GPUI gives quit handlers 200 ms, too short to be sure of the final
    // save: wait for the client here, which keeps the window up a moment at
    // most
    cx.on_app_quit(move |_| {
        // all at once, then wait for each
        shut_down(&clients);
        let end = Instant::now() + LAST_SAVE;
        for c in clients.borrow().values() {
            if !c.stop(end.saturating_duration_since(Instant::now())) {
                tracing::error!("a client did not stop within 3 s");
            }
        }
        if HEALTHY.load(Ordering::Relaxed) {
            update::works();
        }
        update::finish();
        async {}
    })
    .detach();
}
