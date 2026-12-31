//! Messages of the open conversation, and what is done with one: answer it,
//! react to it, edit it, delete it.

use super::picker::PickFor;
use super::sending::Chosen;
use super::*;
use gpui::{Anchor, ClipboardEntry, MouseButton, Point};
use gpui_component::popover::Popover;
use hearth_client::markup::{plain, shows_nothing};
use std::time::Duration;

/// Lines of a passage quoted that show above an answer.
const QUOTE_LINES: usize = 6;

/// Reactions offered, six in a row.
const REACTIONS: [&str; 12] = [
    "👍", "❤️", "😂", "🎉", "😮", "😢", "🙏", "🔥", "👀", "✅", "👎", "😡",
];

/// What the composer is for, other than a new message.
#[derive(Clone, PartialEq)]
pub(super) enum Composing {
    /// To answer a message, or a passage of it.
    Reply(Reply),
    Edit(MsgId),
}

impl Composing {
    /// The message answered or edited.
    fn about(&self) -> MsgId {
        match self {
            Self::Reply(r) => r.to,
            Self::Edit(id) => *id,
        }
    }
}

/// Take what the font lacks from the emoji font.
pub(super) fn with_emojis<E: Styled>(e: E) -> E {
    #[cfg(any(target_os = "linux", target_arch = "wasm32"))]
    let e = {
        let mut e = e;
        let fonts = vec![crate::assets::EMOJI_FONT.to_string()];
        e.text_style().font_fallbacks = Some(gpui::FontFallbacks::from_fonts(fonts));
        e
    };
    e
}

/// An emoji, in color even if the font has one in black and white.
pub(super) fn emoji(text: &str) -> Div {
    let e = div().child(text.to_string());
    #[cfg(any(target_os = "linux", target_arch = "wasm32"))]
    let e = e.font_family(crate::assets::EMOJI_FONT);
    e
}

/// `emojis` in lines of `width`, each of which calls `pick`.
fn emoji_grid(
    emojis: &'static [&str],
    width: usize,
    pick: impl Fn(&'static str, &mut Window, &mut App) + Clone + 'static,
) -> Div {
    v_flex().gap_1().children(emojis.chunks(width).map(|line| {
        h_flex().gap_1().children(line.iter().map(|&what| {
            let pick = pick.clone();
            Button::new(what)
                .child(emoji(what))
                .ghost()
                .small()
                .on_click(move |_, window, cx| pick(what, window, cx))
        }))
    }))
}

/// How long a call was: `42 s`, `3 min`, `1 h 05`.
fn fmt_length(secs: u32) -> String {
    match secs {
        0..60 => t!("%{n} s", n = secs).into(),
        60..3600 => t!("%{n} min", n = secs / 60).into(),
        _ => t!(
            "%{h} h %{min}",
            h = secs / 3600,
            min = format!("{:02}", secs / 60 % 60)
        )
        .into(),
    }
}

/// A call, in the conversation.
pub(super) fn call_name(end: CallEnd, outgoing: bool) -> Cow<'static, str> {
    match (end, outgoing) {
        (CallEnd::Missed, false) => t!("Missed call"),
        (CallEnd::Missed, true) => t!("Call, no answer"),
        (CallEnd::Declined, false) => t!("Call, which you declined"),
        (CallEnd::Declined, true) => t!("Call, declined"),
        (CallEnd::Ended { secs }, _) => t!("Call, %{time}", time = fmt_length(secs)),
    }
}

/// A word found that many characters away may be out of sight.
const NEAR: usize = 16;

/// The first line of a message with one of `words`, or else its first line,
/// or the name of its file.
pub(super) fn excerpt(m: &MessageView, words: &[&str]) -> String {
    let holds = |l: &&str| words.iter().any(|w| l.to_lowercase().contains(w));
    let body = plain(&m.text());
    let line = body.lines().find(holds).or(body.lines().next());
    match (&m.attachment, line) {
        _ if m.removed.is_some() => t!("Deleted message").into(),
        (_, Some(line)) => near(line, words).chars().take(200).collect(),
        (Some(a), None) if a.is_voice() => t!("Voice message").into(),
        (Some(a), None) => a.name.clone(),
        (None, None) => String::new(),
    }
}

