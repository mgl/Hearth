//! The profile as the client core tells it, event by event.

use crate::say;
use crate::view::*;
use hearth_client::markup::{self, plain};
use hearth_client::{
    AlertSettings, CallEnd, CallId, CallPhase, CallView, ConnState, ContactView, ConvId,
    DeviceView, Event, GroupId, GroupView, IdentityKey, LinkStep, MessageStatus, MessageView,
    Outside, Reply, Snapshot, WakeKey, identity_to_string,
};
use rust_i18n::t;
use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap};

/// Characters of a message shown in a list or a quote.
const PREVIEW: usize = 120;

pub(crate) struct State {
    me: IdentityKey,
    ready: bool,
    removed: bool,
    name: String,
    devices: Vec<DeviceView>,
    connection: Connection,
    outside: Option<Outside>,
    joining: Joining,
    check: String,
    contacts: HashMap<IdentityKey, ContactView>,
    groups: HashMap<GroupId, GroupView>,
    blocked: HashMap<IdentityKey, String>,
    history: HashMap<ConvId, Vec<MessageView>>,
    wake_key: Option<WakeKey>,
    /// The user does not want to hear of calls.
    quiet: bool,
    ringing: Vec<(CallId, IdentityKey)>,
    call: Option<CallView>,
}

impl State {
    pub fn new(me: IdentityKey) -> Self {
        Self {
            me,
            ready: false,
            removed: false,
            name: String::new(),
            devices: Vec::new(),
            connection: Connection::Connecting,
            outside: None,
            joining: Joining::No,
            check: String::new(),
            contacts: HashMap::new(),
            groups: HashMap::new(),
            blocked: HashMap::new(),
            history: HashMap::new(),
            wake_key: None,
            quiet: false,
            ringing: Vec::new(),
            call: None,
        }
    }

    /// What the app has to look at again after `event`, if anything.
    pub fn apply(&mut self, event: Event) -> Option<Change> {
        match event {
            Event::Ready(s) => self.ready(*s),
            Event::Connection(c) => {
                let c = match c {
                    ConnState::Connecting { .. } => Connection::Connecting,
                    ConnState::Connected { .. } => Connection::Connected,
                    ConnState::Offline { reason, .. } => Connection::Offline { reason },
                };
                if c == self.connection {
                    return None;
                }
                self.connection = c;
            }
            Event::Door(d) => {
                if d.outside == self.outside {
                    return None;
                }
                self.outside = d.outside;
            }
            Event::Profile { display_name, .. } => self.name = display_name,
            Event::OwnDevices(d) => self.devices = d,
            Event::Linking(step) => {
                self.check.clear();
                self.joining = match step {
                    LinkStep::Compare { check } => {
                        self.check = check;
                        Joining::Compare
                    }
                    LinkStep::Waiting => Joining::Waiting,
                    LinkStep::Copying => Joining::Copying,
                    _ => Joining::No,
                }
            }
            Event::Removed => self.removed = true,
            Event::Contact(c) => drop(self.contacts.insert(c.id, c)),
            Event::ContactRemoved(id) => {
                self.contacts.remove(&id);
                self.history.remove(&ConvId::Direct(id));
            }
            Event::Blocked(b) => self.blocked = b.into_iter().collect(),
            Event::Group(g) => drop(self.groups.insert(g.id, g)),
            Event::GroupRemoved(g) => {
                self.groups.remove(&g);
                self.history.remove(&ConvId::Group(g));
            }
            Event::Message(m) | Event::MessageChanged(m) => return Some(self.message(m)),
            Event::MessageStatus { conv, id, status } => {
                let mut all = self.history.get_mut(&conv)?.iter_mut();
                all.rfind(|m| m.id == id)?.status = status;
                return Some(messages(&conv));
            }
            Event::MessageDeleted { conv, id } => {
                self.history.get_mut(&conv)?.retain(|m| m.id != id);
                return Some(messages(&conv));
            }
            Event::HistoryCleared(conv) => {
                self.history.remove(&conv)?;
                return Some(messages(&conv));
            }
            Event::Alert(a) => {
                return Some(Change::Alert {
                    conversation: conv_id(&a.conv),
                    channel: a.channel,
                    title: say(&a.title),
                    body: say(&a.body),
                    quiet: a.quiet,
                });
            }
            Event::AlertSettings(a) => {
                self.quiet = quiet(&a);
                return None;
            }
            Event::IncomingCall { call, from } => {
                self.no_longer_rings(&call);
                self.ringing.push((call, from));
                if !self.quiet {
                    let ringing = self.rings(&call, &from);
                    return Some(Change::Rings { ringing });
                }
            }
            Event::IncomingCallCancelled { call } => {
                self.no_longer_rings(&call);
                let call = hex(&call);
                return Some(Change::RingingOver { call });
            }
            Event::Call(c) => self.call = c,
            Event::WakeKey(key) => {
                self.wake_key = key;
                return Some(Change::Waking);
            }
            Event::NoWaking => return Some(Change::NotWoken),
            Event::Error(e) => {
                let text = say(&e);
                return Some(Change::Error { text });
            }
            _ => return None,
        }
        Some(Change::Home)
    }

