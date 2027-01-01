//! What a conversation, or a channel, keeps at hand: its pictures and videos,
//! its files, and the messages pinned there.

use super::*;
use crate::app::files::{Picture, file_card};
use crate::app::messages::excerpt;
use hearth_client::markup::plain;

/// Shown at first, and more each time it is asked: a picture has to be
/// downloaded to show.
const MEDIA_STEP: usize = 24;
const LINES_STEP: usize = 30;
/// Pictures in a line, and the space between them.
const COLUMNS: u16 = 4;
/// Characters of a pinned message.
const PIN_TEXT: usize = 400;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::app) enum KeptPart {
    Media,
    Files,
    Pins,
}

/// The part shown, and how much of it.
pub(in crate::app) struct KeptDialog {
    part: KeptPart,
    steps: usize,
}

impl KeptPart {
    /// Whether `m` goes there.
    fn has(self, m: &MessageView) -> bool {
        let file = m.attachment.as_ref().filter(|a| !a.is_voice());
        let media =
            |a: &AttachmentView| a.mime.starts_with("image/") || a.mime.starts_with("video/");
        match self {
            Self::Media => file.is_some_and(media),
            Self::Files => file.is_some_and(|a| !media(a)),
            Self::Pins => m.pinned(),
        }
    }

    /// What is there, the last first.
    fn of(self, messages: &[MessageView]) -> Vec<&MessageView> {
        let mut all: Vec<_> = messages.iter().rev().filter(|m| self.has(m)).collect();
        if self == Self::Pins {
            all.sort_by_key(|m| std::cmp::Reverse(m.pin.map(|p| p.at)));
        }
        all
    }
}

