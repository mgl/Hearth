//! What a bot is told of, and what it makes.

use crate::link::{Error, Link};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::{Duration, SystemTime};

// -------------------------------------------------------- what is written

/// A text, and all else that a message can hold.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Content {
    text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    card: Option<Card>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    rows: Vec<Row>,
}

impl Content {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }

    pub fn card(mut self, card: Card) -> Self {
        self.card = Some(card);
        self
    }

    /// Buttons, side by side.
    pub fn buttons(mut self, row: impl IntoIterator<Item = Button>) -> Self {
        self.rows.push(Row::Buttons(row.into_iter().collect()));
        self
    }

    pub fn menu(mut self, menu: Menu) -> Self {
        self.rows.push(Row::Menu(menu));
        self
    }

    fn asked(self, what: &str, at: &str, address: &str) -> Value {
        let mut made = json!(self);
        made["do"] = json!(what);
        made[at] = json!(address);
        made
    }
}

impl<T: Into<String>> From<T> for Content {
    fn from(text: T) -> Self {
        Self::new(text)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
enum Row {
    Buttons(Vec<Button>),
    Menu(Menu),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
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

/// What frames the text of a message.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Card {
    #[serde(skip_serializing_if = "String::is_empty")]
    title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    color: Option<Color>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    fields: Vec<Field>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
struct Field {
    name: String,
    value: String,
    #[serde(skip_serializing_if = "is_false")]
    short: bool,
}

#[expect(clippy::trivially_copy_pass_by_ref, reason = "serde gives a reference")]
fn is_false(b: &bool) -> bool {
    !b
}

impl Card {
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            ..Self::default()
        }
    }

    pub fn color(mut self, color: Color) -> Self {
        self.color = Some(color);
        self
    }

    fn add(mut self, name: impl Into<String>, value: impl Into<String>, short: bool) -> Self {
        self.fields.push(Field {
            name: name.into(),
            value: value.into(),
            short,
        });
        self
    }

    /// A line of it.
    pub fn field(self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.add(name, value, false)
    }

    /// One that stands beside other short ones.
    pub fn short_field(self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.add(name, value, true)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Look {
    #[default]
    Plain,
    Primary,
    Danger,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Button {
    label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    link: Option<String>,
    #[serde(skip_serializing_if = "is_plain")]
    look: Look,
    #[serde(skip_serializing_if = "is_false")]
    off: bool,
}

#[expect(clippy::trivially_copy_pass_by_ref, reason = "serde gives a reference")]
fn is_plain(l: &Look) -> bool {
    *l == Look::Plain
}

impl Button {
    /// [`Bot::button`](crate::Bot::button) hears of it. What follows a `:` in
    /// `name` is for the bot: [`Press::data`].
    pub fn new(label: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            name: Some(name.into()),
            ..Self::default()
        }
    }

    /// One that opens a page (https).
    pub fn link(label: impl Into<String>, url: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            link: Some(url.into()),
            ..Self::default()
        }
    }

    pub fn primary(mut self) -> Self {
        self.look = Look::Primary;
        self
    }

    pub fn danger(mut self) -> Self {
        self.look = Look::Danger;
        self
    }

    /// It is there, and does nothing.
    pub fn off(mut self) -> Self {
        self.off = true;
        self
    }
}

/// To choose one option from, or several ([`Self::between`]):
/// [`Bot::menu`](crate::Bot::menu) hears of it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Menu {
    name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    hint: String,
    options: Vec<Choice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    least: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    most: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
struct Choice {
    value: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    about: String,
}

impl Menu {
    pub fn new(name: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            hint: hint.into(),
            options: Vec::new(),
            least: None,
            most: None,
        }
    }

    /// Whose label is its value.
    pub fn option(mut self, value: impl Into<String>) -> Self {
        self.options.push(Choice {
            value: value.into(),
            label: None,
            about: String::new(),
        });
        self
    }

    pub fn labeled(
        mut self,
        value: impl Into<String>,
        label: impl Into<String>,
        about: impl Into<String>,
    ) -> Self {
        self.options.push(Choice {
            value: value.into(),
            label: Some(label.into()),
            about: about.into(),
        });
        self
    }

    /// How many are to be chosen.
    pub fn between(mut self, least: u8, most: u8) -> Self {
        (self.least, self.most) = (Some(least), Some(most));
        self
    }
}

/// To ask someone: [`Bot::form`](crate::Bot::form) hears of it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Form {
    name: String,
    title: String,
    questions: Vec<Question>,
}

