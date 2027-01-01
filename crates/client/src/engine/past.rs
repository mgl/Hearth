//! What was said in a group before someone joined it: whoever lets them in
//! gives them the last messages, and those that are pinned.
//!
//! Nothing proves what others wrote: these messages are shown as told by who
//! gave them ([`MessageView::given`]).

use super::*;
use crate::content::Said;
use crate::markup;

/// All that who joins is given in a group.
pub(super) const GIVEN_MAX: usize = PAST_MESSAGES + MAX_PINS;
/// Bytes of messages in one envelope, about. One message always fits.
const AT_ONCE: usize = 48 << 10;

impl Engine {
    /// `to` just joined `g`, by our doing.
    pub(super) fn give_past(&mut self, g: &GroupId, to: IdentityKey) {
        let Some(state) = self.st.groups.get(g).map(|gr| &gr.state) else {
            return;
        };
        if !state.past {
            return;
        }
        let now = now_millis();
        let members: HashSet<_> = state.members.iter().collect();
        let channels = state.channels.iter().map(|c| c.name.as_str());
        let channels: HashSet<_> = channels.filter(|c| state.reads(&to, c)).collect();
        let history = self.st.history.get(&ConvId::Group(*g));
        let theirs = history.into_iter().flatten().rev().filter(|m| {
            let channel = m.channel.as_deref();
            channel.is_some_and(|c| channels.contains(c)) && members.contains(&m.from)
        });
        let said = theirs.enumerate().filter_map(|(i, m)| {
            let told = i < PAST_MESSAGES || m.pinned();
            // a file on its way to the relay goes to them too, once it is there
            let sent = m.status != MessageStatus::Failed && !self.st.uploads.contains_key(&m.id);
            if !told || !sent || m.removed.is_some() {
                return None;
            }
            let lifetime = match m.expires {
                None => None,
                Some(at) => Some(u32::try_from(at.checked_sub(now)? / 1000).ok()?),
            };
            let file = match &m.attachment {
                None => None,
                Some(_) => Some(self.st.files.get(&m.id)?.clone()),
            };
            Some(Said {
                from: m.from,
                channel: m.channel.clone()?,
                message: Message {
                    id: m.id,
                    ts: m.ts,
                    body: m.body.clone(),
                    reply: m.reply.clone(),
                    file,
                    lifetime,
                    parts: m.parts.as_deref().cloned(),
                },
                edited: m.edited,
                reactions: m.reactions.clone(),
                pin: m.pin,
                preview: m.preview.clone(),
                forwarded: m.forwarded,
            })
        });
        let mut said: Vec<_> = said.collect();
        said.reverse();
        let mut size = 0;
        let mut parts: Vec<Vec<Said>> = Vec::new();
        for s in said {
            let more = encode(&s).map_or(0, |e| e.len());
            size += more;
            match parts.last_mut().filter(|_| size <= AT_ONCE) {
                Some(part) => part.push(s),
                None => {
                    size = more;
                    parts.push(vec![s]);
                }
            }
        }
        for messages in parts {
            let group = *g;
            self.send_direct(to, DirectContent::Past { group, messages }, None);
        }
    }

    /// `from` gives us what was said in `g` before we joined it: only whoever
    /// let us in does.
    pub(super) fn past(&mut self, from: IdentityKey, g: GroupId, messages: Vec<Said>) {
        let me = self.me();
        let group = self.st.groups.get(&g);
        let Some(gr) = group.filter(|gr| gr.by == from && gr.state.rank(&from).is_some()) else {
            return;
        };
        let state = gr.state.clone();
        let conv = ConvId::Group(g);
        let now = now_millis();
        let known = self.st.history.get(&conv).into_iter().flatten();
        let room = GIVEN_MAX.saturating_sub(known.filter(|m| m.given.is_some()).count());
        let mut views = Vec::new();
        for s in messages.into_iter().take(room) {
            let hidden = !state.reads(&me, &s.channel) || self.st.blocked.contains_key(&s.from);
            if hidden || !self.st.mark_seen(s.message.id) {
                continue;
            }
            let m = s.message;
            let url = markup::first_link(&m.body);
            let preview = s.preview.filter(|p| url.as_ref() == Some(&p.url));
            let attachment = match m.file {
                None => None,
                Some(file) => {
                    let Some((file, view)) = transfer::accept(file) else {
                        continue;
                    };
                    self.st.files.insert(m.id, file);
                    Some(view)
                }
            };
            let ours = s.from == me;
            views.push(MessageView {
                id: m.id,
                conv,
                channel: Some(s.channel),
                from: s.from,
                body: clean(&m.body, MAX_MESSAGE, true),
                ts: m.ts.min(now),
                outgoing: ours,
                status: match ours {
                    true => MessageStatus::Sent,
                    false => MessageStatus::Received,
                },
                attachment,
                reply: m.reply.map(messages::clean_reply),
                edited: s.edited,
                reactions: messages::clean_reactions(s.reactions),
                pin: s.pin.filter(|p| p.at <= now + messages::PIN_AHEAD_MS),
                read_by: Vec::new(),
                // what is left of its life, however short
                expires: m.lifetime.map(|s| now + 1000 * u64::from(s)),
                call: None,
                preview: preview.and_then(messages::clean_preview),
                forwarded: s.forwarded,
                removed: None,
                given: Some(from),
                parts: state.bot(&s.from).and(m.parts).and_then(parts::clean),
            });
        }
        if views.is_empty() {
            return;
        }
        self.st.insert_past(conv, views);
        self.dirty = true;
        let messages = self.st.history.get(&conv).into_iter().flatten();
        let messages = messages.cloned().collect();
        self.emit(Event::History { conv, messages });
    }
}