    /// The core only says so when it was not this phone that answered.
    pub fn no_longer_rings(&mut self, call: &CallId) {
        self.ringing.retain(|(c, _)| c != call);
    }

    fn ready(&mut self, s: Snapshot) {
        self.ready = true;
        self.me = s.me;
        self.removed = s.removed;
        self.outside = s.door.outside;
        self.name = s.display_name;
        self.devices = s.own_devices;
        self.contacts = s.contacts.into_iter().map(|c| (c.id, c)).collect();
        self.groups = s.groups.into_iter().map(|g| (g.id, g)).collect();
        self.blocked = s.blocked.into_iter().collect();
        self.history = s.history.into_iter().collect();
        self.quiet = quiet(&s.alerts);
    }

    fn message(&mut self, m: MessageView) -> Change {
        let conv = m.conv;
        let all = self.history.entry(conv).or_default();
        match all.iter_mut().rfind(|old| old.id == m.id) {
            Some(old) => *old = m,
            None => all.push(m),
        }
        messages(&conv)
    }

    pub fn wake_key(&self) -> Option<WakeKey> {
        self.wake_key
    }

    pub fn home(&self) -> Home {
        let linked = self.devices.iter().any(|d| d.this && !d.main);
        let mut conversations: Vec<_> = self
            .contacts
            .values()
            .map(|c| self.person(c))
            .chain(self.groups.values().map(|g| self.group(g)))
            .collect();
        conversations.sort_by_cached_key(|c| {
            let name = (c.title.to_lowercase(), c.id.clone());
            (Reverse(c.pinned), Reverse(c.at), name)
        });
        Home {
            account: match self.ready {
                false => Account::Loading,
                _ if self.removed => Account::Removed,
                _ if linked => Account::Joined,
                _ => Account::New,
            },
            connection: match (&self.connection, self.outside) {
                (Connection::Offline { .. }, _) | (_, None) => self.connection.clone(),
                (_, Some(Outside::Refused)) => Connection::Refused,
                _ => Connection::NotLetIn,
            },
            joining: self.joining,
            check: self.check.clone(),
            conversations,
            ringing: (self.ringing.iter())
                .map(|(call, from)| self.rings(call, from))
                .collect(),
            in_call: self.call.as_ref().map(|c| self.in_call(c)),
        }
    }

    fn rings(&self, call: &CallId, from: &IdentityKey) -> Ringing {
        Ringing {
            call: hex(call),
            from: self.name_of(from),
        }
    }

    fn in_call(&self, c: &CallView) -> InCall {
        let title = match c.conv {
            ConvId::Direct(id) => self.name_of(&id),
            ConvId::Group(g) => {
                let name = (self.groups.get(&g)).map_or_default(|g| g.name.clone());
                match &c.room {
                    Some(room) => format!("{name} · {room}"),
                    None => name,
                }
            }
        };
        let talker = |id| Talker {
            name: self.name_of(id),
            connected: c.connected(id),
        };
        InCall {
            conversation: conv_id(&c.conv),
            title,
            calling: c.phase == CallPhase::Outgoing,
            people: c.participants.iter().map(talker).collect(),
            muted: c.muted,
            trouble: c.audio_error.clone(),
            video: !c.videos.is_empty(),
        }
    }

    fn person(&self, c: &ContactView) -> Conversation {
        let mut out = self.conversation(ConvId::Direct(c.id), self.name_of(&c.id));
        (out.unread, out.muted, out.pinned) = (c.unread, c.muted, c.pinned);
        (out.accepted, out.has_picture) = (c.accepted, c.picture.is_some());
        out
    }