impl Form {
    pub fn new(name: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            title: title.into(),
            questions: Vec::new(),
        }
    }

    pub fn question(mut self, q: Question) -> Self {
        self.questions.push(q);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Question {
    name: String,
    label: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    hint: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    value: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    required: Option<bool>,
    #[serde(skip_serializing_if = "is_false")]
    long: bool,
}

impl Question {
    pub fn new(name: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            label: label.into(),
            hint: String::new(),
            value: String::new(),
            required: None,
            long: false,
        }
    }

    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = hint.into();
        self
    }

    /// What is written there at first.
    pub fn value(mut self, value: impl Into<String>) -> Self {
        self.value = value.into();
        self
    }

    pub fn optional(mut self) -> Self {
        self.required = Some(false);
        self
    }

    /// The answer can be a paragraph.
    pub fn long(mut self) -> Self {
        self.long = true;
        self
    }
}

// ---------------------------------------------------------- what there is

/// Names are chosen by people, and two may have the same: `id` tells who it
/// is.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Person {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Member {
    #[serde(flatten)]
    pub who: Person,
    #[serde(default)]
    pub admin: bool,
    #[serde(default)]
    pub roles: Vec<String>,
}

/// Where one can write: a channel, or a conversation with one person.
#[derive(Debug, Clone)]
pub struct Place {
    link: Link,
    pub address: String,
}

impl Place {
    pub(crate) fn new(link: &Link, address: impl Into<String>) -> Self {
        Self {
            link: link.clone(),
            address: address.into(),
        }
    }

    pub async fn send(&self, content: impl Into<Content>) -> Result<Sent, Error> {
        let what = content.into().asked("send", "in", &self.address);
        self.link.sent(what).await
    }

    pub async fn send_file(&self, path: &str, text: &str) -> Result<Sent, Error> {
        let what = json!({"do": "send_file", "in": self.address, "path": path, "text": text});
        self.link.sent(what).await
    }
}

#[derive(Debug, Clone)]
pub struct Channel {
    pub place: Place,
    pub name: String,
}

/// A group that the bot is in, as it was when an event came; who is in it is
/// kept as it is now.
#[derive(Debug, Clone)]
pub struct Group {
    /// Its first channel.
    pub place: Place,
    pub name: String,
    pub channels: Vec<Channel>,
    pub roles: Vec<String>,
    /// The roles that administrators leave to bots.
    pub gives: Vec<String>,
    /// Whether the bot may delete the messages of others, and put them out.
    pub moderates: bool,
    /// Whether the bot is told all that is written there.
    pub reads_all: bool,
    members: Arc<RwLock<HashMap<String, Member>>>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ToldGroup {
    #[serde(rename = "in")]
    pub place: String,
    name: String,
    channels: Vec<ToldChannel>,
    members: Vec<Member>,
    roles: Vec<String>,
    gives: Vec<String>,
    moderates: bool,
    reads_all: bool,
}

#[derive(Debug, Deserialize)]
struct ToldChannel {
    #[serde(rename = "in")]
    place: String,
    name: String,
}

impl Group {
    pub(crate) fn new(link: &Link, g: ToldGroup) -> Self {
        let channels = g.channels.into_iter().map(|c| Channel {
            place: Place::new(link, c.place),
            name: c.name,
        });
        let members = g.members.into_iter().map(|m| (m.who.id.clone(), m));
        Self {
            place: Place::new(link, g.place),
            name: g.name,
            channels: channels.collect(),
            roles: g.roles,
            gives: g.gives,
            moderates: g.moderates,
            reads_all: g.reads_all,
            members: Arc::new(RwLock::new(members.collect())),
        }
    }

