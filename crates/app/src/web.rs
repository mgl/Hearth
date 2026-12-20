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
        server: Some(server),
        data_dir: profile.into(),
        passphrase: None,
        // `?audio=0`: calls without microphone or sound (text only)
        audio: params.get("audio").as_deref() != Some("0"),
    })
}

/// Ask the user for files with the browser's picker. The picker opens now,
/// and the future resolves with the chosen files' names and contents (empty
/// when cancelled). Call it in a click handler, not from a task it spawns:
/// browsers open pickers only while the click is recent, and a task can run
/// much later when the page is busy.
pub fn pick_files() -> impl std::future::Future<Output = Result<Vec<(String, Vec<u8>)>, String>> {
    let opened = open_picker();
    async move {
        let (input, closed) = opened?;
        let _ = closed.await;
        let mut out = Vec::new();
        if let Some(files) = input.files() {
            for i in 0..files.length() {
                let Some(f) = files.get(i) else { continue };
                let buf = wasm_bindgen_futures::JsFuture::from(f.array_buffer())
                    .await
                    .map_err(|e| format!("{e:?}"))?;
                out.push((f.name(), js_sys::Uint8Array::new(&buf).to_vec()));
            }
        }
        Ok(out)
    }
}

/// Open the picker; the receiver completes when it closes.
fn open_picker() -> Result<
    (
        web_sys::HtmlInputElement,
        futures_channel::oneshot::Receiver<()>,
    ),
    String,
> {
    use wasm_bindgen::JsCast;
    let err = |e: JsValue| format!("{e:?}");
    let doc = web_sys::window()
        .and_then(|w| w.document())
        .ok_or("no document")?;
    let input: web_sys::HtmlInputElement = doc
        .create_element("input")
        .map_err(err)?
        .dyn_into()
        .map_err(|_| "not an input")?;
    input.set_type("file");
    input.set_multiple(true);
    let (tx, rx) = futures_channel::oneshot::channel::<()>();
    let tx = std::rc::Rc::new(std::cell::RefCell::new(Some(tx)));
    for ev in ["change", "cancel"] {
        let tx = tx.clone();
        let cb = Closure::once_into_js(move |_: web_sys::Event| {
            if let Some(tx) = tx.borrow_mut().take() {
                let _ = tx.send(());
            }
        });
        let opts = web_sys::AddEventListenerOptions::new();
        opts.set_once(true);
        input
            .add_event_listener_with_callback_and_add_event_listener_options(
                ev,
                cb.unchecked_ref(),
                &opts,
            )
            .map_err(err)?;
    }
    input.click();
    Ok((input, rx))
}

/// Hand a file to the browser's downloads.
pub fn download(name: &str, data: &[u8], mime: &str) -> Result<(), String> {
    use wasm_bindgen::JsCast;
    let err = |e: JsValue| format!("{e:?}");
    let doc = web_sys::window()
        .and_then(|w| w.document())
        .ok_or("no document")?;
    let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(data));
    let opts = web_sys::BlobPropertyBag::new();
    opts.set_type(mime);
    let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &opts).map_err(err)?;
    let url = web_sys::Url::create_object_url_with_blob(&blob).map_err(err)?;
    let a: web_sys::HtmlAnchorElement = doc
        .create_element("a")
        .map_err(err)?
        .dyn_into()
        .map_err(|_| "not an anchor")?;
    a.set_href(&url);
    a.set_download(name);
    a.click();
    // the download has started from the URL; release it once it is read
    let cb = Closure::once_into_js(move || {
        let _ = web_sys::Url::revoke_object_url(&url);
    });
    if let Some(w) = web_sys::window() {
        let _ = w.set_timeout_with_callback_and_timeout_and_arguments_0(cb.unchecked_ref(), 60_000);
    }
    Ok(())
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
