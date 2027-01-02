//! The videos of the call, above the conversation: cameras and screens, side
//! by side or one of them large.

use super::*;
use gpui::{ObjectFit, RenderImage, canvas, img, relative};
use gpui_component::switch::Switch;
use std::cell::RefCell;

/// Height of the others when one is large.
const STRIP_H: f32 = 96.;

#[derive(Default)]
pub(super) struct Stage {
    pictures: HashMap<Shown, Arc<RenderImage>>,
    /// The one shown large: chosen, or a screen that just appeared.
    large: Option<Shown>,
    /// It takes the place of the conversation.
    whole: bool,
    /// How high each video of the others is on the screen, in its pixels, as
    /// it was last painted.
    heights: Rc<RefCell<HashMap<Shown, u16>>>,
    /// What the client was last told of them.
    sizes: Vec<(IdentityKey, u16)>,
    /// Those in a window of their own.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) detached: HashMap<Shown, super::detached::Open>,
}

impl Stage {
    /// Whether a video is in a window of its own.
    fn is_detached(&self, of: &Shown) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        return self.detached.contains_key(of);
        #[cfg(target_arch = "wasm32")]
        {
            let _ = of;
            false
        }
    }

    /// The conversation comes back once nothing is above it.
    pub(super) fn leave_room(&mut self, all: &[(Shown, bool)]) {
        self.large = self.large.filter(|of| !self.is_detached(of));
        self.whole &= !all.iter().all(|(of, _)| self.is_detached(of));
    }
}

/// How high each one's videos are shown, the tallest of each: what the relay
/// is told, so that a small one comes in no more detail than can be seen.
/// `heights`: those on the stage, once painted; one in a window of its own, or
/// not measured yet, counts as large.
fn sizes(theirs: &[Shown], heights: &HashMap<Shown, u16>) -> Vec<(IdentityKey, u16)> {
    let mut sizes: Vec<(IdentityKey, u16)> = Vec::new();
    for of in theirs {
        let Some(who) = of.0 else { continue };
        let height = heights.get(of).copied().unwrap_or(u16::MAX);
        match sizes.iter_mut().find(|(id, _)| *id == who) {
            Some((_, tallest)) => *tallest = height.max(*tallest),
            None => sizes.push((who, height)),
        }
    }
    sizes
}

/// As many columns as rows, or one more: `n` tiles in rows of this many.
fn columns(n: usize) -> usize {
    (1..).find(|c| c * c >= n).unwrap_or(1)
}

pub(super) fn to_image(p: Picture) -> Option<Arc<RenderImage>> {
    // GPUI takes BGRA in these
    let buffer = image::RgbaImage::from_raw(p.width, p.height, p.bgra)?;
    Some(Arc::new(RenderImage::new([image::Frame::new(buffer)])))
}

