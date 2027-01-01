//! Messages: sent, received, and changed after that (edited, deleted, reacted
//! to).

use super::parts;
use super::*;
use crate::content::{Change, Message};
use crate::markup;
use crate::parts::Parts;
use crate::picture;

/// How long a reaction may be, in characters: an emoji can take several.
const MAX_EMOJI: usize = 12;
/// Letters that are emojis.
const LETTERS: &str = "ℹⓂ🅰🅱🅾🅿";

/// How far ahead of ours the clock of who pins a message may be: nobody could
/// take down one pinned at the end of times.
pub(super) const PIN_AHEAD_MS: u64 = 86_400_000;

/// Characters of a draft: more than a message, to cut it.
const MAX_DRAFT: usize = 4 * MAX_MESSAGE;
/// Characters of a preview.
const MAX_PREVIEW_TITLE: usize = 150;
const MAX_PREVIEW_TEXT: usize = 300;

/// Messages a search finds at most.
const MAX_FOUND: usize = 100;

/// Apply what `from` did to `m`. Whether that changed it: only its author
/// edits a message, and [`Change::Delete`] is not for here.
fn apply(m: &mut MessageView, from: IdentityKey, change: &Change) -> bool {
    if m.removed.is_some() {
        return false;
    }
    match change {
        Change::Edit(body) => {
            let body = written(body);
            let allowed = m.from == from && (m.attachment.is_some() || !body.is_empty());
            if !allowed || m.body == body {
                return false;
            }
            (m.body, m.edited) = (body, true);
            forget_preview(m);
        }
        Change::React { emoji, on: true } => {
            let i = match m.reactions.iter().position(|(e, _)| e == emoji) {
                Some(i) => i,
                None if m.reactions.len() == MAX_REACTIONS || !is_emoji(emoji) => return false,
                None => {
                    m.reactions.push((emoji.clone(), Vec::new()));
                    m.reactions.len() - 1
                }
            };
            let who = &mut m.reactions[i].1;
            if who.contains(&from) {
                return false;
            }
            who.push(from);
        }
        Change::React { emoji, on: false } => {
            let there = |r: &(String, Vec<_>)| r.0 == *emoji && r.1.contains(&from);
            if !m.reactions.iter().any(there) {
                return false;
            }
            for (_, who) in m.reactions.iter_mut().filter(|(e, _)| e == emoji) {
                who.retain(|w| *w != from);
            }
            m.reactions.retain(|(_, who)| !who.is_empty());
        }
        Change::Pin { on, at } => {
            // two people may do it at once: all keep the same
            let last = m.pin.map(|p| (p.at, p.by));
            let ahead = !(..=now_millis() + PIN_AHEAD_MS).contains(at);
            if ahead || last.is_some_and(|last| last >= (*at, from)) {
                return false;
            }
            m.pin = Some(Pin {
                on: *on,
                by: from,
                at: *at,
            });
        }
        Change::Preview(p) => {
            // of its own link, not of another
            let url = markup::first_link(&m.body);
            if m.from != from || m.preview.is_some() || url.as_ref() != Some(&p.url) {
                return false;
            }
            m.preview = clean_preview(p.clone());
            return m.preview.is_some();
        }
        Change::Parts { body, parts } => {
            let body = written(body);
            let parts = parts.clone().and_then(parts::clean);
            let empty = m.attachment.is_none() && body.is_empty() && parts.is_none();
            if m.from != from || empty || (&m.body, &m.parts) == (&body, &parts) {
                return false;
            }
            m.edited |= m.body != body;
            (m.body, m.parts) = (body, parts);
            forget_preview(m);
        }
        Change::Delete => return false,
    }
    true
}

/// A preview as it is shown, or none without a title.
pub(super) fn clean_preview(p: Preview) -> Option<Preview> {
    let title = clean(&p.title, MAX_PREVIEW_TITLE, false);
    let small = |p: &Arc<Vec<u8>>| picture::is_preview(p);
    (!title.is_empty()).then(|| Preview {
        title,
        text: clean(&p.text, MAX_PREVIEW_TEXT, false),
        picture: p.picture.filter(small),
        url: p.url,
    })
}

/// Whether a message has that.
fn has(m: &MessageView, what: Holds) -> bool {
    match what {
        Holds::Picture => m.attachment.as_ref().is_some_and(AttachmentView::is_image),
        Holds::File => (m.attachment.as_ref()).is_some_and(|a| !a.is_image() && !a.is_voice()),
        Holds::Link => markup::first_link(&m.body).is_some(),
    }
}

/// Whether every word is in the text of a message or the name of its file.
fn holds(m: &MessageView, words: &[&str]) -> bool {
    let file = m.attachment.as_ref().map_or("", |a| &a.name);
    let text = format!("{}\n{file}", m.text()).to_lowercase();
    words.iter().all(|w| text.contains(w))
}

/// Short, and no text: a reaction is no way around the limits of messages.
fn is_emoji(s: &str) -> bool {
    let n = s.chars().count();
    let letter = |c: char| c.is_alphanumeric() && !c.is_ascii_digit() && !LETTERS.contains(c);
    let text = |c: char| letter(c) || c.is_whitespace();
    (1..=MAX_EMOJI).contains(&n) && !s.is_ascii() && !s.chars().any(|c| text(c) || c.is_control())
}

/// Once its text changed, what is shown of a link that is no longer there.
fn forget_preview(m: &mut MessageView) {
    let url = markup::first_link(&m.body);
    m.preview.take_if(|p| url.as_ref() != Some(&p.url));
}

/// The text of a message as it is sent and shown; empty if nothing of it
/// would show.
pub(super) fn written(body: &str) -> String {
    let body = clean(body, MAX_MESSAGE, true);
    match markup::shows_nothing(&body) {
        true => String::new(),
        false => body,
    }
}

/// Reactions as someone tells them, without those that cannot be.
pub(super) fn clean_reactions(
    all: Vec<(String, Vec<IdentityKey>)>,
) -> Vec<(String, Vec<IdentityKey>)> {
    let mut once = HashSet::new();
    let all = all.into_iter().filter_map(|(emoji, mut who)| {
        let mut each = HashSet::new();
        who.retain(|w| each.insert(*w));
        who.truncate(MAX_MEMBERS);
        (is_emoji(&emoji) && !who.is_empty() && once.insert(emoji.clone())).then_some((emoji, who))
    });
    all.take(MAX_REACTIONS).collect()
}

/// What a reply quotes, short and without what cannot be shown.
pub(super) fn clean_reply(r: Reply) -> Reply {
    let quote = r.quote.map(|q| clean(&q, MAX_QUOTE, true));
    Reply {
        quote: quote.filter(|q| !q.is_empty()),
        ..r
    }
}

impl Engine {
    pub(super) fn find(&self, query: Query) {
        let lower = query.text.to_lowercase();
        let words: Vec<&str> = lower.split_whitespace().collect();
        if query.is_empty() {
            let messages = Vec::new();
            return self.emit(Event::Found { query, messages });
        }
        let me = self.me();
        // not in a channel that is no longer for us
        let read = |m: &&MessageView| match (&m.conv, &m.channel) {
            (ConvId::Group(g), Some(c)) => {
                (self.st.groups.get(g)).is_some_and(|gr| gr.state.hears(&me, c))
            }
            _ => true,
        };
        let all = self.st.history.values().flatten().filter(read);
        let wanted = |m: &&MessageView| {
            query.from.is_none_or(|p| m.from == p)
                && query.since.is_none_or(|at| m.ts >= at)
                // a call has no words
                && (words.is_empty() && m.call.is_none() || holds(m, &words))
                && query.with.is_none_or(|what| has(m, what))
        };
        let mut found: Vec<_> = all.filter(wanted).collect();
        found.sort_by_key(|m| std::cmp::Reverse(m.ts));
        let messages = found.into_iter().take(MAX_FOUND).cloned().collect();
        self.emit(Event::Found { query, messages });
    }

