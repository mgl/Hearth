//! The videos and the sounds of the conversation, played in it: one at a time,
//! once asked for.

use super::*;
use gpui::{RenderImage, WeakEntity};
use gpui_component::slider::{Slider, SliderEvent};
use hearth_client::player::{At, Player, Unplayable};

/// The smallest a video shows: what stops it must fit.
const SMALLEST_W: f32 = 260.;
const SMALLEST_H: f32 = 120.;

/// A file being played, until it is dropped.
pub(super) struct Media {
    pub id: MsgId,
    name: SharedString,
    player: Player,
    at: At,
    frame: Option<Arc<RenderImage>>,
    place: Entity<SliderState>,
    /// The user holds the slider: it does not follow.
    held: bool,
    app: WeakEntity<HearthApp>,
    /// The room its pictures have, in points of the screen.
    room: (u32, u32),
    _follow: Task<()>,
    _seek: Subscription,
}

impl Media {
    fn new(
        id: MsgId,
        name: SharedString,
        player: Player,
        app: WeakEntity<HearthApp>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let end = player.info.duration_ms.max(1) as f32;
        let place = cx.new(|_| SliderState::new().max(end).step(end / 1000.));
        let seek = cx.subscribe(&place, |this, _, e: &SliderEvent, cx| {
            match e {
                SliderEvent::Change(_) => this.held = true,
                SliderEvent::Release(to) => {
                    this.held = false;
                    this.player.seek(to.end().max(0.) as u64);
                }
            }
            cx.notify();
        });
        let changes = player.changes();
        let follow = cx.spawn_in(window, async move |this, cx| {
            while changes.recv().await.is_ok() {
                if this.update_in(cx, Self::follow).is_err() {
                    return;
                }
            }
            // what read it stopped: the file is broken
            let _ = this.update_in(cx, |this, window, cx| {
                this.fail(Unplayable::Broken("its thread is over".into()), window, cx);
            });
        });
        Self {
            id,
            name,
            at: At {
                playing: true,
                ..player.at()
            },
            player,
            frame: None,
            place,
            held: false,
            app,
            room: (0, 0),
            _follow: follow,
            _seek: seek,
        }
    }

    /// Its message says why it plays no more, and offers the file.
    fn fail(&self, e: Unplayable, window: &mut Window, cx: &mut Context<Self>) {
        let (id, app) = (self.id, self.app.clone());
        // what follows drops this
        window.defer(cx, move |_, cx| {
            let _ = app.update(cx, |app, cx| {
                if app.media_of(&id, cx).is_some() {
                    app.stop_media(cx);
                    app.not_played(id, &e);
                }
            });
        });
    }

    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(e) = self.player.failed() {
            self.fail(e, window, cx);
            return;
        }
        self.at = self.player.at();
        if let Some(new) = self.player.picture().and_then(stage::to_image) {
            match self.frame.replace(new) {
                Some(old) => cx.drop_image(old, Some(window)),
                // (the end-to-end test waits for this)
                None => tracing::debug!("ui: video shown"),
            }
        }
        if !self.held {
            let to = self.at.ms as f32;
            self.place.update(cx, |s, cx| s.set_value(to, window, cx));
        }
        cx.notify();
    }

    /// Its pictures are made for the room they have: smaller ones cost less.
    fn within(&mut self, bounds: gpui::Bounds<Pixels>, scale: f32) {
        let side = |n: Pixels| (f32::from(n) * scale).ceil() as u32;
        let room = (side(bounds.size.width), side(bounds.size.height));
        if room != self.room && room.0 > 0 && room.1 > 0 {
            self.room = room;
            self.player.within(room);
        }
    }

    /// Of its pictures.
    pub fn size(&self) -> Option<(u32, u32)> {
        self.player.info.size
    }

    pub fn plays(&self) -> bool {
        self.at.playing
    }

    pub fn play(&mut self, on: bool, cx: &mut Context<Self>) {
        self.player.play(on);
        self.at.playing = on;
        cx.notify();
    }

    pub fn set_volume(&self, percent: u8) {
        self.player.set_volume(percent);
    }

    /// Play or pause, where it is, and how long it is.
    fn controls(&self, on_video: bool, p: Pal, cx: &mut Context<Self>) -> Div {
        let playing = self.at.playing;
        let color = if on_video { gpui::white() } else { p.fg };
        let what = if playing { I::Pause } else { I::Play };
        let ms = match self.held {
            true => self.place.read(cx).value().end() as u64,
            false => self.at.ms,
        };
        // rounded down, as others do: it starts at 0:00
        let clock = |ms: u64| fmt_ms(u32::try_from(ms / 1000 * 1000).unwrap_or(u32::MAX - 999));
        let end = self.player.info.duration_ms;
        let time = match end {
            0 => clock(ms),
            end => format!("{} / {}", clock(ms), clock(end)),
        };
        h_flex()
            .w_full()
            .gap_2()
            .child(
                Button::new("play")
                    .child(icon(what, 16., color))
                    .ghost()
                    .tooltip(if playing { t!("Pause") } else { t!("Play") })
                    .on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| this.play(!playing, cx)),
                    ),
            )
            .child(div().flex_1().min_w_0().when(end > 0, |d| {
                d.child(Slider::new(&self.place).accessibility_label(t!("Position")))
            }))
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(if on_video { color } else { p.muted_fg })
                    .child(time),
            )
    }

    fn close_button(&self, color: gpui::Hsla) -> Button {
        let app = self.app.clone();
        Button::new("close-media")
            .child(icon(I::X, 16., color))
            .ghost()
            .tooltip(t!("Close"))
            .on_click(move |_, window, cx| {
                let _ = app.update(cx, |this, cx| {
                    this.close_viewer(window, cx);
                    this.stop_media(cx);
                });
            })
    }
}

