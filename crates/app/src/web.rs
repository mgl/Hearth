//! Browser entry point. The page URL configures the client:
//! `?relay=host:port&pins=<sha256 hex>,<sha256 hex>&profile=<name>[&lang=<tag>][&audio=0][&debug=1]`.
//! Without `pins`, the relay must present a Web PKI certificate for `host`.
//! Without `relay`, it is the one the page names, or the one the person types.
//! After a `#`, what an invite link says: `#add/...` or `#join/...`.

use gpui::{App, Task, WindowOptions};
use gpui_platform_web::{CanvasFontFallback, WebBackendPreference, WebPlatform};
use hearth_client::{ClientConfig, ClientHandle, Command, Profiles};
use std::cell::RefCell;
use std::rc::Rc;
use wasm_bindgen::prelude::*;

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
}

/// The relay this page is for: the URL's `?relay=`, else the one the page
/// names (`hearth-web serve --relay`), else this host. `None` when the page
/// names an empty one: it serves people of any relay, who type theirs.
pub fn relay() -> Option<String> {
    let given = query("relay").filter(|r| !r.is_empty());
    let window = web_sys::window()?;
    match given.or_else(|| meta(&window, "hearth-relay")) {
        Some(relay) => Some(relay).filter(|r| !r.is_empty()),
        None => {
            let host = window.location().hostname().unwrap_or_default();
            Some(format!("{host}:7443"))
        }
    }
}

/// The invite link that the address of the page holds, which it then no longer
/// does: it would be followed again when the page is loaded again, and stay in
/// the browser's history.
fn take_link() -> Option<String> {
    let window = web_sys::window()?;
    let location = window.location();
    let said = location.hash().ok()?;
    let link = format!("hearth://{}", said.strip_prefix('#')?);
    let page = location.pathname().ok()? + &location.search().ok()?;
    let history = window.history().ok()?;
    if let Err(e) = history.replace_state_with_url(&JsValue::NULL, "", Some(&page)) {
        tracing::warn!("the invite link stays in the address: {e:?}");
    }
    Some(link)
}

/// The link the page was opened with, and those opened later in its tab.
fn links() -> async_channel::Receiver<String> {
    use wasm_bindgen::JsCast;
    let (sender, links) = async_channel::unbounded();
    let take = move || {
        if let Some(link) = take_link() {
            let _ = sender.try_send(link);
        }
    };
    take();
    let changed = Closure::<dyn FnMut()>::new(take);
    if let Some(w) = web_sys::window() {
        let _ = w.add_event_listener_with_callback("hashchange", changed.as_ref().unchecked_ref());
    }
    changed.forget(); // as long as the page
    links
}

fn config() -> Result<ClientConfig, String> {
    let window = web_sys::window().ok_or("no window")?;
    let search = window.location().search().map_err(|_| "no location")?;
    let params = web_sys::UrlSearchParams::new_with_str(&search).map_err(|_| "bad query")?;
    let pins = params.get("pins").filter(|p| !p.is_empty());
    let server = relay().map(|relay| match pins {
        Some(pins) => format!("{relay}#{pins}"),
        None => relay,
    });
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
                if f.size() > hearth_client::MAX_IN_MEMORY as f64 {
                    let max = hearth_client::MAX_IN_MEMORY >> 20;
                    return Err(format!(
                        "{} is over {max} MiB, which only the app for computers sends",
                        f.name()
                    ));
                }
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

/// Ask the browser not to erase the profile when it runs out of room: some do
/// so without a word, and some ask the user.
pub fn keep_profile() {
    let asked = web_sys::window().map(|w| w.navigator().storage().persist());
    let Some(Ok(asked)) = asked else { return };
    wasm_bindgen_futures::spawn_local(async move {
        let kept = wasm_bindgen_futures::JsFuture::from(asked).await;
        let kept = kept.is_ok_and(|k| k.is_truthy());
        tracing::info!("the browser may erase the profile to make room: {}", !kept);
    });
}

/// Start over, with the profile as it is now saved.
pub fn reload() {
    if let Some(w) = web_sys::window() {
        let _ = w.location().reload();
    }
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
    // Chinese, Japanese and Korean come from the browser's fonts: those of
    // the page have none, and would weigh megabytes
    let platform = WebPlatform::new_with_backend_and_font_fallback(
        false,
        WebBackendPreference::Auto,
        CanvasFontFallback::EmojiAndCjk,
    );
    gpui::Application::with_platform(Rc::new(platform))
        .with_assets(crate::Assets)
        .run(move |cx: &mut App| {
            crate::init(query("lang"), cx);
            // the core runs in a Web Worker: this thread only draws
            let root = cfg
                .as_ref()
                .map_or_else(|_| "default".into(), |c| c.data_dir.clone());
            let profiles = Profiles::new(root);
            let all = profiles.clone();
            let start: crate::Starter = Rc::new(move |profile, passphrase, cx| {
                let cfg = cfg.clone().map(|cfg| ClientConfig {
                    passphrase,
                    data_dir: all.path(profile),
                    // the page's relay is for the first profile
                    server: cfg.server.filter(|_| profile.is_empty()),
                    ..cfg
                });
                match cfg {
                    Ok(cfg) => cx.spawn(async move |_| {
                        hearth_client::start_remote(cfg, debug)
                            .await
                            .map_err(|e| format!("{e:#}"))
                    }),
                    Err(e) => Task::ready(Err(e)),
                }
            });
            let on_start: crate::OnStart = Rc::new(RefCell::new(
                |_: &str, client: &ClientHandle, cx: &mut App| {
                    let client = client.clone();
                    cx.on_app_quit(move |_| {
                        client.send(Command::Shutdown);
                        async {}
                    })
                    .detach();
                },
            ));
            let launch = crate::Launch {
                profiles,
                start,
                on_start,
                passphrase: None,
                theme: None,
                links: links(),
            };
            let opened = cx.open_window(WindowOptions::default(), move |window, cx| {
                crate::main_view(launch, window, cx)
            });
            cx.spawn(async move |_| {
                if let Err(e) = opened.await {
                    tracing::error!("hearth: cannot open the window: {e:#}");
                }
            })
            .detach();
        });
}