    pub(super) fn message(&mut self, conv: &ConvId, id: &MsgId) -> Option<&mut MessageView> {
        let h = self.st.history.get_mut(conv)?;
        let at = h.iter().rposition(|m| m.id == *id)?;
        h.get_mut(at)
    }

    /// Where a message of ours goes: the conversation must be there, and a
    /// group's channel too, or its first one is taken.
    pub(super) fn channel_for(
        &mut self,
        conv: &ConvId,
        channel: Option<String>,
    ) -> Option<Option<String>> {
        match conv {
            ConvId::Direct(peer) if *peer == self.me() => None,
            ConvId::Direct(peer) => {
                self.ensure_contact(*peer, true);
                self.send_profile_if_needed(*peer);
                Some(None)
            }
            ConvId::Group(g) => {
                let me = self.me();
                let state = &self.st.groups.get(g)?.state;
                let there = channel.filter(|c| state.channel(c).is_some());
                let ours = || state.channels.iter().find(|c| state.writes(&me, &c.name));
                let channel = there.or_else(|| Some(ours()?.name.clone()));
                let writes = channel.filter(|c| state.writes(&me, c));
                if writes.is_none() {
                    self.error(text!("Not sent: you may not write in this channel."));
                }
                Some(Some(writes?))
            }
        }
    }

    /// Show a message of ours, not sent yet.
    pub(super) fn show_outgoing(
        &mut self,
        conv: ConvId,
        channel: Option<String>,
        m: &Message,
        attachment: Option<AttachmentView>,
        forwarded: bool,
    ) {
        let view = MessageView {
            id: m.id,
            conv,
            channel,
            from: self.me(),
            body: m.body.clone(),
            ts: m.ts,
            outgoing: true,
            status: MessageStatus::Pending,
            attachment,
            reply: m.reply.clone(),
            edited: false,
            reactions: Vec::new(),
            pin: None,
            read_by: Vec::new(),
            expires: lifetime::expiry(m.lifetime, now_millis()),
            call: None,
            preview: None,
            forwarded,
            removed: None,
            given: None,
            parts: m.parts.clone().map(Arc::new),
        };
        self.st.mark_seen(m.id);
        self.st.push_history(view.clone());
        self.typed(self.me(), conv, view.channel.as_ref());
        self.dirty = true;
        self.emit(Event::Message(view));
    }

    pub(super) fn send_text(
        &mut self,
        conv: ConvId,
        channel: Option<String>,
        body: &str,
        reply: Option<Reply>,
        parts: Option<Parts>,
    ) {
        if !self.sendable(body) || !self.quotable(reply.as_ref()) {
            return;
        }
        let body = written(body);
        if body.is_empty() && parts.is_none() {
            return;
        }
        let Some(channel) = self.channel_for(&conv, channel) else {
            return;
        };
        let m = Message {
            reply: reply.map(clean_reply),
            lifetime: self.lifetime(&conv),
            parts,
            ..Message::text(random(), now_millis(), body)
        };
        self.show_outgoing(conv, channel.clone(), &m, None, false);
        if !self.may_send(conv, 1.0) {
            return self.set_status(conv, m.id, MessageStatus::Failed);
        }
        let id = m.id;
        self.send_message(conv, channel, m, false);
        self.look_at_link(conv, id);
    }

    pub(super) fn send_message(
        &mut self,
        conv: ConvId,
        channel: Option<String>,
        message: Message,
        forwarded: bool,
    ) {
        let id = message.id;
        let msg = Some((conv, id));
        match (conv, channel) {
            (ConvId::Direct(peer), _) => {
                let content = match forwarded {
                    true => DirectContent::Forwarded(message),
                    false => DirectContent::Message(message),
                };
                self.send_direct(peer, content, msg)
            }
            (ConvId::Group(g), Some(channel)) => {
                let there = channel.clone();
                let content = match forwarded {
                    true => GroupContent::Forwarded { channel, message },
                    false => GroupContent::Message { channel, message },
                };
                let shown = self.message(&conv, &id).cloned();
                let bots = shown.map_or_else(Vec::new, |m| self.bots_for(&g, &m));
                self.group_send_with(g, &there, bots, content, msg)
            }
            (ConvId::Group(_), None) => {}
        }
    }

    /// Send a message again elsewhere. Its file stays where it is on the
    /// relay: those who get it fetch the same one.
    pub(super) fn forward(&mut self, conv: ConvId, id: MsgId, to: ConvId, channel: Option<String>) {
        let Some(m) = self.message(&conv, &id).filter(|m| m.call.is_none()) else {
            return;
        };
        // the buttons of a bot only work where it put them
        let body = written(&m.text());
        let (attachment, preview) = (m.attachment.clone(), m.preview.clone());
        let file = self.st.files.get(&id).cloned();
        if attachment.is_some() && file.is_none() {
            return self.error(text!("This file is not on the relay yet, or no longer."));
        }
        let Some(channel) = self.channel_for(&to, channel) else {
            return;
        };
        let m = Message {
            file,
            lifetime: self.lifetime(&to),
            ..Message::text(random(), now_millis(), body)
        };
        let id = m.id;
        if let Some(file) = &m.file {
            self.st.files.insert(id, file.clone());
        }
        self.show_outgoing(to, channel.clone(), &m, attachment, true);
        if !self.may_send(to, 1.0) {
            return self.set_status(to, id, MessageStatus::Failed);
        }
        self.send_message(to, channel, m, true);
        if let Some(p) = preview {
            self.change(to, id, Change::Preview(p));
        }
    }

    /// See what the link of a message of ours leads to, for those who get it.
    fn look_at_link(&mut self, conv: ConvId, id: MsgId) {
        #[cfg(not(target_arch = "wasm32"))]
        if self.st.link_previews
            && let Some(url) = self
                .message(&conv, &id)
                .filter(|m| m.preview.is_none())
                .and_then(|m| markup::first_link(&m.body))
        {
            let (proxy, tx) = (self.st.proxy.clone(), self.internal_tx.clone());
            rt::spawn(async move {
                let seen = rt::blocking(move || crate::preview::of(&url, &proxy)).await;
                if let Some(preview) = seen {
                    let _ = tx.send(Internal::Previewed { conv, id, preview });
                }
            });
        }
        // a page may not read another one
        #[cfg(target_arch = "wasm32")]
        let _ = (self, conv, id);
    }

