//! What the bot knows of its people and groups, and what follows from it.

use crate::config::{Config, Webhook};
use crate::talk::{
    Attached, Channel, Command as Order, Do, Group, Message, Place, Reaction, Ref, Told, Who,
};
use hearth_client::commands::Called;
use hearth_client::{
    Command, ContactView, ConvId, GroupId, GroupView, IdentityKey, MessageView, MsgId, Snapshot,
    identity_to_string,
};
use std::collections::{HashMap, VecDeque};

/// In which channel the last messages are, to answer them there.
#[derive(Default)]
pub struct Channels {
    of: HashMap<MsgId, String>,
    order: VecDeque<MsgId>,
}

impl Channels {
    const MAX: usize = 20_000;

    pub fn note(&mut self, id: MsgId, channel: Option<&String>) {
        let Some(channel) = channel else { return };
        if self.of.insert(id, channel.clone()).is_none() {
            self.order.push_back(id);
        }
        if self.order.len() > Self::MAX
            && let Some(first) = self.order.pop_front()
        {
            self.of.remove(&first);
        }
    }
}

pub struct Known {
    pub me: IdentityKey,
    pub config: Config,
    pub contacts: HashMap<IdentityKey, ContactView>,
    pub groups: HashMap<ConvId, GroupView>,
    pub channels: Channels,
}

impl Known {
    pub fn new(me: IdentityKey, config: Config, now: &Snapshot) -> Self {
        let mut channels = Channels::default();
        for m in now.history.iter().flat_map(|(_, h)| h) {
            channels.note(m.id, m.channel.as_ref());
        }
        let groups = now.groups.iter().cloned();
        Self {
            me,
            config,
            contacts: now.contacts.iter().map(|c| (c.id, c.clone())).collect(),
            groups: groups.map(|g| (ConvId::Group(g.id), g)).collect(),
            channels,
        }
    }

    /// Whether it accepts a request or an invitation of `by`, if it is one.
    pub fn takes(&self, accepted: bool, by: &IdentityKey) -> bool {
        !accepted && (self.config.open || self.config.owners.contains(by))
    }

    /// The requests and invitations that wait, and that it accepts.
    pub fn requests(&self) -> Vec<ConvId> {
        let people = self.contacts.values();
        let people = people.filter(|c| self.takes(c.accepted, &c.id));
        let groups = self.groups.values();
        let groups = groups.filter(|g| self.takes(g.accepted, &g.by));
        let people = people.map(|c| ConvId::Direct(c.id));
        people.chain(groups.map(|g| ConvId::Group(g.id))).collect()
    }

    /// It accepted this one.
    pub fn accepted(&mut self, conv: &ConvId) {
        if let ConvId::Direct(p) = conv
            && let Some(c) = self.contacts.get_mut(p)
        {
            c.accepted = true;
        }
        if let Some(g) = self.groups.get_mut(conv) {
            g.accepted = true;
        }
    }

    fn name_of(&self, id: &IdentityKey, group: Option<&GroupView>) -> String {
        if *id == self.me {
            return self.config.name.clone();
        }
        let contact = self.contacts.get(id);
        let announced = contact.and_then(|c| c.announced_name.clone());
        let member = || {
            let people = &group?.people;
            let (_, person) = people.iter().find(|(p, _)| p == id)?;
            Some(person.name.clone()).filter(|n| !n.is_empty())
        };
        let short = || identity_to_string(id).chars().take(8).collect();
        announced.or_else(member).unwrap_or_else(short)
    }

    fn who(&self, id: &IdentityKey, group: Option<&GroupView>) -> Who {
        Who::new(id, self.name_of(id, group))
    }

    fn group(&self, g: &GroupView) -> Group {
        let conv = ConvId::Group(g.id);
        let channel = |name: &String| Channel {
            place: Place {
                conv,
                channel: Some(name.clone()),
            },
            name: name.clone(),
        };
        Group {
            place: Place {
                conv,
                channel: None,
            },
            name: g.name.clone(),
            channels: g.channels.iter().map(|c| channel(&c.name)).collect(),
            reads_all: g.bot(&self.me).is_none_or(|b| b.reads_all),
            members: g.members.iter().map(|m| self.who(m, Some(g))).collect(),
        }
    }

