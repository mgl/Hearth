//! The light and the dark theme (`assets/theme.json`), as the user chose or
//! as the system is.

use gpui::{App, Global, Window, px};
use gpui_component::{Theme, ThemeMode, ThemeRegistry, scroll::ScrollbarMode};
use hearth_client::Appearance;

/// The font of the interface where the system may have none: an embedded one.
/// Elsewhere, that of the system.
#[cfg(any(target_os = "linux", target_arch = "wasm32"))]
pub const SANS: &str = "Inter Variable";

/// The font of what is compared or copied: IDs, links, safety numbers.
pub const MONO: &str = if cfg!(target_os = "windows") {
    "Consolas"
} else if cfg!(target_os = "macos") {
    "Menlo"
} else {
    "Fira Mono" // embedded
};

/// What the window shows.
#[derive(Clone, Copy)]
struct Chosen {
    appearance: Appearance,
    /// The size of the texts, in percent.
    text_size: u8,
    /// Asked for at launch: what the profile says does not change it.
    forced: bool,
}

impl Default for Chosen {
    fn default() -> Self {
        Self {
            appearance: Appearance::default(),
            text_size: 100,
            forced: false,
        }
    }
}

impl Global for Chosen {}

fn apply_tweaks(cx: &mut App) {
    let size = cx.default_global::<Chosen>().text_size;
    // `update`, not `global_mut`: the scroll bars read a copy of the theme
    Theme::update(cx, |t| {
        t.font_size = px(16. * f32::from(size) / 100.);
        t.radius = px(8.);
        t.radius_lg = px(12.);
        t.shadow = true;
        // that there is more below has to show
        t.scrollbar_mode = ScrollbarMode::Always;
        #[cfg(any(target_os = "linux", target_arch = "wasm32"))]
        {
            t.font_family = SANS.into();
        }
        t.mono_font_family = MONO.into();
    });
}

fn apply(window: &mut Window, cx: &mut App) {
    match cx.default_global::<Chosen>().appearance {
        Appearance::System => Theme::sync_system_appearance(Some(window), cx),
        Appearance::Light => Theme::change(ThemeMode::Light, Some(window), cx),
        Appearance::Dark => Theme::change(ThemeMode::Dark, Some(window), cx),
    }
    apply_tweaks(cx);
    window.refresh();
}

/// Take our colors in the place of the component library's.
fn load(cx: &mut App) {
    let registry = ThemeRegistry::global_mut(cx);
    if let Err(e) = registry.load_themes_from_str(include_str!("../assets/theme.json")) {
        tracing::error!("theme: {e:#}");
        return;
    }
    let ours = |name| registry.themes().get(name).cloned();
    if let (Some(light), Some(dark)) = (ours("Hearth Light"), ours("Hearth Dark")) {
        let theme = Theme::global_mut(cx);
        theme.light_theme = light;
        theme.dark_theme = dark;
    }
}

/// A window opens: with what was chosen in the one before it, or else with
/// `forced` (`HEARTH_THEME=light|dark`), or as the system is. It follows the
/// changes of the system.
pub fn start(forced: Option<Appearance>, window: &mut Window, cx: &mut App) {
    if !cx.has_global::<Chosen>() {
        cx.set_global(Chosen {
            appearance: forced.unwrap_or_default(),
            forced: forced.is_some(),
            ..Chosen::default()
        });
        load(cx);
    }
    apply(window, cx);
    window.observe_window_appearance(apply).detach();
}

/// What the profile says, once it is open.
pub fn saved(appearance: Appearance, window: &mut Window, cx: &mut App) {
    if !cx.default_global::<Chosen>().forced {
        choose(appearance, window, cx);
    }
}

/// What the user picks.
pub fn choose(appearance: Appearance, window: &mut Window, cx: &mut App) {
    cx.default_global::<Chosen>().appearance = appearance;
    apply(window, cx);
}

/// Texts of this size, in percent.
pub fn size_texts(percent: u8, window: &mut Window, cx: &mut App) {
    cx.default_global::<Chosen>().text_size = percent;
    apply(window, cx);
}

/// What the window shows now.
pub fn chosen(cx: &App) -> Appearance {
    cx.try_global::<Chosen>()
        .copied()
        .unwrap_or_default()
        .appearance
}

#[cfg(test)]
mod tests {
    /// WCAG contrast of two `#rrggbb` colors.
    fn contrast(a: &str, b: &str) -> f32 {
        let luminance = |c: &str| {
            let part = |i: usize| {
                let v = f32::from(u8::from_str_radix(&c[i..i + 2], 16).unwrap()) / 255.;
                match v <= 0.04045 {
                    true => v / 12.92,
                    false => ((v + 0.055) / 1.055).powf(2.4),
                }
            };
            0.2126 * part(1) + 0.7152 * part(3) + 0.0722 * part(5)
        };
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn texts_can_be_read() {
        let file = include_str!("../assets/theme.json");
        let modes: Vec<_> = file.split("\"mode\"").skip(1).collect();
        assert_eq!(modes.len(), 2);
        for colors in modes {
            let color = |name: &str| {
                let at = colors.find(&format!("\"{name}\": \"")).expect(name) + name.len() + 5;
                &colors[at..at + 7]
            };
            for (text, on) in [
                ("foreground", "background"),
                ("foreground", "group_box.background"),
                ("muted.foreground", "background"),
                ("muted.foreground", "group_box.background"),
                ("muted.foreground", "sidebar.background"),
                ("sidebar.foreground", "sidebar.background"),
                ("sidebar.accent.foreground", "sidebar.accent.background"),
                ("primary.foreground", "primary.background"),
                ("secondary.foreground", "secondary.background"),
                ("danger.foreground", "danger.background"),
                ("success.foreground", "success.background"),
            ] {
                let c = contrast(color(text), color(on));
                assert!(c >= 4.5, "{text} on {on}: {c}");
            }
        }
    }
}
