//! Browser entry point. The page URL configures the client:
//! `?relay=host:port&pins=<sha256 hex>,<sha256 hex>&profile=<name>[&audio=0][&debug=1]`.
//! Without `pins`, the relay must present a Web PKI certificate for `host`.

use gpui::{
    AnyView, App, AppContext, Context, IntoElement, ParentElement, Render, Styled, Window,
    WindowOptions, div,
};
use gpui_component::ActiveTheme;
use hearth_client::{ClientConfig, Command};
use wasm_bindgen::prelude::*;

/// Window content while the client starts: a status line, then the app.
struct Boot {
    status: String,
    app: Option<AnyView>,
}

impl Render for Boot {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(app) = &self.app {
            return div().size_full().child(app.clone());
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .bg(cx.theme().background)
            .text_color(cx.theme().muted_foreground)
            .child(self.status.clone())
    }
}

fn query(name: &str) -> Option<String> {
    let search = web_sys::window()?.location().search().ok()?;
    web_sys::UrlSearchParams::new_with_str(&search)
        .ok()?
        .get(name)
}

/// `content` of the page's `<meta name="...">`, if any.
fn meta(window: &web_sys::Window, name: &str) -> Option<String> {
    window
        .document()?
        .query_selector(&format!("meta[name=\"{name}\"]"))
        .ok()??
        .get_attribute("content")
        .filter(|c| !c.is_empty())
}

fn config() -> Result<ClientConfig, String> {
    let window = web_sys::window().ok_or("no window")?;
    let search = window.location().search().map_err(|_| "no location")?;
    let params = web_sys::UrlSearchParams::new_with_str(&search).map_err(|_| "bad query")?;
    // the URL's ?relay=, else the one the server named in the page
    // (`hearth-web serve --relay`), else this host
    let relay = params
        .get("relay")
        .or_else(|| meta(&window, "hearth-relay"))
        .unwrap_or_else(|| {
            let host = window.location().hostname().unwrap_or_default();
            format!("{host}:7443")
        });
    let server = match params.get("pins").filter(|p| !p.is_empty()) {
        Some(pins) => format!("{relay}#{pins}"),
        None => relay,
    };
    let profile = params
        .get("profile")
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| "default".into());
    Ok(ClientConfig {
        server,
        data_dir: profile.into(),
        passphrase: None,
        // `?audio=0`: calls without microphone or sound (text only)
        audio: params.get("audio").as_deref() != Some("0"),
    })
}

#[wasm_bindgen(start)]
pub fn start() {
    gpui_platform::web_init();
    // `?debug=1`: debug logs in the console, release build included
    // (connection, storage, and per-second voice statistics)
    let debug = query("debug").as_deref() == Some("1");
    if debug {
        log::set_max_level(log::LevelFilter::Debug);
    }
    let cfg = config();
    gpui_platform::single_threaded_web()
        .with_assets(crate::Assets)
        .run(move |cx: &mut App| {
            crate::init(cx);
            let boot = cx.new(|_| Boot {
                status: "Opening profile…".into(),
                app: None,
            });
            let b = boot.clone();
            let window = cx.open_window(WindowOptions::default(), move |window, cx| {
                crate::theme::follow_system(window, cx);
                cx.new(|cx| gpui_component::Root::new(b, window, cx))
            });
            cx.spawn(async move |cx| {
                let window = match window.await {
                    Ok(w) => w,
                    Err(e) => {
                        tracing::error!("hearth: cannot open the window: {e:#}");
                        return;
                    }
                };
                let started = match cfg {
                    // the core runs in a Web Worker: this thread only draws
                    Ok(cfg) => hearth_client::start_remote(cfg, debug)
                        .await
                        .map_err(|e| format!("{e:#}")),
                    Err(e) => Err(e),
                };
                let _ = window.update(cx, move |_, window, cx| match started {
                    Ok(client) => {
                        let c = client.clone();
                        let app = cx.new(|cx| crate::app::HearthApp::new(c, window, cx));
                        boot.update(cx, |b, cx| {
                            b.app = Some(app.into());
                            cx.notify();
                        });
                        cx.on_app_quit(move |_, _| {
                            client.send(Command::Shutdown);
                            async {}
                        })
                        .detach();
                    }
                    Err(e) => {
                        tracing::error!("hearth: {e}");
                        boot.update(cx, |b, cx| {
                            b.status = format!("Hearth could not start: {e}");
                            cx.notify();
                        });
                    }
                });
            })
            .detach();
        });
}
