//! What is read, or marked as unread again, and who read what we wrote.

use super::*;
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use std::rc::Rc;

/// Makes the menu item that marks a conversation as read or unread.
type ReadItem = Rc<dyn Fn(&Entity<HearthApp>) -> PopupMenuItem>;

/// Above the first message that was not read.
pub(super) fn fresh_line(p: Pal) -> Div {
    let line = || div().flex_1().h_px().bg(p.primary.opacity(0.6));
    h_flex()
        .w_full()
        .max_w(px(COLUMN_W))
        .mx_auto()
        .px_5()
        .pt_3()
        .gap_3()
        .child(line())
        .child(
            div()
                .flex_none()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.primary)
                .child(t!("New messages")),
        )
        .child(line())
}

/// The first of the last `n` messages that count as unread.
fn first_unread(messages: &[MessageView], n: usize) -> Option<MsgId> {
    let news = messages.iter().rev().filter(|m| m.is_news());
    news.take(n).last().map(|m| m.id)
}

impl HearthApp {
    /// Unread messages of a conversation, or of one channel.
    pub(super) fn unread_there(&self, conv: &ConvId, channel: Option<&str>) -> u32 {
        match (conv, channel) {
            (ConvId::Direct(id), _) => self.contacts.get(id).map_or(0, |c| c.unread),
            (ConvId::Group(g), None) => self.groups.get(g).map_or(0, |g| g.unread),
            (ConvId::Group(g), Some(channel)) => {
                let counts = self.groups.get(g).map(|g| &g.unread_in);
                let mut counts = counts.into_iter().flatten();
                counts.find(|(c, _)| c == channel).map_or(0, |(_, n)| *n)
            }
        }
    }

    /// Whether someone looks at the open conversation.
    fn looks(&self, window: &Window) -> bool {
        self.reads() && window.is_window_active()
    }

    /// The user comes to the open conversation: show where the unread
    /// messages start, and note that they are read.
    pub(super) fn look(&mut self, window: &Window, cx: &App) {
        let Some(conv) = self.current.filter(|_| self.looks(window)) else {
            return;
        };
        let unread = self.unread_there(&conv, self.channel.as_deref());
        if unread > 0 && self.kept_unread.is_none() {
            self.set_fresh(first_unread(&self.visible, unread as usize));
        }
        self.mark_read(window, cx);
    }

    fn set_fresh(&mut self, id: Option<MsgId>) {
        let before = std::mem::replace(&mut self.fresh, id);
        for id in before.into_iter().chain(id) {
            self.remeasure(id);
        }
    }

    /// The open conversation is read, if someone looks at it.
    pub(super) fn mark_read(&self, window: &Window, cx: &App) {
        let Some(conv) = self.current.filter(|_| self.looks(window)) else {
            return;
        };
        if self.kept_unread.is_some() {
            return;
        }
        self.client.send(match (conv, &self.channel) {
            (ConvId::Group(g), Some(channel)) => Command::ReadChannel(g, channel.clone()),
            _ => Command::MarkRead(conv),
        });
        let read = |a: &About| matches!(a, About::Conv(c, ch) if *c == conv && (ch.is_none() || *ch == self.channel));
        self.notices.dismiss(read, cx);
    }

    /// What was there is read, without opening it.
    fn read_all(&mut self, conv: ConvId, channel: Option<String>, cx: &mut Context<Self>) {
        if self.current == Some(conv) {
            self.kept_unread = None;
            self.set_fresh(None);
        }
        let of = channel.clone();
        self.notices.dismiss(
            |a| matches!(a, About::Conv(c, ch) if *c == conv && (of.is_none() || *ch == of)),
            cx,
        );
        self.client.send(match (conv, channel) {
            (ConvId::Group(g), Some(channel)) => Command::ReadChannel(g, channel),
            _ => Command::MarkRead(conv),
        });
        cx.notify();
    }

    /// Mark messages as unread, from one on or the last one. They stay so
    /// while we look at them, until we come back or answer.
    pub(super) fn unread_again(
        &mut self,
        conv: ConvId,
        channel: Option<String>,
        from: Option<MsgId>,
        cx: &mut Context<Self>,
    ) {
        if self.current == Some(conv) && (channel.is_none() || channel == self.channel) {
            self.kept_unread = Some((conv, self.channel.clone()));
            self.set_fresh(from.or_else(|| first_unread(&self.visible, 1)));
        }
        self.client.send(Command::MarkUnread {
            conv,
            channel,
            from,
        });
        cx.notify();
    }

