//! Clos user interface (GPUI + gpui-component), shared by the desktop
//! application and the browser build.

mod app;
mod assets;
#[cfg(not(target_arch = "wasm32"))]
pub mod autostart;
#[cfg(not(target_arch = "wasm32"))]
mod background;
mod boot;
#[cfg(not(target_arch = "wasm32"))]
mod clouds;
#[cfg(not(target_arch = "wasm32"))]
mod daily;
mod frame;
mod hotkey;
mod i18n;
mod notify;
#[cfg(target_arch = "wasm32")]
mod page;
#[cfg(any(target_arch = "wasm32", test))]
mod steps;
mod theme;
#[cfg(not(target_arch = "wasm32"))]
mod tray;
#[cfg(not(target_arch = "wasm32"))]
pub mod uninstall;
#[cfg(not(target_arch = "wasm32"))]
mod updates;
#[cfg(target_arch = "wasm32")]
mod wake;
#[cfg(target_arch = "wasm32")]
mod web;

pub use assets::Assets;
#[cfg(not(target_arch = "wasm32"))]
pub use background::{Setup, run};
pub use boot::{OnStart, Starter};

use clos_client::{Appearance, Profiles};
use gpui::{App, AppContext, Entity, Window};
use gpui_component::Root;

rust_i18n::i18n!("locales", fallback = "en");

/// Global UI setup (language, components, fonts, key bindings). `language`
/// replaces that of the system.
pub fn init(language: Option<String>, cx: &mut App) {
    i18n::init(language);
    #[cfg(any(target_os = "linux", target_arch = "wasm32"))]
    if let Err(e) = cx.text_system().add_fonts(assets::fonts()) {
        tracing::error!("fonts: {e:#}");
    }
    gpui_component::init(cx);
    // notifications bear this name; Windows also wants an identifier
    cx.set_app_identity("app.clos.Clos", "Clos");
    app::bind_keys(cx);
}

/// The profile of the user that this app runs, among those they have.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod desk {
    use clos_client::desks::Desks;
    use std::sync::{Mutex, OnceLock};

    static HERE: OnceLock<(Desks, String)> = OnceLock::new();
    /// What the user calls it, which they may change.
    static NAME: Mutex<String> = Mutex::new(String::new());

    /// Once, as the app starts.
    pub fn set(all: Desks, id: String) {
        named(all.name(&id));
        let _ = HERE.set((all, id));
    }

    /// All of them and the id of this one: none in a test.
    pub(crate) fn here() -> Option<(Desks, String)> {
        HERE.get().cloned()
    }

    pub(crate) fn named(name: String) {
        *NAME.lock().unwrap() = name;
    }

    pub(crate) fn name() -> String {
        NAME.lock().unwrap().clone()
    }
}

/// The profile that this app runs, among `all` those of the user: to call
/// before [`run`].
#[cfg(not(target_arch = "wasm32"))]
pub fn set_desk(all: clos_client::desks::Desks, id: String) {
    desk::set(all, id);
}

/// What the window and the icon are called: the app, and the profile when the
/// user named it, to tell two windows apart.
pub fn title() -> String {
    #[cfg(not(target_arch = "wasm32"))]
    if let name = desk::name()
        && !name.is_empty()
    {
        return format!("Clos · {name}");
    }
    "Clos".into()
}

/// Whether the person chooses the relay. In a browser, the page can be that of
/// one relay.
fn asks_relay() -> bool {
    #[cfg(target_arch = "wasm32")]
    return web::relay().is_none();
    #[cfg(not(target_arch = "wasm32"))]
    true
}

/// Whether the screen can be shared: the browsers of phones cannot.
fn shares_screen() -> bool {
    #[cfg(target_arch = "wasm32")]
    return page::shares_screen();
    #[cfg(not(target_arch = "wasm32"))]
    true
}

/// Whether a finger is what points: a phone or a tablet, in its browser.
fn on_touch_screen() -> bool {
    #[cfg(target_arch = "wasm32")]
    return page::on_touch_screen();
    #[cfg(not(target_arch = "wasm32"))]
    false
}

/// What the main window opens with.
#[derive(Clone)]
pub struct Launch {
    pub profiles: Profiles,
    pub start: Starter,
    pub on_start: OnStart,
    /// Of the profiles, unless they have another.
    pub passphrase: Option<String>,
    pub theme: Option<Appearance>,
    /// Links to follow, as they are opened; an empty one only shows the
    /// window.
    pub links: async_channel::Receiver<String>,
}

/// Content of the main window: opens the profile of each relay with
/// [`Launch::start`], asking for the passphrase when it is not known, runs
/// [`Launch::on_start`], then shows the app.
#[cfg(target_arch = "wasm32")]
fn main_view(launch: Launch, window: &mut Window, cx: &mut App) -> Entity<Root> {
    theme::start(launch.theme, window, cx);
    let view = cx.new(|cx| app::Relays::new(launch, window, cx));
    framed(view, window, cx)
}

fn framed(view: Entity<app::Relays>, window: &mut Window, cx: &mut App) -> Entity<Root> {
    let frame = cx.new(|_| frame::Frame::new(view));
    cx.new(|cx| Root::new(frame, window, cx))
}
