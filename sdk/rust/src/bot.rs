//! What a bot answers to, and its talk with `hearth-bot`.

use crate::link::Link;
use crate::model::*;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

/// `hearth-bot` stops a program that takes 5 s to end.
const TO_END: Duration = Duration::from_secs(3);

/// What handlers return: `?` works with any error, which goes to the log.
pub type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

type Work = Pin<Box<dyn Future<Output = Result> + Send>>;
type On<T> = Vec<Box<dyn Fn(T) -> Work + Send + Sync>>;
type OnPress = Box<dyn Fn(Press) -> Work + Send + Sync>;
type Run = Arc<dyn Fn(Message, Value) -> Work + Send + Sync>;

/// `/name`, and its options in order.
#[derive(Debug, Clone, PartialEq)]
pub struct Command {
    name: String,
    about: String,
    options: Vec<Value>,
}

impl Command {
    pub fn new(name: impl Into<String>, about: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            about: about.into(),
            options: Vec::new(),
        }
    }

    fn with(mut self, kind: &str, name: &str, about: &str) -> Self {
        let mut option = json!({"name": name, "kind": kind});
        if !about.is_empty() {
            option["about"] = json!(about);
        }
        self.options.push(option);
        self
    }

    /// For a `String`.
    pub fn text(self, name: &str, about: &str) -> Self {
        self.with("text", name, about)
    }

    /// For an `i64`.
    pub fn number(self, name: &str, about: &str) -> Self {
        self.with("number", name, about)
    }

    /// For a [`Person`].
    pub fn person(self, name: &str, about: &str) -> Self {
        self.with("person", name, about)
    }

    /// One of these, for a `String` or an enum.
    pub fn choice(self, name: &str, about: &str, choices: &[&str]) -> Self {
        let mut made = self.with("choice", name, about);
        if let Some(last) = made.options.last_mut() {
            last["choices"] = json!(choices);
        }
        made
    }

    /// The command does without the last option: its field is an `Option`.
    pub fn optional(mut self) -> Self {
        if let Some(last) = self.options.last_mut() {
            last["required"] = json!(false);
        }
        self
    }

    fn made(&self) -> Value {
        let mut made = json!({"name": self.name});
        if !self.about.is_empty() {
            made["about"] = json!(self.about);
        }
        if !self.options.is_empty() {
            made["options"] = json!(self.options);
        }
        made
    }
}

/// What a bot answers to. Say all of it before [`Bot::run`].
pub struct Bot {
    link: Link,
    lines: mpsc::UnboundedReceiver<String>,
    known: Arc<RwLock<Known>>,
    commands: Vec<(Command, Run)>,
    acts: HashMap<(Kind, String), OnPress>,
    ready: On<Here>,
    messages: On<Message>,
    changes: On<Message>,
    deletes: On<Sent>,
    joins: On<(Group, Member)>,
    leaves: On<(Group, Member)>,
    members: On<(Group, Member)>,
    groups: On<Group>,
    lefts: On<Group>,
    running: JoinSet<Result>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Kind {
    Button,
    Menu,
    Form,
}

#[derive(Default)]
struct Known {
    me: Option<Person>,
    groups: HashMap<String, Group>,
}

/// Where the bot is, to write without being asked: clone it for a task of your
/// own.
#[derive(Clone)]
pub struct Here {
    link: Link,
    known: Arc<RwLock<Known>>,
}

impl Here {
    fn known(&self) -> std::sync::RwLockReadGuard<'_, Known> {
        self.known.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// The bot, once it is ready.
    pub fn me(&self) -> Option<Person> {
        self.known().me.clone()
    }

    /// In no order.
    pub fn groups(&self) -> Vec<Group> {
        self.known().groups.values().cloned().collect()
    }

    /// The conversation with someone who has the bot as a contact.
    pub fn person(&self, who: &Person) -> Place {
        Place::new(&self.link, format!("person:{}", who.id))
    }

    fn group(&self, address: &str) -> Option<Group> {
        let group = address.split('/').next()?;
        self.known().groups.get(group).cloned()
    }
}

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Told {
    Ready {
        bot: Person,
        groups: Vec<ToldGroup>,
    },
    Message(ToldMessage),
    Changed(ToldMessage),
    Deleted {
        message: String,
    },
    Act(ToldAct),
    Joined {
        group: String,
        member: Member,
    },
    Member {
        group: String,
        member: Member,
    },
    Gone {
        group: String,
        who: Person,
    },
    Group(ToldGroup),
    Left {
        group: String,
    },
    Saved {
        message: String,
    },
    Done {
        tag: Option<u64>,
        message: Option<String>,
    },
    Failed {
        tag: Option<u64>,
        why: String,
    },
    /// Others can come.
    #[serde(other)]
    New,
}

impl Default for Bot {
    fn default() -> Self {
        Self::new()
    }
}

impl Bot {
    pub fn new() -> Self {
        let (link, lines) = Link::new();
        Self {
            link,
            lines,
            known: Arc::default(),
            commands: Vec::new(),
            acts: HashMap::new(),
            ready: Vec::new(),
            messages: Vec::new(),
            changes: Vec::new(),
            deletes: Vec::new(),
            joins: Vec::new(),
            leaves: Vec::new(),
            members: Vec::new(),
            groups: Vec::new(),
            lefts: Vec::new(),
            running: JoinSet::new(),
        }
    }