    /// Write to its first channel.
    pub async fn send(&self, content: impl Into<Content>) -> Result<Sent, Error> {
        self.place.send(content).await
    }

    pub fn channel(&self, name: &str) -> Option<&Channel> {
        self.channels.iter().find(|c| c.name == name)
    }

    pub fn member(&self, id: &str) -> Option<Member> {
        let members = self.members.read().unwrap_or_else(PoisonError::into_inner);
        members.get(id).cloned()
    }

    /// In no order.
    pub fn members(&self) -> Vec<Member> {
        let members = self.members.read().unwrap_or_else(PoisonError::into_inner);
        members.values().cloned().collect()
    }

    pub(crate) fn put(&self, m: Member) {
        let mut members = self.members.write().unwrap_or_else(PoisonError::into_inner);
        members.insert(m.who.id.clone(), m);
    }

    /// They are gone: as they were.
    pub(crate) fn take(&self, who: Person) -> Member {
        let mut members = self.members.write().unwrap_or_else(PoisonError::into_inner);
        members.remove(&who.id).unwrap_or(Member {
            who,
            admin: false,
            roles: Vec::new(),
        })
    }

    async fn act(&self, mut what: Value, who: &Person) -> Result<(), Error> {
        what["group"] = json!(self.place.address);
        what["who"] = json!(who.id);
        self.place.link.done(what).await
    }

    /// One of `gives`. An administrator has to be online for it to be done.
    pub async fn give_role(&self, who: &Person, role: &str) -> Result<(), Error> {
        self.act(json!({"do": "give_role", "role": role}), who)
            .await
    }

    pub async fn take_role(&self, who: &Person, role: &str) -> Result<(), Error> {
        let what = json!({"do": "give_role", "role": role, "on": false});
        self.act(what, who).await
    }

    pub async fn remove(&self, who: &Person) -> Result<(), Error> {
        self.act(json!({"do": "remove"}), who).await
    }

    /// Remove someone for good.
    pub async fn ban(&self, who: &Person) -> Result<(), Error> {
        self.act(json!({"do": "remove", "ban": true}), who).await
    }
}

/// A message, by its address: enough to change it, even much later.
#[derive(Debug, Clone)]
pub struct Sent {
    link: Link,
    pub address: String,
}

impl Sent {
    pub(crate) fn new(link: &Link, address: impl Into<String>) -> Self {
        Self {
            link: link.clone(),
            address: address.into(),
        }
    }

    /// Replace all of one of the bot's own: a card or buttons not given again
    /// are gone.
    pub async fn edit(&self, content: impl Into<Content>) -> Result<(), Error> {
        let what = content.into().asked("edit", "message", &self.address);
        self.link.done(what).await
    }

    /// One of the bot's own, or another's where the bot moderates.
    pub async fn delete(&self) -> Result<(), Error> {
        let what = json!({"do": "delete", "message": self.address});
        self.link.done(what).await
    }

    pub async fn react(&self, emoji: &str) -> Result<(), Error> {
        let what = json!({"do": "react", "message": self.address, "emoji": emoji});
        self.link.done(what).await
    }