    pub(super) fn set_draft(&mut self, conv: ConvId, channel: Option<String>, text: String) {
        let text: String = text.chars().take(MAX_DRAFT).collect();
        let place = (conv, channel);
        let same = match self.st.drafts.get(&place) {
            Some(was) => *was == text,
            None => text.is_empty(),
        };
        if same {
            return;
        }
        match text.is_empty() {
            true => self.st.drafts.remove(&place),
            false => self.st.drafts.insert(place, text),
        };
        // those of conversations that are gone
        let st = &mut self.st;
        let there = |c: &ConvId| match c {
            ConvId::Direct(p) => st.contacts.contains_key(p),
            ConvId::Group(g) => st.groups.contains_key(g),
        };
        st.drafts.retain(|(c, _), _| there(c));
        self.dirty = true;
    }

    /// A message from `from`, which the relay got at `ts`.
    pub(super) fn incoming(
        &mut self,
        conv: ConvId,
        channel: Option<String>,
        from: IdentityKey,
        ts: u64,
        m: Message,
        forwarded: bool,
    ) {
        if !self.takes(conv, from, 1.0, ts) || self.st.known(&m.id) {
            return;
        }
        let body = written(&m.body);
        let attachment = match m.file {
            // no app of ours sends that
            None if body.is_empty() => {
                self.st.mark_seen(m.id);
                return;
            }
            None => None,
            Some(file) => {
                let Some((file, view)) = transfer::accept(file) else {
                    return;
                };
                self.st.files.insert(m.id, file);
                Some(view)
            }
        };
        self.st.mark_seen(m.id);
        if let ConvId::Direct(peer) = conv {
            self.ensure_contact(peer, false);
            self.send_profile_if_needed(peer);
        }
        if let Some(unread) = self.unread(&conv, channel.as_deref()) {
            *unread += 1;
        }
        let parts = m.parts.filter(|_| self.is_bot_in(&conv, &from));
        let view = MessageView {
            id: m.id,
            conv,
            channel,
            from,
            body,
            ts: m.ts.min(ts), // a clock ahead would keep it last
            outgoing: false,
            status: MessageStatus::Received,
            attachment,
            reply: m.reply.map(clean_reply),
            edited: false,
            reactions: Vec::new(),
            pin: None,
            read_by: Vec::new(),
            expires: lifetime::expiry(m.lifetime, now_millis()),
            call: None,
            preview: None,
            forwarded,
            removed: None,
            given: None,
            parts: parts.and_then(parts::clean),
        };
        self.st.push_history(view.clone());
        self.typed(from, conv, view.channel.as_ref());
        self.alert_message(&view);
        self.emit(Event::Message(view));
        self.emit_conv(&conv);
    }

    pub(super) fn emit_conv(&self, conv: &ConvId) {
        match conv {
            ConvId::Direct(p) => self.emit_contact(p),
            ConvId::Group(g) => self.emit_group(g),
        }
    }

    /// `from` changed a message of `conv`. Whether something changed: it may
    /// be gone, or not theirs to change.
    pub(super) fn changed(
        &mut self,
        conv: ConvId,
        from: IdentityKey,
        id: MsgId,
        change: &Change,
    ) -> bool {
        let Some(m) = self.message(&conv, &id).filter(|m| m.call.is_none()) else {
            return false;
        };
        if matches!(change, Change::Delete) {
            // that a moderator deleted it stays told
            if m.from != from || m.removed.is_some() {
                return false;
            }
            self.delete(conv, id);
            return true;
        }
        if let Change::Parts { parts: Some(_), .. } = change
            && !self.is_bot_in(&conv, &from)
        {
            return false;
        }
        let Some(m) = self.message(&conv, &id) else {
            return false;
        };
        if !apply(m, from, change) {
            return false;
        }
        let view = m.clone();
        self.dirty = true;
        self.emit(Event::MessageChanged(view));
        true
    }

    pub(super) fn pin_conv(&mut self, conv: ConvId, pinned: bool) {
        let was = match &conv {
            ConvId::Direct(p) => self.st.contacts.get_mut(p).map(|c| &mut c.pinned),
            ConvId::Group(g) => self.st.groups.get_mut(g).map(|g| &mut g.pinned),
        };
        let Some(was) = was else { return };
        *was = pinned;
        self.dirty = true;
        self.emit_conv(&conv);
    }

    /// Pin a message for everyone, or take it down.
    pub(super) fn pin_message(&mut self, conv: ConvId, id: MsgId, on: bool) {
        let all = self.st.history.get(&conv).into_iter().flatten();
        if on && all.filter(|m| m.pinned()).count() >= MAX_PINS {
            self.error(text!(
                "A conversation has at most %{max} pinned messages: unpin one first.",
                max = MAX_PINS
            ));
            return;
        }
        let Some(m) = self.message(&conv, &id).filter(|m| m.pinned() != on) else {
            return;
        };
        let (pin, channel) = (m.pin, m.channel.clone());
        if let (ConvId::Group(g), Some(channel)) = (&conv, channel)
            && !self.st.groups[g].state.writes(&self.me(), &channel)
        {
            self.error(text!(
                "Only those who write in this channel pin its messages."
            ));
            return;
        }
        // after the last one, even by a clock that is behind
        let at = pin.map_or(0, |p| p.at + 1).max(now_millis());
        self.change(conv, id, Change::Pin { on, at });
    }

    pub(super) fn clear_history(&mut self, conv: ConvId) {
        match &conv {
            ConvId::Direct(p) => match self.st.contacts.get_mut(p) {
                Some(c) => c.unread = 0,
                None => return,
            },
            ConvId::Group(g) => match self.st.groups.get_mut(g) {
                Some(g) => g.unread.clear(),
                None => return,
            },
        }
        self.forget(&conv);
        self.dirty = true;
        self.emit(Event::HistoryCleared(conv));
        self.emit_conv(&conv);
    }

    /// Forget every message of a conversation here, and stop what is under
    /// way for them.
    pub(super) fn forget(&mut self, conv: &ConvId) {
        if (self.notes.playing.iter().chain(&self.notes.fetching)).any(|(c, _)| c == conv) {
            self.stop_voice();
        }
        for m in self.st.history.get(conv).into_iter().flatten() {
            self.downloads.remove(&m.id);
        }
        let uploads = self.st.uploads.iter().filter(|(_, u)| u.conv == *conv);
        let saves = self.saves.iter().filter(|(_, s)| s.conv == *conv);
        let ids: Vec<_> = uploads.map(|u| *u.0).chain(saves.map(|s| *s.0)).collect();
        for id in ids {
            self.stop_transfers(id);
        }
        self.forget_alerts(conv);
        self.st.forget(conv);
    }

    /// Forget the file of a message that goes.
    pub(super) fn forget_file(&mut self, conv: ConvId, id: MsgId) {
        if self.notes.playing == Some((conv, id)) || self.notes.fetching == Some((conv, id)) {
            self.stop_voice();
        }
        self.stop_transfers(id);
        self.st.files.remove(&id);
    }

    /// Forget a message here, with its file.
    pub(super) fn delete(&mut self, conv: ConvId, id: MsgId) {
        self.forget_file(conv, id);
        let Some(h) = self.st.history.get_mut(&conv) else {
            return;
        };
        let Some(at) = h.iter().rposition(|m| m.id == id) else {
            return;
        };
        let Some(gone) = h.remove(at) else { return };
        self.dirty = true;
        self.emit(Event::MessageDeleted { conv, id });
        self.nothing_to_read(conv, &gone, at);
    }