    /// What the program is told first the next time it starts.
    pub fn ready(&self) -> Told {
        let groups = self.groups.values().filter(|g| g.accepted);
        Told::Ready {
            bot: self.who(&self.me, None),
            groups: groups.map(|g| self.group(g)).collect(),
        }
    }

    /// What to tell the program of `g`, which is new or changed, if anything.
    pub fn group_changed(&mut self, g: GroupView) -> Option<Group> {
        let told = g.accepted.then(|| self.group(&g));
        let before = self.groups.insert(ConvId::Group(g.id), g);
        let before = before.filter(|g| g.accepted).map(|g| self.group(&g));
        told.filter(|g| before.as_ref() != Some(g))
    }

    /// What to tell it when the bot is no longer in a group.
    pub fn group_gone(&mut self, id: GroupId) -> Option<Place> {
        let conv = ConvId::Group(id);
        let gone = self.groups.remove(&conv)?;
        gone.accepted.then_some(Place {
            conv,
            channel: None,
        })
    }

    /// Whether the program is told a message: not a call, nor what another
    /// bot says, as the two could go on for ever.
    pub fn tells(&self, m: &MessageView) -> bool {
        m.call.is_none() && !self.is_bot(m)
    }

    fn is_bot(&self, m: &MessageView) -> bool {
        let there = self
            .groups
            .get(&m.conv)
            .is_some_and(|g| g.bot(&m.from).is_some());
        there || self.contacts.get(&m.from).is_some_and(|c| c.bot.is_some())
    }

    pub fn view(&self, m: &MessageView) -> Message {
        let group = self.groups.get(&m.conv);
        let who = |id: &IdentityKey| self.who(id, group);
        let reply = m.reply.as_ref().map(|r| Ref {
            conv: m.conv,
            id: r.to,
        });
        let file = m.attachment.as_ref().map(|a| Attached {
            name: a.name.clone(),
            mime: a.mime.clone(),
            size: a.size,
        });
        let reactions = m.reactions.iter().map(|(emoji, by)| Reaction {
            emoji: emoji.clone(),
            by: by.iter().map(who).collect(),
        });
        Message {
            message: reference(m),
            place: Place {
                conv: m.conv,
                channel: m.channel.clone(),
            },
            from: who(&m.from),
            mine: m.outgoing,
            group: group.map(|g| g.name.clone()),
            channel: m.channel.clone(),
            text: m.body.clone(),
            command: self.called(&m.body).filter(|_| !m.forwarded),
            mentioned: !hearth_client::mentions::mentions(&m.body, &self.config.name).is_empty(),
            reply_to: reply,
            file,
            reactions: reactions.collect(),
            time: m.ts,
        }
    }

    /// The command of a message, if it is one of the bot's.
    fn called(&self, body: &str) -> Option<Order> {
        let called = Called::parse(body)?;
        let args = called.args(&self.config.name)?;
        let name = called.name.to_ascii_lowercase();
        let mut known = self.config.commands.keys();
        let ours = self.config.commands.is_empty() || known.any(|k| k.eq_ignore_ascii_case(&name));
        ours.then(|| Order {
            name,
            args: args.into(),
        })
    }

    /// The messages that came before the bot stopped, and that its program
    /// was not given.
    pub fn not_given(&self, history: &[(ConvId, Vec<MessageView>)]) -> Vec<MessageView> {
        let mut all = Vec::new();
        for (conv, messages) in history {
            let mut unread: HashMap<Option<&str>, u32> = match conv {
                ConvId::Direct(p) => (self.contacts.get(p).into_iter())
                    .map(|c| (None, c.unread))
                    .collect(),
                ConvId::Group(_) => (self.groups.get(conv).into_iter())
                    .flat_map(|g| &g.unread_in)
                    .map(|(c, n)| (Some(c.as_str()), *n))
                    .collect(),
            };
            for m in messages.iter().rev().filter(|m| m.is_news()) {
                if let Some(n) = unread.get_mut(&m.channel.as_deref()).filter(|n| **n > 0) {
                    *n -= 1;
                    if self.tells(m) {
                        all.push(m.clone());
                    }
                }
            }
        }
        all.sort_by_key(|m| m.ts);
        all
    }