    pub fn here(&self) -> Here {
        Here {
            link: self.link.clone(),
            known: self.known.clone(),
        }
    }

    // ------------------------------------------------ what it answers to

    /// Its options come as the fields of `O`, by name. When one is missing or
    /// wrong, the bot answers how to write the command. For a command without
    /// options, `O` is [`serde::de::IgnoredAny`].
    pub fn command<O, F>(
        &mut self,
        command: Command,
        run: impl Fn(Message, O) -> F + Send + Sync + 'static,
    ) where
        O: DeserializeOwned,
        F: Future<Output = Result> + Send + 'static,
    {
        let run = move |m: Message, given: Value| -> Work {
            match serde_json::from_value(given) {
                Ok(o) => Box::pin(run(m, o)),
                Err(e) => Box::pin(async move { Err(e.into()) }),
            }
        };
        self.commands.push((command, Arc::new(run)));
    }

    fn act<F>(&mut self, kind: Kind, name: &str, run: impl Fn(Press) -> F + Send + Sync + 'static)
    where
        F: Future<Output = Result> + Send + 'static,
    {
        let run = move |p| -> Work { Box::pin(run(p)) };
        self.acts.insert((kind, name.into()), Box::new(run));
    }

    /// A button of this name, whatever follows a `:` in it.
    pub fn button<F>(&mut self, name: &str, run: impl Fn(Press) -> F + Send + Sync + 'static)
    where
        F: Future<Output = Result> + Send + 'static,
    {
        self.act(Kind::Button, name, run);
    }

    pub fn menu<F>(&mut self, name: &str, run: impl Fn(Press) -> F + Send + Sync + 'static)
    where
        F: Future<Output = Result> + Send + 'static,
    {
        self.act(Kind::Menu, name, run);
    }

    pub fn form<F>(&mut self, name: &str, run: impl Fn(Press) -> F + Send + Sync + 'static)
    where
        F: Future<Output = Result> + Send + 'static,
    {
        self.act(Kind::Form, name, run);
    }

    // --------------------------------------------------- what it is told

    /// Tell it one line of `hearth-bot`.
    pub(crate) fn tell(&mut self, line: &str) -> serde_json::Result<()> {
        let here = self.here();
        match serde_json::from_str(line)? {
            Told::Done { tag, message } => {
                self.link.answered(tag, Ok(message));
            }
            Told::Failed { tag, why } => {
                if !self.link.answered(tag, Err(why.clone())) {
                    eprintln!("{why}");
                }
            }
            Told::Ready { bot, groups } => {
                let mut known = self.known.write().unwrap_or_else(PoisonError::into_inner);
                known.me = Some(bot);
                let groups = groups.into_iter().map(|g| Group::new(&self.link, g));
                known.groups = groups.map(|g| (g.place.address.clone(), g)).collect();
                drop(known);
                if !self.commands.is_empty() {
                    let all: Vec<_> = self.commands.iter().map(|(c, _)| c.made()).collect();
                    let link = self.link.clone();
                    self.running.spawn(async move {
                        let what = json!({"do": "commands", "commands": all});
                        Ok(link.done(what).await?)
                    });
                }
                hear(&mut self.running, &self.ready, &here);
            }
            Told::Message(m) => self.message(&here, m),
            Told::Changed(m) => {
                let m = Message::new(&self.link, here.group(&m.place), m);
                hear(&mut self.running, &self.changes, &m);
            }
            Told::Deleted { message } => {
                let sent = Sent::new(&self.link, message);
                hear(&mut self.running, &self.deletes, &sent);
            }
            Told::Act(a) => self.acted(&here, a),
            Told::Saved { message } => self.link.saved(&message),
            Told::Group(g) => {
                let g = Group::new(&self.link, g);
                let mut known = self.known.write().unwrap_or_else(PoisonError::into_inner);
                known.groups.insert(g.place.address.clone(), g.clone());
                drop(known);
                hear(&mut self.running, &self.groups, &g);
            }
            Told::Left { group } => {
                let mut known = self.known.write().unwrap_or_else(PoisonError::into_inner);
                let gone = known.groups.remove(&group);
                drop(known);
                if let Some(g) = gone {
                    hear(&mut self.running, &self.lefts, &g);
                }
            }
            Told::Joined { group, member } => {
                if let Some(g) = here.group(&group) {
                    g.put(member.clone());
                    hear(&mut self.running, &self.joins, &(g, member));
                }
            }
            Told::Member { group, member } => {
                if let Some(g) = here.group(&group) {
                    g.put(member.clone());
                    hear(&mut self.running, &self.members, &(g, member));
                }
            }
            Told::Gone { group, who } => {
                if let Some(g) = here.group(&group) {
                    let gone = g.take(who);
                    hear(&mut self.running, &self.leaves, &(g, gone));
                }
            }
            Told::New => {}
        }
        Ok(())
    }

    fn message(&mut self, here: &Here, mut m: ToldMessage) {
        let called = m.command.as_mut().and_then(|c| {
            let same = |(known, _): &&(Command, Run)| known.name.eq_ignore_ascii_case(&c.name);
            let (_, run) = self.commands.iter().find(same)?;
            Some((run.clone(), c.wrong.take(), c.options.take()))
        });
        let m = Message::new(&self.link, here.group(&m.place), m);
        match called {
            None => hear(&mut self.running, &self.messages, &m),
            Some((_, Some(wrong), _)) => {
                self.running.spawn(async move {
                    m.reply(wrong).await?;
                    Ok(())
                });
            }
            Some((run, None, options)) => {
                self.running.spawn(run(m, options));
            }
        }
    }

    fn acted(&mut self, here: &Here, a: ToldAct) {
        let kind = match (&a.values, &a.answers) {
            (Some(_), _) => Kind::Menu,
            (_, Some(_)) => Kind::Form,
            _ => Kind::Button,
        };
        let whole = a.name.clone();
        let p = Press::new(&self.link, here.group(&a.place), a);
        let of = |name: &str| self.acts.get(&(kind, name.to_owned()));
        match of(&whole).or_else(|| of(&p.name)) {
            Some(run) => {
                self.running.spawn(run(p));
            }
            None => eprintln!("no {kind:?} is called {}", p.name),
        }
    }

    /// What it asks, and its handlers at work: for a trial.
    pub(crate) fn work(&mut self) -> (&mut mpsc::UnboundedReceiver<String>, &mut JoinSet<Result>) {
        (&mut self.lines, &mut self.running)
    }

    // ----------------------------------------------------------- running

    /// Talk with `hearth-bot` until it stops.
    pub async fn run(mut self) -> Result {
        let mut told = BufReader::new(tokio::io::stdin()).lines();
        let mut out = tokio::io::stdout();
        loop {
            tokio::select! {
                line = told.next_line() => {
                    let Some(line) = line? else { break };
                    if let Err(e) = self.tell(&line) {
                        eprintln!("not understood: {e}");
                    }
                }
                Some(line) = self.lines.recv() => write(&mut out, line).await?,
                Some(ended) = self.running.join_next() => note(ended),
            }
        }
        self.link.stop();
        let rest = async {
            while let Some(ended) = self.running.join_next().await {
                note(ended);
            }
        };
        let _ = tokio::time::timeout(TO_END, rest).await;
        while let Ok(line) = self.lines.try_recv() {
            write(&mut out, line).await?;
        }
        Ok(())
    }
}

macro_rules! on {
    ($($(#[$doc:meta])* $name:ident: $of:ident($what:ty),)*) => {
        impl Bot {$(
            $(#[$doc])*
            pub fn $name<F>(&mut self, run: impl Fn($what) -> F + Send + Sync + 'static)
            where
                F: Future<Output = Result> + Send + 'static,
            {
                self.$of.push(Box::new(move |what| Box::pin(run(what))));
            }
        )*}
    };
}
on! {
    /// Each time the bot starts.
    on_ready: ready(Here),
    /// Any message but a command of the bot.
    on_message: messages(Message),
    /// The text or the reactions of a message changed. The bot's own too.
    on_change: changes(Message),
    on_delete: deletes(Sent),
    /// Someone is new in a group.
    on_join: joins((Group, Member)),
    /// Someone is no longer in a group.
    on_leave: leaves((Group, Member)),
    /// The name or the roles of someone changed.
    on_member: members((Group, Member)),
    /// The bot is in a new group, or a group changed.
    on_group: groups(Group),
    /// The bot is no longer in a group.
    on_left: lefts(Group),
}

fn hear<T: Clone>(running: &mut JoinSet<Result>, all: &On<T>, what: &T) {
    for run in all {
        running.spawn(run(what.clone()));
    }
}

/// How a handler ended, if that was not well.
pub(crate) fn note(ended: std::result::Result<Result, tokio::task::JoinError>) {
    match ended {
        Ok(Ok(())) => {}
        Ok(Err(why)) => eprintln!("{why}"),
        Err(why) => eprintln!("a handler stopped: {why}"),
    }
}

async fn write(out: &mut tokio::io::Stdout, line: String) -> std::io::Result<()> {
    out.write_all((line + "\n").as_bytes()).await?;
    out.flush().await
}
