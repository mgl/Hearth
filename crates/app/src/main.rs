//! Hearth desktop client (GPUI + gpui-component, GPU-rendered).

use gpui::{App, Bounds, TitlebarOptions, WindowBounds, WindowOptions, px, size};
use hearth_app::ThemeMode;
use hearth_client::{ClientConfig, ClientHandle, Command, Invite, Locked, instance};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "warn,hearth=info".into()),
        )
        .init();
    // The argument: an invite link (`hearth://add/...`), accepted once the
    // profile is open, or a relay, which replaces the one saved in the
    // profile. Without either, the app asks for one.
    let arg = std::env::args().nth(1);
    let invite = arg
        .as_deref()
        .filter(|a| a.starts_with("hearth:"))
        .map(|a| Invite::parse(a).ok_or("not a valid invite link"));
    let invite = match invite.transpose() {
        Ok(i) => i,
        Err(e) => {
            eprintln!("Hearth: {e}");
            std::process::exit(2);
        }
    };
    let msg = arg.clone().filter(|_| invite.is_some()).unwrap_or_default();
    let server = arg
        .filter(|_| invite.is_none())
        .or_else(|| std::env::var("HEARTH_SERVER").ok());
    let passphrase = std::env::var("HEARTH_PASSPHRASE")
        .ok()
        .filter(|p| !p.is_empty());
    let cfg = ClientConfig {
        server,
        data_dir: std::env::var_os("HEARTH_DATA")
            .map(Into::into)
            .unwrap_or_else(ClientConfig::default_data_dir),
        passphrase: None,
        audio: std::env::var_os("HEARTH_NO_AUDIO").is_none(),
    };
    let forced_theme = match std::env::var("HEARTH_THEME").as_deref() {
        Ok("light") => Some(ThemeMode::Light),
        Ok("dark") => Some(ThemeMode::Dark),
        _ => None,
    };
    #[cfg(windows)]
    register_url_scheme();
    // Hand the invite to the app already open on this profile, if any.
    let data_dir = cfg.data_dir.clone();
    if instance::forward(&data_dir, &msg) {
        return;
    }
    // Links opened while the app runs: forwarded by later launches, or
    // given by macOS, which opens them in the running app
    let (links, opened) = async_channel::unbounded::<String>();
    let app = gpui_platform::application().with_assets(hearth_app::Assets);
    let tx = links.clone();
    app.on_open_urls(move |urls| {
        for u in urls {
            let _ = tx.try_send(u);
        }
    });
    app.run(move |cx: &mut App| {
        hearth_app::init(cx);
        // The client, once the profile is open (it may wait for its
        // passphrase): the window's end stops it.
        let client = Rc::new(RefCell::new(None::<ClientHandle>));
        let start: hearth_app::Starter = Rc::new({
            let (msg, data_dir) = (msg.clone(), data_dir.clone());
            move |passphrase, cx| {
                let cfg = ClientConfig {
                    passphrase,
                    ..cfg.clone()
                };
                let (msg, data_dir) = (msg.clone(), data_dir.clone());
                cx.background_executor().spawn(async move {
                    hearth_client::start(cfg).map_err(|e| {
                        // another app may be starting on this profile: it
                        // took the profile, its listener is not up yet
                        if Locked::of(&format!("{e:#}")).is_none() {
                            for _ in 0..20 {
                                std::thread::sleep(Duration::from_millis(100));
                                if instance::forward(&data_dir, &msg) {
                                    std::process::exit(0);
                                }
                            }
                        }
                        format!("{e:#}")
                    })
                })
            }
        });
        let on_start: hearth_app::OnStart = Box::new({
            let client = client.clone();
            move |c, window, cx| {
                *client.borrow_mut() = Some(c.clone());
                if let Some(i) = invite {
                    c.send(Command::AcceptInvite(i));
                }
                if let Err(e) = instance::serve(&data_dir, move |m| {
                    let _ = links.try_send(m);
                }) {
                    tracing::warn!("links opened later will start another app: {e}");
                }
                let (c, window) = (c.clone(), window.window_handle());
                cx.spawn(async move |cx| {
                    while let Ok(link) = opened.recv().await {
                        if !link.is_empty() {
                            match Invite::parse(&link) {
                                Some(i) => c.send(Command::AcceptInvite(i)),
                                None => tracing::warn!("not a valid invite link: {link}"),
                            }
                        }
                        let _ = window.update(cx, |_, w, _| w.activate_window());
                    }
                })
                .detach();
            }
        });
        let bounds = Bounds::centered(None, size(px(1200.), px(760.)), cx);
        let window = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Hearth".into()),
                    ..Default::default()
                }),
                window_min_size: Some(size(px(820.), px(520.))),
                // Wayland app id: matches the installed app.hearth.Hearth.desktop,
                // which gives the window its name and icon in the shell
                app_id: Some("app.hearth.Hearth".into()),
                ..Default::default()
            },
            move |window, cx| {
                hearth_app::main_view(start, on_start, passphrase, forced_theme, window, cx)
            },
        );
        cx.spawn(async move |_| {
            if let Err(e) = window.await {
                eprintln!("Hearth: could not open the window: {e:#}");
                std::process::exit(1);
            }
        })
        .detach();
        let c = client.clone();
        cx.on_window_closed(move |cx, _| {
            if let Some(c) = &*c.borrow() {
                c.send(Command::Shutdown);
            }
            cx.quit();
        })
        .detach();
        // GPUI gives quit handlers 200 ms, too short to be sure of the
        // final save: wait for the client here, which keeps the window up
        // a moment at most
        cx.on_app_quit(move |_| {
            if let Some(c) = &*client.borrow()
                && !c.stop(Duration::from_secs(3))
            {
                eprintln!("Hearth: the client did not stop within 3 s");
            }
            async {}
        })
        .detach();
        cx.activate(true);
    });
}

/// Make `hearth://` links open this app: per user, so without rights, and
/// again at each start, so the links follow the app when it moves.
#[cfg(windows)]
fn register_url_scheme() {
    use windows_registry::CURRENT_USER;
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let set = || -> windows_registry::Result<()> {
        let key = CURRENT_USER.create(r"Software\Classes\hearth")?;
        key.set_string("", "URL:Hearth")?;
        key.set_string("URL Protocol", "")?;
        key.create(r"shell\open\command")?
            .set_string("", format!("\"{}\" \"%1\"", exe.display()))
    };
    if let Err(e) = set() {
        tracing::warn!("could not register hearth:// links: {e}");
    }
}
