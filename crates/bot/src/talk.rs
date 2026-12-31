//! What the bot and its program tell each other, one JSON object per line.
//!
//! This is what people write bots against: a field is added, never renamed.
//! Places and messages are given as text that the program sends back as it is.

use hearth_client::{ConvId, IdentityKey, MsgId, identity_to_string, parse_identity};
use hearth_proto::hex;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};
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
as_text!(Place, Ref);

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
    /// The bot is in a new group, or a group it is in changed.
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
    pub members: Vec<Who>,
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
        text: String,
    },
    /// In the channel of the message.
    Reply {
        to: Ref,
        text: String,
    },
    Edit {
        message: Ref,
        text: String,
    },
    Delete {
        message: Ref,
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
    SaveFile {
        message: Ref,
        path: PathBuf,
    },
}

fn yes() -> bool {
    true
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
                text: "hi".into()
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

    /// Bots rely on these names.
    #[test]
    fn what_programs_are_told() {
        let conv = ConvId::Group([0xab; 16]);
        let (message, place) = (
            Ref { conv, id: [1; 16] },
            Place {
                conv,
                channel: Some("general".into()),
            },
        );
        let told = Told::Message(Box::new(Message {
            message,
            place: place.clone(),
            from: Who {
                id: "A".into(),
                name: "Ann".into(),
            },
            mine: false,
            group: Some("Games".into()),
            channel: Some("general".into()),
            text: "/roll 2d6".into(),
            command: Some(Command {
                name: "roll".into(),
                args: "2d6".into(),
            }),
            mentioned: false,
            reply_to: None,
            file: None,
            reactions: vec![],
            time: 5,
        }));
        let told = serde_json::to_value(told).unwrap();
        assert_eq!(
            told,
            json!({
                "event": "message",
                "message": message.to_string(),
                "in": place.to_string(),
                "from": {"id": "A", "name": "Ann"},
                "mine": false,
                "group": "Games",
                "channel": "general",
                "text": "/roll 2d6",
                "command": {"name": "roll", "args": "2d6"},
                "mentioned": false,
                "reply_to": null,
                "file": null,
                "reactions": [],
                "time": 5,
            })
        );
        let failed = Told::Failed {
            tag: None,
            why: "no".into(),
        };
        let failed = serde_json::to_value(failed).unwrap();
        assert_eq!(failed, json!({"event": "failed", "why": "no"}));
    }
}
