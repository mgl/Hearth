//! Hearth desktop client (GPUI + gpui-component, GPU-rendered).

mod app;
mod assets;
mod theme;

use gpui::{App, AppContext, Bounds, TitlebarOptions, WindowBounds, WindowOptions, px, size};
use gpui_component::{Root, ThemeMode};
use hearth_client::{ClientConfig, Command};

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "warn,hearth=info".into()),
        )
        .init();
    let server = std::env::args()
        .nth(1)
        .or_else(|| std::env::var("HEARTH_SERVER").ok())
        .unwrap_or_else(|| "127.0.0.1:7443".into());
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
            eprintln!("Hearth: impossible de démarrer : {e:#}");
            std::process::exit(1);
        }
    };

    gpui_platform::application()
        .with_assets(assets::Assets)
        .run(move |cx: &mut App| {
            gpui_component::init(cx);
            app::bind_keys(cx);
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
                    ..Default::default()
                },
                move |window, cx| {
                    match forced_theme {
                        Some(mode) => theme::force(mode, window, cx),
                        None => theme::follow_system(window, cx),
                    }
                    let view = cx.new(|cx| app::HearthApp::new(client2, window, cx));
                    cx.new(|cx| Root::new(view, window, cx))
                },
            );
            cx.spawn(async move |_| {
                if let Err(e) = window.await {
                    eprintln!("Hearth: impossible d'ouvrir la fenêtre : {e:#}");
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
            cx.on_app_quit(move |cx| {
                c.send(Command::Shutdown);
                let timer = cx
                    .background_executor()
                    .timer(std::time::Duration::from_millis(300));
                async move { timer.await }
            })
            .detach();
            cx.activate(true);
        });
}
