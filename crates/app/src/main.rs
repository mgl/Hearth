//! Hearth desktop client (GPUI + gpui-component, GPU-rendered).

use gpui::{App, Bounds, TitlebarOptions, WindowBounds, WindowOptions, px, size};
use hearth_app::ThemeMode;
use hearth_client::{ClientConfig, Command, Invite, instance};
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
    let cfg = ClientConfig {
        server,
        data_dir: std::env::var_os("HEARTH_DATA")
            .map(Into::into)
            .unwrap_or_else(ClientConfig::default_data_dir),
        passphrase: std::env::var("HEARTH_PASSPHRASE")
            .ok()
            .filter(|p| !p.is_empty()),
        audio: std::env::var_os("HEARTH_NO_AUDIO").is_none(),
    };
    let forced_theme = match std::env::var("HEARTH_THEME").as_deref() {
        Ok("light") => Some(ThemeMode::Light),
        Ok("dark") => Some(ThemeMode::Dark),
        _ => None,
    };
    #[cfg(windows)]
    register_url_scheme();
    // Hand the invite to the app already open on this profile, if any. It
    // may be starting: then the profile is taken and its listener not up
    // yet, so ask it again for a moment.
    let data_dir = cfg.data_dir.clone();
    if instance::forward(&data_dir, &msg) {
        return;
    }
    let client = match hearth_client::start(cfg) {
        Ok(c) => c,
        Err(e) => {
            for _ in 0..20 {
                std::thread::sleep(Duration::from_millis(100));
                if instance::forward(&data_dir, &msg) {
                    return;
                }
            }
            eprintln!("Hearth: could not start: {e:#}");
            std::process::exit(1);
        }
    };
    if let Some(i) = invite {
        client.send(Command::AcceptInvite(i));
    }
    // Links opened while the app runs: forwarded by later launches, or
    // given by macOS, which opens them in the running app
    let (links, opened) = async_channel::unbounded::<String>();
    let tx = links.clone();
    if let Err(e) = instance::serve(&data_dir, move |m| {
        let _ = tx.try_send(m);
    }) {
        tracing::warn!("links opened later will start another app: {e}");
    }

    let app = gpui_platform::application().with_assets(hearth_app::Assets);
    app.on_open_urls(move |urls| {
        for u in urls {
            let _ = links.try_send(u);
        }
    });
    app.run(move |cx: &mut App| {
        hearth_app::init(cx);
        let bounds = Bounds::centered(None, size(px(1200.), px(760.)), cx);
        let client2 = client.clone();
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
            move |window, cx| hearth_app::main_view(client2, forced_theme, window, cx),
        );
        let c = client.clone();
        cx.spawn(async move |cx| {
            let window = match window.await {
                Ok(w) => w,
                Err(e) => {
                    eprintln!("Hearth: could not open the window: {e:#}");
                    std::process::exit(1);
                }
            };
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
        let c = client.clone();
        cx.on_window_closed(move |cx, _| {
            c.send(Command::Shutdown);
            cx.quit();
        })
        .detach();
        let c = client.clone();
        // GPUI gives quit handlers 200 ms, too short to be sure of the
        // final save: wait for the client here, which keeps the window up
        // a moment at most
        cx.on_app_quit(move |_| {
            if !c.stop(Duration::from_secs(3)) {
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