impl ClosApp {
    /// Show the pictures as they come.
    pub(super) fn follow_pictures(client: &ClientHandle, window: &Window, cx: &mut Context<Self>) {
        let pictures = client.pictures();
        cx.spawn_in(window, async move |this, cx| {
            loop {
                pictures.wait().await;
                let new: Vec<_> = (pictures.take().into_iter())
                    .filter_map(|(of, p)| Some((of, to_image(p)?)))
                    .collect();
                let shown = this.update_in(cx, |this, window, cx| {
                    let on_stage = this.on_stage();
                    for (of, p) in new {
                        // one may still come after its video ended
                        if on_stage.iter().any(|(s, _)| *s == of) {
                            let size = p.size(0);
                            #[cfg(not(target_arch = "wasm32"))]
                            if let Some(open) = this.stage.detached.get(&of) {
                                open.draw(cx);
                            }
                            match this.stage.pictures.insert(of, p) {
                                Some(old) => cx.drop_image(old, Some(window)),
                                None => tracing::debug!(
                                    "ui: {:?} of {}: {} x {}",
                                    of.1,
                                    if of.0.is_some() { "theirs" } else { "ours" },
                                    size.width.0,
                                    size.height.0
                                ),
                            }
                        }
                    }
                    this.panes.draw_main(cx);
                });
                if shown.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// The videos of the call and whether they are interrupted, ours last.
    pub(super) fn on_stage(&self) -> Vec<(Shown, bool)> {
        let Some(c) = &self.call else {
            return Vec::new();
        };
        let theirs = (c.videos.iter()).map(|v| ((Some(v.who), v.source), v.stalled));
        let ours = [(c.camera, Source::Camera), (c.screen, Source::Screen)];
        let ours = ours.into_iter().filter(|(on, _)| *on);
        theirs
            .chain(ours.map(|(_, s)| ((None, s), false)))
            .collect()
    }

    /// The call changed: forget the videos that ended, and bring forward a
    /// screen that someone starts to show.
    pub(super) fn set_stage(
        &mut self,
        before: &[(Shown, bool)],
        window: &mut Window,
        cx: &mut App,
    ) {
        let now = self.on_stage();
        let there = |list: &[(Shown, bool)], of: &Shown| list.iter().any(|(s, _)| s == of);
        let gone: Vec<_> = (self.stage.pictures.keys().copied())
            .filter(|of| !there(&now, of))
            .collect();
        for of in gone {
            if let Some(p) = self.stage.pictures.remove(&of) {
                cx.drop_image(p, Some(window));
            }
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(open) = self.stage.detached.remove(&of) {
                open.close(cx);
            }
        }
        self.stage.large = self.stage.large.filter(|of| there(&now, of));
        self.stage
            .heights
            .borrow_mut()
            .retain(|of, _| there(&now, of));
        self.say_sizes();
        let screen = now
            .iter()
            .map(|(of, _)| *of)
            .find(|of| matches!(of, (Some(_), Source::Screen)) && !there(before, of));
        if screen.is_some() {
            self.stage.large = screen;
        }
        self.stage.leave_room(&now);
    }

    /// Handles [`Event::Call`].
    pub(super) fn set_call(&mut self, call: Option<CallView>, window: &mut Window, cx: &mut App) {
        let before = self.on_stage();
        let showed = self.call.as_ref().is_some_and(|c| c.screen);
        self.call = call;
        if showed && self.call.as_ref().is_none_or(|c| !c.screen) {
            // the next one is another thing to show
            self.set_smooth_screen(false);
        }
        self.set_stage(&before, window, cx);
    }

    pub(super) fn toggle_camera(&mut self) {
        if let Some(c) = &self.call {
            self.client.send(Command::ShowCamera(!c.camera));
        }
    }

    pub(super) fn toggle_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = &self.call else { return };
        if c.screen {
            self.client.send(Command::ShowScreen(None));
        } else if SYSTEM_PICKS_SCREEN {
            let ask = Command::ShowScreen(Some(ScreenChoice::Ask));
            self.client.send(ask);
        } else {
            self.screens = None;
            self.client.send(Command::ListScreens);
            self.open_modal(Modal::ShareScreen, window, cx);
        }
    }

    /// Tell the client how high the videos of the others are shown, once it
    /// changed.
    pub(super) fn say_sizes(&mut self) {
        let on_stage = self.on_stage();
        let shown = |(of, _): &(Shown, bool)| (!self.stage.is_detached(of)).then_some(*of);
        let painted: HashMap<Shown, u16> = {
            let heights = self.stage.heights.borrow();
            let painted = on_stage.iter().filter_map(shown);
            painted
                .filter_map(|of| Some((of, *heights.get(&of)?)))
                .collect()
        };
        let theirs: Vec<Shown> = on_stage.iter().map(|(of, _)| *of).collect();
        let sizes = sizes(&theirs, &painted);
        if sizes != self.stage.sizes {
            self.stage.sizes.clone_from(&sizes);
            self.client.send(Command::ShowSizes(sizes));
        }
    }

    /// Whether the stage hides the conversation.
    pub(super) fn stage_is_whole(&self) -> bool {
        self.stage.whole
    }

    pub(super) fn render_stage(&self, p: Pal, cx: &mut Context<Self>) -> Option<Div> {
        let mut all = self.on_stage();
        all.retain(|(of, _)| !self.stage.is_detached(of));
        if all.is_empty() {
            return None;
        }
        let whole = self.stage.whole;
        let large = self.stage.large;
        let tile = |of: Shown, cx: &mut Context<Self>| self.tile(of, p, cx);
        let tiles = match all.iter().find(|(of, _)| Some(*of) == large) {
            Some((of, _)) => {
                let others: Vec<_> = all.iter().filter(|(o, _)| o != of).collect();
                v_flex()
                    .child(h_flex().flex_1().min_h_0().child(tile(*of, cx)))
                    .when(!others.is_empty(), |d| {
                        d.child(
                            h_flex()
                                .id("strip")
                                .flex_none()
                                .h(px(STRIP_H))
                                .gap_2()
                                .overflow_x_scrollbar()
                                .children(others.into_iter().map(|(of, _)| {
                                    div()
                                        .flex_none()
                                        .w(px(STRIP_H * 16. / 9.))
                                        .h_full()
                                        .flex()
                                        .child(tile(*of, cx))
                                })),
                        )
                    })
            }
            None => v_flex().children(all.chunks(columns(all.len())).map(|row| {
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .gap_2()
                    .children(row.iter().map(|(of, _)| tile(*of, cx)).collect::<Vec<_>>())
            })),
        };
        Some(
            div()
                .relative()
                .flex_none()
                .w_full()
                .when(whole, |d| d.flex_1().min_h_0())
                .when(!whole, |d| d.h(relative(0.45)).border_b_1())
                .border_color(p.border)
                .p_2()
                .child(tiles.size_full().gap_2())
                .when(self.absence() == Absence::Soon, |d| {
                    let ask = t!("Still there? The videos pause in a minute.");
                    d.child(
                        h_flex()
                            .absolute()
                            .top_4()
                            .left_0()
                            .w_full()
                            .px(px(56.))
                            .justify_center()
                            .child(
                                h_flex()
                                    .gap_3()
                                    .px_3()
                                    .py_2()
                                    .rounded(p.radius)
                                    .bg(p.popover)
                                    .border_1()
                                    .border_color(p.border)
                                    .shadow_lg()
                                    .text_sm()
                                    .text_color(p.fg)
                                    .child(div().min_w_0().child(ask))
                                    // to reach it is enough
                                    .child(
                                        Button::new("still-there")
                                            .label(t!("I am here"))
                                            .primary()
                                            .small(),
                                    ),
                            ),
                    )
                })
                .child(
                    div().absolute().top_4().right_4().child(
                        Button::new("whole-stage")
                            .icon(if whole { I::Minimize } else { I::Maximize })
                            .small()
                            .tooltip(if whole {
                                t!("Show the conversation")
                            } else {
                                t!("Hide the conversation")
                            })
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.stage.whole = !this.stage.whole;
                                cx.notify();
                            })),
                    ),
                ),
        )
    }