/// `line`, without its start when the first of `words` is far from it.
fn near<'a>(line: &'a str, words: &[&str]) -> Cow<'a, str> {
    let first = form::places(line, words).first().map_or(0, |r| r.start);
    if line[..first].chars().count() <= NEAR {
        return line.into();
    }
    let (back, _) = (line[..first].char_indices().rev())
        .nth(NEAR / 2)
        .expect("there are more");
    // from the start of a word, if there is one
    let from = line[back..first]
        .find(' ')
        .map_or(first, |space| back + space + 1);
    format!("…{}", &line[from..]).into()
}

/// The day of the messages below.
fn day_line(ts: u64, p: Pal) -> Div {
    let line = || div().flex_1().h_px().bg(p.border);
    h_flex()
        .w_full()
        .max_w(px(COLUMN_W))
        .mx_auto()
        .px_5()
        .pt_4()
        .pb_1()
        .gap_3()
        .child(line())
        .child(
            small(fmt_day(ts), p)
                .flex_none()
                .font_weight(FontWeight::MEDIUM),
        )
        .child(line())
}

/// Most messages leave, and most files come, at once: to say that one is on
/// its way would only blink.
const SLOW: Duration = Duration::from_secs(1);

/// Whether what started at `since` takes long enough to say so.
pub(super) fn is_slow(since: u64) -> bool {
    u128::from(now_ms().saturating_sub(since)) >= SLOW.as_millis()
}

impl HearthApp {
    /// Draw again once what starts now is slow.
    pub(super) fn draw_once_slow(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SLOW).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    pub(super) fn update_message(
        &mut self,
        conv: ConvId,
        id: MsgId,
        change: impl Fn(&mut MessageView),
    ) {
        for messages in self
            .history
            .get_mut(&conv)
            .into_iter()
            .chain([&mut self.visible])
        {
            if let Some(m) = messages.iter_mut().rev().find(|m| m.id == id) {
                change(m);
            }
        }
        self.remeasure(id);
    }

    pub(super) fn on_history_cleared(
        &mut self,
        conv: ConvId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for m in self.history.remove(&conv).into_iter().flatten() {
            self.forget_file(&m.id, cx);
        }
        if self.current == Some(conv) {
            if self.composing.is_some() {
                self.stop_composing(window, cx);
            }
            self.rebuild_visible();
        }
    }

    pub(super) fn remove_message(
        &mut self,
        conv: ConvId,
        id: MsgId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(h) = self.history.get_mut(&conv) {
            h.retain(|m| m.id != id);
        }
        self.forget_file(&id, cx);
        if let Some(ix) = self.visible.iter().rposition(|m| m.id == id) {
            self.visible.remove(ix);
            self.list.splice(ix..ix + 1, 0);
            // the next one may now have to name its author
            if ix < self.visible.len() {
                self.list.remeasure_items(ix..ix + 1);
            }
        }
        if self.composing.as_ref().is_some_and(|c| c.about() == id) {
            self.stop_composing(window, cx);
        }
    }

    /// Whether a message is being edited, rather than a new one written.
    pub(super) fn editing(&self) -> bool {
        matches!(self.composing, Some(Composing::Edit(_)))
    }

    fn find(&self, id: MsgId) -> Option<&MessageView> {
        self.visible.iter().rev().find(|m| m.id == id)
    }

    pub(super) fn reply_to(&mut self) -> Option<Reply> {
        match self.composing.take()? {
            Composing::Reply(r) => Some(r),
            edit => {
                self.composing = Some(edit);
                None
            }
        }
    }