    /// Whether the bot may write there: it would add a stranger otherwise.
    fn is_there(&self, place: &Place) -> Result<(), String> {
        let there = match &place.conv {
            ConvId::Direct(p) => self.contacts.get(p).is_some_and(|c| c.accepted),
            conv => (self.groups.get(conv)).is_some_and(|g| {
                g.accepted
                    && place
                        .channel
                        .as_ref()
                        .is_none_or(|c| g.channel(c).is_some())
            }),
        };
        there
            .then_some(())
            .ok_or_else(|| "the bot is not there".into())
    }

    pub fn command(&self, what: Do) -> Result<Command, String> {
        Ok(match what {
            Do::Send { place, text } => {
                self.is_there(&place)?;
                say(place, text, None)
            }
            Do::Reply { to, text } => {
                let channel = match to.conv {
                    ConvId::Direct(_) => None,
                    ConvId::Group(_) => {
                        let known = self.channels.of.get(&to.id).cloned();
                        Some(known.ok_or("this message is too old, or was never there")?)
                    }
                };
                let place = Place {
                    conv: to.conv,
                    channel,
                };
                self.is_there(&place)?;
                say(place, text, Some(to.id))
            }
            Do::Edit { message, text } => Command::EditMessage {
                conv: message.conv,
                id: message.id,
                body: text,
            },
            Do::Delete { message } => Command::DeleteMessage {
                conv: message.conv,
                id: message.id,
            },
            Do::React { message, emoji, on } => Command::React {
                conv: message.conv,
                id: message.id,
                emoji,
                on,
            },
            Do::SendFile { place, path, text } => {
                self.is_there(&place)?;
                Command::SendPaths {
                    conv: place.conv,
                    channel: place.channel,
                    paths: vec![self.config.folder.join(path)],
                    caption: text,
                    reply: None,
                    original: true,
                }
            }
            Do::SaveFile { message, path } => Command::SaveFile {
                conv: message.conv,
                id: message.id,
                to: self.config.folder.join(path),
            },
        })
    }

    pub fn place_named(&self, to: &Webhook) -> Result<Place, String> {
        let named = |g: &&GroupView| g.accepted && g.name == to.group;
        let mut groups = self.groups.values().filter(named);
        let group = groups.next().ok_or("the bot is in no group of this name")?;
        if groups.next().is_some() {
            return Err("the bot is in several groups of this name".into());
        }
        let channel = to.channel.as_ref();
        let channel = channel.or(group.channels.first().map(|c| &c.name));
        let there = |c: &&String| group.channel(c).is_some();
        let channel = channel
            .filter(there)
            .ok_or("the group has no such channel")?;
        Ok(Place {
            conv: ConvId::Group(group.id),
            channel: Some(channel.clone()),
        })
    }
}

pub fn say(place: Place, body: String, reply: Option<MsgId>) -> Command {
    Command::SendText {
        conv: place.conv,
        channel: place.channel,
        body,
        reply: reply.map(Into::into),
    }
}