    fn absence(&self) -> Absence {
        self.call.as_ref().map_or_default(|c| c.absence)
    }

    pub(super) fn video_name(&self, (who, source): &Shown) -> SharedString {
        match (who, source) {
            (Some(id), Source::Camera) => self.name_of(id).into(),
            (Some(id), Source::Screen) => t!("%{name} · Screen", name = self.name_of(id)).into(),
            (None, Source::Camera) => t!("You").into(),
            (None, Source::Screen) => t!("Your screen").into(),
        }
    }

    /// The last picture of a video, what to say in its place or over it, and
    /// whether it is an old one.
    pub(super) fn picture_of_video(
        &self,
        of: &Shown,
    ) -> (Option<Arc<RenderImage>>, Option<Cow<'static, str>>, bool) {
        let stalled = self
            .on_stage()
            .iter()
            .any(|(o, stalled)| o == of && *stalled);
        let picture = self.stage.pictures.get(of).cloned();
        let ours = *of == (None, Source::Screen);
        let absent = self.absence() == Absence::Absent && !ours;
        let note = match &picture {
            _ if absent => Some(t!("Paused while you are away")),
            _ if stalled => Some(t!("Paused: the connection is too weak")),
            _ if ours => Some(t!("You are sharing your screen")),
            None => Some(t!("Starting…")),
            _ => None,
        };
        (picture, note, stalled || absent)
    }

