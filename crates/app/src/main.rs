//! Hearth desktop client (GPUI + gpui-component, GPU-rendered).

use gpui::{
    App, Bounds, TitlebarOptions, WindowBounds, WindowDecorations, WindowOptions, px, size,
};
use gpui_component::TitleBar;
use hearth_client::{
    Appearance, ClientConfig, ClientHandle, Command, Link, Locked, instance, update,
};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// The profile was opened, or waits for its passphrase.
static HEALTHY: AtomicBool = AtomicBool::new(false);
/// How long a new version must then run to be kept.
const TRIAL: Duration = Duration::from_secs(10);

/// What the app was started with.
struct Launch {
    /// The first argument as the app already open would take it: an invite
    /// link, or nothing.
    message: String,
    invite: Option<Link>,
    cfg: ClientConfig,
    passphrase: Option<String>,
    theme: Option<Appearance>,
}

impl Launch {
    /// The argument: an invite link (`hearth://add/...`, `hearth://join/...`),
    /// accepted once the profile is open, or a relay, which replaces the one
    /// saved in the profile. Without either, the app asks for one.
    fn new(arg: Option<String>) -> Result<Self, &'static str> {
        let link = arg.clone().filter(|a| a.starts_with("hearth:"));
        let invite = link
            .as_deref()
            .map(|a| Link::parse(a).ok_or("not a valid invite link"))
            .transpose()?;
        let server = arg
            .filter(|_| invite.is_none())
            .or_else(|| std::env::var("HEARTH_SERVER").ok());
        let cfg = ClientConfig {
            server,
            data_dir: std::env::var_os("HEARTH_DATA")
                .map(Into::into)
                .unwrap_or_else(ClientConfig::default_data_dir),
            passphrase: None,
            audio: std::env::var_os("HEARTH_NO_AUDIO").is_none(),
        };
        Ok(Self {
            message: link.unwrap_or_default(),
            invite,
            cfg,
            passphrase: std::env::var("HEARTH_PASSPHRASE")
                .ok()
                .filter(|p| !p.is_empty()),
            theme: match std::env::var("HEARTH_THEME").as_deref() {
                Ok("light") => Some(Appearance::Light),
                Ok("dark") => Some(Appearance::Dark),
                _ => None,
            },
        })
    }
}

/// The client, once the profile is open (it may wait for its passphrase):
/// the window's end stops it.
type Client = Rc<RefCell<Option<ClientHandle>>>;

/// Links opened while the app runs: forwarded by later launches, or given by
/// macOS, which opens them in the running app.
struct Links {
    sender: async_channel::Sender<String>,
    opened: async_channel::Receiver<String>,
}

fn main() {
    // also how the installer finds out whether the app can run
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("{}", env!("CARGO_PKG_VERSION"));
        return;
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                // at start, gpui-component looks for a font that cannot exist
                .unwrap_or_else(|_| "warn,hearth=info,gpui::text_system=error".into()),
        )
        .init();
    let launch = Launch::new(std::env::args().nth(1)).unwrap_or_else(|e| {
        eprintln!("Hearth: {e}");
        std::process::exit(2);
    });
    // Hand the invite to the app already open on this profile, if any.
    if instance::forward(&launch.cfg.data_dir, &launch.message) {
        return;
    }
    // Not when an invite link was opened: it would be lost.
    if update::start(&launch.cfg.data_dir, launch.invite.is_none()) {
        return;
    }
    let (sender, opened) = async_channel::unbounded::<String>();
    let app = gpui_platform::application().with_assets(hearth_app::Assets);
    let tx = sender.clone();
    app.on_open_urls(move |urls| {
        for u in urls {
            let _ = tx.try_send(u);
        }
    });
    app.run(move |cx| open(launch, Links { sender, opened }, cx));
}

fn open(launch: Launch, links: Links, cx: &mut App) {
    hearth_app::init(std::env::var("HEARTH_LANG").ok(), cx);
    let client = Client::default();
    let data_dir = launch.cfg.data_dir.clone();
    let start = starter(launch.cfg, launch.message);
    let on_start = on_start(client.clone(), data_dir, launch.invite, links);
    let (passphrase, theme) = (launch.passphrase, launch.theme);
    let options = window_options(cx);
    let window = cx.open_window(options, move |window, cx| {
        hearth_app::main_view(start, on_start, passphrase, theme, window, cx)
    });
    cx.spawn(async move |_| {
        if let Err(e) = window.await {
            eprintln!("Hearth: could not open the window: {e:#}");
            std::process::exit(1);
        }
    })
    .detach();
    quit_with_window(client, cx);
    cx.activate(true);
}

fn window_options(cx: &mut App) -> WindowOptions {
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

/// Starts the client, with the passphrase of the profile if it has one.
fn starter(cfg: ClientConfig, message: String) -> hearth_app::Starter {
    Rc::new(move |passphrase, cx| {
        let cfg = ClientConfig {
            passphrase,
            ..cfg.clone()
        };
        let (message, data_dir) = (message.clone(), cfg.data_dir.clone());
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

/// What follows each start of the client. The first one also accepts the
/// invite, and listens to later launches.
fn on_start(
    client: Client,
    data_dir: PathBuf,
    invite: Option<Link>,
    links: Links,
) -> hearth_app::OnStart {
    let mut once = Some((invite, links));
    Box::new(move |c, window, cx| {
        *client.borrow_mut() = Some(c.clone());
        let Some((invite, Links { sender, opened })) = once.take() else {
            return;
        };
        if let Some(i) = invite {
            c.send(i.open());
        }
        if let Err(e) = instance::serve(&data_dir, move |m| {
            let _ = sender.try_send(m);
        }) {
            tracing::warn!("links opened later will start another app: {e}");
        }
        let (client, window) = (client.clone(), window.window_handle());
        cx.spawn(async move |cx| {
            while let Ok(link) = opened.recv().await {
                if !link.is_empty() {
                    follow(&link, &client);
                }
                let _ = window.update(cx, |_, w, _| w.activate_window());
            }
        })
        .detach();
    })
}

fn follow(link: &str, client: &Client) {
    match (Link::parse(link), &*client.borrow()) {
        (Some(i), Some(c)) => c.send(i.open()),
        (Some(_), None) => {}
        (None, _) => tracing::warn!("not a valid invite link: {link}"),
    }
}

fn quit_with_window(client: Client, cx: &mut App) {
    let c = client.clone();
    cx.on_window_closed(move |cx, _| {
        if let Some(c) = &*c.borrow() {
            c.send(Command::Shutdown);
        }
        cx.quit();
    })
    .detach();
    // GPUI gives quit handlers 200 ms, too short to be sure of the final
    // save: wait for the client here, which keeps the window up a moment at
    // most
    cx.on_app_quit(move |_| {
        if let Some(c) = &*client.borrow()
            && !c.stop(Duration::from_secs(3))
        {
            eprintln!("Hearth: the client did not stop within 3 s");
        }
        if HEALTHY.load(Ordering::Relaxed) {
            update::works();
        }
        update::finish();
        async {}
    })
    .detach();
}