    fn group(&self, g: &GroupView) -> Conversation {
        let mut out = self.conversation(ConvId::Group(g.id), g.name.clone());
        (out.unread, out.muted, out.pinned) = (g.unread, g.muted, g.pinned);
        (out.accepted, out.has_picture) = (g.accepted, g.picture.is_some());
        let channels = g.channels.iter().map(|c| Channel {
            name: c.name.clone(),
            writable: c.writable,
        });
        out.channels = channels.collect();
        let rooms = g.rooms.iter().map(|r| Room {
            name: r.name.clone(),
            talking: r.people.len() as u32,
        });
        out.rooms = rooms.collect();
        out
    }

    fn conversation(&self, conv: ConvId, title: String) -> Conversation {
        let last = self.history.get(&conv).and_then(|h| h.last());
        let preview = last.map(|m| match conv {
            ConvId::Group(_) if !m.outgoing => {
                format!("{}: {}", self.name_of(&m.from), summary(m))
            }
            _ => summary(m),
        });
        Conversation {
            id: conv_id(&conv),
            title,
            preview: preview.unwrap_or_default(),
            at: last.map(|m| m.ts),
            unread: 0,
            muted: false,
            pinned: false,
            has_picture: false,
            channels: Vec::new(),
            rooms: Vec::new(),
            accepted: true,
        }
    }

    pub fn picture(&self, conv: &ConvId) -> Option<&[u8]> {
        let picture = match conv {
            ConvId::Direct(id) => &self.contacts.get(id)?.picture,
            ConvId::Group(g) => &self.groups.get(g)?.picture,
        };
        picture.as_ref().map(|p| p.as_slice())
    }

    pub fn messages(&self, conv: &ConvId, channel: Option<&str>) -> Vec<Message> {
        let Some(all) = self.history.get(conv) else {
            return Vec::new();
        };
        let shown = |m: &&MessageView| channel.is_none() || m.channel.as_deref() == channel;
        all.iter()
            .filter(shown)
            .map(|m| self.shown(m, all))
            .collect()
    }

    fn shown(&self, m: &MessageView, all: &[MessageView]) -> Message {
        let quote = |r: &Reply| match all.iter().rfind(|q| q.id == r.to) {
            Some(q) => Quote {
                author: self.name_of(&q.from),
                text: q.quoted(r).map_or_else(|| summary(q), str::to_string),
            },
            None => Quote {
                author: String::new(),
                text: t!("A message no longer here").into(),
            },
        };
        let body = match m.removed {
            Some(_) => t!("Deleted message"),
            None => m.text().into_owned().into(),
        };
        Message {
            id: hex(&m.id),
            author: self.name_of(&m.from),
            mine: m.outgoing,
            body: plain(&body),
            blocks: blocks(&body),
            preview: m.preview.as_ref().map(|p| Preview {
                url: p.url.clone(),
                title: p.title.clone(),
                text: p.text.clone(),
            }),
            forwarded: m.forwarded,
            at: m.ts,
            status: match m.status {
                MessageStatus::Pending => Status::Pending,
                MessageStatus::Sent => Status::Sent,
                MessageStatus::Received => Status::Received,
                MessageStatus::Failed => Status::Failed,
            },
            edited: m.edited,
            reply: m.reply.as_ref().map(quote),
            file: m.attachment.as_ref().map(|a| File {
                name: a.name.clone(),
                size: a.size,
                duration_ms: a.duration_ms.filter(|_| a.is_voice()),
            }),
            reactions: m
                .reactions
                .iter()
                .map(|(emoji, who)| Reaction {
                    emoji: emoji.clone(),
                    count: who.len() as u32,
                })
                .collect(),
            call: m.call.map(|c| match c {
                CallEnd::Missed => Call::Missed,
                CallEnd::Declined => Call::Declined,
                CallEnd::Ended { secs } => Call::Ended { secs },
            }),
        }
    }

    /// As on the desktop: the name we gave, else what they say in a group,
    /// with a doubt since anyone can take any name, else the start of the ID.
    fn name_of(&self, id: &IdentityKey) -> String {
        if *id == self.me {
            return match self.name.is_empty() {
                true => t!("Me").into(),
                false => self.name.clone(),
            };
        }
        if let Some(name) = self.contacts.get(id).map(|c| &c.name) {
            return name.clone();
        }
        if let Some(name) = self.blocked.get(id) {
            return name.clone();
        }
        let mut people = self.groups.values().flat_map(|g| &g.people);
        match people.find(|(p, who)| p == id && !who.name.is_empty()) {
            Some((_, who)) => format!("{} (?)", who.name),
            None => identity_to_string(id).chars().take(8).collect(),
        }
    }
}

/// A phone in a pocket has only notifications to say that it rings.
fn quiet(a: &AlertSettings) -> bool {
    a.do_not_disturb || !a.enabled
}

