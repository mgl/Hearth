//! Hearth user interface (GPUI + gpui-component), shared by the desktop
//! application and the browser build.

mod app;
mod assets;
mod theme;
#[cfg(target_arch = "wasm32")]
mod web;

pub use assets::Assets;
pub use gpui_component::ThemeMode;

use gpui::{App, AppContext, Entity, Window};
use gpui_component::Root;
use hearth_client::ClientHandle;

/// Global UI setup (components, fonts, key bindings).
pub fn init(cx: &mut App) {
    #[cfg(target_arch = "wasm32")]
    if let Err(e) = cx.text_system().add_fonts(assets::web_fonts()) {
        tracing::error!("fonts: {e:#}");
    }
    gpui_component::init(cx);
    app::bind_keys(cx);
}

/// Content of the main window.
pub fn main_view(
    client: ClientHandle,
    theme: Option<ThemeMode>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<Root> {
    match theme {
        Some(mode) => theme::force(mode, window, cx),
        None => theme::follow_system(window, cx),
    }
    let view = cx.new(|cx| app::HearthApp::new(client, window, cx));
    cx.new(|cx| Root::new(view, window, cx))
}
