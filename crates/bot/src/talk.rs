//! What the bot and its program tell each other, one JSON object per line.
//!
//! This is what people write bots against: a field is added, never renamed.
//! Places and messages are given as text that the program sends back as it is.

use hearth_client::commands::{self, BotCommand, Opt};
use hearth_client::parts::{self, ActOn, Does};
use hearth_client::{ConvId, IdentityKey, MsgId, identity_to_string, parse_identity};
use hearth_proto::hex;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};
use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

/// A channel of a group, or the conversation with a person.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Place {
    pub conv: ConvId,
    pub channel: Option<String>,
}

/// A message, and where it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ref {
    pub conv: ConvId,
    pub id: MsgId,
}

fn unhex<const N: usize>(s: &str) -> Option<[u8; N]> {
    let mut out = [0; N];
    if s.len() != 2 * N || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}

fn write_conv(conv: &ConvId) -> String {
    match conv {
        ConvId::Direct(p) => format!("person:{}", identity_to_string(p)),
        ConvId::Group(g) => format!("group:{}", hex(g)),
    }
}

fn read_conv(s: &str) -> Option<ConvId> {
    match s.split_once(':')? {
        ("person", id) => parse_identity(id).map(ConvId::Direct),
        ("group", id) => unhex(id).map(ConvId::Group),
        _ => None,
    }
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&write_conv(&self.conv))?;
        match &self.channel {
            Some(c) => write!(f, "/{c}"),
            None => Ok(()),
        }
    }
}

impl FromStr for Place {
    type Err = &'static str;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (conv, channel) = match s.split_once('/') {
            Some((conv, channel)) => (conv, Some(channel.to_string())),
            None => (s, None),
        };
        let conv = read_conv(conv).ok_or("not a place that the bot gave")?;
        Ok(Self { conv, channel })
    }
}

impl fmt::Display for Ref {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}#{}", write_conv(&self.conv), hex(&self.id))
    }
}

impl FromStr for Ref {
    type Err = &'static str;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let parse = || {
            let (conv, id) = s.split_once('#')?;
            Some(Self {
                conv: read_conv(conv)?,
                id: unhex(id)?,
            })
        };
        parse().ok_or("not a message that the bot gave")
    }
}

macro_rules! as_text {
    ($($t:ty),*) => {$(
        impl Serialize for $t {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.collect_str(self)
            }
        }
        impl<'de> Deserialize<'de> for $t {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                String::deserialize(d)?.parse().map_err(D::Error::custom)
            }
        }
    )*};
}
as_text!(Place, Ref, ActRef);

/// Something that a person did with a message of the bot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActRef {
    pub conv: ConvId,
    pub on: ActOn,
    pub from: IdentityKey,
}

impl fmt::Display for ActRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = Ref {
            conv: self.conv,
            id: self.on.message,
        };
        let from = identity_to_string(&self.from);
        write!(f, "{message}!{}!{from}", hex(&self.on.act))
    }
}

impl FromStr for ActRef {
    type Err = &'static str;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let parse = || {
            let (message, rest) = s.split_once('!')?;
            let (act, from) = rest.split_once('!')?;
            let message: Ref = message.parse().ok()?;
            Some(Self {
                conv: message.conv,
                on: ActOn {
                    message: message.id,
                    act: unhex(act)?,
                },
                from: parse_identity(from)?,
            })
        };
        parse().ok_or("not an act that the bot gave")
    }
}

