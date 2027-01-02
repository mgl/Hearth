//! What the bot knows of its people and groups, and what follows from it.

use crate::config::{Config, Webhook};
use crate::talk::{
    Act, ActRef, Attached, Channel, Command as Order, Do, Given, Group, Member, Message, Place,
    Reaction, Ref, Told, Who,
};
use clos_client::commands::{self, BotCommand, Called};
use clos_client::parts::{self, ActOn, Answer, Form};
use clos_client::{
    Command, ContactView, ConvId, GroupId, GroupView, IdentityKey, MessageView, MsgId, Snapshot,
    identity_to_string,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::mem::take;

/// In which channel the last messages are, to answer them there.
#[derive(Default)]
pub struct Channels {
    of: HashMap<MsgId, String>,
    /// Of these, those that others wrote.
    others: HashSet<MsgId>,
    order: VecDeque<MsgId>,
}

impl Channels {
    const MAX: usize = 20_000;

    pub fn note(&mut self, m: &MessageView) {
        let Some(channel) = &m.channel else { return };
        if self.of.insert(m.id, channel.clone()).is_none() {
            self.order.push_back(m.id);
        }
        if !m.outgoing {
            self.others.insert(m.id);
        }
        if self.order.len() > Self::MAX
            && let Some(first) = self.order.pop_front()
        {
            self.of.remove(&first);
            self.others.remove(&first);
        }
    }
}

pub struct Known {
    pub me: IdentityKey,
    pub config: Config,
    pub contacts: HashMap<IdentityKey, ContactView>,
    pub groups: HashMap<ConvId, GroupView>,
    pub channels: Channels,
    /// Those of the file, until the program gives its own.
    pub commands: Vec<BotCommand>,
}

/// Those of the file, or else those that the program gave when it last ran:
/// what came since is read with them.
pub fn commands_of(config: &Config, now: &Snapshot) -> Vec<BotCommand> {
    if config.commands.is_empty() {
        return now.bot.clone().unwrap_or_default();
    }
    let all = config.commands.iter();
    all.map(|(name, about)| BotCommand::new(name, about))
        .collect()
}

impl Known {
    pub fn new(me: IdentityKey, config: Config, now: &Snapshot) -> Self {
        let mut channels = Channels::default();
        for m in now.history.iter().flat_map(|(_, h)| h) {
            channels.note(m);
        }
        let groups = now.groups.iter().cloned();
        Self {
            commands: commands_of(&config, now),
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

    fn member(&self, id: &IdentityKey, g: &GroupView) -> Member {
        Member {
            who: self.who(id, Some(g)),
            admin: g.admins.contains(id),
            roles: g.roles_of(id).map(|r| r.name.clone()).collect(),
        }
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
            members: g.members.iter().map(|m| self.member(m, g)).collect(),
            gives: (g.roles.iter().filter(|r| r.by_bots))
                .map(|r| r.name.clone())
                .collect(),
            roles: g.roles.iter().map(|r| r.name.clone()).collect(),
            moderates: g.moderates,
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

    /// What to tell the program of `g`, which is new or changed.
    pub fn group_changed(&mut self, g: GroupView) -> Vec<Told> {
        let conv = ConvId::Group(g.id);
        let mut before = self.groups.insert(conv, g);
        let now = &self.groups[&conv];
        // each message changes those
        if let Some(b) = &mut before {
            (b.unread, b.left_out) = (now.unread, now.left_out);
            b.unread_in.clone_from(&now.unread_in);
        }
        if !now.accepted || before.as_ref() == Some(now) {
            return Vec::new();
        }
        let mut told = self.group(now);
        let Some(before) = before.filter(|g| g.accepted) else {
            return vec![Told::Group(told)];
        };
        let mut old = self.group(&before);
        let (are, were) = (take(&mut told.members), take(&mut old.members));
        let other = told != old;
        let group = told.place.clone();
        let mut all = Vec::new();
        if other {
            // first: it says who is there
            told.members.clone_from(&are);
            all.push(Told::Group(told));
        }
        let mut before: HashMap<_, _> = were.into_iter().map(|m| (m.who.id.clone(), m)).collect();
        let mut new = Vec::new();
        for member in are {
            let group = group.clone();
            match before.remove(&member.who.id) {
                None => new.push(Told::Joined { group, member }),
                Some(was) if !other && was != member => new.push(Told::Member { group, member }),
                Some(_) => {}
            }
        }
        all.extend(before.into_values().map(|m| Told::Gone {
            group: group.clone(),
            who: m.who,
        }));
        all.extend(new);
        all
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
            command: self.called(&m.body, group).filter(|_| !m.forwarded),
            mentioned: !clos_client::mentions::mentions(&m.body, &self.config.name).is_empty(),
            reply_to: reply,
            file,
            reactions: reactions.collect(),
            time: m.ts,
        }
    }

    /// The command of a message, if it is one of the bot's.
    fn called(&self, body: &str, group: Option<&GroupView>) -> Option<Order> {
        let called = Called::parse(body)?;
        let args = called.args(&self.config.name)?;
        let name = called.name.to_ascii_lowercase();
        let mut order = Order {
            name,
            args: args.into(),
            options: Default::default(),
            wrong: None,
        };
        let mut known = self.commands.iter();
        let Some(command) = known.find(|c| c.name.eq_ignore_ascii_case(&order.name)) else {
            return self.commands.is_empty().then_some(order);
        };
        let names_someone = command
            .options
            .iter()
            .any(|o| o.kind == commands::Kind::Person);
        let people: Vec<_> = group.filter(|_| names_someone).map_or(Vec::new(), |g| {
            let people = g.members.iter().map(|m| self.who(m, Some(g)));
            people.collect()
        });
        let names: Vec<_> = people.iter().map(|p| &p.name[..]).collect();
        match command.read(args, &names) {
            Err(_) => order.wrong = Some(command.usage()),
            Ok(given) => {
                let options = command.options.iter().zip(given);
                let options = options.filter_map(|(o, given)| {
                    let given = match given {
                        commands::Given::Nothing => return None,
                        commands::Given::Text(t) => Given::Text(t),
                        commands::Given::Number(n) => Given::Number(n),
                        commands::Given::Person(i) => Given::Person(people[i].clone()),
                    };
                    Some((o.name.clone(), given))
                });
                order.options = options.collect();
            }
        }
        Some(order)
    }

    /// What the program is told when `from` does this.
    pub fn act(&self, place: Place, from: &IdentityKey, on: ActOn, act: parts::Act) -> Told {
        let conv = place.conv;
        let (name, values, answers) = match act {
            parts::Act::Press(name) => (name, None, None),
            parts::Act::Choose { key, values } => (key, Some(values), None),
            parts::Act::Fill { key, answers } => (key, None, Some(answers.into_iter().collect())),
        };
        Told::Act(Box::new(Act {
            act: ActRef {
                conv,
                on,
                from: *from,
            },
            message: Ref {
                conv,
                id: on.message,
            },
            place,
            from: self.who(from, self.groups.get(&conv)),
            name,
            values,
            answers,
        }))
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

    pub fn command(&mut self, what: Do) -> Result<Command, String> {
        Ok(match what {
            Do::Send { place, text, parts } => {
                self.is_there(&place)?;
                say(place, text, None, parts.check()?)
            }
            Do::Reply { to, text, parts } => {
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
                say(place, text, Some(to.id), parts.check()?)
            }
            Do::Edit {
                message,
                text,
                parts,
            } => Command::SetParts {
                conv: message.conv,
                id: message.id,
                body: text,
                parts: parts.check()?,
            },
            Do::Delete { message } => {
                match (self.channels.others.contains(&message.id), message.conv) {
                    (true, ConvId::Group(group)) => Command::RemoveMessage {
                        group,
                        id: message.id,
                    },
                    (_, conv) => Command::DeleteMessage {
                        conv,
                        id: message.id,
                    },
                }
            }
            Do::Aside { to, text } => Command::Answer {
                to: to.from,
                on: to.on,
                answer: Answer::Aside(text),
            },
            Do::Form {
                to,
                name,
                title,
                questions,
            } => {
                let asked = questions.len();
                let questions = questions.into_iter().map(Into::into).collect();
                let form = Form {
                    key: name,
                    title,
                    questions,
                };
                let form = form.clean().filter(|f| f.questions.len() == asked);
                let form = form.ok_or("a form has a name, and 1 to 5 questions that differ")?;
                Command::Answer {
                    to: to.from,
                    on: to.on,
                    answer: Answer::Ask(form),
                }
            }
            Do::Commands { commands } => {
                let given = commands.len();
                let new = commands::clean_commands(commands.into_iter().map(Into::into).collect());
                if new.len() != given {
                    return Err("a command has a name of letters, digits, - and _, once, and there are 50 at most".into());
                }
                self.commands = new.clone();
                Command::ActAsBot(new)
            }
            Do::Remove { group, who, ban } => {
                let ConvId::Group(group) = group.conv else {
                    return Err("this is no group".into());
                };
                let member = who.0;
                match ban {
                    true => Command::BanGroupMember {
                        group,
                        member,
                        messages: false,
                    },
                    false => Command::RemoveGroupMember { group, member },
                }
            }
            Do::GiveRole {
                group,
                who,
                role,
                on,
            } => {
                let ConvId::Group(id) = group.conv else {
                    return Err("this is no group".into());
                };
                let known = self.groups.get(&group.conv);
                let mut roles = known.into_iter().flat_map(|g| &g.roles);
                let left = roles.find(|r| r.name == role && r.by_bots);
                Command::GiveRole {
                    group: id,
                    id: left.ok_or("no role of this name is left to bots")?.id,
                    member: who.0,
                    on,
                }
            }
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
            Do::SaveFile { message, path } => {
                let to = self.config.folder.join(path);
                // the name may be the one its sender gave it: that of the
                // program of the bot, or of its settings
                if to.symlink_metadata().is_ok() {
                    return Err(format!(
                        "there is already a file at {}: a saved file replaces none",
                        to.display()
                    ));
                }
                Command::SaveFile {
                    conv: message.conv,
                    id: message.id,
                    to,
                    anyway: false,
                }
            }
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

pub fn say(
    place: Place,
    body: String,
    reply: Option<MsgId>,
    parts: Option<parts::Parts>,
) -> Command {
    if let Some(parts) = parts {
        return Command::SendParts {
            conv: place.conv,
            channel: place.channel,
            body,
            reply: reply.map(Into::into),
            parts,
        };
    }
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
    use clos_client::{BotView, CallEnd, ChannelView, ConvAlerts, MessageStatus, Person};
    use serde_json::json;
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
            parts: None,
        }
    }

    /// Ann's bot, which knows Bob, and Eve who asks.
    fn known(more: &str) -> Known {
        let ann = identity_to_string(&ANN);
        let config = format!(
            "name = 'Dice'\ndata = 'd'\nrun = ['x']\nrelay = 'r.example:1'\nowners = ['{ann}']\n{more}"
        );
        let people = [contact(ANN, true), contact(BOB, true), contact(EVE, false)];
        let mut k = Known {
            me: ME,
            config: Config::parse(&config, Path::new("/bots")).unwrap(),
            contacts: people.map(|c| (c.id, c)).into(),
            groups: [(GAMES, games())].into(),
            channels: Channels::default(),
            commands: vec![],
        };
        k.commands = k
            .config
            .commands
            .keys()
            .map(|n| BotCommand::new(n, ""))
            .collect();
        k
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
        assert_eq!(k.group_changed(games()), []);
        let mut g = games();
        g.unread = 1;
        assert_eq!(k.group_changed(g.clone()), []);
        g.bots = vec![BotView {
            id: ME,
            reads_all: false,
            commands: vec![],
        }];
        let told = k.group_changed(g.clone());
        let [Told::Group(told)] = &told[..] else {
            panic!("only that");
        };
        assert!(!told.reads_all);
        assert_eq!(told.channels[1].place, place(GAMES, Some("dice")));
        g.accepted = false;
        for name in ["Games", "Others"] {
            g.name = name.into();
            assert_eq!(k.group_changed(g.clone()), []);
        }
        let Told::Ready { groups, .. } = k.ready() else {
            panic!("what it is told first");
        };
        assert_eq!(groups, []);
        assert_eq!(k.group_gone(g.id), None);
        let told = k.group_changed(games());
        assert!(matches!(&told[..], [Told::Group(g)] if g.name == "Games"));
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
            parts: Default::default(),
        };
        assert!(k.command(reply(GAMES)).unwrap_err().contains("too old"));
        k.channels.note(&message(7, GAMES, Some("dice"), ""));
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
            parts: Default::default(),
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
        let of = |n: usize, channel: Option<&str>| MessageView {
            id: id(n),
            outgoing: n.is_multiple_of(2),
            ..message(1, GAMES, channel, "")
        };
        channels.note(&of(0, None));
        assert!(channels.of.is_empty());
        for n in 1..=Channels::MAX {
            channels.note(&of(n, Some("general")));
        }
        channels.note(&of(1, Some("general")));
        assert_eq!(channels.of.len(), Channels::MAX);
        assert!(channels.others.contains(&id(1)) && !channels.others.contains(&id(2)));
        assert_eq!(channels.of.get(&id(1)), Some(&general));
        channels.note(&of(0, Some("general")));
        assert_eq!(channels.of.len(), Channels::MAX);
        assert!(!channels.of.contains_key(&id(1)), "the oldest goes");
        assert!(channels.of.contains_key(&id(0)));
        assert_eq!(channels.others.len(), Channels::MAX / 2 - 1);
    }

    #[test]
    fn who_comes_and_goes_is_told_after_the_group() {
        let mut k = known("");
        let mut g = games();
        g.members = vec![ANN, ME, EVE];
        let told = k.group_changed(g);
        let [Told::Gone { who: gone, .. }, Told::Joined { group, member }] = &told[..] else {
            panic!("{told:?}");
        };
        let ids = [&BOB, &EVE].map(identity_to_string);
        assert_eq!([&gone.id, &member.who.id], [&ids[0], &ids[1]]);
        assert_eq!(*group, place(GAMES, None));
    }

    #[test]
    fn roles_are_given_by_name_and_who_has_them_is_told_alone() {
        let mut k = known("");
        let role = |id, name: &str, by_bots| clos_client::Role {
            id,
            name: name.into(),
            color: 0,
            moderates: false,
            by_bots,
        };
        let mut g = games();
        g.roles = vec![role(1, "Red", false), role(2, "Red", true)];
        let told = k.group_changed(g.clone());
        assert!(matches!(&told[..], [Told::Group(g)] if g.gives == ["Red"]));
        let who = identity_to_string(&BOB);
        let mut give = |group, role: &str| {
            let what = json!({"do": "give_role", "group": group, "who": who, "role": role});
            asks(&mut k, what)
        };
        assert!(matches!(
            give(place(GAMES, None), "Red"),
            Ok(Command::GiveRole {
                id: 2,
                member: BOB,
                on: true,
                ..
            })
        ));
        assert!(give(place(GAMES, None), "Blue").is_err());
        assert!(give(place(ConvId::Direct(BOB), None), "Red").is_err());
        g.holders.insert(BOB, [2].into());
        let told = k.group_changed(g.clone());
        let [Told::Member { group, member }] = &told[..] else {
            panic!("{told:?}");
        };
        assert_eq!(
            (*group == place(GAMES, None), &member.roles[..]),
            (true, &["Red".to_owned()][..])
        );
        // the group says it all
        g.holders.clear();
        g.name = "Fun".into();
        assert!(matches!(&k.group_changed(g)[..], [Told::Group(_)]));
    }

    fn asks(k: &mut Known, what: serde_json::Value) -> Result<Command, String> {
        let asked: crate::talk::Asked = serde_json::from_value(what).unwrap();
        k.command(asked.what)
    }

    #[test]
    fn a_saved_file_replaces_none() {
        let dir = std::env::temp_dir().join(format!("clos-bot-saves-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("bot.py"), "the bot").unwrap();
        let mut k = known("");
        k.config.folder = dir.clone();
        let message = format!("{}#{}", place(GAMES, None), "14".repeat(16));
        let mut save = |path: &str| {
            let what = serde_json::json!({ "do": "save_file", "message": message, "path": path });
            asks(&mut k, what)
        };
        let refused = save("bot.py").unwrap_err();
        assert!(refused.contains("already a file"), "{refused}");
        let Ok(Command::SaveFile { to, .. }) = save("rules.txt") else {
            panic!("a new file is saved");
        };
        assert_eq!(to, dir.join("rules.txt"));
        assert_eq!(std::fs::read(dir.join("bot.py")).unwrap(), b"the bot");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_program_gives_commands_with_options() {
        let mut k = known("");
        let commands = json!([{"name": "warn", "about": "Warn someone", "options": [
            {"name": "who", "kind": "person"},
            {"name": "times", "kind": "number"},
            {"name": "how", "kind": "choice", "choices": ["softly"], "required": false},
            {"name": "why", "required": false},
        ]}, {"name": "ban", "options": [{"name": "who", "kind": "person"}]}]);
        let made = asks(&mut k, json!({"do": "commands", "commands": commands}));
        assert!(matches!(made, Ok(Command::ActAsBot(c)) if c[0].options.len() == 4));
        let told = |body: &str| k.view(&message(1, GAMES, Some("dice"), body)).command;
        let bob = k.name_of(&BOB, Some(&games()));
        let order = told(&format!("/warn @{bob} 2 softly for spam")).unwrap();
        let options = serde_json::to_value(&order.options).unwrap();
        let who = json!({"id": identity_to_string(&BOB), "name": bob});
        let ban = told(&format!("/ban @{bob}")).unwrap();
        assert_eq!(
            serde_json::to_value(&ban.options).unwrap(),
            json!({"who": who})
        );
        let all = json!({"who": who, "times": 2, "how": "softly", "why": "for spam"});
        assert_eq!((options, order.wrong), (all, None));
        let order = told("/warn").unwrap();
        assert!(order.options.is_empty());
        assert_eq!(order.wrong.unwrap(), "/warn <@who> <times> [softly] [why]");
        for bad in [
            json!([{"name": "a b"}]),
            json!([{"name": "a"}, {"name": "A"}]),
        ] {
            assert!(asks(&mut k, json!({"do": "commands", "commands": bad})).is_err());
        }
        assert_eq!(k.commands[0].name, "warn", "as they were");
    }

    #[test]
    fn parts_are_sent_whole_or_not_at_all() {
        let mut k = known("");
        let mut send = |what: serde_json::Value| {
            let mut all = json!({"do": "send", "in": place(GAMES, None)});
            all.as_object_mut()
                .unwrap()
                .extend(what.as_object().unwrap().clone());
            asks(&mut k, all)
        };
        let made = send(json!({
            "text": "Vote",
            "card": {"title": "Pizza?", "color": "pink", "fields": [{"name": "a", "value": "b"}]},
            "rows": [
                [{"label": "Yes", "name": "yes", "look": "primary"},
                 {"label": "No", "name": "no", "look": "danger", "off": true},
                 {"label": "Menu", "link": "https://a.b"}],
                {"name": "size", "options": [{"value": "s"}, {"value": "l", "label": "Large"}]},
            ],
        }));
        let Ok(Command::SendParts { parts, body, .. }) = made else {
            panic!("{made:?}");
        };
        assert_eq!(body, "Vote");
        assert_eq!(parts.card.unwrap().color, Some(7));
        let [parts::Row::Buttons(all), parts::Row::Menu(menu)] = &parts.rows[..] else {
            panic!();
        };
        let looks: Vec<_> = all.iter().map(|b| (b.look, b.off)).collect();
        use parts::Look::*;
        assert_eq!(looks, [(Primary, false), (Danger, true), (Plain, false)]);
        assert_eq!((menu.least, menu.most), (1, 1));
        let labels: Vec<_> = menu.options.iter().map(|o| &o.label[..]).collect();
        assert_eq!(labels, ["s", "Large"]);
        let button = |b: serde_json::Value| json!({"rows": [[b]]});
        for bad in [
            button(json!({"label": "x"})),
            button(json!({"label": "x", "name": "x", "link": "https://a.b"})),
            button(json!({"label": "x", "link": "http://a.b"})),
            button(json!({"label": "", "name": "x"})),
            json!({"rows": [[{"label": "x", "name": "x"}, {"label": "y", "name": "x"}]]}),
            json!({"rows": [{"name": "m", "options": [{"value": "s"}, {"value": "s"}]}]}),
            json!({"card": {}}),
            json!({"text": "a", "card": {"fields": [{"name": "", "value": ""}]}}),
        ] {
            assert!(send(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn what_people_do_is_told_and_answered() {
        let mut k = known("");
        let on = ActOn {
            message: [7; 16],
            act: [8; 16],
        };
        let there = || place(GAMES, Some("dice"));
        let told = |k: &Known, act| serde_json::to_value(k.act(there(), &BOB, on, act)).unwrap();
        let pressed = told(&k, parts::Act::Press("yes".into()));
        assert_eq!(
            (&pressed["event"], &pressed["name"]),
            (&json!("act"), &json!("yes"))
        );
        assert_eq!(pressed["from"]["id"], json!(identity_to_string(&BOB)));
        assert_eq!(pressed["in"], json!(there()));
        assert!(pressed.get("values").is_none() && pressed.get("answers").is_none());
        let values = vec!["s".to_owned()];
        let key = "size".to_owned();
        let chosen = told(&k, parts::Act::Choose { key, values });
        assert_eq!(chosen["values"], json!(["s"]));
        let answers = vec![("why".to_owned(), "x".to_owned())];
        let key = "report".to_owned();
        let filled = told(&k, parts::Act::Fill { key, answers });
        assert_eq!(filled["answers"], json!({"why": "x"}));

        let to = &pressed["act"];
        let aside = asks(&mut k, json!({"do": "aside", "to": to, "text": "ok"}));
        let Ok(Command::Answer {
            to: who,
            on: what,
            answer,
        }) = aside
        else {
            panic!("{aside:?}");
        };
        assert_eq!((who, what, answer), (BOB, on, Answer::Aside("ok".into())));
        let mut form = |questions: serde_json::Value| {
            let ask = json!({
                "do": "form", "to": to, "name": "report", "title": "Why?", "questions": questions
            });
            asks(&mut k, ask)
        };
        let one = json!({"name": "why", "label": "Why?"});
        let made = form(json!([one]));
        let Ok(Command::Answer {
            answer: Answer::Ask(f),
            ..
        }) = made
        else {
            panic!("{made:?}");
        };
        assert!(f.questions[0].required && !f.questions[0].long);
        assert!(form(json!([])).is_err() && form(json!([one, one])).is_err());
        for bad in ["", "x!y!z", "group:00#00!00!00"] {
            assert!(bad.parse::<ActRef>().is_err(), "{bad}");
        }
    }

    #[test]
    fn a_bot_moderates_by_what_it_deletes_and_whom_it_removes() {
        let mut k = known("");
        let theirs = message(7, GAMES, Some("dice"), "spam");
        let mut ours = message(8, GAMES, Some("dice"), "hi");
        ours.outgoing = true;
        k.channels.note(&theirs);
        k.channels.note(&ours);
        let mut delete = |m: &MessageView| {
            asks(&mut k, json!({"do": "delete", "message": reference(m)})).unwrap()
        };
        assert!(matches!(delete(&theirs), Command::RemoveMessage { id, .. } if id == [7; 16]));
        assert!(matches!(delete(&ours), Command::DeleteMessage { id, .. } if id == [8; 16]));
        let mut out = |group: Place, ban: bool| {
            let who = identity_to_string(&BOB);
            asks(
                &mut k,
                json!({"do": "remove", "group": group, "who": who, "ban": ban}),
            )
        };
        let group = || place(GAMES, None);
        assert!(matches!(
            out(group(), false),
            Ok(Command::RemoveGroupMember { member: BOB, .. })
        ));
        assert!(matches!(
            out(group(), true),
            Ok(Command::BanGroupMember { member: BOB, .. })
        ));
        assert!(out(place(ConvId::Direct(BOB), None), true).is_err());
    }
}
