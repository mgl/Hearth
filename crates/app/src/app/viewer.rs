//! A picture of the conversation, over the whole window: made larger, moved,
//! and from one to the next.

use super::files::Picture;
use super::moving::Moving;
use super::*;
use gpui::{
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Point, ScrollEvent, Size, point,
};
use gpui_component::TITLE_BAR_HEIGHT;

/// Kept free around a picture that fits, for the buttons.
const MARGIN: f32 = 56.;
/// The buttons above it.
const BAR: f32 = 48.;
/// How much larger than itself a picture can be.
const LARGEST: f32 = 8.;
/// What a click or a key changes.
const STEP: f32 = 1.5;
/// A press that moves less is a click.
const STILL: f32 = 4.;

/// How a picture is placed in a room.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Place {
    /// Of the picture, at its own size.
    picture: Size<f32>,
    room: Size<f32>,
    /// `None` while it fits the room.
    zoom: Option<f32>,
    /// From the center of the room to its own.
    off: Point<f32>,
}

impl Place {
    fn new((w, h): (u32, u32), room: Size<f32>) -> Self {
        Self {
            picture: gpui::size(w.max(1) as f32, h.max(1) as f32),
            room,
            zoom: None,
            off: Point::default(),
        }
    }

    /// The scale at which it is seen whole; a small one is not enlarged.
    fn fit(&self) -> f32 {
        let part = |room: f32, side: f32| (room - 2. * MARGIN).max(40.) / side;
        let width = part(self.room.width + MARGIN, self.picture.width);
        width
            .min(part(self.room.height, self.picture.height))
            .min(1.)
    }

    fn scale(&self) -> f32 {
        self.zoom.unwrap_or_else(|| self.fit())
    }

    fn size(&self) -> Size<f32> {
        self.picture.map(|side| side * self.scale())
    }

    /// Its top left corner.
    fn corner(&self) -> Point<f32> {
        let size = self.size();
        point(
            (self.room.width - size.width) / 2. + self.off.x,
            (self.room.height - size.height) / 2. + self.off.y,
        )
    }

    fn contains(&self, at: Point<f32>) -> bool {
        let (corner, size) = (self.corner(), self.size());
        (corner.x..corner.x + size.width).contains(&at.x)
            && (corner.y..corner.y + size.height).contains(&at.y)
    }

    /// `by` times larger; what is at `at` stays there.
    fn zoom(&mut self, by: f32, at: Point<f32>) {
        let (fit, old) = (self.fit(), self.scale());
        let new = (old * by).min(LARGEST);
        if new <= fit {
            (self.zoom, self.off) = (None, Point::default());
            return;
        }
        self.zoom = Some(new);
        let from = point(at.x - self.room.width / 2., at.y - self.room.height / 2.);
        let keep = |from: f32, off: f32| from - (from - off) * new / old;
        self.go(point(keep(from.x, self.off.x), keep(from.y, self.off.y)));
    }

    /// Move it, without leaving an empty side when it is larger than the room.
    fn go(&mut self, off: Point<f32>) {
        let size = self.size();
        let hold = |off: f32, side: f32, room: f32| {
            let most = ((side - room) / 2.).max(0.);
            off.clamp(-most, most)
        };
        self.off = point(
            hold(off.x, size.width, self.room.width),
            hold(off.y, size.height, self.room.height),
        );
    }
}

/// A press on the picture.
struct Press {
    at: Point<f32>,
    /// Where the picture was.
    off: Point<f32>,
    moved: bool,
}

/// The picture on screen.
pub(super) struct Viewer {
    pub(super) id: MsgId,
    picture: Shown,
    place: Place,
    press: Option<Press>,
    pub(super) focus: FocusHandle,
}

enum Shown {
    Film(Entity<media::Media>),
    Still(Arc<gpui::Image>),
    Moving(Entity<Moving>),
}