pub fn reference(m: &MessageView) -> Ref {
    Ref {
        conv: m.conv,
        id: m.id,
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use hearth_client::{BotView, CallEnd, ChannelView, ConvAlerts, MessageStatus, Person};
    use std::path::Path;

    const ME: IdentityKey = [1; 32];
    const ANN: IdentityKey = [2; 32];
    const BOB: IdentityKey = [3; 32];
    const EVE: IdentityKey = [4; 32];
    const GAMES: ConvId = ConvId::Group([5; 16]);

    pub fn contact(id: IdentityKey, accepted: bool) -> ContactView {
        ContactView {
            id,
            name: String::new(),
            announced_name: None,
            picture: None,
            status: None,
            accepted,
            unread: 0,
            muted: false,
            alerts: ConvAlerts::default(),
            pinned: false,
            lifetime: None,
            left_out: 0,
            calls: false,
            verified: false,
            bot: None,
        }
    }

    /// Of Ann, with the bot and Bob, and the channels "general" and "dice".
    pub fn games() -> GroupView {
        let channel = |name: &str| ChannelView {
            name: name.into(),
            read: Default::default(),
            write: Default::default(),
            writable: true,
        };
        GroupView {
            id: [5; 16],
            name: "Games".into(),
            picture: None,
            admins: vec![ANN],
            by: ANN,
            link: None,
            people: vec![],
            accepted: true,
            members: vec![ANN, ME, BOB],
            channels: vec![channel("general"), channel("dice")],
            roles: vec![],
            holders: Default::default(),
            banned: vec![],
            under_us: vec![],
            moderates: false,
            past: false,
            bots: vec![],
            unread: 0,
            unread_in: vec![],
            muted: false,
            alerts: ConvAlerts::default(),
            pinned: false,
            lifetime: None,
            left_out: 0,
            rooms: vec![],
        }
    }

    pub fn message(n: u8, conv: ConvId, channel: Option<&str>, body: &str) -> MessageView {
        MessageView {
            id: [n; 16],
            conv,
            channel: channel.map(Into::into),
            from: BOB,
            body: body.into(),
            ts: n.into(),
            outgoing: false,
            status: MessageStatus::Sent,
            attachment: None,
            reply: None,
            edited: false,
            forwarded: false,
            preview: None,
            reactions: vec![],
            pin: None,
            read_by: vec![],
            expires: None,
            call: None,
            removed: None,
            given: None,
        }
    }

    /// Ann's bot, which knows Bob, and Eve who asks.
    fn known(more: &str) -> Known {
        let ann = identity_to_string(&ANN);
        let config = format!(
            "name = 'Dice'\ndata = 'd'\nrun = ['x']\nrelay = 'r.example:1'\nowners = ['{ann}']\n{more}"
        );
        let people = [contact(ANN, true), contact(BOB, true), contact(EVE, false)];
        Known {
            me: ME,
            config: Config::parse(&config, Path::new("/bots")).unwrap(),
            contacts: people.map(|c| (c.id, c)).into(),
            groups: [(GAMES, games())].into(),
            channels: Channels::default(),
        }
    }

    fn place(conv: ConvId, channel: Option<&str>) -> Place {
        let channel = channel.map(Into::into);
        Place { conv, channel }
    }

    #[test]
    fn requests_are_for_its_owners_unless_it_is_open() {
        let mut k = known("");
        assert_eq!(k.requests(), []);
        k.contacts.insert(ANN, contact(ANN, false));
        assert_eq!(k.requests(), [ConvId::Direct(ANN)]);
        k.accepted(&ConvId::Direct(ANN));
        assert_eq!(k.requests(), []);
        k.contacts.clear();
        k.groups.get_mut(&GAMES).unwrap().accepted = false;
        assert_eq!(k.requests(), [GAMES]);
        k.accepted(&GAMES);
        assert_eq!(k.requests(), []);
        k.groups.get_mut(&GAMES).unwrap().accepted = false;
        k.groups.get_mut(&GAMES).unwrap().by = EVE;
        assert_eq!(k.requests(), []);

        let k = known("open = true\n");
        assert_eq!(k.requests(), [ConvId::Direct(EVE)]);
    }

    #[test]
    fn people_go_by_the_name_they_give() {
        let mut k = known("");
        let mut g = games();
        assert_eq!(k.name_of(&ME, None), "Dice");
        let short = k.name_of(&BOB, Some(&g));
        assert!(identity_to_string(&BOB).starts_with(&short) && short.len() == 8);
        let person = |name: &str| Person {
            name: name.into(),
            picture: None,
            status: None,
        };
        g.people = vec![(ANN, person("Ann")), (BOB, person(""))];
        assert_eq!(k.name_of(&BOB, Some(&g)), short);
        g.people[1].1 = person("Bob");
        assert_eq!(k.name_of(&BOB, Some(&g)), "Bob");
        assert_eq!(k.name_of(&BOB, None), short);
        k.contacts.get_mut(&BOB).unwrap().announced_name = Some("Bobby".into());
        assert_eq!(k.name_of(&BOB, Some(&g)), "Bobby");
    }

    #[test]
    fn the_program_is_told_of_a_group_when_it_changes_for_it() {
        let mut k = known("");
        let Told::Ready { groups, bot } = k.ready() else {
            panic!("what it is told first");
        };
        assert_eq!((bot.name.as_str(), groups.len()), ("Dice", 1));
        assert_eq!(k.group_changed(games()), None);
        let mut g = games();
        g.unread = 1;
        assert_eq!(k.group_changed(g.clone()), None);
        g.bots = vec![BotView {
            id: ME,
            reads_all: false,
            commands: vec![],
        }];
        let told = k.group_changed(g.clone()).unwrap();
        assert!(!told.reads_all);
        assert_eq!(told.channels[1].place, place(GAMES, Some("dice")));
        g.accepted = false;
        assert_eq!(k.group_changed(g.clone()), None);
        let Told::Ready { groups, .. } = k.ready() else {
            panic!("what it is told first");
        };
        assert_eq!(groups, []);
        assert_eq!(k.group_gone(g.id), None);
        assert_eq!(k.group_changed(games()).unwrap().name, "Games");
        assert_eq!(k.group_gone(g.id), Some(place(GAMES, None)));
        assert_eq!(k.group_gone(g.id), None);
    }

    #[test]
    fn neither_calls_nor_other_bots_are_told() {
        let mut k = known("");
        let m = message(1, GAMES, Some("general"), "hi");
        assert!(k.tells(&m));
        let call = Some(CallEnd::Missed);
        assert!(!k.tells(&MessageView { call, ..m.clone() }));
        k.groups.get_mut(&GAMES).unwrap().bots = vec![BotView {
            id: BOB,
            reads_all: true,
            commands: vec![],
        }];
        assert!(!k.tells(&m));
        assert!(k.tells(&MessageView {
            from: ANN,
            ..m.clone()
        }));
        let alone = message(1, ConvId::Direct(BOB), None, "hi");
        assert!(k.tells(&alone));
        k.contacts.get_mut(&BOB).unwrap().bot = Some(vec![]);
        assert!(!k.tells(&alone));
    }

    #[test]
    fn what_it_was_not_given_is_given_once_it_is_back() {
        let mut k = known("");
        k.contacts.get_mut(&BOB).unwrap().unread = 1;
        k.groups.get_mut(&GAMES).unwrap().unread_in = vec![("dice".into(), 3)];
        let alone = ConvId::Direct(BOB);
        let ours = MessageView {
            outgoing: true,
            ..message(9, GAMES, Some("dice"), "")
        };
        let bots = MessageView {
            call: Some(CallEnd::Missed),
            ..message(6, GAMES, Some("dice"), "")
        };
        let history = [
            (
                GAMES,
                vec![
                    message(1, GAMES, Some("dice"), "read"),
                    message(3, GAMES, Some("dice"), "a"),
                    message(4, GAMES, Some("general"), "read"),
                    message(5, GAMES, Some("dice"), "b"),
                    bots,
                    ours,
                ],
            ),
            (
                alone,
                vec![
                    message(2, alone, None, "read"),
                    message(4, alone, None, "c"),
                ],
            ),
            (ConvId::Direct(EVE), vec![message(7, alone, None, "none")]),
        ];
        let given = k.not_given(&history);
        let given: Vec<_> = given.iter().map(|m| m.body.as_str()).collect();
        assert_eq!(given, ["a", "c", "b"], "the last unread ones, in order");
    }

    #[test]
    fn it_writes_only_where_it_is() {
        let mut k = known("");
        let can = |conv, channel, right: bool| {
            let there = k.is_there(&place(conv, channel));
            assert_eq!(there.is_ok(), right, "{conv:?} {channel:?}");
        };
        can(ConvId::Direct(BOB), None, true);
        can(ConvId::Direct(EVE), None, false);
        can(ConvId::Direct([9; 32]), None, false);
        can(GAMES, None, true);
        can(GAMES, Some("dice"), true);
        can(GAMES, Some("secret"), false);
        can(ConvId::Group([9; 16]), None, false);
        k.groups.get_mut(&GAMES).unwrap().accepted = false;
        for channel in [None, Some("dice")] {
            assert!(k.is_there(&place(GAMES, channel)).is_err());
        }
    }

    #[test]
    fn an_answer_goes_to_the_channel_of_its_message() {
        let mut k = known("");
        let reply = |conv| Do::Reply {
            to: Ref { conv, id: [7; 16] },
            text: "yes".into(),
        };
        assert!(k.command(reply(GAMES)).unwrap_err().contains("too old"));
        k.channels.note([7; 16], Some(&"dice".into()));
        let Ok(Command::SendText {
            channel, reply: to, ..
        }) = k.command(reply(GAMES))
        else {
            panic!("a message");
        };
        assert_eq!(channel.as_deref(), Some("dice"));
        assert_eq!(to.unwrap().to, [7; 16]);
        assert!(k.command(reply(ConvId::Direct(BOB))).is_ok());
        assert!(k.command(reply(ConvId::Direct(EVE))).is_err());
        let file = |conv| Do::SendFile {
            place: place(conv, None),
            path: "a.png".into(),
            text: String::new(),
        };
        let Ok(Command::SendPaths { paths, .. }) = k.command(file(GAMES)) else {
            panic!("a file");
        };
        assert_eq!(paths, [Path::new("/bots/a.png")]);
        assert!(k.command(file(ConvId::Direct(EVE))).is_err());
        let send = |conv| Do::Send {
            place: place(conv, None),
            text: "hi".into(),
        };
        assert!(k.command(send(GAMES)).is_ok());
        assert!(k.command(send(ConvId::Direct(EVE))).is_err());
    }

    #[test]
    fn a_webhook_names_one_group() {
        let mut k = known("");
        let to = |group: &str, channel: Option<&str>| Webhook {
            secret: String::new(),
            group: group.into(),
            channel: channel.map(Into::into),
        };
        let general = place(GAMES, Some("general"));
        assert_eq!(k.place_named(&to("Games", None)), Ok(general));
        let dice = place(GAMES, Some("dice"));
        assert_eq!(k.place_named(&to("Games", Some("dice"))), Ok(dice));
        assert!(k.place_named(&to("Games", Some("no"))).is_err());
        assert!(k.place_named(&to("Work", None)).is_err());
        let mut other = games();
        other.id = [6; 16];
        other.accepted = false;
        let conv = ConvId::Group(other.id);
        k.groups.insert(conv, other);
        assert!(k.place_named(&to("Games", None)).is_ok());
        k.groups.get_mut(&conv).unwrap().accepted = true;
        let several = k.place_named(&to("Games", None)).unwrap_err();
        assert!(several.contains("several"));
    }

    #[test]
    fn a_message_is_told_with_what_it_asks() {
        let k = known("[commands]\nroll = ''\n");
        let told = |body: &str| k.view(&message(1, GAMES, Some("dice"), body));
        let order = told("/Roll 2d6").command.unwrap();
        assert_eq!((order.name.as_str(), order.args.as_str()), ("roll", "2d6"));
        let mut again = message(1, GAMES, None, "/roll 2d6");
        again.forwarded = true;
        assert_eq!(k.view(&again).command, None);
        assert_eq!(told("/other").command, None);
        assert_eq!(told("/roll@Other 1").command, None);
        assert!(told("hi @Dice").mentioned && !told("hi").mentioned);
        assert_eq!(told("hi").group.as_deref(), Some("Games"));
        // with none declared, all are its own
        let any = known("").view(&message(1, GAMES, None, "/other"));
        assert_eq!(any.command.unwrap().name, "other");
    }

    #[test]
    fn the_channels_of_the_last_messages_are_known() {
        let mut channels = Channels::default();
        let id = |n: usize| (n as u128).to_le_bytes();
        let general = "general".to_owned();
        channels.note(id(0), None);
        assert!(channels.of.is_empty());
        for n in 1..=Channels::MAX {
            channels.note(id(n), Some(&general));
        }
        channels.note(id(1), Some(&general));
        assert_eq!(channels.of.len(), Channels::MAX);
        assert_eq!(channels.of.get(&id(1)), Some(&general));
        channels.note(id(0), Some(&general));
        assert_eq!(channels.of.len(), Channels::MAX);
        assert!(!channels.of.contains_key(&id(1)), "the oldest goes");
        assert!(channels.of.contains_key(&id(0)));
    }
}
