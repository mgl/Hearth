//! A video of the call in a window of its own (desktop): to read a screen
//! that someone shares while writing in the conversation, or on another
//! display.

use super::*;
use crate::frame::has_title_bar;
use gpui::WeakEntity;
use gpui::{
    AnyWindowHandle, Bounds, ObjectFit, TitlebarOptions, WindowBounds, WindowDecorations,
    WindowOptions, img, size,
};
use gpui_component::{Root, TitleBar};

/// Where such a window opens: about half of a common display.
const WIDTH: f32 = 960.;
const HEIGHT: f32 = 574.; // a wide picture, under the title bar

/// The content of such a window.
pub(super) struct Detached {
    app: WeakEntity<HearthApp>,
    of: Shown,
    focus: FocusHandle,
}

/// One that is open, or about to.
pub(super) struct Open {
    view: Entity<Detached>,
    window: Option<AnyWindowHandle>,
}

impl Open {
    pub(super) fn draw(&self, cx: &mut App) {
        self.view.update(cx, |_, cx| cx.notify());
    }

    pub(super) fn close(self, cx: &mut App) {
        let Some(window) = self.window else { return };
        // it may be the window that asks
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, _| window.remove_window());
        });
    }
}

fn options(title: SharedString, cx: &App) -> WindowOptions {
    let bounds = Bounds::centered(None, size(px(WIDTH), px(HEIGHT)), cx);
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some(title),
            ..TitleBar::title_bar_options()
        }),
        window_decorations: Some(WindowDecorations::Client),
        window_min_size: Some(size(px(240.), px(160.))),
        app_id: Some("app.hearth.Hearth".into()),
        ..TitleBar::window_options()
    }
}

impl HearthApp {
    /// Show a video in a window of its own, until that is closed.
    pub(super) fn detach(&mut self, of: Shown, cx: &mut Context<Self>) {
        if self.stage.detached.contains_key(&of) {
            return;
        }
        let app = cx.entity();
        let view = cx.new(|cx| {
            cx.observe(&app, |_, _, cx| cx.notify()).detach();
            Detached {
                app: app.downgrade(),
                of,
                focus: cx.focus_handle(),
            }
        });
        let (content, app) = (view.clone(), cx.entity());
        let options = options(self.video_name(&of), cx);
        let opened = cx.open_window(options, move |window, cx| {
            content.update(cx, |this, cx| {
                window.focus(&this.focus, cx);
                // locked, for example
                cx.observe_release_in(&app, window, |_, _, window, _| window.remove_window())
                    .detach();
            });
            cx.new(|cx| Root::new(content, window, cx))
        });
        self.stage.detached.insert(of, Open { view, window: None });
        self.stage.leave_room(&self.on_stage());
        cx.spawn(async move |this, cx| {
            let window = opened.await;
            let _ = this.update(cx, |this, cx| match window {
                Ok(window) => match this.stage.detached.get_mut(&of) {
                    Some(open) => {
                        open.window = Some(window.into());
                        let id = window.window_id();
                        let app = cx.weak_entity();
                        cx.on_window_closed(move |cx, closed| {
                            if closed == id {
                                let _ = app.update(cx, |this, cx| this.reattach(of, cx));
                            }
                        })
                        .detach();
                    }
                    // the video ended in between
                    None => {
                        let _ = window.update(cx, |_, window, _| window.remove_window());
                    }
                },
                Err(e) => {
                    tracing::warn!("could not open a window for a video: {e:#}");
                    this.reattach(of, cx);
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Back above the conversation.
    fn reattach(&mut self, of: Shown, cx: &mut Context<Self>) {
        self.stage.detached.remove(&of);
        cx.notify();
    }
}

impl Render for Detached {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Pal::of(cx);
        let Some(app) = self.app.upgrade() else {
            return div().into_any_element();
        };
        let app = app.read(cx);
        let name = app.video_name(&self.of);
        let (picture, note, dim) = app.picture_of_video(&self.of);
        let white = gpui::white();
        let whole = window.is_fullscreen();
        let bar = TitleBar::new()
            .bg(p.side)
            .text_color(p.side_fg)
            .border_color(p.side_border)
            .child(div().text_sm().truncate().child(name.clone()));
        let present = |this: &mut Self, cx: &mut Context<Self>| {
            let _ = this.app.update(cx, |app, _| app.present());
        };
        v_flex()
            .size_full()
            .bg(gpui::black())
            .track_focus(&self.focus)
            .on_mouse_move(cx.listener(move |this, _, _, cx| present(this, cx)))
            .on_key_down(
                cx.listener(move |this, e: &gpui::KeyDownEvent, window, cx| {
                    present(this, cx);
                    match e.keystroke.key.as_str() {
                        "escape" if window.is_fullscreen() => window.toggle_fullscreen(),
                        "f11" => window.toggle_fullscreen(),
                        _ => _ = this.app.update(cx, |app, cx| app.talk_key_down(e, cx)),
                    }
                }),
            )
            .on_key_up(cx.listener(|this, e, _, cx| {
                let _ = this.app.update(cx, |app, cx| app.talk_key_up(e, cx));
            }))
            .when(has_title_bar(window), |d| d.child(bar))
            .child(
                div()
                    .id("video")
                    .role(Role::Image)
                    .aria_label(name)
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .on_click(|e: &ClickEvent, window, _| {
                        if e.click_count() == 2 {
                            window.toggle_fullscreen();
                        }
                    })
                    .children(picture.map(|i| {
                        img(i)
                            .absolute()
                            .inset_0()
                            .size_full()
                            .object_fit(ObjectFit::Contain)
                            .when(dim, |d| d.opacity(0.4))
                    }))
                    .children(note.map(|note| {
                        v_flex()
                            .absolute()
                            .inset_0()
                            .items_center()
                            .justify_center()
                            .p_2()
                            .text_color(white)
                            .child(said(note))
                    }))
                    .child(
                        div().absolute().bottom_2().right_2().child(
                            Button::new("full-screen")
                                .icon(if whole { I::Minimize } else { I::Maximize })
                                .small()
                                .tooltip(if whole {
                                    t!("Leave full screen (Esc)")
                                } else {
                                    t!("Full screen (F11)")
                                })
                                .on_click(|_: &ClickEvent, window, _| window.toggle_fullscreen()),
                        ),
                    ),
            )
            .into_any_element()
    }
}