/// What there is between the title bar, the relays and the edges of the
/// window.
fn room(window: &Window, relay_bar: bool) -> gpui::Bounds<Pixels> {
    let (around, covered) = (window_paddings(window), covered(window));
    let mut room = gpui::Bounds::from_corners(
        point(around.left + covered.left, around.top + covered.top),
        point(
            window.viewport_size().width - around.right - covered.right,
            window.viewport_size().height - around.bottom - covered.bottom,
        ),
    );
    if crate::frame::has_title_bar(window) {
        room.origin.y += TITLE_BAR_HEIGHT;
        room.size.height -= TITLE_BAR_HEIGHT;
    }
    // a narrow window shows them with the conversations only
    if relay_bar && !is_narrow(window) {
        room.origin.x += px(relays::RAIL_W);
        room.size.width -= px(relays::RAIL_W);
    }
    room
}

impl HearthApp {
    fn room_size(&self, window: &Window) -> Size<f32> {
        room(window, self.relay_bar).size.map(f32::from)
    }

    /// A place of the window, from the corner of the room.
    fn inside(&self, at: Point<Pixels>, window: &Window) -> Point<f32> {
        (at - room(window, self.relay_bar).origin).map(f32::from)
    }

    pub(super) fn open_viewer(&mut self, id: MsgId, window: &mut Window, cx: &mut Context<Self>) {
        let message = self.visible.iter().rev().find(|m| m.id == id);
        let dims = message.and_then(|m| m.attachment.as_ref()?.dims);
        let film = self.media_of(&id, cx).cloned();
        let dims = film.as_ref().map_or(dims, |f| f.read(cx).size());
        let picture = self.picture_of(&id);
        let (Some(dims), true) = (dims, film.is_some() || picture.is_some()) else {
            return;
        };
        let place = Place::new(dims, self.room_size(window));
        let picture = match (film, picture) {
            (Some(film), _) => Shown::Film(film),
            (_, None) => return,
            (_, Some(Picture::Still(image))) => Shown::Still(image.clone()),
            // its frames are decoded at the size they show
            (_, Some(Picture::Moving(small))) => {
                let scale = window.scale_factor();
                let size = place.size().map(|side| (side * scale).ceil() as u32);
                let large = small.read(cx).at((size.width, size.height));
                Shown::Moving(cx.new(|_| large))
            }
        };
        let focus = match self.viewer.take() {
            Some(v) => v.focus,
            None => cx.focus_handle(),
        };
        window.focus(&focus, cx);
        self.viewer = Some(Viewer {
            id,
            picture,
            place,
            press: None,
            focus,
        });
        tracing::debug!("ui: picture open");
        cx.notify();
    }

