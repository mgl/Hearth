//! Messages of the open conversation, and what is done with one: answer it,
//! react to it, edit it, delete it.

use super::picker::PickFor;
use super::sending::Chosen;
use super::text::Words;
use super::*;
use gpui::{Anchor, ClipboardEntry, HighlightStyle, Point, UnderlineStyle};
use gpui_component::popover::Popover;
use std::ops::Range;

/// After a sign, asks for it as an emoji.
#[cfg(any(target_os = "linux", target_arch = "wasm32"))]
const IN_COLOR: char = '\u{fe0f}';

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
pub(super) fn with_emojis<E: Styled>(mut e: E) -> E {
    #[cfg(any(target_os = "linux", target_arch = "wasm32"))]
    {
        let fonts = vec![crate::assets::EMOJI_FONT.to_string()];
        e.text_style().font_fallbacks = Some(gpui::FontFallbacks::from_fonts(fonts));
    }
    e
}

/// An emoji, in color even if the font has one in black and white.
pub(super) fn emoji(text: &str) -> Div {
    let e = div().child(text.to_string());
    #[cfg(any(target_os = "linux", target_arch = "wasm32"))]
    let e = e.font_family(crate::assets::EMOJI_FONT);
    e
}

/// Where a text asks for an emoji in color though its font may have the sign
/// in black and white, like the heart, with the font that has it.
fn in_color(text: &str) -> Vec<(Range<usize>, SharedString)> {
    #[cfg(any(target_os = "linux", target_arch = "wasm32"))]
    if text.contains(IN_COLOR) {
        use unicode_segmentation::UnicodeSegmentation;
        let signs = (text.grapheme_indices(true)).filter(|(_, g)| g.contains(IN_COLOR));
        return signs
            .map(|(at, g)| (at..at + g.len(), crate::assets::EMOJI_FONT.into()))
            .collect();
    }
    let _ = text;
    Vec::new()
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

/// Lines and characters of a message shown at first.
const FOLD_LINES: usize = 30;
const FOLD_CHARS: usize = 3000;

/// The start of a text too long to show at once.
fn fold(text: &str) -> Option<&str> {
    let line = text.match_indices('\n').nth(FOLD_LINES - 1).map(|l| l.0);
    let char = text.char_indices().nth(FOLD_CHARS).map(|c| c.0);
    let end = line.into_iter().chain(char).min()?;
    Some(text[..end].trim_end())
}

/// Where the links of a text are: web pages, and invites to Hearth.
fn links(text: &str) -> Vec<Range<usize>> {
    let mut links: Vec<Range<usize>> = Vec::new();
    for (start, _) in text.match_indices("://") {
        let Some(scheme) = ["https", "http", "hearth"]
            .into_iter()
            .find(|s| text[..start].ends_with(s))
        else {
            continue;
        };
        let from = start - scheme.len();
        let inside = links.last().is_some_and(|l| from < l.end);
        if inside || text[..from].ends_with(char::is_alphanumeric) {
            continue;
        }
        let rest = &text[from..];
        let end = rest.find(|c: char| c.is_whitespace() || "<>\"".contains(c));
        let mut link = &rest[..end.unwrap_or(rest.len())];
        let count = |c| link.matches(c).count();
        let mut unopened = count(')').saturating_sub(count('('));
        // what ends the sentence is not the link's, nor a parenthesis it does
        // not open
        while let Some(shorter) = link
            .strip_suffix(|c| ".,;:!?'*_…»".contains(c))
            .or_else(|| {
                let shorter = link.strip_suffix(')').filter(|_| unopened > 0)?;
                unopened -= 1;
                Some(shorter)
            })
        {
            link = shorter;
        }
        if link.len() > scheme.len() + 3 {
            links.push(from..from + link.len());
        }
    }
    links
}

/// The first line of a message with one of `words`, or else its first line,
/// or the name of its file.
pub(super) fn excerpt(m: &MessageView, words: &[&str]) -> String {
    let holds = |l: &&str| words.iter().any(|w| l.to_lowercase().contains(w));
    let line = m.body.lines().find(holds).or(m.body.lines().next());
    match (&m.attachment, line) {
        (_, Some(line)) => line.chars().take(200).collect(),
        (Some(a), None) if a.is_voice() => t!("Voice message").into(),
        (Some(a), None) => a.name.clone(),
        (None, None) => String::new(),
    }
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

impl HearthApp {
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
        let body = text.trim().to_string();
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
                    Some(quote) => (I::Quote, title, quote.lines().collect::<Vec<_>>().join(" ")),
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
        let grouped = !new_day
            && !fresh
            && m.reply.is_none()
            && prev.is_some_and(|q| {
                q.call.is_none() && q.from == m.from && m.ts.saturating_sub(q.ts) < 5 * 60_000
            });
        let (id, ts) = (m.id, m.ts);
        let row = match m.call {
            Some(end) => self.render_call_line(&m, end, p, cx),
            None => self.render_row(ix, m, grouped, p, cx),
        };
        // the row in the column, under its day if it is the first of it
        let row = div().w_full().max_w(px(COLUMN_W)).mx_auto().child(row);
        let row = match self.arrived == Some(id) {
            true => {
                appear(SharedString::from(format!("arrived-{}", hex(&id))), row).into_any_element()
            }
            false => row.into_any_element(),
        };
        v_flex()
            .w_full()
            .when(ix == 0, |d| d.children(self.forgotten_line(p, cx)))
            .when(new_day, |d| d.child(day_line(ts, p)))
            .when(fresh, |d| d.child(reading::fresh_line(p)))
            .child(row)
            .into_any_element()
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
        let pending = m.status == MessageStatus::Pending;
        let failed = m.status == MessageStatus::Failed;
        let hover = p.muted.opacity(0.6);
        let attachment = m
            .attachment
            .clone()
            .map(|a| self.render_attachment(&m, &a, p, cx));
        let body = h_flex()
            .items_start()
            .gap_2()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .when(!m.body.is_empty(), |d| {
                        d.child(
                            div()
                                .text_color(if pending { p.muted_fg } else { p.fg })
                                .child(self.render_text(ix, &m, cx)),
                        )
                    })
                    .children(attachment)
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
            .when(pending, |d| {
                d.child(div().pt_1().child(icon(I::Clock, 12., p.muted_fg)))
            })
            .children(self.read_mark(&m, p));
        let row = h_flex()
            .items_start()
            .gap_3()
            // what is lit under the pointer stays off the edges
            .mx(px(if self.narrow { 4. } else { 8. }))
            .px(px(if self.narrow { 8. } else { 12. }))
            .rounded(p.radius)
            .relative()
            .id(format!("message-{}", hex(&id)))
            // a finger is over nothing: a long press opens the menu instead
            .on_hover(cx.listener(move |this, over: &bool, window, cx| {
                if *over && !window.last_input_was_touch() {
                    this.hovered = Some(id);
                } else {
                    this.hovered.take_if(|h| *h == id);
                }
                this.panes.draw_main(cx);
            }))
            .when(self.marked == Some(m.id), |d| d.bg(p.warning.opacity(0.12)))
            .on_menu(Self::shows_menu(id, cx))
            .hover(move |s| s.bg(hover));
        let row = if grouped {
            row.py_0p5()
                .child(div().w(px(40.)).flex_none())
                .child(div().flex_1().min_w_0().child(body))
        } else {
            let name = self.name_of(&m.from);
            row.pt_3()
                .pb_0p5()
                .child(div().pt_0p5().child(self.person(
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
                                        .text_color(p.fg)
                                        .hover(|s| s.underline()),
                                )
                                .child(small(fmt_clock(m.ts), p).flex_none()),
                        )
                        .children(m.reply.as_ref().map(|r| self.render_quote(ix, r, p, cx)))
                        .child(body),
                )
        };
        // only where they show: they would be a third of the work of a frame
        let shown = [self.hovered, self.reacting].contains(&Some(id));
        let actions = shown && !self.is_request(m.conv);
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
        let (what, color) = match (end, m.outgoing) {
            (CallEnd::Missed, false) => (t!("Missed call"), p.danger),
            (CallEnd::Missed, true) => (t!("Call, no answer"), p.muted_fg),
            (CallEnd::Declined, false) => (t!("Call, which you declined"), p.muted_fg),
            (CallEnd::Declined, true) => (t!("Call, declined"), p.muted_fg),
            (CallEnd::Ended { secs }, _) => {
                (t!("Call, %{time}", time = fmt_length(secs)), p.muted_fg)
            }
        };
        let (conv, id) = (m.conv, m.id);
        h_flex()
            .id(format!("call-{}", hex(&id)))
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

    /// Follow a link of a message.
    pub(super) fn open_link(&mut self, link: &str, window: &mut Window, cx: &mut Context<Self>) {
        match Link::parse(link) {
            Some(invite) => self.open_add_contact(Some(invite), window, cx),
            None if link.starts_with("hearth") => {}
            None => cx.open_url(link),
        }
    }

    pub(super) fn delete_message(
        &mut self,
        m: &MessageView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (conv, id) = (m.conv, m.id);
        if m.outgoing && m.call.is_none() {
            self.open_modal(Modal::DeleteMessage(conv, id), window, cx);
        } else {
            self.client.send(Command::DeleteMessage { conv, id });
        }
    }

    /// A message's text, of which only the start shows if it is long.
    fn render_text(&self, ix: usize, m: &MessageView, cx: &mut Context<Self>) -> AnyElement {
        let Some(start) = fold(&m.body) else {
            return self.render_words(ix, m.id, &m.body, cx).into_any_element();
        };
        let (id, open) = (m.id, self.unfolded.contains(&m.id));
        let text = if open { &m.body } else { start };
        let more = if open {
            t!("Show less")
        } else {
            t!("Show more")
        };
        let turn = cx.listener(move |this, _: &ClickEvent, _, cx| {
            if !this.unfolded.remove(&id) {
                this.unfolded.insert(id);
            }
            this.remeasure(id);
            cx.notify();
        });
        v_flex()
            .items_start()
            .gap_1()
            .child(self.render_words(ix, id, text, cx))
            .child(
                Button::new(SharedString::from(format!("fold-{}", hex(&id))))
                    .label(more)
                    .link()
                    .small()
                    .on_click(turn),
            )
            .into_any_element()
    }

    /// The text `body` of the message at `ix`, whose links open.
    fn render_words(&self, ix: usize, id: MsgId, body: &str, cx: &mut Context<Self>) -> Words {
        let words = Words::new(
            format!("text-{}-{}", hex(&id), body.len()),
            body.to_string(),
            ix,
            self.aimed.clone(),
        );
        let links = links(body);
        let mut named = self.mentions_in(body);
        named.retain(|(r, _)| !links.iter().any(|l| l.contains(&r.start)));
        let mut colored = in_color(body);
        colored.retain(|(r, _)| {
            let styled = links.iter().chain(named.iter().map(|(r, _)| r));
            !styled.into_iter().any(|s| s.contains(&r.start))
        });
        if links.is_empty() && named.is_empty() && colored.is_empty() {
            return words;
        }
        let warning = cx.theme().warning;
        let named = named.into_iter().map(|(r, us)| {
            let style = HighlightStyle {
                font_weight: Some(FontWeight::SEMIBOLD),
                background_color: us.then(|| warning.opacity(0.25)),
                ..Default::default()
            };
            (r, style)
        });
        let style = HighlightStyle {
            underline: Some(UnderlineStyle {
                thickness: px(1.),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut styles: Vec<_> = links.iter().map(|l| (l.clone(), style)).collect();
        styles.extend(named);
        // a font is for a whole run: each of these is one
        styles.extend((colored.iter()).map(|(r, _)| (r.clone(), HighlightStyle::default())));
        styles.sort_by_key(|(r, _)| r.start);
        let view = cx.entity();
        words
            .styled(|text| {
                text.with_highlights(styles)
                    .with_font_family_overrides(colored)
            })
            .links(links, move |link, window, cx| {
                view.update(cx, |this, cx| this.open_link(link, window, cx))
            })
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
        let go = cx.listener(move |this, _: &ClickEvent, _, cx| this.show_message(to, cx));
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
                .child(passage.to_string());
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
    fn render_actions(&self, m: MessageView, grouped: bool, p: Pal, cx: &mut Context<Self>) -> Div {
        let top = if grouped { -14. } else { 4. };
        let (id, outgoing) = (m.id, m.outgoing);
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
        let copy = (!m.body.is_empty()).then(|| {
            let body = m.body.clone();
            button("copy", I::Copy, t!("Copy the text"))
                .on_click(move |_, _, cx| menus::copy(body.clone(), cx))
        });
        let delete =
            button(
                "delete",
                I::Trash,
                if outgoing {
                    t!("Delete")
                } else {
                    t!("Delete for me")
                },
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.delete_message(&m, window, cx)
            }));
        h_flex()
            .absolute()
            .top(px(top))
            .right(px(8.))
            .p_0p5()
            .rounded(p.radius)
            .border_1()
            .border_color(p.border)
            .bg(p.popover)
            .shadow_sm()
            .child(reactions)
            .child(compose(
                button("reply", I::Reply, t!("Reply")),
                Composing::Reply(id.into()),
            ))
            .children(copy)
            .when(outgoing, |d| {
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

    #[cfg(target_os = "linux")]
    #[test]
    fn signs_are_in_color_only_when_asked_for_and_whole() {
        let text = "é ❤ ❤️ 🔥 👩‍❤️‍👨 1️⃣";
        let found = in_color(text);
        let signs: Vec<_> = found.iter().map(|(r, _)| &text[r.clone()]).collect();
        assert_eq!(signs, ["❤️", "👩‍❤️‍👨", "1️⃣"]);
        assert!(in_color("plain ❤").is_empty());
    }

    #[test]
    fn a_long_message_shows_its_start() {
        assert_eq!(fold("hello\nyou"), None);
        assert_eq!(fold(&"a\n".repeat(FOLD_LINES - 1)), None);
        let lines = "a\n".repeat(4000);
        assert_eq!(fold(&lines).unwrap().lines().count(), FOLD_LINES);
        assert_eq!(fold(&"é".repeat(FOLD_CHARS)), None);
        let long = "é".repeat(8000);
        assert_eq!(fold(&long).unwrap().chars().count(), FOLD_CHARS);
        assert_eq!(fold(&"\n".repeat(40)), Some(""));
    }

    #[test]
    fn a_link_with_a_long_tail_is_found_at_once() {
        let text = format!("http://a.b/(x){}", ")".repeat(1_000_000));
        let found = links(&text);
        assert_eq!(found.len(), 1);
        assert_eq!(&text[found[0].clone()], "http://a.b/(x)");
    }

    #[test]
    fn links_end_where_people_expect() {
        for (text, expected) in [
            ("see https://a.b/c?d=e#f.", &["https://a.b/c?d=e#f"][..]),
            (
                "(http://a.b) and https://w/X_(y)",
                &["http://a.b", "https://w/X_(y)"],
            ),
            (
                "<https://é.fr/ü>, «https://a.b»",
                &["https://é.fr/ü", "https://a.b"],
            ),
            ("hearth://add/7Hq?name=Bob!", &["hearth://add/7Hq?name=Bob"]),
            (
                "https://a.b/?u=https://c.d",
                &["https://a.b/?u=https://c.d"],
            ),
            ("ftp://a xhttp://b https:// http://...", &[]),
            ("://", &[]),
        ] {
            let found: Vec<_> = links(text).into_iter().map(|l| &text[l]).collect();
            assert_eq!(found, expected, "{text}");
        }
    }
}