    /// The item that marks a conversation, or a channel, as read, or else as
    /// unread. None where nobody wrote to us.
    pub(super) fn read_item(&self, conv: ConvId, channel: Option<String>) -> Option<ReadItem> {
        let unread = self.unread_there(&conv, channel.as_deref()) > 0;
        let there = |m: &MessageView| m.is_news() && (channel.is_none() || m.channel == channel);
        let mut all = self.history.get(&conv).into_iter().flatten().rev();
        if !unread && !all.any(there) {
            return None;
        }
        Some(Rc::new(move |view: &Entity<Self>| {
            let (view, channel) = (view.clone(), channel.clone());
            let item = match unread {
                true => menus::item(I::MailOpen, t!("Mark as read")),
                false => menus::item(I::Mail, t!("Mark as unread")),
            };
            item.on_click(move |_, _, cx| {
                view.update(cx, |this, cx| match unread {
                    true => this.read_all(conv, channel.clone(), cx),
                    false => this.unread_again(conv, channel.clone(), None, cx),
                })
            })
        }))
    }

    /// What a right click on a channel offers.
    pub(super) fn channel_menu(
        &self,
        g: GroupId,
        channel: &str,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + use<> {
        let (view, conv) = (cx.entity(), ConvId::Group(g));
        let channel = Some(channel.to_string());
        let read = self.read_item(conv, channel.clone());
        move |menu, _, _| {
            let menu = match &read {
                Some(read) => menu.item(read(&view)),
                None => menu,
            };
            let (view, channel) = (view.clone(), channel.clone());
            let kept = menus::item(I::FolderOpen, t!("Media, files and pins"));
            menu.item(kept.on_click(move |_, window, cx| {
                view.update(cx, |this, cx| {
                    this.select(Some(conv), channel.clone(), window, cx);
                    this.open_kept(KeptPart::Media, window, cx)
                })
            }))
        }
    }

    /// Beside a message of ours: that it was read, and by whom.
    pub(super) fn read_mark(&self, m: &MessageView, p: Pal) -> Option<Stateful<Div>> {
        if !self.receipts || !m.outgoing || m.read_by.is_empty() {
            return None;
        }
        let names: Vec<_> = m.read_by.iter().map(|id| self.name_of(id)).collect();
        let tip = match m.conv {
            ConvId::Direct(_) => t!("Read"),
            ConvId::Group(_) => t!("Read by %{names}", names = names.join(", ")),
        };
        let tip = SharedString::from(tip);
        let several = matches!(m.conv, ConvId::Group(_));
        Some(
            h_flex()
                .id(SharedString::from(format!("read-{}", hex(&m.id))))
                .role(Role::Image)
                .aria_label(tip.clone())
                .flex_none()
                .gap_0p5()
                .pt_1()
                .child(icon(I::CheckCheck, 14., p.primary))
                .when(several, |d| d.child(small(names.len().to_string(), p)))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)),
        )
    }

    /// Answer a message, or a part of it, that shows above the answer.
    pub(super) fn quote(
        &mut self,
        to: MsgId,
        quote: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let count = quote.chars().count();
        if count > MAX_QUOTE {
            let told = t!(
                "Too long to quote: %{n} characters, and at most %{max} fit. Select a part of it \
                 first.",
                n = count,
                max = MAX_QUOTE
            );
            window.push_notification(Notification::warning(told), cx);
            return;
        }
        let quote = Some(quote);
        self.compose(Composing::Reply(Reply { to, quote }), window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_unread_messages_start_at_one_of_theirs() {
        let message = |id: u8, outgoing| MessageView {
            id: [id; 16],
            conv: ConvId::Direct([1; 32]),
            channel: None,
            from: [1; 32],
            body: String::new(),
            ts: 0,
            outgoing,
            status: MessageStatus::Received,
            attachment: None,
            reply: None,
            edited: false,
            reactions: Vec::new(),
            pin: None,
            read_by: Vec::new(),
            expires: None,
            call: None,
            preview: None,
            forwarded: false,
            removed: None,
            given: None,
            parts: None,
        };
        let all = [(1, false), (2, false), (3, true), (4, false)].map(|(i, o)| message(i, o));
        for (n, first) in [(0, None), (1, Some(4)), (2, Some(2)), (9, Some(1))] {
            assert_eq!(first_unread(&all, n), first.map(|i| [i; 16]), "{n}");
        }
    }
}