    fn tile(&self, of: Shown, p: Pal, cx: &mut Context<Self>) -> Stateful<Div> {
        let (who, source) = of;
        let name = self.video_name(&of);
        let id = who.map_or("me".into(), |id| hex(&id));
        let speaking =
            source == Source::Camera && self.level_of(&who.unwrap_or(self.me)) > SPEAKING;
        let (picture, note, dim) = self.picture_of_video(&of);
        let small = self.stage.large.is_some_and(|large| large != of);
        let white = gpui::white();
        let told = match &note {
            Some(note) => format!("{name}, {note}"),
            None => name.to_string(),
        };
        div()
            .id(ElementId::Name(format!("tile-{source:?}-{id}").into()))
            .pressable(Role::Button, told, p)
            .ringed(p)
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .rounded(p.radius)
            .overflow_hidden()
            .bg(gpui::black())
            .border_2()
            .border_color(if speaking {
                p.success
            } else {
                gpui::transparent_black()
            })
            .cursor_pointer()
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.stage.large = (this.stage.large != Some(of)).then_some(of);
                cx.notify();
            }))
            .when(who.is_some(), |d| {
                // how high it is, for the relay to send no more than shows
                let (heights, app) = (self.stage.heights.clone(), cx.entity().downgrade());
                let measure = canvas(
                    move |bounds, window, cx| {
                        let height = f32::from(bounds.size.height) * window.scale_factor();
                        let height = height.round().clamp(1., f32::from(u16::MAX)) as u16;
                        if heights.borrow_mut().insert(of, height) != Some(height) {
                            let app = app.clone();
                            cx.defer(move |cx| {
                                let _ = app.update(cx, |this, _| this.say_sizes());
                            });
                        }
                    },
                    |_, (), _, _| {},
                );
                d.child(measure.absolute().size_full())
            })
            .children(picture.map(|i| {
                // out of the layout: an image there takes the height that goes
                // with its width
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
                    .text_sm()
                    .text_center()
                    .text_color(white)
                    .gap_2()
                    .child(note)
                    // where there is room
                    .when(of == (None, Source::Screen) && !small, |d| {
                        d.child(self.screen_look(cx))
                    })
            }))
            .child(
                h_flex()
                    .absolute()
                    .bottom_1()
                    .left_1()
                    .max_w(relative(0.9))
                    .gap_1()
                    .px_1p5()
                    .py_0p5()
                    .rounded(p.radius)
                    .bg(gpui::black().opacity(0.6))
                    .text_xs()
                    .text_color(white)
                    .when(source == Source::Screen, |d| {
                        d.child(icon(I::Monitor, 12., white))
                    })
                    .child(div().truncate().child(name)),
            )
            .map(|d| self.with_window_button(d, of, cx))
    }

    /// A page has no other window.
    #[cfg(target_arch = "wasm32")]
    fn with_window_button(
        &self,
        tile: Stateful<Div>,
        _: Shown,
        _: &mut Context<Self>,
    ) -> Stateful<Div> {
        tile
    }

    /// Not for our own videos, that we need not watch.
    #[cfg(not(target_arch = "wasm32"))]
    fn with_window_button(
        &self,
        tile: Stateful<Div>,
        of: Shown,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let button = Button::new("own-window")
            .icon(I::AppWindow)
            .xsmall()
            .tooltip(t!("Open in its own window"))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.detach(of, cx)));
        tile.when(of.0.is_some(), |d| {
            d.child(div().absolute().bottom_1().right_1().child(button))
        })
    }

    fn set_smooth_screen(&mut self, on: bool) {
        if self.smooth_screen != on {
            self.smooth_screen = on;
            self.client.send(Command::SetSmoothScreen(on));
        }
    }

    /// What comes first in the screen we show.
    pub(super) fn screen_look(&self, cx: &mut Context<Self>) -> Div {
        let looks = [
            (
                false,
                t!("Sharp"),
                t!("For text: every detail, fewer pictures a second."),
            ),
            (
                true,
                t!("Smooth"),
                t!("For a film or a game: more pictures a second, less detail."),
            ),
        ];
        h_flex()
            .gap_2()
            .children(looks.map(|(smooth, label, help)| {
                Button::new(("look", usize::from(smooth)))
                    .label(label)
                    .small()
                    .tooltip(help)
                    .chosen(self.smooth_screen == smooth)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.set_smooth_screen(smooth);
                        cx.notify();
                    }))
            }))
    }

    pub(super) fn share_sound(&mut self, on: bool) {
        self.screen_sound = on;
        self.client.send(Command::SetScreenSound(on));
    }

    /// Whether what the programs play goes with the screen.
    pub(super) fn sound_switch(&self, cx: &mut Context<Self>) -> Switch {
        Switch::new("share-sound")
            .label(SharedString::from(t!("Share the sound too")))
            .checked(self.screen_sound)
            .on_click(cx.listener(|this, on: &bool, _, cx| {
                this.share_sound(*on);
                cx.notify();
            }))
    }

    /// The screens and windows to choose from, where the system has no
    /// dialog of its own.
    pub(super) fn render_screens(
        &self,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let list = v_flex()
            .id("screens")
            .max_h(px(320.))
            .overflow_y_scrollbar()
            .gap_1();
        let Some(screens) = &self.screens else {
            return list.text_sm().text_color(p.muted_fg).child(t!("Looking…"));
        };
        if screens.is_empty() {
            return list.text_sm().child(t!("There is nothing to share."));
        }
        list.children(screens.iter().enumerate().map(|(i, s)| {
            let id = s.id.clone();
            Button::new(("screen", i))
                .icon(if s.window { I::AppWindow } else { I::Monitor })
                .label(s.name.chars().take(60).collect::<String>())
                .ghost()
                .w_full()
                .justify_start()
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    let choice = ScreenChoice::This(id.clone());
                    this.client.send(Command::ShowScreen(Some(choice)));
                    this.close_modal(window, cx);
                }))
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_are_laid_out_in_a_square() {
        let got: Vec<_> = (1..=10).map(columns).collect();
        assert_eq!(got, [1, 2, 2, 2, 3, 3, 3, 3, 3, 4]);
    }

    #[test]
    fn each_one_is_as_tall_as_their_tallest_video() {
        let (ann, bob) = ([1; 32], [2; 32]);
        let camera = |who| (Some(who), Source::Camera);
        let theirs = [
            camera(ann),
            (Some(ann), Source::Screen),
            camera(bob),
            (None, Source::Camera),
        ];
        // nothing painted yet: as large as can be
        let mut heights = HashMap::new();
        let large = u16::MAX;
        assert_eq!(sizes(&theirs, &heights), [(ann, large), (bob, large)]);
        heights.extend([(theirs[0], 96), (theirs[2], 96), (theirs[3], 400)]);
        assert_eq!(sizes(&theirs, &heights), [(ann, large), (bob, 96)]);
        heights.insert(theirs[1], 540);
        assert_eq!(sizes(&theirs, &heights), [(ann, 540), (bob, 96)]);
        heights.insert(theirs[0], 720);
        assert_eq!(sizes(&theirs, &heights), [(ann, 720), (bob, 96)]);
        assert!(
            sizes(&theirs[3..], &heights).is_empty(),
            "ours is not theirs"
        );
    }

    #[test]
    fn a_picture_becomes_an_image() {
        let p = |len| Picture {
            width: 2,
            height: 1,
            bgra: vec![7; len],
        };
        let i = to_image(p(8)).unwrap();
        assert_eq!(i.as_bytes(0), Some(&[7; 8][..]));
        assert!(to_image(p(7)).is_none());
    }
}