    /// `gone` was a message of `conv`, before those from `after` on: if it
    /// was unread, it no longer counts.
    pub(super) fn nothing_to_read(&mut self, conv: ConvId, gone: &MessageView, after: usize) {
        let Some(h) = self.st.history.get(&conv).filter(|_| gone.is_news()) else {
            return;
        };
        let same = |m: &&MessageView| m.is_news() && m.channel == gone.channel;
        let after = h.range(after..).filter(same).count();
        if let Some(unread) = self.unread(&conv, gone.channel.as_deref())
            && *unread as usize > after
        {
            *unread -= 1;
            self.emit_conv(&conv);
        }
    }

    /// Change a message: ours, or with a reaction. Deleting that of someone
    /// else only removes it here.
    pub(super) fn change(&mut self, conv: ConvId, id: MsgId, change: Change) {
        let me = self.me();
        let Some(m) = self.message(&conv, &id) else {
            return;
        };
        let channel = m.channel.clone();
        let before = m.clone();
        let ours = m.from == me && m.call.is_none() && m.removed.is_none();
        let unsent = m.status == MessageStatus::Failed;
        let had = |e: &String| m.reactions.iter().any(|(r, _)| r == e);
        let one_too_many = m.reactions.len() >= MAX_REACTIONS
            && matches!(&change, Change::React { emoji, on: true } if !had(emoji));
        if one_too_many {
            self.error(text!(
                "A message has at most %{max} different reactions.",
                max = MAX_REACTIONS
            ));
            return;
        }
        if let Change::Edit(body) | Change::Parts { body, .. } = &change
            && !self.sendable(body)
        {
            return;
        }
        // what is still being uploaded goes out as it is by then
        if let Some(u) = self.st.uploads.get_mut(&id) {
            match &change {
                Change::Edit(body) => u.message.body = written(body),
                Change::Parts { body, parts } => {
                    u.message.body = written(body);
                    u.message.parts = parts.clone();
                }
                Change::Delete => {}
                Change::React { .. } | Change::Pin { .. } | Change::Preview(_) => return,
            }
            self.changed(conv, me, id, &change);
            return;
        }
        if matches!(change, Change::Delete) && !ours {
            self.tell_own(&Own::Deleted { conv, id });
            self.delete(conv, id);
            return;
        }
        if !unsent && !self.may_send(conv, 1.0) {
            return;
        }
        // those that have it: an edit may no longer name them
        let bots = match conv {
            ConvId::Group(g) => self.bots_for(&g, &before),
            ConvId::Direct(_) => Vec::new(),
        };
        if !self.changed(conv, me, id, &change) || unsent {
            return;
        }
        let edited = matches!(change, Change::Edit(_));
        match conv {
            ConvId::Direct(p) => self.send_direct(p, DirectContent::Change { id, change }, None),
            ConvId::Group(g) => {
                let channel = channel.unwrap_or_default();
                let content = GroupContent::Change { id, change };
                self.group_send_with(g, &channel, bots, content, None);
            }
        }
        if edited {
            self.look_at_link(conv, id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::bench::{Bench, DIRECT, PEER};
    use super::*;

    impl Bench {
        fn group(&mut self) -> GroupId {
            let members = vec![*PEER];
            let name = "Club".into();
            self.e.command(Command::CreateGroup { name, members });
            *self.e.st.groups.keys().next().unwrap()
        }

        fn hears(&mut self, m: Message) {
            self.e.direct(*PEER, 9, DirectContent::Message(m));
        }

        fn hears_change(&mut self, from: IdentityKey, id: MsgId, change: Change) {
            self.e.direct(from, 9, DirectContent::Change { id, change });
        }

        fn shown(&self) -> Vec<MessageView> {
            let h = self.e.st.history.get(&*DIRECT);
            h.into_iter().flatten().cloned().collect()
        }

        fn say(&mut self, body: &str) -> MsgId {
            let (conv, body) = (*DIRECT, body.into());
            self.e.command(Command::SendText {
                conv,
                channel: None,
                body,
                reply: None,
            });
            self.shown().last().unwrap().id
        }

        /// Changes of messages waiting for the peer's keys.
        fn sent_changes(&self) -> usize {
            let waiting = self.e.st.pending_plain.values().flatten();
            waiting
                .filter(|p| matches!(p.content, DirectContent::Change { .. }))
                .count()
        }

        fn changes(&mut self) -> usize {
            std::iter::from_fn(|| self.events.try_recv().ok())
                .filter(|e| matches!(e, Event::MessageChanged(_) | Event::MessageDeleted { .. }))
                .count()
        }
    }

    fn text(id: u8, body: &str) -> Message {
        Message::text([id; 16], 0, body.into())
    }

    fn react(emoji: &str, on: bool) -> Change {
        let emoji = emoji.into();
        Change::React { emoji, on }
    }

    #[test]
    fn every_emoji_is_a_reaction_and_no_text_is() {
        let toned = |e: &'static emojis::Emoji| e.skin_tones().into_iter().flatten();
        for e in emojis::iter().flat_map(|e| std::iter::once(e).chain(toned(e))) {
            assert!(is_emoji(e.as_str()), "{}", e.name());
        }
        for text in ["", "a", "é", "ok", "日本", "🔥 🔥", "🔥a", "1", "🔥\n"] {
            assert!(!is_emoji(text), "{text:?}");
        }
        assert!(is_emoji(&"🔥".repeat(MAX_EMOJI)));
        assert!(!is_emoji(&"🔥".repeat(MAX_EMOJI + 1)));
    }

    #[tokio::test]
    async fn only_its_author_edits_or_takes_back_a_message() {
        let mut b = Bench::new("author");
        b.hears(text(1, "helo"));
        let other: IdentityKey = random();
        b.hears_change(other, [1; 16], Change::Edit("no".into()));
        b.hears_change(*PEER, [9; 16], Change::Edit("no".into()));
        for same in ["helo", " ", ""] {
            b.hears_change(*PEER, [1; 16], Change::Edit(same.into()));
        }
        assert_eq!(b.changes(), 0);
        assert!(!b.shown()[0].edited);
        b.hears_change(*PEER, [1; 16], Change::Edit(" hello ".into()));
        assert_eq!((b.changes(), b.shown()[0].body.as_str()), (1, "hello"));
        assert!(b.shown()[0].edited);

        let ours = b.say("ours");
        for change in [Change::Edit("no".into()), Change::Delete] {
            b.hears_change(*PEER, ours, change);
        }
        assert_eq!(b.shown()[1].body, "ours");
        b.hears_change(*PEER, [1; 16], Change::Delete);
        assert_eq!(b.shown().len(), 1);
        b.hears(text(1, "again"));
        assert_eq!(b.shown().len(), 1, "not twice");
    }

    #[tokio::test]
    async fn a_member_of_a_group_changes_their_own_messages_only() {
        let mut b = Bench::new("group-changes");
        let (g, me, other) = (random(), b.e.me(), random());
        let state = GroupState {
            id: g,
            ..GroupState::new("Club".into(), *PEER, vec![*PEER, other, me])
        };
        b.e.direct(*PEER, 0, DirectContent::GroupState(state));
        let say = |b: &mut Bench, from: IdentityKey, c: GroupContent| {
            let mut key = OwnSenderKey::generate();
            b.knows(from);
            b.e.sender_key(from, &key.distribution(g, &b.e.me()));
            let m = b.sealed_by(&mut key, g, from, &encode(&c).unwrap());
            b.e.group_message(m, 0);
        };
        let (channel, message) = ("general".into(), text(1, "hello"));
        say(&mut b, *PEER, GroupContent::Message { channel, message });
        let id = [1; 16];
        for (from, change) in [
            (other, Change::Edit("no".into())),
            (other, Change::Delete),
            (other, react("👍", true)),
            (*PEER, Change::Edit("hi".into())),
        ] {
            say(&mut b, from, GroupContent::Change { id, change });
        }
        let m = b.e.st.history[&ConvId::Group(g)][0].clone();
        assert_eq!(m.body, "hi");
        assert_eq!(m.reactions, [("👍".to_string(), vec![other])]);
    }

    #[tokio::test]
    async fn a_reaction_counts_once_for_each_person() {
        let mut b = Bench::new("reactions");
        b.hears(text(1, "hello"));
        let (id, me) = ([1; 16], b.e.me());
        for _ in 0..2 {
            b.hears_change(*PEER, id, react("👍", true));
        }
        let ours = |on| Command::React {
            conv: *DIRECT,
            id,
            emoji: "👍".into(),
            on,
        };
        b.e.command(ours(true));
        assert_eq!(
            b.shown()[0].reactions,
            [("👍".to_string(), vec![*PEER, me])]
        );
        b.hears_change(*PEER, id, react("❤️", false));
        assert_eq!((b.changes(), b.sent_changes()), (2, 1));
        b.hears_change(*PEER, id, react("👍", false));
        b.hears_change(*PEER, id, react("👍", false));
        assert_eq!(b.shown()[0].reactions, [("👍".to_string(), vec![me])]);
        b.e.command(ours(false));
        assert!(b.shown()[0].reactions.is_empty());
        assert_eq!((b.changes(), b.sent_changes()), (2, 2));

        for bad in ["", "ok", "évident", "👍 👍", &"👍".repeat(MAX_EMOJI + 1)] {
            b.hears_change(*PEER, id, react(bad, true));
        }
        assert!(b.shown()[0].reactions.is_empty());
        for fine in ["1️⃣", "👩‍👩‍👧‍👦", &"👍".repeat(MAX_EMOJI)] {
            b.hears_change(*PEER, id, react(fine, true));
        }
        assert_eq!(b.shown()[0].reactions.len(), 3);
        for c in '😀'..'😺' {
            b.hears_change(*PEER, id, react(&c.to_string(), true));
        }
        assert_eq!(b.shown()[0].reactions.len(), MAX_REACTIONS);
    }

    #[tokio::test]
    async fn a_deleted_message_goes_with_its_file_and_is_no_longer_unread() {
        let mut b = Bench::new("delete");
        b.hears(text(1, "read"));
        b.e.command(Command::MarkRead(*DIRECT));
        let file = FileRef {
            parts: vec![Part {
                blob: random(),
                key: random(),
            }],
            size: 1,
            name: "a.bin".into(),
            mime: "a/b".into(),
            dims: None,
            duration_ms: None,
        };
        b.hears(Message {
            file: Some(file),
            ..text(2, "")
        });
        b.say("ours");
        b.hears(text(3, "last"));
        let unread = |b: &Bench| b.e.st.contacts[&*PEER].unread;
        assert_eq!((unread(&b), b.e.st.files.len()), (2, 1));
        b.hears_change(*PEER, [1; 16], Change::Delete);
        assert_eq!(unread(&b), 2, "it was read");
        b.hears_change(*PEER, [2; 16], Change::Delete);
        assert_eq!((unread(&b), b.e.st.files.len()), (1, 0));
        // theirs goes here only, ours everywhere
        let delete = |id| Command::DeleteMessage { conv: *DIRECT, id };
        b.e.command(delete([3; 16]));
        assert_eq!((unread(&b), b.sent_changes()), (0, 0));
        let ours = b.shown()[0].id;
        b.e.command(delete(ours));
        assert_eq!((b.shown().len(), b.sent_changes()), (0, 1));
    }

    #[tokio::test]
    async fn an_id_names_one_message_for_good() {
        let mut b = Bench::new("one-id");
        let file = |name: &str| FileRef {
            parts: vec![Part {
                blob: random(),
                key: random(),
            }],
            size: 1,
            name: name.into(),
            mime: "a/b".into(),
            dims: None,
            duration_ms: None,
        };
        let with = |name: &str| Message {
            file: Some(file(name)),
            ..text(2, "")
        };
        b.hears(with("first"));
        // long after, when the last ids seen no longer hold it
        b.e.st.seen = Default::default();
        assert!(b.e.st.known(&[2; 16]) && !b.e.st.known(&[3; 16]));
        let other: IdentityKey = random();
        b.e.direct(other, 9, DirectContent::Message(with("second")));
        b.hears(with("third"));
        b.e.said_elsewhere(*DIRECT, None, with("fourth"), false);
        assert_eq!(b.e.st.files[&[2; 16]].name, "first");
        assert_eq!(b.shown().len(), 1);
        assert!(!b.e.st.history.contains_key(&ConvId::Direct(other)));
        // another id of theirs is taken as ever
        b.e.direct(other, 9, DirectContent::Message(text(3, "hi")));
        assert!(b.e.st.history.contains_key(&ConvId::Direct(other)));
        assert!(b.e.st.known(&[3; 16]));
    }

    /// Invisible characters are no message, nor are signs around them.
    #[tokio::test]
    async fn a_message_that_shows_nothing_is_none() {
        let mut b = Bench::new("nothing");
        let ours = b.say("hello");
        let mut wrong = Vec::new();
        for (i, nothing) in [
            " \n",
            "\u{200b}",
            "\u{2800}\u{3164}",
            "\u{200e}\u{200d}\u{feff}",
            "**\u{200b}**",
            "||\u{2060}||",
            "```\n\u{200b}\n```",
            "> \u{200b}\n> ",
        ]
        .into_iter()
        .enumerate()
        {
            let count = b.shown().len();
            b.say(nothing);
            if b.shown().len() != count {
                wrong.push(("sent", nothing));
            }
            let count = b.shown().len();
            b.hears(text(100 + i as u8, nothing));
            if b.shown().len() != count {
                wrong.push(("received", nothing));
            }
            b.e.command(Command::EditMessage {
                conv: *DIRECT,
                id: ours,
                body: nothing.into(),
            });
            if b.shown()[0].body != "hello" {
                wrong.push(("edited", nothing));
            }
        }
        assert!(wrong.is_empty(), "{wrong:?}");
        // with what shows, they stay: some languages need them
        let there = "a\u{200b}b";
        let id = b.say(there);
        assert_eq!(b.shown().last().unwrap().body, there);
        assert_eq!(b.shown().last().unwrap().id, id);
    }

    #[tokio::test]
    async fn our_messages_change_here_and_there() {
        let mut b = Bench::new("edit");
        let id = b.say("helo");
        let edit = |id, body: &str| Command::EditMessage {
            conv: *DIRECT,
            id,
            body: body.into(),
        };
        b.e.command(edit(id, "hello"));
        b.e.command(edit(id, "hello"));
        b.e.command(edit(random(), "hello"));
        assert_eq!((b.changes(), b.sent_changes()), (1, 1));
        assert_eq!(b.shown()[0].body, "hello");
        b.hears(text(1, "theirs"));
        b.e.command(edit([1; 16], "no"));
        assert_eq!(b.shown()[1].body, "theirs");
        // what never left changes here only
        b.e.set_status(*DIRECT, id, MessageStatus::Failed);
        b.e.command(edit(id, "hi"));
        assert_eq!((b.shown()[0].body.as_str(), b.sent_changes()), ("hi", 1));
    }

    #[tokio::test]
    async fn a_file_being_uploaded_leaves_as_it_was_changed() {
        let mut b = Bench::new("upload-changes");
        let send = |b: &mut Bench| {
            b.e.command(Command::SendFile {
                conv: *DIRECT,
                channel: None,
                name: "a.bin".into(),
                data: vec![1],
                caption: "helo".into(),
                reply: Some([9; 16].into()),
                original: false,
            });
            b.shown().last().unwrap().id
        };
        let id = send(&mut b);
        for change in [Change::Edit("hello".into()), react("👍", true)] {
            b.e.change(*DIRECT, id, change);
        }
        assert_eq!(b.shown()[0].body, "hello");
        assert!(b.shown()[0].reactions.is_empty(), "nobody has it yet");
        b.e.uploaded(
            id,
            Ok(vec![Part {
                blob: [1; 16],
                key: [1; 32],
            }]),
        );
        let waiting: Vec<_> = b.e.st.pending_plain[&*PEER].iter().collect();
        let sent = waiting.iter().find_map(|p| match &p.content {
            DirectContent::Message(m) => Some((m.body.as_str(), m.reply.clone())),
            _ => None,
        });
        assert_eq!(
            (sent, b.sent_changes()),
            (Some(("hello", Some([9; 16].into()))), 0)
        );

        let id = send(&mut b);
        b.e.command(Command::DeleteMessage { conv: *DIRECT, id });
        assert!(b.e.uploads.is_empty() && b.shown().len() == 1);
        assert_eq!(b.sent_changes(), 0, "nobody had it");
    }

    #[tokio::test]
    async fn a_reply_names_the_message_it_answers() {
        let mut b = Bench::new("reply");
        b.hears(text(1, "hello?"));
        let reply = Some(Reply::from([1; 16]));
        b.e.command(Command::SendText {
            conv: *DIRECT,
            channel: None,
            body: "yes".into(),
            reply: reply.clone(),
        });
        b.hears(Message {
            reply: reply.clone(),
            ..text(2, "good")
        });
        let replies: Vec<_> = b.shown().iter().map(|m| m.reply.clone()).collect();
        assert_eq!(replies, [None, reply.clone(), reply]);
    }

    #[tokio::test]
    async fn a_search_finds_every_word_in_texts_and_file_names() {
        let mut b = Bench::new("search");
        let mut at = |id: u8, ts, body: &str, file: Option<&str>| {
            let mut m = Message::text([id; 16], ts, body.into());
            m.file = file.map(|name| FileRef {
                parts: vec![Part {
                    blob: random(),
                    key: random(),
                }],
                size: 1,
                name: name.into(),
                mime: "application/pdf".into(),
                dims: None,
                duration_ms: None,
            });
            b.hears(m);
        };
        at(1, 1, "Dinner on FRIDAY?", None);
        at(2, 3, "friday, dinner at eight", None);
        at(3, 2, "the menu", Some("Friday dinner.pdf"));
        at(4, 4, "see you on Friday", None);
        let mut search = |text: &str| {
            b.e.command(Command::Search(text.into()));
            std::iter::from_fn(|| b.events.try_recv().ok())
                .find_map(|e| match e {
                    Event::Found { query, messages } if query.text == text => Some(messages),
                    _ => None,
                })
                .unwrap()
                .iter()
                .map(|m| m.id[0])
                .collect::<Vec<_>>()
        };
        assert_eq!(search(" dinner  Fri"), [2, 3, 1]);
        assert_eq!(search("menu friday"), [3]);
        for nothing in ["", "  ", "saturday"] {
            assert!(search(nothing).is_empty());
        }
    }

    #[tokio::test]
    async fn older_messages_come_on_demand() {
        let mut b = Bench::new("older");
        for i in 0..SNAPSHOT_HISTORY as u64 + 2 {
            b.say(&i.to_string());
        }
        let first = b.e.snapshot().history[0].1[0].body.clone();
        assert_eq!(first, "2");
        b.e.command(Command::LoadHistory(*DIRECT));
        let whole = std::iter::from_fn(|| b.events.try_recv().ok()).find_map(|e| match e {
            Event::History { conv, messages } if conv == *DIRECT => Some(messages),
            _ => None,
        });
        assert_eq!(whole.unwrap(), b.shown());
    }

    #[tokio::test]
    async fn a_new_message_updates_the_unread_count_shown() {
        let mut b = Bench::new("count");
        b.hears(text(1, "hi"));
        let shown = std::iter::from_fn(|| b.events.try_recv().ok()).filter_map(|e| match e {
            Event::Contact(c) => Some(c.unread),
            _ => None,
        });
        assert_eq!(shown.last(), Some(1));
    }

    #[tokio::test]
    async fn we_do_not_write_to_ourselves() {
        let mut b = Bench::new("self");
        let conv = ConvId::Direct(b.e.me());
        b.e.command(Command::SendText {
            conv,
            channel: None,
            body: "note".into(),
            reply: None,
        });
        assert!(b.e.st.history.is_empty() && b.e.st.contacts.is_empty());
    }

    #[tokio::test]
    async fn only_the_message_being_played_stops_when_deleted() {
        let mut b = Bench::new("play");
        for (playing, id, stops) in [(1, 1, true), (1, 2, false)] {
            for fetching in [false, true] {
                let what = Some((*DIRECT, [playing; 16]));
                let notes = &mut b.e.notes;
                (notes.playing, notes.fetching) =
                    if fetching { (None, what) } else { (what, None) };
                b.e.delete(*DIRECT, [id; 16]);
                let still = b.e.notes.playing.or(b.e.notes.fetching);
                assert_eq!(still.is_none(), stops, "{id} {fetching}");
            }
        }
    }

    #[tokio::test]
    async fn conversations_are_pinned() {
        let mut b = Bench::new("pin");
        b.hears(text(1, "hi"));
        let g = b.group();
        for conv in [*DIRECT, ConvId::Group(g)] {
            for pinned in [true, false] {
                b.e.dirty = false;
                b.e.command(Command::PinConv { conv, pinned });
                let shown = match conv {
                    ConvId::Direct(p) => b.e.contact_view(&p).unwrap().pinned,
                    ConvId::Group(g) => b.e.group_view(&g).unwrap().pinned,
                };
                assert_eq!((shown, b.e.dirty), (pinned, true));
            }
        }
    }

    #[tokio::test]
    async fn clearing_a_conversation_forgets_what_goes_with_it() {
        let mut b = Bench::new("clear");
        let other = ConvId::Group(b.group());
        b.hears(text(1, "hi"));
        b.say("hello");
        b.e.command(Command::SendText {
            conv: other,
            channel: None,
            body: "kept".into(),
            reply: None,
        });
        for conv in [*DIRECT, other] {
            b.e.command(Command::SendFile {
                conv,
                channel: None,
                name: "a.bin".into(),
                data: vec![1],
                caption: String::new(),
                reply: None,
                original: false,
            });
        }
        for (conv, playing) in [(*DIRECT, true), (other, false)] {
            for fetching in [false, true] {
                let what = Some((conv, [1; 16]));
                let notes = &mut b.e.notes;
                (notes.playing, notes.fetching) =
                    if fetching { (None, what) } else { (what, None) };
                b.e.dirty = false;
                b.e.command(Command::ClearHistory(*DIRECT));
                assert!(b.e.dirty);
                let still = b.e.notes.playing.or(b.e.notes.fetching);
                assert_eq!(still.is_none(), playing);
            }
        }
        assert_eq!(b.e.contact_view(&PEER).unwrap().unread, 0);
        assert!(!b.e.st.history.contains_key(&*DIRECT));
        assert_eq!(b.e.st.history[&other].len(), 2);
        assert!(b.e.uploads.len() == 1 && b.e.st.uploads.values().all(|u| u.conv == other));
        let told = std::iter::from_fn(|| b.events.try_recv().ok());
        let cleared = told.filter(|e| matches!(e, Event::HistoryCleared(c) if *c == *DIRECT));
        assert_eq!(cleared.count(), 4);
        // unknown: nothing to say
        b.e.command(Command::ClearHistory(ConvId::Direct(random())));
        assert!(b.events.try_recv().is_err());
    }

    #[tokio::test]
    async fn a_pin_is_for_everyone_and_the_last_one_wins() {
        let mut b = Bench::new("pins");
        b.e.ensure_contact(*PEER, true);
        let (conv, id) = (*DIRECT, b.say("the address"));
        let pinned = |b: &Bench| b.shown()[0].pinned();
        b.e.command(Command::PinMessage { conv, id, on: true });
        assert_eq!((pinned(&b), b.sent_changes()), (true, 1));
        b.e.command(Command::PinMessage { conv, id, on: true });
        assert_eq!(b.sent_changes(), 1, "it is already");
        let pin = b.shown()[0].pin.unwrap();
        assert_eq!(pin.by, b.e.me());

        // done before ours, or by a clock out of its mind
        let ahead = now_millis() + 2 * PIN_AHEAD_MS;
        for at in [pin.at - 1, ahead] {
            b.hears_change(*PEER, id, Change::Pin { on: false, at });
            assert!(pinned(&b), "{at}");
        }
        let at = now_millis() + PIN_AHEAD_MS / 2;
        b.hears_change(*PEER, id, Change::Pin { on: false, at });
        assert!(!pinned(&b));
        // ours still comes after
        b.e.command(Command::PinMessage { conv, id, on: true });
        assert!(pinned(&b) && b.shown()[0].pin.unwrap().at > at);

        // two at once: both sides keep the same one
        let by = |b: &Bench| b.shown()[0].pin.unwrap().by;
        let at = b.shown()[0].pin.unwrap().at + 1;
        for from in [[0; 32], [255; 32], [1; 32]] {
            let m = b.e.message(&conv, &id).unwrap();
            apply(m, from, &Change::Pin { on: true, at });
        }
        assert_eq!(by(&b), [255; 32]);
    }

    #[tokio::test]
    async fn only_its_author_sets_what_a_message_says_and_never_to_nothing() {
        let mut b = Bench::new("set-parts");
        b.e.ensure_contact(*PEER, true);
        let (conv, id, me) = (*DIRECT, b.say("Ready?"), b.e.me());
        for (from, body, changes) in [
            (*PEER, "Go", false),
            (me, " ", false),
            (me, "Ready?", false),
            (me, "Go", true),
        ] {
            let (body, parts) = (body.into(), None);
            let m = b.e.message(&conv, &id).unwrap();
            let changed = apply(m, from, &Change::Parts { body, parts });
            assert_eq!((changed, m.edited), (changes, changes));
        }
        assert_eq!(b.shown()[0].body, "Go");
    }

    #[tokio::test]
    async fn one_pin_too_many_is_refused_and_said() {
        let mut b = Bench::new("many-pins");
        b.e.ensure_contact(*PEER, true);
        let conv = *DIRECT;
        for i in 0..=MAX_PINS {
            let id = b.say("hi");
            while b.events.try_recv().is_ok() {}
            b.e.command(Command::PinMessage { conv, id, on: true });
            let events = std::iter::from_fn(|| b.events.try_recv().ok());
            let refused = events.filter(|e| matches!(e, Event::Error(_))).count();
            assert_eq!(refused, usize::from(i == MAX_PINS), "{i}");
        }
        assert_eq!(b.shown().iter().filter(|m| m.pinned()).count(), MAX_PINS);
        // one may still be taken down
        let id = b.shown()[0].id;
        b.e.command(Command::PinMessage {
            conv,
            id,
            on: false,
        });
        assert!(!b.shown()[0].pinned());
    }

    #[tokio::test]
    async fn a_quote_is_a_passage_of_the_message() {
        let mut b = Bench::new("quote");
        b.hears(text(1, "at eight, *at my* place"));
        let quote = |b: &mut Bench, quote: &str| {
            b.e.command(Command::SendText {
                conv: *DIRECT,
                channel: None,
                body: "fine".into(),
                reply: Some(Reply {
                    to: [1; 16],
                    quote: Some(quote.into()),
                }),
            });
            b.shown().pop().unwrap().reply
        };
        let long = "é".repeat(MAX_QUOTE);
        for (asked, there) in [
            ("at eight", true),
            ("at my place", true),
            ("at nine", false),
            (&*long, false),
        ] {
            let reply = quote(&mut b, asked).unwrap();
            assert_eq!(reply.quote.as_deref(), Some(asked));
            let of = b.shown()[0].quoted(&reply).map(str::to_string);
            assert_eq!(of, there.then(|| asked.to_string()), "{asked}");
        }
        assert_eq!(quote(&mut b, " \n").unwrap().quote, None, "nothing quoted");
        let before = b.shown().len();
        quote(&mut b, &format!("{long}é"));
        assert_eq!(b.shown().len(), before, "too long: not sent");
        // theirs is cut: they were told
        let mut m = text(2, "well");
        m.reply = Some(Reply {
            to: [1; 16],
            quote: Some(long + "é"),
        });
        b.hears(m);
        let reply = b.shown().pop().unwrap().reply.unwrap();
        assert_eq!(reply.quote.map(|q| q.chars().count()), Some(MAX_QUOTE));
        let other = Reply {
            to: [2; 16],
            quote: Some("at eight".into()),
        };
        assert_eq!(b.shown()[0].quoted(&other), None, "of another message");
    }

    /// A file which the relay has.
    fn file(name: &str, mime: &str) -> FileRef {
        FileRef {
            parts: vec![Part {
                blob: random(),
                key: random(),
            }],
            size: 1,
            name: name.into(),
            mime: mime.into(),
            dims: mime.starts_with("image/").then_some((1, 1)),
            duration_ms: None,
        }
    }

    fn preview(url: &str, title: &str) -> Preview {
        Preview {
            url: url.into(),
            title: title.into(),
            text: String::new(),
            picture: None,
        }
    }

    #[tokio::test]
    async fn a_search_is_narrowed_by_person_date_and_content() {
        let mut b = Bench::new("search-filters");
        b.hears(Message::text([1; 16], 1, "see https://hearth.test".into()));
        for (id, name, mime) in [(2, "cat.png", "image/png"), (3, "a.pdf", "application/pdf")] {
            let mut m = Message::text([id; 16], id.into(), String::new());
            m.file = Some(file(name, mime));
            b.hears(m);
        }
        let mine = b.say("hello");
        let mut find = |q: Query| {
            b.e.command(Command::Find(q.clone()));
            std::iter::from_fn(|| b.events.try_recv().ok())
                .find_map(|e| match e {
                    Event::Found { query, messages } if query == q => Some(messages),
                    _ => None,
                })
                .unwrap()
                .iter()
                .map(|m| if m.id == mine { 4 } else { m.id[0] })
                .collect::<Vec<_>>()
        };
        let with = |with| Query {
            with: Some(with),
            ..Query::default()
        };
        assert!(find(Query::default()).is_empty());
        assert_eq!(find(with(Holds::Link)), [1]);
        assert_eq!(find(with(Holds::Picture)), [2]);
        assert_eq!(find(with(Holds::File)), [3]);
        let mut q = Query {
            from: Some(*PEER),
            ..Query::default()
        };
        assert_eq!(find(q.clone()), [3, 2, 1]);
        q.since = Some(2);
        assert_eq!(find(q.clone()), [3, 2]);
        q.text = "cat".into();
        assert_eq!(find(q.clone()), [2]);
        q.with = Some(Holds::File);
        assert!(find(q).is_empty());
    }

    #[tokio::test]
    async fn a_message_is_forwarded_with_its_file_and_said_to_be() {
        let mut b = Bench::new("forward");
        let conv = ConvId::Group(b.group());
        let mut m = text(1, "look");
        m.file = Some(file("cat.png", "image/png"));
        b.hears(m);
        let forward = |id, to| Command::Forward {
            conv: *DIRECT,
            id,
            to,
            channel: None,
        };
        b.e.command(forward([1; 16], conv));
        let there = b.e.st.history[&conv].back().unwrap().clone();
        assert!(there.forwarded && there.outgoing);
        assert_eq!((&*there.body, there.reply), ("look", None));
        assert_eq!(there.attachment.unwrap().name, "cat.png");
        let blob = |id: &MsgId| b.e.st.files[id].parts[0].blob;
        assert_eq!(blob(&there.id), blob(&[1; 16]), "not uploaded again");
        let sent = |b: &Bench| {
            let waiting = b.e.st.pending_plain.values().flatten();
            let sent =
                |p: &&crate::store::PendingPlain| matches!(p.content, DirectContent::Forwarded(_));
            waiting.filter(sent).count()
        };
        assert_eq!(sent(&b), 0, "in the group only");
        b.e.command(forward([1; 16], *DIRECT));
        assert_eq!(sent(&b), 1);

        // a file which is not on the relay, and a message which is not there
        b.e.st.files.remove(&[1; 16]);
        let before = b.shown().len();
        b.e.command(forward([1; 16], *DIRECT));
        b.e.command(forward([9; 16], *DIRECT));
        assert_eq!(b.shown().len(), before);

        let theirs = DirectContent::Forwarded(text(2, "a joke"));
        b.e.direct(*PEER, 9, theirs);
        let last = b.shown().pop().unwrap();
        assert!(last.forwarded && !last.outgoing);
    }

    #[tokio::test]
    async fn a_preview_is_of_the_link_of_its_message() {
        const URL: &str = "https://hearth.test/a";
        let mut b = Bench::new("preview");
        b.hears(text(1, &format!("see {URL}")));
        let id = [1; 16];
        let said = |p: Preview| Change::Preview(p);
        b.changes();
        let me = b.e.me();
        b.hears_change(me, id, said(preview(URL, "ours")));
        b.hears_change(*PEER, id, said(preview("https://else.test/", "other")));
        b.hears_change(*PEER, id, said(preview(URL, " \n")));
        assert_eq!(b.shown()[0].preview, None);
        assert_eq!(b.changes(), 0);
        let long = Preview {
            text: "é".repeat(MAX_PREVIEW_TEXT + 1),
            picture: Some(Arc::new(vec![1; 9])),
            ..preview(URL, &"é".repeat(MAX_PREVIEW_TITLE + 1))
        };
        b.hears_change(*PEER, id, said(long));
        let p = b.shown()[0].preview.clone().unwrap();
        assert_eq!(p.title.chars().count(), MAX_PREVIEW_TITLE);
        assert_eq!(p.text.chars().count(), MAX_PREVIEW_TEXT);
        assert_eq!(p.picture, None, "no picture");
        assert_eq!(b.changes(), 1);
        b.hears_change(*PEER, id, said(preview(URL, "again")));
        assert_eq!(b.shown()[0].preview.as_ref(), Some(&p));

        // it goes with a message that is forwarded
        let before = b.sent_changes();
        b.e.command(Command::Forward {
            conv: *DIRECT,
            id,
            to: *DIRECT,
            channel: None,
        });
        assert_eq!(b.shown().pop().unwrap().preview, Some(p));
        assert_eq!(b.sent_changes(), before + 1);
    }

    #[tokio::test]
    async fn what_a_link_leads_to_is_sent_once_seen() {
        const URL: &str = "https://hearth.test/a";
        let mut b = Bench::new("previewed");
        b.e.command(Command::SetLinkPreviews(false));
        assert!(!b.e.snapshot().link_previews);
        let id = b.say(URL);
        let conv = *DIRECT;
        let seen = |id| Internal::Previewed {
            conv,
            id,
            preview: preview(URL, "A page"),
        };
        b.e.internal(seen([9; 16]));
        assert_eq!(b.sent_changes(), 0);
        b.e.internal(seen(id));
        assert_eq!(b.sent_changes(), 1);
        assert_eq!(b.shown()[0].preview.as_ref().unwrap().title, "A page");
        // another link, another page
        b.e.command(Command::EditMessage {
            conv,
            id,
            body: "https://else.test".into(),
        });
        assert_eq!(b.shown()[0].preview, None);
    }

    #[tokio::test]
    async fn a_draft_is_kept_until_it_is_empty() {
        let mut b = Bench::new("drafts");
        let conv = ConvId::Group(b.group());
        let draft = |channel: Option<&str>, text: &str| Command::SetDraft {
            conv,
            channel: channel.map(str::to_string),
            text: text.into(),
        };
        b.e.dirty = false;
        b.e.command(draft(None, ""));
        assert!(!b.e.dirty);
        b.e.command(draft(None, "hel"));
        assert!(std::mem::take(&mut b.e.dirty));
        b.e.command(draft(None, "hel"));
        assert!(!b.e.dirty, "the same");
        b.e.command(draft(Some("plans"), &"é".repeat(MAX_DRAFT + 1)));
        let drafts: HashMap<_, _> = b.e.snapshot().drafts.into_iter().collect();
        let of = |c: Option<&str>| drafts.get(&(conv, c.map(str::to_string)));
        assert_eq!(of(None).unwrap(), "hel");
        assert_eq!(of(Some("plans")).unwrap().chars().count(), MAX_DRAFT);
        b.e.command(draft(None, ""));
        assert_eq!(b.e.st.drafts.len(), 1);
        b.e.st.groups.clear();
        b.e.command(Command::AddContact {
            id: *PEER,
            name: String::new(),
        });
        b.e.command(Command::SetDraft {
            conv: *DIRECT,
            channel: None,
            text: "hi".into(),
        });
        assert_eq!(b.e.st.drafts.keys().collect::<Vec<_>>(), [&(*DIRECT, None)]);
    }
}
