//! Hearth desktop client (GPUI + gpui-component, GPU-rendered).

use gpui::{App, Bounds, TitlebarOptions, WindowBounds, WindowOptions, px, size};
use hearth_app::ThemeMode;
use hearth_client::{ClientConfig, Command, Invite};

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
    let client = match hearth_client::start(cfg) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Hearth: could not start: {e:#}");
            std::process::exit(1);
        }
    };
    if let Some(i) = invite {
        client.send(Command::AcceptInvite(i));
    }

    gpui_platform::application()
        .with_assets(hearth_app::Assets)
        .run(move |cx: &mut App| {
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
            cx.spawn(async move |_| {
                if let Err(e) = window.await {
                    eprintln!("Hearth: could not open the window: {e:#}");
                    std::process::exit(1);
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
                if !c.stop(std::time::Duration::from_secs(3)) {
                    eprintln!("Hearth: the client did not stop within 3 s");
                }
                async {}
            })
            .detach();
            cx.activate(true);
        });
}