/// Told to the program.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Told {
    /// First, each time the program starts.
    Ready {
        bot: Who,
        groups: Vec<Group>,
    },
    Message(Box<Message>),
    /// It was edited, or its reactions changed. The bot's own too.
    Changed(Box<Message>),
    Deleted {
        message: Ref,
    },
    /// Someone used a button (`name`), a menu (and `values`) or a form (and
    /// `answers`) of the bot.
    Act(Box<Act>),
    /// Someone is new in a group.
    Joined {
        group: Place,
        member: Member,
    },
    /// Someone is no longer in it.
    Gone {
        group: Place,
        who: Who,
    },
    /// The name or the roles of someone in it changed, or whether they are an
    /// administrator.
    Member {
        group: Place,
        member: Member,
    },
    /// The bot is in a new group, or something of a group changed besides who
    /// is there.
    Group(Group),
    /// The bot is no longer in it.
    Left {
        group: Place,
    },
    /// The file of a message is where the program wanted it.
    Saved {
        message: Ref,
    },
    /// What was asked with a `tag` is done; `message` is the one it sent.
    Done {
        tag: serde_json::Value,
        #[serde(skip_serializing_if = "Option::is_none")]
        message: Option<Ref>,
    },
    /// Something could not be done.
    Failed {
        #[serde(skip_serializing_if = "Option::is_none")]
        tag: Option<serde_json::Value>,
        why: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Act {
    /// What to answer to.
    pub act: ActRef,
    pub message: Ref,
    #[serde(rename = "in")]
    pub place: Place,
    pub from: Who,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub values: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answers: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Who {
    pub id: String,
    /// As they call themselves: two people may have the same.
    pub name: String,
}

impl Who {
    pub fn new(id: &IdentityKey, name: String) -> Self {
        Self {
            id: identity_to_string(id),
            name,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Group {
    #[serde(rename = "in")]
    pub place: Place,
    pub name: String,
    pub channels: Vec<Channel>,
    /// Whether the bot is told all that is written there, rather than what is
    /// addressed to it.
    pub reads_all: bool,
    pub members: Vec<Member>,
    pub roles: Vec<String>,
    /// Those that the bot may give, and take back.
    pub gives: Vec<String>,
    /// Whether the bot may delete the messages of members, and put them out.
    pub moderates: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Member {
    #[serde(flatten)]
    pub who: Who,
    pub admin: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub roles: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Channel {
    #[serde(rename = "in")]
    pub place: Place,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Message {
    pub message: Ref,
    #[serde(rename = "in")]
    pub place: Place,
    pub from: Who,
    /// Whether it is the bot's own.
    pub mine: bool,
    /// The names of the group and the channel; none with one person.
    pub group: Option<String>,
    pub channel: Option<String>,
    pub text: String,
    pub command: Option<Command>,
    /// Whether it names the bot: `@name`.
    pub mentioned: bool,
    /// The message it answers.
    pub reply_to: Option<Ref>,
    pub file: Option<Attached>,
    pub reactions: Vec<Reaction>,
    /// Milliseconds since 1970.
    pub time: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Command {
    pub name: String,
    pub args: String,
    /// What was given for each option of the command, by name.
    pub options: BTreeMap<String, Given>,
    /// How to write it, if that is not how it was.
    pub wrong: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Given {
    Text(String),
    Number(i64),
    Person(Who),
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Attached {
    pub name: String,
    pub mime: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Reaction {
    pub emoji: String,
    pub by: Vec<Who>,
}

/// Asked by the program.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Asked {
    /// Given back in [`Told::Done`] or [`Told::Failed`].
    pub tag: Option<serde_json::Value>,
    #[serde(flatten)]
    pub what: Do,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Do {
    Send {
        #[serde(rename = "in")]
        place: Place,
        #[serde(default)]
        text: String,
        #[serde(flatten)]
        parts: Parts,
    },
    /// In the channel of the message.
    Reply {
        to: Ref,
        #[serde(default)]
        text: String,
        #[serde(flatten)]
        parts: Parts,
    },
    /// All of it: parts that are not given again go.
    Edit {
        message: Ref,
        #[serde(default)]
        text: String,
        #[serde(flatten)]
        parts: Parts,
    },
    /// The bot's own, or that of someone it moderates.
    Delete { message: Ref },
    /// Tell only the one who did something.
    Aside { to: ActRef, text: String },
    /// Ask them questions, in a dialog.
    Form {
        to: ActRef,
        name: String,
        title: String,
        questions: Vec<Question>,
    },
    /// The commands of the bot, instead of those of its file.
    Commands { commands: Vec<NewCommand> },
    /// Put someone out of a group, where the bot moderates.
    Remove {
        group: Place,
        who: Id,
        /// They cannot come back.
        #[serde(default)]
        ban: bool,
    },
    /// Give someone a role, or take it back (`on`): one that administrators
    /// left to bots. One of them has to be online for it to be done.
    GiveRole {
        group: Place,
        who: Id,
        role: String,
        #[serde(default = "yes")]
        on: bool,
    },
    React {
        message: Ref,
        emoji: String,
        #[serde(default = "yes")]
        on: bool,
    },
    SendFile {
        #[serde(rename = "in")]
        place: Place,
        path: PathBuf,
        #[serde(default)]
        text: String,
    },
    /// Save the file of a message, as `path`.
    SaveFile { message: Ref, path: PathBuf },
}

fn yes() -> bool {
    true
}

/// Someone, by their `id`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Id(pub IdentityKey);

impl<'de> Deserialize<'de> for Id {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let id = parse_identity(&String::deserialize(d)?);
        id.map(Self).ok_or_else(|| D::Error::custom("not an id"))
    }
}

/// A card around the text, and rows of buttons and menus under it.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Parts {
    pub card: Option<Card>,
    #[serde(default)]
    pub rows: Vec<Row>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Card {
    #[serde(default)]
    pub title: String,
    pub color: Option<Color>,
    #[serde(default)]
    pub fields: Vec<Field>,
}

/// In the order of those of the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Color {
    Red,
    Orange,
    Yellow,
    Green,
    Teal,
    Blue,
    Purple,
    Pink,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    pub name: String,
    pub value: String,
    #[serde(default)]
    pub short: bool,
}

/// `[button, …]`, or a menu.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum Row {
    Buttons(Vec<Button>),
    Menu(Menu),
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Button {
    pub label: String,
    /// What the bot is told, or else `link`.
    pub name: Option<String>,
    pub link: Option<String>,
    #[serde(default)]
    pub look: Look,
    #[serde(default)]
    pub off: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Look {
    #[default]
    Plain,
    Primary,
    Danger,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Menu {
    pub name: String,
    #[serde(default)]
    pub hint: String,
    pub options: Vec<Choice>,
    #[serde(default = "one")]
    pub least: u8,
    #[serde(default = "one")]
    pub most: u8,
    #[serde(default)]
    pub off: bool,
}

fn one() -> u8 {
    1
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    pub value: String,
    /// The value, without it.
    pub label: Option<String>,
    #[serde(default)]
    pub about: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Question {
    pub name: String,
    pub label: String,
    #[serde(default)]
    pub hint: String,
    #[serde(default)]
    pub value: String,
    #[serde(default = "yes")]
    pub required: bool,
    #[serde(default)]
    pub long: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewCommand {
    pub name: String,
    #[serde(default)]
    pub about: String,
    #[serde(default)]
    pub options: Vec<NewOption>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewOption {
    pub name: String,
    #[serde(default)]
    pub about: String,
    #[serde(default)]
    pub kind: Kind,
    /// For `choice`.
    #[serde(default)]
    pub choices: Vec<String>,
    #[serde(default = "yes")]
    pub required: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    Text,
    Number,
    Person,
    Choice,
}

impl From<NewCommand> for BotCommand {
    fn from(c: NewCommand) -> Self {
        let options = c.options.into_iter().map(|o| Opt {
            name: o.name,
            about: o.about,
            kind: match o.kind {
                Kind::Text => commands::Kind::Text,
                Kind::Number => commands::Kind::Number,
                Kind::Person => commands::Kind::Person,
                Kind::Choice => commands::Kind::Choice(o.choices),
            },
            required: o.required,
        });
        Self {
            name: c.name,
            about: c.about,
            options: options.collect(),
        }
    }
}

impl Parts {
    /// As the app has them, or why it would not show all of them.
    pub fn check(self) -> Result<Option<parts::Parts>, String> {
        let rows = self.rows.into_iter().map(|r| match r {
            Row::Buttons(all) => {
                let all = all.into_iter().map(Button::into_part);
                all.collect::<Result<_, _>>().map(parts::Row::Buttons)
            }
            Row::Menu(m) => Ok(parts::Row::Menu(m.into())),
        });
        let card = self.card.map(|c| parts::Card {
            title: c.title,
            color: c.color.map(|c| c as u8),
            fields: (c.fields.into_iter())
                .map(|f| parts::Field {
                    name: f.name,
                    value: f.value,
                    short: f.short,
                })
                .collect(),
        });
        let rows = rows.collect::<Result<Vec<_>, String>>()?;
        if card.is_none() && rows.is_empty() {
            return Ok(None);
        }
        let given = parts::Parts { card, rows };
        let count = |p: &parts::Parts| {
            let rows = p.rows.iter().map(|r| match r {
                parts::Row::Buttons(all) => all.len(),
                parts::Row::Menu(m) => m.options.len(),
            });
            let fields = p.card.as_ref().map(|c| c.fields.len());
            (fields, rows.collect::<Vec<_>>())
        };
        let had = count(&given);
        let clean = given.clean().filter(|p| count(p) == had);
        clean.map(Some).ok_or_else(|| {
            "a part is empty, twice there, one too many, or has a link that is not https".into()
        })
    }
}

impl Button {
    fn into_part(self) -> Result<parts::Button, String> {
        let does = match (self.name, self.link) {
            (Some(name), None) => Does::Tell(name),
            (None, Some(link)) => Does::Open(link),
            _ => return Err("a button has a name or a link".into()),
        };
        Ok(parts::Button {
            label: self.label,
            look: match self.look {
                Look::Plain => parts::Look::Plain,
                Look::Primary => parts::Look::Primary,
                Look::Danger => parts::Look::Danger,
            },
            does,
            off: self.off,
        })
    }
}

impl From<Menu> for parts::Menu {
    fn from(m: Menu) -> Self {
        let options = m.options.into_iter().map(|o| parts::Choice {
            label: o.label.unwrap_or_else(|| o.value.clone()),
            value: o.value,
            about: o.about,
        });
        Self {
            key: m.name,
            hint: m.hint,
            options: options.collect(),
            least: m.least,
            most: m.most,
            off: m.off,
        }
    }
}

impl From<Question> for parts::Question {
    fn from(q: Question) -> Self {
        Self {
            key: q.name,
            label: q.label,
            hint: q.hint,
            value: q.value,
            required: q.required,
            long: q.long,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn asked(v: serde_json::Value) -> Result<Asked, String> {
        serde_json::from_str(&v.to_string()).map_err(|e| e.to_string())
    }

    #[test]
    fn places_and_messages_come_back_as_they_were() {
        let id = identity_to_string(&[7; 32]);
        for (place, text) in [
            (
                Place {
                    conv: ConvId::Direct([7; 32]),
                    channel: None,
                },
                format!("person:{id}"),
            ),
            (
                Place {
                    conv: ConvId::Group([0xab; 16]),
                    channel: Some("a/b#c".into()),
                },
                format!("group:{}/a/b#c", "ab".repeat(16)),
            ),
        ] {
            assert_eq!(place.to_string(), text);
            assert_eq!(text.parse(), Ok(place.clone()));
            let m = Ref {
                conv: place.conv,
                id: [0x1f; 16],
            };
            assert_eq!(m.to_string().parse(), Ok(m));
        }
        let short = format!("group:{}", "a".repeat(31));
        for wrong in ["", "general", "group:", "person:x", "group:zz/a", &short] {
            assert!(wrong.parse::<Place>().is_err(), "{wrong}");
            assert!(format!("{wrong}#00").parse::<Ref>().is_err(), "{wrong}");
        }
        let odd = format!("group:{}é", "a".repeat(30));
        assert!(odd.parse::<Place>().is_err());
    }

    #[test]
    fn what_programs_ask() {
        let place = format!("group:{}/general", "ab".repeat(16));
        let sent = asked(json!({"do": "send", "in": place, "text": "hi", "tag": 3})).unwrap();
        assert_eq!(sent.tag, Some(json!(3)));
        assert_eq!(
            sent.what,
            Do::Send {
                place: place.parse().unwrap(),
                text: "hi".into(),
                parts: Parts::default(),
            }
        );
        let message = format!("group:{}#{}", "ab".repeat(16), "01".repeat(16));
        let react = asked(json!({"do": "react", "message": message, "emoji": "👍"})).unwrap();
        assert!(matches!(react.what, Do::React { on: true, .. }) && react.tag.is_none());
        for (wrong, says) in [
            (json!({"do": "dance"}), "dance"),
            (json!({"do": "send", "text": "hi"}), "in"),
            (
                json!({"do": "send", "in": "x", "text": "hi"}),
                "the bot gave",
            ),
        ] {
            let e = asked(wrong).unwrap_err();
            assert!(e.contains(says), "{e}");
        }
    }

    fn folder() -> PathBuf {
        PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../sdk/protocol"))
    }

    /// Bots rely on these names: every kit is tested with what is recorded
    /// here (`HEARTH_BLESS=1` to record it again).
    #[test]
    fn what_programs_are_told() {
        let conv = ConvId::Group([0xab; 16]);
        let who = |n: u8, name: &str| Who::new(&[n; 32], name.into());
        let (ann, bob, dice) = (who(1, "Ann"), who(2, "Bob"), who(9, "Dice"));
        let at = |channel: Option<&str>| Place {
            conv,
            channel: channel.map(Into::into),
        };
        let member = |who: &Who, admin, roles: &[&str]| Member {
            who: who.clone(),
            admin,
            roles: roles.iter().map(|r| r.to_string()).collect(),
        };
        let group = |name: &str| Group {
            place: at(None),
            name: name.into(),
            channels: (["general", "dice"].iter())
                .map(|c| Channel {
                    place: at(Some(c)),
                    name: c.to_string(),
                })
                .collect(),
            reads_all: false,
            members: vec![
                member(&ann, true, &[]),
                member(&bob, false, &["Red"]),
                member(&dice, false, &[]),
            ],
            roles: vec!["Red".into(), "Helpers".into()],
            gives: vec!["Red".into()],
            moderates: true,
        };
        let said = |n: u8, text: &str| Message {
            message: Ref { conv, id: [n; 16] },
            place: at(Some("general")),
            from: ann.clone(),
            mine: false,
            group: Some("Games".into()),
            channel: Some("general".into()),
            text: text.into(),
            command: None,
            mentioned: false,
            reply_to: None,
            file: None,
            reactions: vec![],
            time: 1_800_000_000_000,
        };
        let called = |n: u8, args: &str, options: &[(&str, Given)], wrong: Option<&str>| Message {
            command: Some(Command {
                name: "roll".into(),
                args: args.into(),
                options: (options.iter())
                    .map(|(name, given)| (name.to_string(), given.clone()))
                    .collect(),
                wrong: wrong.map(Into::into),
            }),
            ..said(n, &format!("/roll {args}"))
        };
        let act = |n: u8, name: &str| Act {
            act: ActRef {
                conv,
                on: ActOn {
                    message: [0x50; 16],
                    act: [n; 16],
                },
                from: [2; 32],
            },
            message: Ref {
                conv,
                id: [0x50; 16],
            },
            place: at(Some("general")),
            from: bob.clone(),
            name: name.into(),
            values: None,
            answers: None,
        };
        let text = |t: &str| Given::Text(t.into());
        let all = [
            Told::Ready {
                bot: dice.clone(),
                groups: vec![group("Games")],
            },
            Told::Message(Box::new(called(
                0x11,
                "2d6 3 @Bob",
                &[
                    ("dice", text("2d6")),
                    ("times", Given::Number(3)),
                    ("who", Given::Person(bob.clone())),
                ],
                None,
            ))),
            Told::Message(Box::new(called(
                0x12,
                "1d6",
                &[("dice", text("1d6"))],
                None,
            ))),
            Told::Message(Box::new(called(
                0x13,
                "",
                &[],
                Some("/roll <dice> [times] [@who]"),
            ))),
            Told::Message(Box::new(Message {
                mentioned: true,
                reply_to: Some(Ref { conv, id: [7; 16] }),
                file: Some(Attached {
                    name: "rules.txt".into(),
                    mime: "text/plain".into(),
                    size: 12,
                }),
                ..said(0x14, "@Dice keep this")
            })),
            Told::Message(Box::new(Message {
                place: Place {
                    conv: ConvId::Direct([1; 32]),
                    channel: None,
                },
                message: Ref {
                    conv: ConvId::Direct([1; 32]),
                    id: [0x15; 16],
                },
                group: None,
                channel: None,
                ..said(0x15, "hello")
            })),
            Told::Act(Box::new(act(0x21, "again:2d6"))),
            Told::Act(Box::new(act(0x22, "why"))),
            Told::Act(Box::new(Act {
                values: Some(vec!["red".into(), "blue".into()]),
                ..act(0x23, "color")
            })),
            Told::Act(Box::new(Act {
                answers: Some([("reason".to_string(), "for fun".to_string())].into()),
                ..act(0x24, "because")
            })),
            Told::Changed(Box::new(Message {
                mine: true,
                from: dice.clone(),
                reactions: vec![Reaction {
                    emoji: "👍".into(),
                    by: vec![bob.clone()],
                }],
                ..said(0x50, "Pizza?")
            })),
            Told::Deleted {
                message: Ref {
                    conv,
                    id: [0x11; 16],
                },
            },
            Told::Joined {
                group: at(None),
                member: member(&who(3, "Eve"), false, &[]),
            },
            Told::Member {
                group: at(None),
                member: member(&who(3, "Eve"), false, &["Red"]),
            },
            Told::Gone {
                group: at(None),
                who: who(3, "Eve"),
            },
            Told::Group(group("Board games")),
            Told::Saved {
                message: Ref {
                    conv,
                    id: [0x14; 16],
                },
            },
            Told::Failed {
                tag: None,
                why: "not understood".into(),
            },
            Told::Left { group: at(None) },
        ];
        let lines = all.map(|t| serde_json::to_string(&t).unwrap() + "\n");
        let file = folder().join("told.jsonl");
        if std::env::var_os("HEARTH_BLESS").is_some() {
            std::fs::write(&file, lines.concat()).unwrap();
        }
        let recorded = std::fs::read_to_string(&file).unwrap();
        assert_eq!(recorded, lines.concat(), "{}", file.display());

        // `done` and `failed` give back the tag of a program
        let (tag, message) = (json!(3), None);
        let done = serde_json::to_value(Told::Done { tag, message }).unwrap();
        assert_eq!(done, json!({"event": "done", "tag": 3}));
        let tag = Some(json!("a"));
        let why = "no".into();
        let failed = serde_json::to_value(Told::Failed { tag, why }).unwrap();
        assert_eq!(failed, json!({"event": "failed", "tag": "a", "why": "no"}));
    }

    /// What the bot that every kit has to test itself asks.
    #[test]
    fn what_the_kits_ask_is_understood() {
        let all = std::fs::read_to_string(folder().join("asked.jsonl")).unwrap();
        let mut done = std::collections::BTreeSet::new();
        for line in all.lines() {
            let asked: Asked = serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}"));
            let (Do::Send { parts, .. } | Do::Reply { parts, .. } | Do::Edit { parts, .. }) =
                asked.what
            else {
                let v: serde_json::Value = serde_json::from_str(line).unwrap();
                done.insert(v["do"].as_str().unwrap().to_owned());
                continue;
            };
            parts.check().unwrap_or_else(|e| panic!("{e}: {line}"));
        }
        let rest = [
            "aside",
            "commands",
            "delete",
            "form",
            "give_role",
            "react",
            "remove",
            "save_file",
            "send_file",
        ];
        assert_eq!(done, rest.map(String::from).into(), "all there is");
    }
}
