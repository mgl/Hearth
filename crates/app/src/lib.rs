//! Hearth user interface (GPUI + gpui-component), shared by the desktop
//! application and the browser build.

mod app;
mod assets;
mod boot;
mod hotkey;
mod i18n;
mod notify;
mod theme;
#[cfg(not(target_arch = "wasm32"))]
mod updates;
#[cfg(target_arch = "wasm32")]
mod web;

pub use assets::Assets;
pub use boot::{OnStart, Starter};
pub use gpui_component::ThemeMode;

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
    cx.set_app_identity("app.hearth.Hearth", "Hearth");
    app::bind_keys(cx);
}

/// Content of the main window: opens the profile with `start`, asking for
/// its passphrase when `passphrase` does not open it, runs `on_start`, then
/// shows the app.
pub fn main_view(
    start: Starter,
    on_start: OnStart,
    passphrase: Option<String>,
    theme: Option<ThemeMode>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<Root> {
    match theme {
        Some(mode) => theme::force(mode, window, cx),
        None => theme::follow_system(window, cx),
    }
    let view = cx.new(|cx| boot::Boot::new(start, on_start, passphrase, window, cx));
    cx.new(|cx| Root::new(view, window, cx))
}
