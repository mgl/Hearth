//! Who calls, in a small window in the corner of the screen, on Windows. Its
//! own notifications go after a few seconds, while the call still rings, and
//! someone who turned them off would hear it without seeing who calls.
//! A click there counts as one on the notification it stands in for.

use super::*;
use crate::{background, notify, theme};
use gpui::{
    AnyWindowHandle, Bounds, Global, SystemNotification, SystemNotificationResponse, WindowBounds,
    WindowKind, WindowOptions, point, size,
};
use gpui_component::Root;
use std::time::{Duration, Instant};

const WIDTH: f32 = 360.;
const HEIGHT: f32 = 84.;
/// From the edges of the screen, and from another call.
const GAP: f32 = 16.;
/// A click that comes sooner was for what was there before.
const UNSEEN: Duration = Duration::from_millis(500);

/// The calls that ring, by the tag of their notification: the place of each
/// from the corner, and its window once open.
#[derive(Default)]
struct Cards(HashMap<SharedString, (usize, Option<AnyWindowHandle>)>);

impl Global for Cards {}

impl Cards {
    /// Give it the first place that is free.
    fn add(&mut self, tag: SharedString) -> usize {
        let taken = |i: &usize| self.0.values().any(|(at, _)| at == i);
        let place = (0..).find(|i| !taken(i)).unwrap_or_default();
        self.0.insert(tag, (place, None));
        place
    }
}

/// Whether calls are shown so now. Over a game, a film or slides, whether
/// anything shows is up to the system.
pub(super) fn shows() -> bool {
    cfg!(windows) && !hearth_client::desktop::is_full_screen()
}

fn bounds(screen: Bounds<Pixels>, below: usize) -> Bounds<Pixels> {
    let size = size(px(WIDTH), px(HEIGHT));
    let up = (HEIGHT + GAP) * below as f32;
    let corner = screen.bottom_right() - point(px(GAP), px(GAP + up));
    Bounds::new(corner - point(size.width, size.height), size)
}

pub(super) fn show(n: SystemNotification, cx: &App) {
    // its window opens once the one that closes is done
    cx.spawn(async move |cx| {
        let tag = n.tag.clone();
        let opened = cx.update(|cx| {
            close(&tag, cx);
            let below = cx.default_global::<Cards>().add(tag.clone());
            let screen = cx.primary_display().map(|d| d.visible_bounds());
            let options = WindowOptions {
                window_bounds: screen.map(|s| WindowBounds::Windowed(bounds(s, below))),
                titlebar: None,
                // what the user types goes on where it went
                focus: false,
                kind: WindowKind::PopUp,
                is_resizable: false,
                is_minimizable: false,
                app_id: Some("app.hearth.Hearth".into()),
                ..WindowOptions::default()
            };
            let n = n.clone();
            cx.open_window(options, move |window, cx| {
                theme::start(background::theme(cx), window, cx);
                let since = Instant::now();
                let card = cx.new(|_| Card { n, since });
                cx.new(|cx| Root::new(card, window, cx))
            })
        });
        let opened = opened.await;
        cx.update(|cx| match opened {
            Ok(window) => match cx.default_global::<Cards>().0.get_mut(&tag) {
                Some((_, card)) => *card = Some(window.into()),
                // answered in between
                None => _ = window.update(cx, |_, window, _| window.remove_window()),
            },
            Err(e) => {
                tracing::warn!("could not open a window for a call: {e:#}");
                if cx.default_global::<Cards>().0.remove(&tag).is_some() {
                    notify::show(n, cx);
                }
            }
        });
    })
    .detach();
}

fn close(tag: &str, cx: &mut App) {
    if let Some((_, Some(window))) = cx.default_global::<Cards>().0.remove(tag) {
        let _ = window.update(cx, |_, window, _| window.remove_window());
    }
}

/// The call no longer rings.
pub(super) fn dismiss(tag: SharedString, cx: &App) {
    // the click that asks for it comes from its window
    cx.spawn(async move |cx| cx.update(|cx| close(&tag, cx)))
        .detach();
}

/// The window of the app opens.
pub(crate) fn dismiss_all(cx: &mut App) {
    let tags: Vec<_> = cx.default_global::<Cards>().0.keys().cloned().collect();
    for tag in tags {
        dismiss(tag, cx);
    }
}

struct Card {
    n: SystemNotification,
    since: Instant,
}

impl Card {
    fn clicked(&self, action_id: Option<SharedString>, cx: &App) {
        if self.since.elapsed() < UNSEEN {
            return;
        }
        let tag = self.n.tag.clone();
        dismiss(tag.clone(), cx);
        notify::clicked(SystemNotificationResponse { tag, action_id });
    }
}

impl Render for Card {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Pal::of(cx);
        // none while the app is locked: only its window can answer. In the same
        // order as there
        let buttons = self.n.actions.iter().rev().map(|action| {
            let id = action.id.clone();
            let button = Button::new(id.clone()).tooltip(action.label.clone());
            let button = match &*id {
                "answer" => button.icon(I::Phone).success(),
                _ => button.icon(I::PhoneOff).danger(),
            };
            button.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                this.clicked(Some(id.clone()), cx)
            }))
        });
        let texts = v_flex()
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .truncate()
                    .child(self.n.title.clone()),
            )
            .child(small(self.n.body.clone(), p).truncate());
        h_flex()
            .id("call")
            .role(Role::AlertDialog)
            .aria_label(format!("{}: {}", self.n.body, self.n.title))
            .size_full()
            .p_4()
            .gap_3()
            .bg(p.popover)
            .text_color(p.fg)
            .border_1()
            .border_color(p.border)
            .cursor_pointer()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.clicked(None, cx)))
            .child(avatar(&self.n.title, 40.))
            .child(texts)
            .children(buttons)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_pile_up_from_the_corner_without_covering_one_another() {
        let screen = Bounds::new(point(px(0.), px(0.)), size(px(1920.), px(1040.)));
        let (first, second) = (bounds(screen, 0), bounds(screen, 1));
        assert_eq!(first.bottom_right(), point(px(1904.), px(1024.)));
        assert_eq!(second.bottom(), first.top() - px(GAP));
        assert_eq!(second.size, first.size);

        let mut cards = Cards::default();
        assert_eq!(["a", "b", "c"].map(|t| cards.add(t.into())), [0, 1, 2]);
        cards.0.remove("b");
        assert_eq!(["d", "e"].map(|t| cards.add(t.into())), [1, 3]);
    }
}