    pub(super) fn send_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(conv) = self.current else { return };
        let text = self.composer.read(cx).value();
        let body = match shows_nothing(&text) {
            true => String::new(),
            false => text.trim().to_string(),
        };
        let captioned = match self.composing {
            Some(Composing::Edit(id)) => self.find(id).is_some_and(|m| m.attachment.is_some()),
            _ => false,
        };
        if body.is_empty() && !captioned {
            return;
        }
        if !fits(&body, MAX_MESSAGE, window, cx) {
            return;
        }
        if let Some(Composing::Edit(id)) = self.composing {
            self.client.send(Command::EditMessage { conv, id, body });
            self.stop_composing(window, cx);
            return;
        }
        let reply = self.reply_to();
        // who answers has read
        self.kept_unread = None;
        self.mark_read(window, cx);
        self.client.send(Command::SendText {
            conv,
            channel: self.channel.clone(),
            body,
            reply,
        });
        // they now wait for an answer
        crate::notify::ask();
        self.composer
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.saves_draft = None;
        self.save_draft(conv, self.channel.clone(), "");
    }

    /// Keep what is being written here for when we come back, and take up
    /// what was left in the conversation about to open.
    pub(super) fn switch_draft(
        &mut self,
        (conv, channel): (Option<ConvId>, &Option<String>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.current == conv && self.channel == *channel {
            return;
        }
        self.stop_composing(window, cx);
        self.keep_draft(cx);
        let draft = conv.and_then(|c| self.drafts.remove(&(c, channel.clone())));
        self.fill(draft.unwrap_or_default(), window, cx);
    }

    /// Put a text in the composer, and the cursor after it.
    fn fill(&mut self, text: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.update(cx, |s, cx| {
            s.set_value("", window, cx);
            s.insert(text, window, cx);
        });
    }

    pub(super) fn keep_draft(&mut self, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).value();
        if let Some(conv) = self.current.filter(|_| !text.trim().is_empty()) {
            self.save_draft(conv, self.channel.clone(), &text);
            self.drafts.insert((conv, self.channel.clone()), text);
        }
    }

    /// Answer or edit a message in the composer.
    pub(super) fn compose(&mut self, what: Composing, window: &mut Window, cx: &mut Context<Self>) {
        self.stop_composing(window, cx);
        if let Composing::Edit(id) = what {
            let Some(body) = self.find(id).map(|m| m.body.clone()) else {
                return;
            };
            self.keep_draft(cx);
            self.fill(body.into(), window, cx);
        }
        self.composing = Some(what);
        self.composer.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    /// Back to a new message, as it was before editing another.
    pub(super) fn stop_composing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Composing::Edit(_)) = self.composing.take()
            && let Some(conv) = self.current
        {
            let draft = self.drafts.remove(&(conv, self.channel.clone()));
            self.fill(draft.unwrap_or_default(), window, cx);
        }
        cx.notify();
    }

    /// Edit our last message, when nothing is being written. Whether it is.
    pub(super) fn edit_last(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.composing.is_some() || !self.composer.read(cx).value().is_empty() {
            return false;
        }
        if !self.current.is_some_and(|c| self.writes_in(c)) {
            return false;
        }
        let editable = |m: &&MessageView| m.outgoing && !m.body.is_empty();
        let Some(id) = self.visible.iter().rev().find(editable).map(|m| m.id) else {
            return false;
        };
        self.compose(Composing::Edit(id), window, cx);
        true
    }

    pub(super) fn react(&mut self, m: &MessageView, emoji: &str) {
        let ours = |(e, who): &(String, Vec<_>)| e == emoji && who.contains(&self.me);
        self.client.send(Command::React {
            conv: m.conv,
            id: m.id,
            emoji: emoji.into(),
            on: !m.reactions.iter().any(ours),
        });
    }

    /// Above the composer: what is being answered or edited.
    pub(super) fn render_composing(&self, p: Pal, cx: &mut Context<Self>) -> Option<Div> {
        let composing = self.composing.as_ref()?;
        let m = self.find(composing.about())?;
        let (what, title, text) = match composing {
            Composing::Reply(r) => {
                let title = t!("Replying to %{name}", name = self.name_of(&m.from));
                match m.quoted(r) {
                    Some(quote) => (
                        I::Quote,
                        title,
                        plain(quote).lines().collect::<Vec<_>>().join(" "),
                    ),
                    None => (I::Reply, title, excerpt(m, &[])),
                }
            }
            Composing::Edit(_) => (I::Pencil, t!("Editing"), excerpt(m, &[])),
        };
        Some(
            h_flex()
                .flex_none()
                .w_full()
                .max_w(px(COLUMN_W))
                .mx_auto()
                .mb_1()
                // the icon and the text above those of the composer
                .px(px(if self.narrow { 22. } else { 30. }))
                .gap_1p5()
                .text_xs()
                .text_color(p.muted_fg)
                .child(
                    h_flex()
                        .w(px(36.))
                        .flex_none()
                        .justify_center()
                        .child(icon(what, 14., p.muted_fg)),
                )
                .child(div().flex_none().text_color(p.fg).child(title))
                .child(div().flex_1().min_w_0().truncate().child(text))
                .child(
                    Button::new("stop-composing")
                        .icon(I::X)
                        .quiet(p)
                        .xsmall()
                        .tooltip(t!("Cancel (Esc)"))
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.stop_composing(window, cx)
                        })),
                ),
        )
    }

    pub(super) fn render_message(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let p = Pal::of(cx);
        if ix == 0 {
            self.load_older();
        }
        let Some(m) = self.visible.get(ix).cloned() else {
            return div().into_any_element();
        };
        let prev = ix.checked_sub(1).and_then(|i| self.visible.get(i));
        let new_day = prev.is_none_or(|q| !same_day(q.ts, m.ts));
        let fresh = self.fresh == Some(m.id);
        let past = self.past_line(prev, &m, p);
        let grouped = !new_day
            && !fresh
            && past.is_none()
            && m.reply.is_none()
            && prev.is_some_and(|q| {
                q.call.is_none() && q.from == m.from && m.ts.saturating_sub(q.ts) < 5 * 60_000
            });
        let ts = m.ts;
        let row = match m.call {
            Some(end) => self.render_call_line(&m, end, p, cx),
            None => self.render_row(ix, m, grouped, p, cx),
        };
        // the row in the column, under its day if it is the first of it
        let row = div().w_full().max_w(px(COLUMN_W)).mx_auto().child(row);
        v_flex()
            .w_full()
            .when(ix == 0, |d| d.children(self.forgotten_line(p, cx)))
            .children(past)
            .when(new_day, |d| d.child(day_line(ts, p)))
            .when(fresh, |d| d.child(reading::fresh_line(p)))
            .child(row)
            .into_any_element()
    }

    /// A message, as a screen reader says it.
    fn told(&self, m: &MessageView) -> String {
        let from = match m.outgoing {
            true => t!("You").into(),
            false => self.name_of(&m.from),
        };
        let text = match m.text().as_ref() {
            "" => excerpt(m, &[]),
            text => plain(text),
        };
        let mut told = format!("{from}, {}: {text}", fmt_clock(m.ts));
        let state = match m.status {
            MessageStatus::Failed => Some(t!("Not sent")),
            _ if m.edited => Some(t!("Edited")),
            _ => None,
        };
        if let Some(state) = state {
            told += &format!(" ({state})");
        }
        told
    }

    /// What the link of a message leads to, as its author saw it.
    fn render_preview(
        &mut self,
        m: &MessageView,
        preview: &Preview,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let id = m.id;
        // as for any picture: not from a stranger
        let shows = !self.is_request(m.conv) && (self.preferences.show_pictures || m.outgoing);
        let picture = preview.picture.as_ref().filter(|_| shows).map(|data| {
            let image = self.link_pictures.entry(id).or_insert_with(|| {
                let jpeg = gpui::ImageFormat::Jpeg;
                Arc::new(gpui::Image::from_bytes(jpeg, data.to_vec()))
            });
            gpui::img(image.clone())
                .flex_none()
                .w(px(88.))
                .h(px(66.))
                .rounded(p.radius)
                .object_fit(gpui::ObjectFit::Cover)
        });
        let url = preview.url.clone();
        let opens = !self.is_request(m.conv);
        // the site as the link names it: what it says of itself may be a lie
        let site = caution::target(&url).map_or_else(String::new, |t| t.site);
        let texts = v_flex()
            .flex_1()
            .min_w_0()
            .gap_0p5()
            .child(small(site, p).truncate())
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .line_clamp(2)
                    .child(preview.title.clone()),
            )
            .when(!preview.text.is_empty(), |d| {
                d.child(small(preview.text.clone(), p).line_clamp(2))
            });
        h_flex()
            .id(SharedString::from(format!("link-{}", hex(&id))))
            .w(px(440.))
            .max_w_full()
            .items_start()
            .gap_3()
            .p_3()
            .rounded(px(10.))
            .border_1()
            .border_color(p.border)
            .bg(p.muted.opacity(0.3))
            .child(texts)
            .children(picture)
            .when(opens, |d| {
                d.pressable(Role::Link, preview.title.clone(), p)
                    .cursor_pointer()
                    .hover(|s| s.bg(p.muted.opacity(0.6)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.open_link(&url, window, cx);
                    }))
            })
    }

    /// A message; `grouped` with the one before, it does not name its author.
    fn render_row(
        &mut self,
        ix: usize,
        m: MessageView,
        grouped: bool,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let id = m.id;
        let pending = m.status == MessageStatus::Pending && is_slow(m.ts);
        let failed = m.status == MessageStatus::Failed;
        let hover = p.muted.opacity(0.6);
        let attachment = m
            .attachment
            .clone()
            .map(|a| self.render_attachment(&m, &a, p, cx));
        let link = m.preview.clone();
        let link = link.map(|preview| self.render_preview(&m, &preview, p, cx));
        let text = (!m.body.is_empty()).then(|| {
            div()
                .text_color(if pending { p.muted_fg } else { p.fg })
                .child(self.render_text(ix, &m, p, cx))
        });
        let parts = m.parts.clone();
        let text = match parts.as_ref().and_then(|parts| parts.card.as_ref()) {
            Some(card) => Some(self.render_card(card, text, p)),
            None => text,
        };
        let rows = parts.filter(|parts| !parts.rows.is_empty());
        let rows = rows.map(|parts| self.render_rows(&m, &parts.rows, p, cx));
        let asides = self.render_asides(ix, &m, p, cx);
        let body = h_flex()
            .items_start()
            .gap_2()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .when(m.forwarded, |d| {
                        d.child(
                            h_flex()
                                .gap_1()
                                .text_xs()
                                .text_color(p.muted_fg)
                                .child(icon(I::Forward, 12., p.muted_fg))
                                .child(t!("Forwarded")),
                        )
                    })
                    .children(m.removed.map(|by| {
                        let text = t!("Deleted by %{name}", name = self.name_of(&by));
                        h_flex()
                            .gap_1p5()
                            .text_sm()
                            .text_color(p.muted_fg)
                            .child(icon(I::Trash, 13., p.muted_fg).flex_none())
                            .child(div().flex_1().min_w_0().italic().child(text))
                    }))
                    .children(text)
                    .children(attachment)
                    .children(link)
                    .children(rows)
                    .when(m.pinned(), |d| {
                        d.child(
                            h_flex()
                                .gap_1()
                                .text_xs()
                                .text_color(p.muted_fg)
                                .child(icon(I::Pin, 12., p.muted_fg))
                                .child(t!("Pinned")),
                        )
                    })
                    .when(m.edited, |d| {
                        d.child(div().text_xs().text_color(p.muted_fg).child(t!("Edited")))
                    })
                    .when(!m.reactions.is_empty(), |d| {
                        d.child(self.render_reactions(&m, p, cx))
                    })
                    .children(asides)
                    .when(failed, |d| {
                        d.child(
                            h_flex()
                                .gap_1()
                                .text_xs()
                                .text_color(p.danger)
                                .child(icon(I::CircleAlert, 12., p.danger))
                                .child(t!("Not sent")),
                        )
                    }),
            )
            // the text keeps its width when one comes
            .when(m.outgoing, |d| {
                let clock = || div().pt_1().child(icon(I::Clock, 12., p.muted_fg));
                let mark = h_flex().flex_none().min_w(px(14.)).justify_end();
                d.child(
                    mark.when(pending, |d| d.child(clock()))
                        .children(self.read_mark(&m, p)),
                )
            });
        // from here on, its row and what can be done with it are one thing
        let lit = [self.hovered, self.handled, self.reacting].contains(&Some(id));
        let row = h_flex()
            .items_start()
            .gap_3()
            // what is lit under the pointer stays off the edges
            .mx(px(if self.narrow { 4. } else { 8. }))
            .px(px(if self.narrow { 8. } else { 12. }))
            .rounded(p.radius)
            .relative()
            .id(format!("message-{}", hex(&id)))
            .reached(Role::ListItem, self.told(&m), p)
            // what is typed after a click is for the composer
            .on_mouse_down(MouseButton::Left, {
                let focus = self.focus.clone();
                move |_, window, cx| {
                    if !window.default_prevented() {
                        window.focus(&focus, cx);
                        window.prevent_default();
                    }
                }
            })
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                // Enter does what a right click does
                if let ClickEvent::Keyboard(e) = e {
                    let at = e.bounds.origin + gpui::point(px(64.), px(24.));
                    this.open_message_menu(id, at, window, cx);
                }
            }))
            // a finger is over nothing: a long press opens the menu instead
            .on_hover(cx.listener(move |this, over: &bool, window, cx| {
                if *over && !window.last_input_was_touch() {
                    (this.hovered, this.handled) = (Some(id), None);
                } else {
                    this.hovered.take_if(|h| *h == id);
                }
                this.panes.draw_main(cx);
            }))
            .when(self.marked == Some(m.id), |d| d.bg(p.warning.opacity(0.12)))
            .when(lit, |d| d.bg(hover))
            .on_menu(Self::shows_menu(id, cx));
        let row = if grouped {
            row.py_0p5()
                .child(div().w(px(40.)).flex_none())
                .child(div().flex_1().min_w_0().child(body))
        } else {
            let name = self.name_of(&m.from);
            let color = self.role_color(&m.conv, &m.from, p).unwrap_or(p.fg);
            row.pt_3()
                .pb_0p5()
                .child(div().pt_0p5().child(self.person_beside(
                    format!("face-{}", hex(&id)),
                    m.from,
                    self.face(&m.from, 40.),
                    cx,
                )))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(
                            h_flex()
                                .items_baseline()
                                .gap_2()
                                .line_height(scaled(22.))
                                .child(
                                    self.person(format!("name-{}", hex(&id)), m.from, name, cx)
                                        .min_w_0()
                                        .truncate()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(color)
                                        .hover(|s| s.underline()),
                                )
                                .when(self.is_bot(&m.conv, &m.from), |d| d.child(bots::badge(p)))
                                .child(small(fmt_clock(m.ts), p).flex_none()),
                        )
                        .children(m.reply.as_ref().map(|r| self.render_quote(ix, r, p, cx)))
                        .child(body),
                )
        };
        // only where they show: they would be a third of the work of a frame
        let actions = lit && !self.is_request(m.conv);
        row.when(actions, |d| d.child(self.render_actions(m, grouped, p, cx)))
    }

    /// A call, among the messages.
    fn render_call_line(
        &self,
        m: &MessageView,
        end: CallEnd,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let what = call_name(end, m.outgoing);
        let color = match (end, m.outgoing) {
            (CallEnd::Missed, false) => p.danger,
            _ => p.muted_fg,
        };
        let (conv, id) = (m.conv, m.id);
        h_flex()
            .id(format!("call-{}", hex(&id)))
            .role(Role::ListItem)
            .aria_label(format!("{what}, {}", fmt_clock(m.ts)))
            .group(MESSAGE)
            .on_menu(Self::shows_menu(id, cx))
            .px_5()
            .py_1p5()
            .gap_3()
            .text_sm()
            .text_color(p.muted_fg)
            .child(h_flex().w(px(40.)).flex_none().justify_center().child(icon(
                I::Phone,
                14.,
                color,
            )))
            .child(div().text_color(color).child(what))
            .child(small(fmt_clock(m.ts), p))
            .child(
                div()
                    .invisible()
                    .group_hover(MESSAGE, |s| s.visible())
                    .child(
                        Button::new(format!("forget-{}", hex(&id)))
                            .icon(I::Trash)
                            .quiet(p)
                            .xsmall()
                            .tooltip(t!("Delete for me"))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
                                this.client.send(Command::DeleteMessage { conv, id })
                            })),
                    ),
            )
    }

    /// What a right click or a long press on a message does.
    pub(super) fn shows_menu(
        id: MsgId,
        cx: &mut Context<Self>,
    ) -> impl Fn(&Point<Pixels>, &mut Window, &mut App) + 'static {
        cx.listener(move |this, at: &Point<Pixels>, window, cx| {
            this.open_message_menu(id, *at, window, cx)
        })
    }

    /// Follow a link of a message, once the user knows where it leads if it
    /// may lie about that.
    pub(super) fn open_link(&mut self, link: &str, window: &mut Window, cx: &mut Context<Self>) {
        match Link::parse(link) {
            Some(invite) => self.open_add_contact(Some(invite), window, cx),
            None if link.starts_with("hearth") => {}
            None => match caution::target(link) {
                Some(to) if to.doubt.is_some() => self.open_modal(Modal::Link(to), window, cx),
                Some(to) => cx.open_url(&to.url),
                None => window.push_notification(
                    Notification::warning(t!("This link is not a valid address.")),
                    cx,
                ),
            },
        }
    }

    pub(super) fn delete_message(
        &mut self,
        m: &MessageView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (conv, id) = (m.conv, m.id);
        if m.outgoing && m.call.is_none() && m.removed.is_none() {
            self.open_modal(Modal::DeleteMessage(conv, id), window, cx);
        } else if self.removes(m) {
            self.open_modal(Modal::RemoveMessage(Box::new(m.clone())), window, cx);
        } else {
            self.client.send(Command::DeleteMessage { conv, id });
        }
    }

    /// Whether we may delete this message of someone else for the group.
    pub(super) fn removes(&self, m: &MessageView) -> bool {
        let ConvId::Group(g) = m.conv else {
            return false;
        };
        let group = self.groups.get(&g).filter(|g| g.accepted);
        !m.outgoing && m.removed.is_none() && group.is_some_and(|g| g.may_delete(&m.from))
    }

    /// Where the messages given by who let us in start and end.
    fn past_line(&self, prev: Option<&MessageView>, m: &MessageView, p: Pal) -> Option<Div> {
        let before = prev.and_then(|q| q.given);
        let text = match m.given {
            given if given == before => return None,
            Some(by) => t!(
                "From before you joined. %{name} gave you these messages: only they vouch for \
                 who wrote them.",
                name = self.name_of(&by)
            ),
            None => t!("You joined the group."),
        };
        let line = div().w_full().max_w(px(COLUMN_W)).mx_auto().px_5().pt_4();
        Some(line.child(small(text, p).text_center()))
    }

    /// Picks an emoji for the composer.
    pub(super) fn emoji_button(&self, cx: &mut Context<Self>) -> Button {
        Button::new("emoji")
            .icon(I::FaceSlightlySmilingPlus)
            .quiet(Pal::of(cx))
            .tooltip(t!("Emoji"))
            .on_click(cx.listener(|this, ev: &ClickEvent, window, cx| {
                this.open_picker(PickFor::Composer, ev.position(), window, cx)
            }))
    }

    /// Offer to send the picture or the files of the clipboard. Whether it
    /// has some: a text comes first.
    pub(super) fn paste(
        &mut self,
        item: &ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let entries = item.entries();
        if entries
            .iter()
            .any(|e| matches!(e, ClipboardEntry::String(_)))
        {
            return false;
        }
        let pasted = entries.iter().find_map(|e| match e {
            ClipboardEntry::Image(i) => Some(Chosen::Image(Arc::new(i.clone()))),
            #[cfg(not(target_arch = "wasm32"))]
            ClipboardEntry::ExternalPaths(p) => Some(Chosen::Paths(p.paths().to_vec())),
            _ => None,
        });
        let Some(pasted) = pasted else { return false };
        // once the paste is over: the dialog takes the focus
        cx.defer_in(window, |this, window, cx| {
            this.send_chosen(pasted, true, window, cx)
        });
        true
    }

    /// The message answered by the one at `ix`; a click goes to it.
    fn render_quote(&self, ix: usize, r: &Reply, p: Pal, cx: &mut Context<Self>) -> AnyElement {
        let to = r.to;
        let quote = h_flex()
            .id(("quote", ix))
            .gap_1p5()
            .pl_2()
            .border_l_2()
            .border_color(p.border)
            .text_xs()
            .text_color(p.muted_fg);
        let go = cx.listener(move |this, _: &ClickEvent, _, cx| {
            cx.stop_propagation();
            this.show_message(to, cx)
        });
        let Some(m) = self.find(to) else {
            return if self.has_older() {
                quote
                    .cursor_pointer()
                    .child(t!("An older message"))
                    .on_click(go)
            } else {
                quote.child(t!("A message no longer here"))
            }
            .into_any_element();
        };
        let quote = quote
            .cursor_pointer()
            .hover(move |s| s.text_color(p.fg))
            .on_click(go);
        let name = div()
            .flex_none()
            .font_weight(FontWeight::MEDIUM)
            .child(self.name_of(&m.from));
        if let Some(passage) = m.quoted(r) {
            let passage = div()
                .w_full()
                .text_sm()
                .line_clamp(QUOTE_LINES)
                .child(plain(passage));
            return quote
                .flex_col()
                .items_start()
                .gap_0p5()
                .py_0p5()
                .border_color(p.primary.opacity(0.6))
                .child(name)
                .child(passage)
                .into_any_element();
        }
        quote
            .child(name)
            .child(div().flex_1().min_w_0().truncate().child(excerpt(m, &[])))
            .into_any_element()
    }

    fn render_reactions(&self, m: &MessageView, p: Pal, cx: &mut Context<Self>) -> Div {
        h_flex()
            .flex_wrap()
            .gap_1()
            .py_0p5()
            .children(m.reactions.iter().enumerate().map(|(i, (emoji, who))| {
                let ours = who.contains(&self.me);
                let names: Vec<_> = who.iter().map(|w| self.name_of(w)).collect();
                let (m, what) = (m.clone(), emoji.clone());
                Button::new(format!("reaction-{}-{i}", hex(&m.id)))
                    .child(
                        h_flex()
                            .gap_1p5()
                            .child(self::emoji(emoji))
                            .child(who.len().to_string()),
                    )
                    .outline()
                    .h(px(26.))
                    .px_2()
                    .text_size(px(13.))
                    .rounded(px(13.))
                    .selected(ours)
                    .when(ours, |b| {
                        b.border_color(p.primary).bg(p.primary.opacity(0.15))
                    })
                    .tooltip(names.join(", "))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, _| this.react(&m, &what)))
            }))
    }

    /// What can be done with a message, shown under the pointer: beside its
    /// author if there is room, or else over the end of the message before.
    fn render_actions(
        &self,
        m: MessageView,
        grouped: bool,
        p: Pal,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let top = if grouped { -14. } else { 4. };
        let (id, outgoing, removed) = (m.id, m.outgoing, m.removed.is_some());
        let writes = self.writes_in(m.conv);
        let button = |name: &str, what: I, tip: Cow<'static, str>| {
            Button::new(format!("{name}-{}", hex(&id)))
                .icon(what)
                .quiet(p)
                .small()
                .size(px(28.))
                .tooltip(tip)
        };
        let compose = |b: Button, what: Composing| {
            b.on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.compose(what.clone(), window, cx)
            }))
        };
        let (view, picked) = (cx.entity(), m.clone());
        let reactions = Popover::new(format!("react-{}", hex(&id)))
            .anchor(Anchor::TopRight)
            .open(self.reacting == Some(id))
            .on_open_change(cx.listener(move |this, open: &bool, _, cx| {
                this.reacting = open.then_some(id);
                cx.notify();
            }))
            .trigger(button(
                "add-reaction",
                I::FaceSlightlySmilingPlus,
                t!("React"),
            ))
            .content(move |_, _, _| {
                let (view, m) = (view.clone(), picked.clone());
                let (more, all) = (view.clone(), m.clone());
                emoji_grid(&REACTIONS, 6, move |what, _, cx| {
                    view.update(cx, |this, cx| {
                        this.react(&m, what);
                        this.reacting = None;
                        cx.notify();
                    })
                })
                .child(
                    Button::new("more-emojis")
                        .label(t!("All emojis"))
                        .ghost()
                        .small()
                        .on_click(move |ev, window, cx| {
                            let what = PickFor::Reaction(Box::new(all.clone()));
                            more.update(cx, |this, cx| {
                                this.reacting = None;
                                this.open_picker(what, ev.position(), window, cx)
                            })
                        }),
                )
            });
        let body = m.text().into_owned();
        let copy = (!body.is_empty()).then(|| {
            button("copy", I::Copy, t!("Copy the text"))
                .on_click(move |_, _, cx| menus::copy(body.clone(), cx))
        });
        let delete =
            button(
                "delete",
                I::Trash,
                if outgoing && !removed || self.removes(&m) {
                    t!("Delete")
                } else {
                    t!("Delete for me")
                },
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.delete_message(&m, window, cx)
            }));
        h_flex()
            .id("actions")
            // it goes over the message before, which must not take the pointer
            .block_mouse_except_scroll()
            .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                match over {
                    true => this.handled = Some(id),
                    false => drop(this.handled.take_if(|h| *h == id)),
                }
                this.panes.draw_main(cx);
            }))
            .absolute()
            .top(px(top))
            .right(px(8.))
            .p_0p5()
            .rounded(p.radius)
            .border_1()
            .border_color(p.border)
            .bg(p.popover)
            .shadow_sm()
            .when(!removed, |d| d.child(reactions))
            .when(writes && !removed, |d| {
                d.child(compose(
                    button("reply", I::Reply, t!("Reply")),
                    Composing::Reply(id.into()),
                ))
            })
            .children(copy)
            .when(outgoing && writes && !removed, |d| {
                d.child(compose(
                    button("edit", I::Pencil, t!("Edit")),
                    Composing::Edit(id),
                ))
            })
            .child(delete)
    }
}

/// Group of a message's row: what shows when the pointer is over it.
const MESSAGE: &str = "message";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_excerpt_starts_near_what_was_sought() {
        let line = "we could all meet for a dinner on friday";
        assert_eq!(near(line, &[]), line);
        assert_eq!(near(line, &["meet"]), line);
        assert_eq!(near(line, &["dinner"]), "…for a dinner on friday");
        assert_eq!(near(&"é".repeat(30), &["x"]), "é".repeat(30));
        let long = format!("{}x", "é".repeat(30));
        assert_eq!(near(&long, &["x"]), "…x");
    }

    #[test]
    fn calls_have_a_readable_length() {
        for (secs, expected) in [
            (0, "0 s"),
            (59, "59 s"),
            (60, "1 min"),
            (3599, "59 min"),
            (3900, "1 h 05"),
        ] {
            assert_eq!(fmt_length(secs), expected);
        }
    }
}