    pub async fn unreact(&self, emoji: &str) -> Result<(), Error> {
        let what = json!({"do": "react", "message": self.address, "emoji": emoji, "on": false});
        self.link.done(what).await
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct File {
    pub name: String,
    pub mime: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Reaction {
    pub emoji: String,
    pub by: Vec<Person>,
}

#[derive(Debug, Clone)]
pub struct Message {
    /// Itself, to change it or react to it.
    pub sent: Sent,
    pub place: Place,
    pub author: Person,
    pub text: String,
    /// None in a conversation with one person.
    pub group: Option<Group>,
    /// Whether the bot wrote it.
    pub mine: bool,
    /// Whether it names the bot.
    pub mentioned: bool,
    pub reply_to: Option<Sent>,
    pub file: Option<File>,
    pub reactions: Vec<Reaction>,
    pub time: SystemTime,
    /// What follows the name of a command, as it was written.
    pub args: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ToldMessage {
    message: String,
    #[serde(rename = "in")]
    pub place: String,
    from: Person,
    text: String,
    pub command: Option<ToldCommand>,
    #[serde(default)]
    mine: bool,
    #[serde(default)]
    mentioned: bool,
    reply_to: Option<String>,
    file: Option<File>,
    #[serde(default)]
    reactions: Vec<Reaction>,
    #[serde(default)]
    time: u64,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ToldCommand {
    pub name: String,
    args: String,
    pub options: Value,
    pub wrong: Option<String>,
}

impl Message {
    pub(crate) fn new(link: &Link, group: Option<Group>, m: ToldMessage) -> Self {
        Self {
            sent: Sent::new(link, m.message),
            place: Place::new(link, m.place),
            author: m.from,
            text: m.text,
            group,
            mine: m.mine,
            mentioned: m.mentioned,
            reply_to: m.reply_to.map(|r| Sent::new(link, r)),
            file: m.file,
            reactions: m.reactions,
            time: SystemTime::UNIX_EPOCH + Duration::from_millis(m.time),
            args: m.command.map(|c| c.args).unwrap_or_default(),
        }
    }

    pub async fn reply(&self, content: impl Into<Content>) -> Result<Sent, Error> {
        let what = content.into().asked("reply", "to", &self.sent.address);
        self.sent.link.sent(what).await
    }

    /// In the same place, without answering it.
    pub async fn send(&self, content: impl Into<Content>) -> Result<Sent, Error> {
        self.place.send(content).await
    }

    /// Done once the file is there. It fails if a file is already at `path`.
    pub async fn save_file(&self, path: &str) -> Result<(), Error> {
        self.sent.link.save(&self.sent.address, path).await
    }
}

/// Someone used a button, a menu or a form of the bot. Only they see what
/// [`Self::aside`] and [`Self::ask`] show.
#[derive(Debug, Clone)]
pub struct Press {
    address: String,
    /// The one that holds it.
    pub message: Sent,
    pub place: Place,
    pub group: Option<Group>,
    pub author: Person,
    pub name: String,
    /// What follows the `:` in its name.
    pub data: String,
    /// Those chosen in a menu.
    pub values: Vec<String>,
    /// To a form.
    pub answers: HashMap<String, String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ToldAct {
    act: String,
    message: String,
    #[serde(rename = "in")]
    pub place: String,
    from: Person,
    pub name: String,
    pub values: Option<Vec<String>>,
    pub answers: Option<HashMap<String, String>>,
}

impl Press {
    pub(crate) fn new(link: &Link, group: Option<Group>, a: ToldAct) -> Self {
        let (name, data) = a.name.split_once(':').unwrap_or((&a.name, ""));
        Self {
            address: a.act,
            message: Sent::new(link, a.message),
            place: Place::new(link, a.place),
            group,
            author: a.from,
            name: name.into(),
            data: data.into(),
            values: a.values.unwrap_or_default(),
            answers: a.answers.unwrap_or_default(),
        }
    }

    pub async fn aside(&self, text: impl Into<String>) -> Result<(), Error> {
        let what = json!({"do": "aside", "to": self.address, "text": text.into()});
        self.message.link.done(what).await
    }

    /// Open a form for them.
    pub async fn ask(&self, form: Form) -> Result<(), Error> {
        let mut what = json!(form);
        what["do"] = json!("form");
        what["to"] = json!(self.address);
        self.message.link.done(what).await
    }
}