impl Render for Media {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Pal::of(cx);
        if self.size().is_none() {
            return v_flex()
                .w(px(340.))
                .max_w_full()
                .px_3()
                .py_2()
                .rounded(px(10.))
                .border_1()
                .border_color(p.border)
                .bg(p.muted.opacity(0.3))
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .child(self.name.clone()),
                        )
                        .child(self.close_button(p.muted_fg)),
                )
                .child(self.controls(false, p, cx))
                .into_any_element();
        }
        let (id, app, white) = (self.id, self.app.clone(), gpui::white());
        let large = app
            .read_with(cx, |app, _| app.viewed() == Some(id))
            .unwrap_or_default();
        let back = gpui::black().opacity(0.6);
        let this = cx.entity();
        let playing = self.at.playing;
        let sees = Button::new("larger")
            .child(icon(
                if large { I::Minimize } else { I::Maximize },
                16.,
                white,
            ))
            .ghost()
            .tooltip(if large { t!("Smaller") } else { t!("Larger") })
            .on_click(move |_, window, cx| {
                let _ = app.update(cx, |this, cx| match large {
                    true => this.close_viewer(window, cx),
                    false => this.open_viewer(id, window, cx),
                });
            });
        div()
            .id("film")
            .size_full()
            .relative()
            .bg(gpui::black())
            .occlude()
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                this.play(!playing, cx);
            }))
            .child(
                gpui::canvas(
                    move |bounds, window, cx| {
                        let scale = window.scale_factor();
                        this.update(cx, |this, _| this.within(bounds, scale));
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .children(self.frame.clone().map(|f| {
                gpui::img(f)
                    .size_full()
                    .object_fit(gpui::ObjectFit::Contain)
            }))
            .when(!large, |d| {
                let close = self.close_button(white);
                d.child(
                    div()
                        .absolute()
                        .top_1()
                        .right_1()
                        .rounded(px(8.))
                        .bg(back)
                        .child(close),
                )
            })
            .child(
                h_flex()
                    .id("film-bar")
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .w_full()
                    .px_1()
                    .gap_1()
                    .bg(back)
                    // a click beside a button does not stop the video
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(self.controls(true, p, cx).flex_1().min_w_0())
                    .child(sees),
            )
            .into_any_element()
    }
}

/// Whether the conversation can play it: what is larger is not kept in memory.
pub(super) fn plays(a: &AttachmentView) -> bool {
    let kind = a.mime.starts_with("video/") || a.mime.starts_with("audio/");
    kind && !a.is_voice() && a.size <= MAX_IN_MEMORY
}

fn why(e: &Unplayable) -> Cow<'static, str> {
    match e {
        Unplayable::Codec(name) if name != "?" => {
            t!("%{format} cannot be played here", format = name)
        }
        Unplayable::Large(..) => t!("Too large to be played here"),
        _ => t!("Cannot be played here"),
    }
}

