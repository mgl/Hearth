//! The window around the app: its title bar, in the app's colors, in the
//! place of the system's.

use crate::{app::Relays, assets};
use gpui::{Context, Decorations, Entity, MouseButton, Window, deferred, div, prelude::*, px, svg};
use gpui_component::{ActiveTheme, TitleBar, h_flex, v_flex};

/// Above the dialogs, which cover the window: it can be moved and closed
/// while one is open.
pub(crate) const ABOVE_DIALOGS: usize = usize::MAX;

pub struct Frame {
    content: Entity<Relays>,
}

impl Frame {
    pub fn new(content: Entity<Relays>) -> Self {
        Self { content }
    }
}

/// Not in a browser, nor in full screen, nor where the desktop insists on
/// its own title bar (tiling ones on Linux, which may show none).
pub fn has_title_bar(window: &Window) -> bool {
    let system = cfg!(target_os = "linux") && window.window_decorations() == Decorations::Server;
    !cfg!(target_arch = "wasm32") && !window.is_fullscreen() && !system
}

impl Render for Frame {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        let (bg, fg, border) = (t.sidebar, t.sidebar_foreground, t.sidebar_border);
        let title = h_flex()
            .gap_2()
            .text_sm()
            .child(
                svg()
                    .path(assets::LOGO)
                    .size(px(20.))
                    .flex_none()
                    .text_color(fg),
            )
            .child(div().min_w_0().truncate().child(crate::title()));
        let bar = TitleBar::new()
            .bg(bg)
            .text_color(fg)
            .border_color(border)
            .child(title);
        #[cfg(target_os = "linux")]
        let bar = bar.on_close_window(|_, window, cx| crate::background::close(window, cx));
        v_flex()
            .size_full()
            .when(has_title_bar(window), |d| {
                let bar = div().occlude().child(bar);
                // A press there is not one beside the dialog, which closes
                // it: gpui-component sees to it, but forgets the shadow
                // around the window. Not on Windows, whose own handling of
                // the bar and its buttons waits for the same event.
                let bar = bar.when(cfg!(target_os = "linux"), |d| {
                    d.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                });
                d.child(deferred(bar).with_priority(ABOVE_DIALOGS))
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(self.content.clone()),
            )
    }
}