fn messages(conv: &ConvId) -> Change {
    let conversation = conv_id(conv);
    Change::Messages { conversation }
}

/// A message as it shows, cut wherever its look changes.
fn blocks(body: &str) -> Vec<Block> {
    if body.is_empty() {
        return Vec::new();
    }
    let shown = |b: markup::Block| {
        let forms = b.forms.iter().map(|(r, _)| r);
        let ends = forms.chain(&b.links).flat_map(|r| [r.start, r.end]);
        let ends: BTreeSet<usize> = ends.chain([0, b.text.len()]).collect();
        let ends: Vec<usize> = ends.into_iter().collect();
        let passage = |ends: &[usize]| {
            let (start, end) = (ends[0], ends[1]);
            let form = b.forms.iter().find(|(r, _)| r.contains(&start));
            let form = form.map(|(_, f)| *f).unwrap_or_default();
            let link = b.links.iter().find(|r| r.contains(&start));
            let link = link.map(|r| &b.text[r.clone()]);
            Passage {
                text: b.text[start..end].into(),
                bold: form.bold,
                italic: form.italic,
                struck: form.struck,
                code: form.code,
                hidden: form.hidden,
                // the app cannot open an invite yet
                link: link
                    .filter(|l| !l.starts_with("hearth:"))
                    .map(str::to_string),
            }
        };
        Block {
            kind: match b.kind {
                markup::Kind::Text => BlockKind::Text,
                markup::Kind::Quote => BlockKind::Quote,
                markup::Kind::Code => BlockKind::Code,
            },
            passages: ends.windows(2).map(passage).collect(),
        }
    };
    markup::parse(body, false).into_iter().map(shown).collect()
}