impl HearthApp {
    /// The user wants to see or hear the file of a message.
    pub(super) fn start_media(
        &mut self,
        m: &MessageView,
        #[cfg_attr(not(target_arch = "wasm32"), allow(unused))] window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.stop_media(cx);
        self.unplayable.remove(&m.id);
        self.to_play = Some(m.id);
        // a browser keeps what it has
        #[cfg(target_arch = "wasm32")]
        if let Some(FileSlot::Ready { data, .. }) = self.files.get(&m.id) {
            let (data, name) = (data.clone(), m.attachment.as_ref().map(|a| a.name.clone()));
            self.play_media(m.id, name.unwrap_or_default(), data, window, cx);
            return;
        }
        self.fetch(m, cx);
    }

    /// The file asked for is there.
    pub(super) fn play_media(
        &mut self,
        id: MsgId,
        name: String,
        data: Arc<Vec<u8>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.playing.is_some() {
            self.client.send(Command::StopVoice);
        }
        let (output, volume) = (self.devices.output.clone(), self.loudness.speakers);
        let open = Player::open(data, output, volume, self.graphics_card);
        // its start is decoded: not on this thread
        #[cfg(not(target_arch = "wasm32"))]
        let open = cx.background_spawn(open);
        cx.spawn_in(window, async move |this, cx| {
            let opened = open.await;
            let _ = this.update_in(cx, |this, window, cx| {
                // the user went elsewhere
                if this.to_play != Some(id) {
                    return;
                }
                this.to_play = None;
                match opened {
                    Ok(player) => {
                        tracing::debug!("ui: media playing: {:?}", player.info);
                        let app = cx.weak_entity();
                        let name = name.into();
                        let media = cx.new(|cx| Media::new(id, name, player, app, window, cx));
                        this.media = Some(media);
                    }
                    Err(e) => {
                        this.not_played(id, &e);
                    }
                }
                this.remeasure(id);
                cx.notify();
            });
        })
        .detach();
    }

    fn not_played(&mut self, id: MsgId, e: &Unplayable) {
        tracing::debug!("ui: not played: {e:?}");
        self.unplayable.insert(id, why(e));
        // it may take one more line
        self.remeasure(id);
    }

    /// It plays no more, and its message shows its file again.
    pub(super) fn stop_media(&mut self, cx: &mut Context<Self>) {
        self.to_play = None;
        let Some(media) = self.media.take() else {
            return;
        };
        let (id, frame) = media.update(cx, |m, _| (m.id, m.frame.take()));
        if let Some(frame) = frame {
            cx.drop_image(frame, None);
        }
        if self.viewed() == Some(id) {
            self.viewer = None;
        }
        self.remeasure(id);
        cx.notify();
    }

    /// Something else is to be heard.
    pub(super) fn pause_media(&mut self, cx: &mut Context<Self>) {
        if let Some(media) = &self.media {
            media.update(cx, |m, cx| m.play(false, cx));
        }
    }

    pub(super) fn media_plays(&self, cx: &App) -> bool {
        self.media.as_ref().is_some_and(|m| m.read(cx).plays())
    }

    /// What plays the file of this message, if it does.
    pub(super) fn media_of(&self, id: &MsgId, cx: &App) -> Option<&Entity<Media>> {
        self.media.as_ref().filter(|m| m.read(cx).id == *id)
    }

    pub(super) fn render_media(&self, media: &Entity<Media>, p: Pal, cx: &App) -> AnyElement {
        let m = media.read(cx);
        let Some(size) = m.size() else {
            return media.clone().into_any_element();
        };
        let (w, h) = files::preview_size(size);
        let frame = files::picture_frame((w.max(SMALLEST_W), h.max(SMALLEST_H)), p);
        let viewed = self.viewed() == Some(m.id);
        frame
            .when(!viewed, |d| d.child(media.clone()))
            .into_any_element()
    }
}