impl HearthApp {
    pub(in crate::app) fn kept_button(&self, p: Pal, cx: &mut Context<Self>) -> Button {
        Button::new("kept")
            .icon(I::FolderOpen)
            .quiet(p)
            .tooltip(t!("Media, files and pins"))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.open_kept(KeptPart::Media, window, cx)
            }))
    }

    /// Show what the open conversation keeps: `part`, or the first one that
    /// has something.
    pub(in crate::app) fn open_kept(
        &mut self,
        part: KeptPart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // the oldest too
        self.load_older();
        let some = |p: &KeptPart| self.visible.iter().any(|m| p.has(m));
        let parts = [part, KeptPart::Media, KeptPart::Files, KeptPart::Pins];
        let part = parts.into_iter().find(some).unwrap_or(part);
        self.open_modal(Modal::Kept(KeptDialog { part, steps: 1 }), window, cx);
    }

    fn change_kept(&mut self, change: impl Fn(&mut KeptDialog), cx: &mut Context<Self>) {
        if let Some(Modal::Kept(d)) = &mut self.modal {
            change(d);
            cx.notify();
        }
    }

    /// Go to a message of the dialog, or see its picture.
    fn go_from_kept(
        &mut self,
        id: MsgId,
        picture: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_modal(window, cx);
        self.show_message(id, cx);
        if picture {
            // once the dialog has given the focus back
            cx.defer_in(window, move |this, window, cx| {
                this.open_viewer(id, window, cx)
            });
        }
    }

    pub(super) fn kept_dialog(
        &mut self,
        dialog: Dialog,
        d: &KeptDialog,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let parts = [
            (KeptPart::Media, t!("Media")),
            (KeptPart::Files, t!("Files")),
            (KeptPart::Pins, t!("Pins")),
        ];
        let tabs = parts.map(|(part, label)| {
            let count = self.visible.iter().filter(|m| part.has(m)).count();
            let label = match count {
                0 => label.to_string(),
                n => format!("{label} · {n}"),
            };
            let tab = Button::new(("kept-part", part as usize)).label(label);
            let tab = match part == d.part {
                true => tab.primary(),
                false => tab.outline(),
            };
            tab.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.change_kept(|d| (d.part, d.steps) = (part, 1), cx)
            }))
        });
        let step = match d.part {
            KeptPart::Media => MEDIA_STEP,
            _ => LINES_STEP,
        };
        let all = d.part.of(&self.visible);
        let more = all.len() > d.steps * step;
        let shown: Vec<_> = all.into_iter().take(d.steps * step).cloned().collect();
        let list = if shown.is_empty() {
            self.nothing_kept(d.part, p)
        } else {
            match d.part {
                KeptPart::Media => self.kept_media(&shown, p, cx),
                KeptPart::Files => self.kept_files(&shown, p, cx),
                KeptPart::Pins => self.kept_pins(&shown, p, cx),
            }
        };
        let more =
            more.then(|| {
                Button::new("kept-more")
                    .label(t!("Show more"))
                    .outline()
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.change_kept(|d| d.steps += 1, cx)
                    }))
            });
        let place = match (&self.current, &self.channel) {
            (Some(ConvId::Group(_)), Some(channel)) => format!("#{channel}"),
            (Some(conv), _) => self.conv_title(conv),
            _ => String::new(),
        };
        dialog.titled(place).body(
            v_flex()
                .gap_4()
                .child(h_flex().flex_wrap().gap_1().children(tabs))
                .child(list)
                .children(more),
        )
    }

    fn nothing_kept(&self, part: KeptPart, p: Pal) -> Div {
        let (what, text) = match part {
            KeptPart::Media => (I::Image, t!("No picture or video here yet.")),
            KeptPart::Files => (I::FileText, t!("No file here yet.")),
            KeptPart::Pins => (
                I::Pin,
                t!("Nothing is pinned here. Right click a message to pin it for everyone."),
            ),
        };
        v_flex()
            .items_center()
            .gap_3()
            .py_8()
            .child(icon(what, 32., p.muted_fg))
            .child(note(text, p).text_center())
    }

    fn kept_media(&mut self, media: &[MessageView], p: Pal, cx: &mut Context<Self>) -> Div {
        let mut tiles = Vec::new();
        for m in media {
            let Some(a) = m.attachment.as_ref() else {
                continue;
            };
            if self.shows_picture(m, a) && !self.files.contains_key(&m.id) {
                self.fetch(m, cx);
            }
            tiles.push(self.media_tile(m, a, p, cx));
        }
        div().grid().grid_cols(COLUMNS).gap_1p5().children(tiles)
    }

    fn media_tile(
        &self,
        m: &MessageView,
        a: &AttachmentView,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (id, picture) = (m.id, self.picture_of(&m.id));
        let seen = picture.is_some();
        let tip = SharedString::from(format!(
            "{} · {} · {}",
            a.name,
            self.name_of(&m.from),
            fmt_time(m.ts)
        ));
        let what = match a.mime.starts_with("video/") {
            true => I::Film,
            false => I::Image,
        };
        let tile = div()
            .id(SharedString::from(format!("media-{}", hex(&id))))
            .pressable(Role::Button, tip.clone(), p)
            .ringed(p)
            .aspect_square()
            .rounded(px(8.))
            .overflow_hidden()
            .bg(p.muted.opacity(0.5))
            .cursor_pointer()
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.go_from_kept(id, seen, window, cx)
            }));
        match picture {
            Some(Picture::Still(image)) => tile.child(
                gpui::img(image.clone())
                    .size_full()
                    .object_fit(gpui::ObjectFit::Cover),
            ),
            Some(Picture::Moving(moving)) => tile.child(moving.clone()),
            None => tile.child(
                v_flex()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .gap_1()
                    .p_1()
                    .child(icon(what, 24., p.muted_fg))
                    .child(small(a.name.clone(), p).w_full().text_center().truncate()),
            ),
        }
    }

    /// Who said something and when: a click goes there.
    fn kept_from(&self, m: &MessageView, p: Pal, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = m.id;
        let from = match m.outgoing {
            true => t!("You").into(),
            false => self.name_of(&m.from),
        };
        h_flex()
            .id(SharedString::from(format!("from-{}", hex(&id))))
            .pressable(Role::Button, format!("{from}, {}", fmt_time(m.ts)), p)
            .min_w_0()
            .gap_2()
            .cursor_pointer()
            .hover(|s| s.underline())
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .child(from),
            )
            .child(small(fmt_time(m.ts), p).flex_none())
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.go_from_kept(id, false, window, cx)
            }))
    }

    fn kept_files(&self, files: &[MessageView], p: Pal, cx: &mut Context<Self>) -> Div {
        let mut lines = Vec::new();
        for m in files {
            let Some(a) = m.attachment.as_ref() else {
                continue;
            };
            let from = self.kept_from(m, p, cx);
            let card = file_card(
                m,
                a,
                (self.files.get(&m.id), self.scans.get(&m.id)),
                self.expired(m),
                Offers::Nothing,
                p,
                cx,
            );
            lines.push(v_flex().gap_1().child(from).child(card));
        }
        v_flex().gap_3().children(lines)
    }

    fn kept_pins(&self, pins: &[MessageView], p: Pal, cx: &mut Context<Self>) -> Div {
        let lines = pins.iter().map(|m| {
            let (conv, id) = (m.conv, m.id);
            let text: String = match m.body.is_empty() {
                true => excerpt(m, &[]),
                false => plain(&m.body).chars().take(PIN_TEXT).collect(),
            };
            let by = m.pin.map(|pin| match pin.by == self.me {
                true => t!("Pinned by you"),
                false => t!("Pinned by %{name}", name = self.name_of(&pin.by)),
            });
            let unpin = self.writes_in(conv).then(|| {
                Button::new(SharedString::from(format!("unpin-{}", hex(&id))))
                    .icon(I::PinOff)
                    .quiet(p)
                    .small()
                    .tooltip(t!("Unpin"))
                    .on_click(self.sends(Command::PinMessage {
                        conv,
                        id,
                        on: false,
                    }))
            });
            h_flex()
                .items_start()
                .gap_2()
                .p_3()
                .rounded(px(10.))
                .border_1()
                .border_color(p.border)
                .bg(p.muted.opacity(0.3))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(self.kept_from(m, p, cx))
                        .child(div().text_sm().line_clamp(4).child(text))
                        .children(by.map(|by| small(by, p))),
                )
                .children(unpin)
        });
        let lines: Vec<_> = lines.collect();
        v_flex().gap_2().children(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_message_goes_where_it_belongs() {
        let message = |mime: &str, duration_ms, at: u64| MessageView {
            id: [at as u8; 16],
            conv: ConvId::Direct([1; 32]),
            channel: None,
            from: [1; 32],
            body: String::new(),
            ts: 0,
            outgoing: false,
            status: MessageStatus::Received,
            attachment: Some(AttachmentView {
                name: "f".into(),
                mime: mime.into(),
                size: 1,
                dims: None,
                duration_ms,
            }),
            reply: None,
            edited: false,
            reactions: Vec::new(),
            pin: Some(Pin {
                on: at > 0,
                by: [1; 32],
                at,
            }),
            read_by: Vec::new(),
            expires: None,
            call: None,
            preview: None,
            forwarded: false,
            removed: None,
            given: None,
            parts: None,
        };
        let all = [
            message("image/png", None, 0),
            message("video/mp4", None, 5),
            message("application/pdf", None, 7),
            message("audio/ogg", Some(9), 6),
        ];
        let of = |part: KeptPart| part.of(&all).iter().map(|m| m.id[0]).collect::<Vec<_>>();
        assert_eq!(of(KeptPart::Media), [5, 0]);
        assert_eq!(of(KeptPart::Files), [7], "not a voice message");
        assert_eq!(of(KeptPart::Pins), [7, 6, 5], "the last pinned first");
    }
}
