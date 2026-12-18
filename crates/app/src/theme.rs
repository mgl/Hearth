//! Neutral light/dark theme following the OS appearance (the component
//! library's own palette), with a few density tweaks for a chat client.

use gpui::{App, Window, px};
use gpui_component::{Theme, ThemeMode};

fn apply_tweaks(cx: &mut App) {
    let t = Theme::global_mut(cx);
    t.font_size = px(15.);
    t.radius = px(8.);
    t.radius_lg = px(12.);
    t.shadow = true;
    // the browser has no system fonts for GPUI: use the embedded ones
    #[cfg(target_arch = "wasm32")]
    {
        t.font_family = "Inter Variable".into();
        t.mono_font_family = "Fira Mono".into();
    }
}

/// Apply the theme for the window's current appearance and follow changes.
pub fn follow_system(window: &mut Window, cx: &mut App) {
    Theme::sync_system_appearance(Some(window), cx);
    apply_tweaks(cx);
    window
        .observe_window_appearance(|window, cx| {
            Theme::sync_system_appearance(Some(window), cx);
            apply_tweaks(cx);
            window.refresh();
        })
        .detach();
}

/// Force a mode (used by `HEARTH_THEME=light|dark`).
pub fn force(mode: ThemeMode, window: &mut Window, cx: &mut App) {
    Theme::change(mode, Some(window), cx);
    apply_tweaks(cx);
}