    pub(super) fn close_viewer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.viewer.take().is_some() {
            tracing::debug!("ui: picture closed");
            self.focus_composer(window, cx);
            cx.notify();
        }
    }

    /// The picture before the one on screen, or after it.
    fn beside(&self, id: MsgId, after: bool) -> Option<MsgId> {
        let mut pictures = self.visible.iter().map(|m| m.id);
        let shown = |other: &MsgId| *other == id || self.picture_of(other).is_some();
        if after {
            pictures
                .skip_while(|other| *other != id)
                .skip(1)
                .find(shown)
        } else {
            let before = pictures.by_ref().take_while(|other| *other != id);
            before.filter(shown).last()
        }
    }

    fn view_beside(&mut self, after: bool, window: &mut Window, cx: &mut Context<Self>) {
        let beside = self.viewer.as_ref().and_then(|v| self.beside(v.id, after));
        if let Some(id) = beside {
            self.open_viewer(id, window, cx);
        }
    }

    pub(super) fn save_viewed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.viewer.as_ref().map(|v| v.id);
        let message = self.visible.iter().find(|m| Some(m.id) == id).cloned();
        if let Some(m) = message {
            self.save(&m, window, cx);
        }
    }

    pub(super) fn viewed(&self) -> Option<MsgId> {
        self.viewer.as_ref().map(|v| v.id)
    }

    /// Larger or smaller, around the middle of the window.
    fn zoom_viewed(&mut self, by: f32, cx: &mut Context<Self>) {
        if let Some(v) = &mut self.viewer {
            let room = v.place.room;
            v.place.zoom(by, point(room.width / 2., room.height / 2.));
            cx.notify();
        }
    }

    fn viewer_key(&mut self, e: &gpui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let command = e.keystroke.modifiers.secondary(cx);
        match &*e.keystroke.key {
            "left" => self.view_beside(false, window, cx),
            "right" => self.view_beside(true, window, cx),
            "+" | "=" => self.zoom_viewed(STEP, cx),
            "-" => self.zoom_viewed(1. / STEP, cx),
            "0" => self.zoom_viewed(0., cx),
            "s" if command => self.save_viewed(window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn viewer_released(&mut self, e: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.inside(e.position, window);
        let Some(v) = &mut self.viewer else { return };
        let Some(press) = v.press.take().filter(|p| !p.moved) else {
            return;
        };
        if !v.place.contains(press.at) {
            self.close_viewer(window, cx);
            return;
        }
        match v.place.zoom {
            Some(_) => v.place.zoom(0., at),
            // at its own size, or well larger if it is there already
            None => {
                let fit = v.place.fit();
                let to = if fit < 0.67 { 1. } else { 2.5 * fit };
                v.place.zoom(to / fit, at);
            }
        }
        cx.notify();
    }

    pub(super) fn render_viewer(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let room = self.room_size(window);
        let v = self.viewer.as_mut()?;
        if v.place.room != room {
            v.place.room = room;
            v.place.go(v.place.off);
        }
        let v = self.viewer.as_ref()?;
        let id = v.id;
        let message = self.visible.iter().find(|m| m.id == id);
        let file = message.and_then(|m| m.attachment.as_ref());
        let title = file.map(|a| {
            let about = format!("{} · {}", a.name, fmt_size(a.size));
            div().min_w_0().truncate().text_sm().child(about)
        });
        // a video fills the room, and a click there plays it or stops it
        let film = matches!(v.picture, Shown::Film(_));
        let (corner, size) = match film {
            true => {
                let height = (room.height - BAR).max(1.);
                (point(0., BAR), gpui::size(room.width, height))
            }
            false => (v.place.corner(), v.place.size()),
        };
        let picture = match &v.picture {
            Shown::Still(image) => gpui::img(image.clone()).size_full().into_any_element(),
            Shown::Film(film) => film.clone().into_any_element(),
            Shown::Moving(moving) => moving.clone().into_any_element(),
        };
        let picture = div()
            .absolute()
            .left(px(corner.x))
            .top(px(corner.y))
            .w(px(size.width))
            .h(px(size.height))
            .child(picture);
        // white on black, whatever the theme
        let white = gpui::white();
        let button = |id: &'static str, what: I, tip: Cow<'static, str>| {
            Button::new(id)
                .child(icon(what, 18., white))
                .ghost()
                .size(px(36.))
                .tooltip(tip)
        };
        let back = gpui::black().opacity(0.6);
        let bar = h_flex()
            .absolute()
            .top_0()
            .left_0()
            .w_full()
            .h(px(BAR))
            .pl_4()
            .pr_2()
            .gap_1()
            .bg(back)
            .text_color(white)
            .occlude()
            .child(div().flex_1().min_w_0().children(title))
            .when(!film, |d| {
                d.child(
                    button("zoom-out", I::ZoomOut, t!("Smaller"))
                        .disabled(v.place.zoom.is_none())
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.zoom_viewed(1. / STEP, cx)
                        })),
                )
                .child(button("zoom-in", I::ZoomIn, t!("Larger")).on_click(
                    cx.listener(|this, _: &ClickEvent, _, cx| this.zoom_viewed(STEP, cx)),
                ))
            });
        #[cfg(not(target_arch = "wasm32"))]
        let bar = bar.when(self.copies_picture(&id), |d| {
            d.child(
                button("copy-picture", I::Copy, t!("Copy the picture")).on_click(
                    cx.listener(move |this, _: &ClickEvent, _, cx| this.copy_picture(&id, cx)),
                ),
            )
        });
        let bar = bar
            .child(
                button("save-picture", I::Download, t!("Save as…")).on_click(
                    cx.listener(|this, _: &ClickEvent, window, cx| this.save_viewed(window, cx)),
                ),
            )
            .child(button("close-picture", I::X, t!("Close")).on_click(
                cx.listener(|this, _: &ClickEvent, window, cx| this.close_viewer(window, cx)),
            ));
        let side = |after: bool| {
            self.beside(id, after)?;
            let (name, what, tip) = match after {
                false => ("picture-before", I::ChevronLeft, t!("Previous")),
                true => ("picture-after", I::ChevronRight, t!("Next")),
            };
            let button = button(name, what, tip).on_click(cx.listener(
                move |this, _: &ClickEvent, window, cx| this.view_beside(after, window, cx),
            ));
            Some(
                div()
                    .absolute()
                    .top(px(room.height / 2. - 18.))
                    .map(|d| match after {
                        false => d.left_2(),
                        true => d.right_2(),
                    })
                    .rounded(px(8.))
                    .bg(back)
                    .occlude()
                    .child(button),
            )
        };
        let sides = [side(false), side(true)];
        Some(
            div()
                .id("viewer")
                .track_focus(&v.focus)
                .absolute()
                .inset_0()
                .overflow_hidden()
                .occlude()
                .bg(gpui::black().opacity(0.88))
                .cursor(
                    match (
                        v.place
                            .contains(self.inside(window.mouse_position(), window)),
                        v.place.zoom,
                    ) {
                        (false, _) => gpui::CursorStyle::Arrow,
                        (true, None) => gpui::CursorStyle::PointingHand,
                        (true, Some(_)) => gpui::CursorStyle::OpenHand,
                    },
                )
                .on_key_down(cx.listener(Self::viewer_key))
                .on_scroll(cx.listener(|this, e: &ScrollEvent, window, cx| {
                    let by = f32::from(e.delta.pixel_delta(px(20.)).y);
                    let at = this.inside(e.position, window);
                    if let Some(v) = &mut this.viewer {
                        v.place.zoom((by / 200.).exp(), at);
                        cx.notify();
                    }
                    cx.stop_propagation();
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, e: &MouseDownEvent, window, _| {
                        let at = this.inside(e.position, window);
                        if let Some(v) = &mut this.viewer {
                            v.press = Some(Press {
                                at,
                                off: v.place.off,
                                moved: false,
                            });
                        }
                    }),
                )
                .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, window, cx| {
                    let at = this.inside(e.position, window);
                    let Some(v) = &mut this.viewer else { return };
                    if e.pressed_button != Some(MouseButton::Left) {
                        v.press = None;
                    }
                    if let Some(press) = &mut v.press {
                        let by = at - press.at;
                        press.moved |= by.x.abs().max(by.y.abs()) > STILL;
                        if press.moved {
                            v.place.go(press.off + by);
                        }
                    }
                    cx.notify(); // the pointer's shape too
                }))
                .on_mouse_up(MouseButton::Left, cx.listener(Self::viewer_released))
                .on_menu(Self::shows_menu(id, cx))
                .child(picture)
                .child(bar)
                .children(sides.into_iter().flatten()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::size;

    #[test]
    fn a_picture_fits_and_a_small_one_keeps_its_size() {
        let large = Place::new((4000, 1000), size(1000., 800.));
        assert!(large.size().width <= 1000. - MARGIN);
        assert_eq!(large.size().width / large.size().height, 4.);
        let small = Place::new((100, 50), size(1000., 800.));
        assert_eq!(small.size(), size(100., 50.));
        assert_eq!(small.corner(), point(450., 375.));
    }

    #[test]
    fn what_is_under_the_pointer_stays_there() {
        let mut place = Place::new((2000, 2000), size(1000., 1000.));
        let at = point(600., 450.);
        let under = |p: &Place| {
            let from = at - p.corner();
            (from.x / p.scale(), from.y / p.scale())
        };
        let before = under(&place);
        place.zoom(2., at);
        let after = under(&place);
        assert!((before.0 - after.0).abs() < 0.01 && (before.1 - after.1).abs() < 0.01);
    }

    #[test]
    fn it_never_leaves_the_room_nor_grows_for_ever() {
        let mut place = Place::new((2000, 2000), size(1000., 1000.));
        place.zoom(1000., point(0., 0.));
        assert_eq!(place.scale(), LARGEST);
        place.go(point(1e6, -1e6));
        assert_eq!(place.corner().x, 0.);
        assert_eq!(place.corner().y + place.size().height, 1000.);
        // back to where it fits, in the middle
        place.zoom(0., point(10., 10.));
        assert_eq!(place.zoom, None);
        assert_eq!(place.off, Point::default());
    }
}