/// A message on one line.
fn summary(m: &MessageView) -> String {
    let text = match (&m.call, &m.attachment) {
        _ if m.removed.is_some() => t!("Deleted message"),
        (Some(CallEnd::Missed), _) => t!("Missed call"),
        (Some(CallEnd::Declined), _) => t!("Call, declined"),
        (Some(CallEnd::Ended { .. }), _) => t!("Voice call"),
        (None, Some(a)) if m.body.is_empty() && a.is_voice() => t!("Voice message"),
        (None, Some(a)) if m.body.is_empty() => a.name.as_str().into(),
        _ => plain(&m.text()).into(),
    };
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    words.chars().take(PREVIEW).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use hearth_client::{
        Access, Alert, AttachmentView, ChannelView, ConvAlerts, DoorView, Person, RoomView,
    };
    use std::sync::Arc;

    fn key(n: u8) -> IdentityKey {
        std::array::from_fn(|i| n.wrapping_add(i as u8))
    }

    fn contact(id: IdentityKey, name: &str) -> ContactView {
        ContactView {
            id,
            name: name.into(),
            announced_name: None,
            picture: Some(Arc::new(vec![7])),
            status: None,
            accepted: true,
            unread: 0,
            left_out: 0,
            muted: false,
            alerts: ConvAlerts::default(),
            pinned: false,
            lifetime: None,
            calls: false,
            verified: false,
            bot: None,
        }
    }

    fn group(by: IdentityKey, people: Vec<(IdentityKey, Person)>) -> GroupView {
        GroupView {
            id: [9; 16],
            name: "Hiking".into(),
            picture: None,
            admins: vec![by],
            by,
            link: None,
            people,
            accepted: true,
            members: vec![by],
            channels: vec![ChannelView {
                name: "general".into(),
                read: Access::Everyone,
                write: Access::Everyone,
                writable: true,
            }],
            roles: Vec::new(),
            holders: Default::default(),
            banned: Vec::new(),
            under_us: Vec::new(),
            moderates: false,
            bots: Vec::new(),
            past: true,
            unread: 3,
            unread_in: vec![("general".into(), 3)],
            left_out: 0,
            muted: false,
            alerts: ConvAlerts::default(),
            pinned: false,
            lifetime: None,
            rooms: vec![RoomView {
                name: "Voice".into(),
                enter: Access::Everyone,
                people: vec![key(2), key(3)],
            }],
        }
    }

    fn message(conv: ConvId, id: u8, from: IdentityKey, body: &str) -> MessageView {
        MessageView {
            id: [id; 16],
            conv,
            channel: None,
            from,
            body: body.into(),
            ts: id.into(),
            outgoing: false,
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
        }
    }

    fn bodies(s: &State, conv: &ConvId, channel: Option<&str>) -> Vec<String> {
        let all = s.messages(conv, channel);
        all.into_iter().map(|m| m.body).collect()
    }

    fn titles(s: &State) -> Vec<String> {
        let all = s.home().conversations;
        all.into_iter().map(|c| c.title).collect()
    }

    fn with_bob() -> (State, ConvId) {
        let mut s = State::new(key(1));
        assert_eq!(
            s.apply(Event::Contact(contact(key(2), "Bob"))),
            Some(Change::Home)
        );
        (s, ConvId::Direct(key(2)))
    }

    #[test]
    fn the_account_follows_the_devices() {
        let mut s = State::new(key(1));
        assert_eq!(s.home().account, Account::Loading);
        s.ready = true;
        assert_eq!(s.home().account, Account::New);
        let device = |main, this| DeviceView {
            key: key(3),
            name: String::new(),
            main,
            this,
        };
        for (devices, account) in [
            (vec![device(true, true)], Account::New),
            (vec![device(true, true), device(false, false)], Account::New),
            (
                vec![device(true, false), device(false, true)],
                Account::Joined,
            ),
        ] {
            assert_eq!(s.apply(Event::OwnDevices(devices)), Some(Change::Home));
            assert_eq!(s.home().account, account);
        }
        s.apply(Event::Removed);
        assert_eq!(s.home().account, Account::Removed);
    }

    #[test]
    fn only_a_new_connection_state_is_a_change() {
        let mut s = State::new(key(1));
        let connected = |rtt_ms| Event::Connection(ConnState::Connected { rtt_ms, tcp: false });
        assert_eq!(s.apply(connected(10)), Some(Change::Home));
        assert_eq!(s.apply(connected(20)), None);
        assert_eq!(s.home().connection, Connection::Connected);
        let offline = ConnState::Offline {
            retry_in_ms: None,
            reason: "in use".into(),
        };
        assert_eq!(s.apply(Event::Connection(offline)), Some(Change::Home));
        let reason = "in use".into();
        assert_eq!(s.home().connection, Connection::Offline { reason });
        s.apply(Event::Connection(ConnState::Connecting { attempt: 2 }));
        assert_eq!(s.home().connection, Connection::Connecting);
    }

    #[test]
    fn a_private_relay_says_that_it_is_closed() {
        let mut s = State::new(key(1));
        let door = |outside| {
            Event::Door(DoorView {
                outside,
                ..Default::default()
            })
        };
        assert_eq!(s.apply(door(None)), None);
        assert_eq!(s.apply(door(Some(Outside::Waiting))), Some(Change::Home));
        assert_eq!(s.home().connection, Connection::NotLetIn);
        s.apply(door(Some(Outside::Refused)));
        assert_eq!(s.home().connection, Connection::Refused);
        let reason = String::from("in use");
        s.apply(Event::Connection(ConnState::Offline {
            retry_in_ms: None,
            reason: reason.clone(),
        }));
        assert_eq!(s.home().connection, Connection::Offline { reason });
        s.apply(door(None));
        s.apply(Event::Connection(ConnState::Connected {
            rtt_ms: 1,
            tcp: false,
        }));
        assert_eq!(s.home().connection, Connection::Connected);
    }

    #[test]
    fn joining_shows_its_steps() {
        let mut s = State::new(key(1));
        let check = "123 456".to_string();
        for (step, joining, digits) in [
            (LinkStep::Waiting, Joining::Waiting, ""),
            (LinkStep::Compare { check }, Joining::Compare, "123 456"),
            (LinkStep::Waiting, Joining::Waiting, ""),
            (LinkStep::Copying, Joining::Copying, ""),
            (LinkStep::Idle, Joining::No, ""),
        ] {
            assert_eq!(s.apply(Event::Linking(step)), Some(Change::Home));
            let home = s.home();
            assert_eq!((home.joining, &*home.check), (joining, digits));
        }
        let text = "wrong code".to_string();
        let error = Change::Error { text: text.clone() };
        assert_eq!(s.apply(Event::Error(text.into())), Some(error));
    }

    #[test]
    fn a_message_is_cut_where_its_look_changes() {
        let (mut s, conv) = with_bob();
        let body = "see **https://a.example now** ||é it||\n> hearth://x\n```\nlet a;\n```";
        let mut m = message(conv, 1, key(2), body);
        m.forwarded = true;
        m.preview = Some(hearth_client::Preview {
            url: "https://a.example".into(),
            title: "A".into(),
            text: "page".into(),
            picture: None,
        });
        s.apply(Event::Message(m));
        s.apply(Event::Message(message(conv, 2, key(2), "")));
        let all = s.messages(&conv, None);
        let plain = |text: &str| Passage {
            text: text.into(),
            bold: false,
            italic: false,
            struck: false,
            code: false,
            hidden: false,
            link: None,
        };
        let block = |kind, passages| Block { kind, passages };
        let link = Some("https://a.example".to_string());
        let first = vec![
            plain("see "),
            Passage {
                bold: true,
                link,
                ..plain("https://a.example")
            },
            Passage {
                bold: true,
                ..plain(" now")
            },
            plain(" "),
            Passage {
                hidden: true,
                ..plain("é it")
            },
        ];
        let blocks = [
            block(BlockKind::Text, first),
            block(BlockKind::Quote, vec![plain("hearth://x")]),
            block(BlockKind::Code, vec![plain("let a;")]),
        ];
        assert_eq!(all[0].blocks, blocks);
        let shown = "see https://a.example now ■ ■■\nhearth://x\nlet a;";
        assert_eq!(all[0].body, shown);
        let preview = Preview {
            url: "https://a.example".into(),
            title: "A".into(),
            text: "page".into(),
        };
        assert_eq!((all[0].forwarded, &all[0].preview), (true, &Some(preview)));
        assert_eq!(all[1].blocks, []);
        let m = message(conv, 3, key(2), "**one** ||two||");
        assert_eq!(summary(&m), "one ■■■");
    }

    #[test]
    fn the_user_is_told_who_writes_and_who_calls() {
        let (mut s, conv) = with_bob();
        let alert = Event::Alert(Alert {
            conv,
            channel: None,
            title: "Bob".to_string().into(),
            body: "hello".to_string().into(),
            quiet: false,
        });
        let told = Change::Alert {
            conversation: conv_id(&conv),
            channel: None,
            title: "Bob".into(),
            body: "hello".into(),
            quiet: false,
        };
        assert_eq!(s.apply(alert), Some(told));
        let (id, from) = ([7; 32], key(2));
        let call = "07".repeat(32);
        let ringing = Ringing {
            call: call.clone(),
            from: "Bob".into(),
        };
        let told = s.apply(Event::IncomingCall { call: id, from });
        assert_eq!(
            told,
            Some(Change::Rings {
                ringing: ringing.clone()
            })
        );
        assert_eq!(s.home().ringing, [ringing]);
        let over = s.apply(Event::IncomingCallCancelled { call: id });
        assert_eq!(over, Some(Change::RingingOver { call }));
        assert!(s.home().ringing.is_empty());

        for (enabled, do_not_disturb, rings) in [
            (true, true, false),
            (false, false, false),
            (true, false, true),
        ] {
            let choice = AlertSettings {
                enabled,
                do_not_disturb,
                ..AlertSettings::default()
            };
            assert_eq!(s.apply(Event::AlertSettings(choice)), None);
            // it shows in any case
            let told = s.apply(Event::IncomingCall { call: id, from });
            assert_eq!(told == Some(Change::Home), !rings);
            assert_eq!(s.home().ringing.len(), 1);
        }
    }

    #[test]
    fn a_call_shows_who_is_there() {
        let (mut s, conv) = with_bob();
        assert_eq!(s.home().in_call, None);
        let mut call = CallView {
            id: [7; 32],
            conv,
            room: None,
            phase: CallPhase::Outgoing,
            participants: Vec::new(),
            connecting: Vec::new(),
            muted: false,
            deafened: false,
            audio_error: None,
            camera: false,
            screen: false,
            videos: Vec::new(),
            absence: Default::default(),
        };
        assert_eq!(s.apply(Event::Call(Some(call.clone()))), Some(Change::Home));
        let shown = s.home().in_call.unwrap();
        assert_eq!((&*shown.title, shown.calling), ("Bob", true));
        assert_eq!(shown.conversation, conv_id(&conv));

        s.apply(Event::Group(group(key(2), Vec::new())));
        let mut room = call.clone();
        (room.conv, room.room) = (ConvId::Group([9; 16]), Some("Voice".into()));
        s.apply(Event::Call(Some(room)));
        assert_eq!(s.home().in_call.unwrap().title, "Hiking · Voice");

        call.phase = CallPhase::Active;
        call.participants = vec![key(2), key(3)];
        call.connecting = vec![key(3)];
        call.muted = true;
        s.apply(Event::Call(Some(call)));
        let shown = s.home().in_call.unwrap();
        assert!(shown.muted && !shown.calling && !shown.video);
        let people = shown.people.iter().map(|p| (&*p.name, p.connected));
        let stranger = &identity_to_string(&key(3))[..8];
        assert_eq!(
            people.collect::<Vec<_>>(),
            [("Bob", true), (stranger, false)]
        );

        s.apply(Event::Call(None));
        assert_eq!(s.home().in_call, None);
    }

    #[test]
    fn the_key_that_wakes_the_phone_is_kept() {
        let mut s = State::new(key(1));
        assert_eq!(s.wake_key(), None);
        let k = WakeKey([4; 65]);
        assert_eq!(s.apply(Event::WakeKey(Some(k))), Some(Change::Waking));
        assert_eq!(s.wake_key(), Some(k));
        assert_eq!(s.apply(Event::NoWaking), Some(Change::NotWoken));
        assert_eq!(s.apply(Event::WakeKey(None)), Some(Change::Waking));
        assert_eq!(s.wake_key(), None);
    }

    #[test]
    fn messages_come_change_and_go() {
        let (mut s, bob) = with_bob();
        let changed = Some(messages(&bob));
        for (id, body) in [(1, "one"), (2, "two")] {
            let m = message(bob, id, key(2), body);
            assert_eq!(s.apply(Event::Message(m)), changed);
        }
        let mut m = message(bob, 1, key(2), "uno");
        m.edited = true;
        assert_eq!(s.apply(Event::MessageChanged(m)), changed);
        assert_eq!(bodies(&s, &bob, None), ["uno", "two"]);

        let (conv, id) = (bob, [1; 16]);
        let status = MessageStatus::Failed;
        assert_eq!(s.apply(Event::MessageStatus { conv, id, status }), changed);
        let statuses: Vec<_> = s.messages(&bob, None).iter().map(|m| m.status).collect();
        assert_eq!(statuses, [Status::Failed, Status::Received]);

        assert_eq!(s.apply(Event::MessageDeleted { conv, id }), changed);
        assert_eq!(bodies(&s, &bob, None), ["two"]);
        assert_eq!(s.apply(Event::HistoryCleared(bob)), changed);
        assert!(bodies(&s, &bob, None).is_empty());
        assert_eq!(s.apply(Event::HistoryCleared(bob)), None);
    }

    #[test]
    fn a_conversation_that_ends_takes_its_messages() {
        let (mut s, bob) = with_bob();
        let hiking = ConvId::Group([9; 16]);
        s.apply(Event::Group(group(key(2), Vec::new())));
        for conv in [bob, hiking] {
            s.apply(Event::Message(message(conv, 1, key(2), "hi")));
        }
        s.apply(Event::ContactRemoved(key(2)));
        assert_eq!(titles(&s), ["Hiking"]);
        assert!(bodies(&s, &bob, None).is_empty());
        assert_eq!(bodies(&s, &hiking, None), ["hi"]);
        s.apply(Event::GroupRemoved([9; 16]));
        assert!(titles(&s).is_empty());
        assert!(bodies(&s, &hiking, None).is_empty());
    }

    #[test]
    fn the_list_puts_pinned_then_recent_first() {
        let (mut s, bob) = with_bob();
        s.apply(Event::Group(group(key(2), Vec::new())));
        for (n, name) in [(3, "zoe"), (4, "Ann")] {
            s.apply(Event::Contact(contact(key(n), name)));
        }
        let pinned = ContactView {
            pinned: true,
            muted: true,
            unread: 2,
            accepted: false,
            ..contact(key(5), "Pin")
        };
        s.apply(Event::Contact(pinned));
        s.apply(Event::Message(message(bob, 1, key(2), "hi")));
        let hiking = message(ConvId::Group([9; 16]), 2, key(2), "a\n  b");
        s.apply(Event::Message(hiking));
        assert_eq!(titles(&s), ["Pin", "Hiking", "Bob", "Ann", "zoe"]);

        let all = s.home().conversations;
        let first = &all[0];
        assert!(first.pinned && first.muted && !first.accepted && first.has_picture);
        assert_eq!((first.unread, first.at), (2, None));
        assert_eq!((all[1].unread, all[1].at), (3, Some(2)));
        assert!(!all[1].has_picture && all[1].accepted);
        let name = "general".into();
        assert_eq!(
            all[1].channels,
            [Channel {
                name,
                writable: true
            }]
        );
        let name = "Voice".into();
        assert_eq!(all[1].rooms, [Room { name, talking: 2 }]);
        // who wrote it, in a group only
        assert_eq!(all[1].preview, "Bob: a b");
        assert_eq!(all[2].preview, "hi");
        let mut mine = message(ConvId::Group([9; 16]), 3, key(1), "me too");
        mine.outgoing = true;
        s.apply(Event::Message(mine));
        assert_eq!(s.home().conversations[1].preview, "me too");
        assert_eq!(s.picture(&bob), Some(&[7][..]));
        assert_eq!(s.picture(&ConvId::Group([9; 16])), None);
    }

    #[test]
    fn a_channel_shows_its_own_messages() {
        let mut s = State::new(key(1));
        let conv = ConvId::Group([9; 16]);
        for (id, channel) in [(1, "general"), (2, "maps")] {
            let mut m = message(conv, id, key(2), channel);
            m.channel = Some(channel.into());
            s.apply(Event::Message(m));
        }
        assert_eq!(bodies(&s, &conv, None), ["general", "maps"]);
        assert_eq!(bodies(&s, &conv, Some("maps")), ["maps"]);
    }

    #[test]
    fn people_go_by_the_name_we_gave_them() {
        let mut s = State::new(key(1));
        assert_eq!(s.name_of(&key(1)), "Me");
        let display_name = "Alice".to_string();
        s.apply(Event::Profile {
            display_name,
            picture: None,
        });
        assert_eq!(s.name_of(&key(1)), "Alice");

        let id = identity_to_string(&key(2));
        assert_eq!(s.name_of(&key(2)), id[..8]);
        let says = |n, name: &str| {
            let name = name.into();
            let picture = None;
            (
                key(n),
                Person {
                    name,
                    picture,
                    status: None,
                },
            )
        };
        s.apply(Event::Group(group(
            key(2),
            vec![says(3, "Eve"), says(2, "Bobby"), says(4, "")],
        )));
        assert_eq!(s.name_of(&key(2)), "Bobby (?)");
        assert_eq!(s.name_of(&key(4)), identity_to_string(&key(4))[..8]);
        s.apply(Event::Blocked(vec![(key(2), "Spam".into())]));
        assert_eq!(s.name_of(&key(2)), "Spam");
        s.apply(Event::Contact(contact(key(2), "Bob")));
        assert_eq!(s.name_of(&key(2)), "Bob");
    }

    #[test]
    fn a_message_shows_what_it_holds() {
        let (mut s, bob) = with_bob();
        s.apply(Event::Message(message(bob, 1, key(2), "one")));
        let voice = AttachmentView {
            name: "note.ogg".into(),
            mime: "audio/ogg".into(),
            size: 5,
            dims: None,
            duration_ms: Some(900),
        };
        let mut m = message(bob, 2, key(1), "");
        m.attachment = Some(voice.clone());
        m.reply = Some([1; 16].into());
        m.reactions = vec![("👍".into(), vec![key(1), key(2)])];
        assert_eq!(summary(&m), "Voice message");
        s.apply(Event::Message(m.clone()));
        let shown = s.messages(&bob, None).pop().unwrap();
        let (author, text) = ("Bob".into(), "one".into());
        assert_eq!(shown.reply, Some(Quote { author, text }));
        assert_eq!(shown.file.unwrap().duration_ms, Some(900));
        assert_eq!((shown.reactions[0].count, shown.call), (2, None));
        s.apply(Event::MessageDeleted {
            conv: bob,
            id: [1; 16],
        });
        let quote = s.messages(&bob, None).pop().unwrap().reply.unwrap();
        assert!(quote.author.is_empty() && !quote.text.is_empty());

        m.body = "listen".into();
        assert_eq!(summary(&m), "listen");
        m.body.clear();
        let mime = "text/plain".into();
        m.attachment = Some(AttachmentView { mime, ..voice });
        assert_eq!(summary(&m), "note.ogg");
        for (call, text) in [
            (CallEnd::Missed, "Missed call"),
            (CallEnd::Declined, "Call, declined"),
            (CallEnd::Ended { secs: 3 }, "Voice call"),
        ] {
            m.call = Some(call);
            assert_eq!(summary(&m), text);
        }
        assert_eq!(
            summary(&message(bob, 3, key(2), &"é".repeat(200)))
                .chars()
                .count(),
            PREVIEW
        );
    }

    #[test]
    fn a_message_a_moderator_deleted_says_so() {
        let (me, ada) = (key(1), key(2));
        let conv = ConvId::Direct(ada);
        let mut m = message(conv, 1, ada, "");
        m.removed = Some(me);
        assert_eq!(summary(&m), "Deleted message");
        assert_eq!(State::new(me).shown(&m, &[]).body, "Deleted message");
    }
}
