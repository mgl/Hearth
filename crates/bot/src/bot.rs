//! The bot: between the people, its program and its webhooks.

use crate::config::Config;
use crate::known::{Known, commands_of, reference, say};
use crate::script::{Line, Said, Script};
use crate::talk::{Asked, Place, Ref, Told};
use crate::webhooks::{self, Post};
use anyhow::{Context, Result, bail, ensure};
use hearth_client::{
    AlertSettings, ClientConfig, ClientHandle, Command, ConnState, ConvId, DoorView, Event,
    IdentityKey, Invite, MessageStatus, MessageView, MsgId, Outside, Preferences, Privacy,
    Snapshot, make_picture, start_in_runtime,
};
use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

/// Asked of the client after each thing to do, which it answers at once: what
/// it told in between is how that went.
const MARK: &str = "";
/// To save what it has as it stops.
const TO_STOP: Duration = Duration::from_secs(20);

/// Whom to tell how something went.
enum Waits {
    Program(Option<serde_json::Value>),
    Webhook(oneshot::Sender<Result<(), String>>),
}

struct Doing {
    waits: Waits,
    /// The message it sent.
    sent: Option<MessageView>,
    failed: Option<String>,
}

/// Messages given to the program that it has not taken yet.
#[derive(Default)]
struct Unread(HashMap<Place, u32>);

impl Unread {
    fn given(&mut self, place: Place) {
        *self.0.entry(place).or_default() += 1;
    }

    /// Whether that was the last one there.
    fn taken(&mut self, place: &Place) -> bool {
        let Some(n) = self.0.get_mut(place) else {
            return false;
        };
        *n -= 1;
        let last = *n == 0;
        if last {
            self.0.remove(place);
        }
        last
    }
}

/// Events that a program too slow was not told.
#[derive(Default)]
struct LeftOut(u64);

impl LeftOut {
    /// What the log says, when that starts and when it ends.
    fn note(&mut self, told: bool) -> Option<String> {
        if !told {
            self.0 += 1;
            let first = self.0 == 1;
            return first.then(|| "the program is too slow: events are left out".into());
        }
        let n = std::mem::take(&mut self.0);
        (n != 0).then(|| format!("{n} events were left out"))
    }
}

pub struct Bot {
    name: String,
    known: Known,
    client: ClientHandle,
    /// Asked of the client, in order.
    doing: VecDeque<Doing>,
    script: Option<Script>,
    said: mpsc::Receiver<Said>,
    posts: mpsc::Receiver<Post>,
    unread: Unread,
    left_out: LeftOut,
    /// The link to add the bot, and where webhooks listen.
    pub link: String,
    pub webhooks: Option<SocketAddr>,
}

impl Bot {
    /// Open the bot's profile and start its program.
    pub async fn start(config: Config, passphrase: Option<String>) -> Result<Self> {
        let picture = config.picture.as_ref().map(|p| {
            let image = std::fs::read(p).with_context(|| format!("picture: {}", p.display()))?;
            make_picture(&image).with_context(|| format!("picture: {}", p.display()))
        });
        let picture = picture.transpose()?;
        let client = start_in_runtime(ClientConfig {
            server: Some(config.relay.to_string()),
            data_dir: config.data.clone(),
            passphrase,
            audio: false,
        })?;
        let snapshot = loop {
            match client.events.recv().await {
                Ok(Event::Ready(s)) => break s,
                Ok(_) => {}
                Err(_) => bail!("the client stopped as it started"),
            }
        };
        for c in set_up(&config, picture, &snapshot) {
            client.send(c);
        }
        let invite = Invite {
            id: client.me,
            name: config.name.clone(),
            relay: Some(config.relay.clone()),
        };
        let (posting, posts) = mpsc::channel(64);
        let webhooks = match config.webhooks.clone() {
            Some(w) => Some(webhooks::serve(w, posting).await?),
            None => None,
        };
        let mut bot = Self {
            name: config.name.clone(),
            known: Known::new(client.me, config, &snapshot),
            client,
            doing: VecDeque::new(),
            script: None,
            said: mpsc::channel(1).1,
            posts,
            unread: Unread::default(),
            left_out: LeftOut::default(),
            link: invite.link(),
            webhooks,
        };
        for conv in bot.known.requests() {
            bot.client.send(Command::Accept(conv));
            bot.known.accepted(&conv);
        }
        let config = &bot.known.config;
        if !config.run.is_empty() {
            let (run, folder) = (config.run.clone(), config.folder.clone());
            let (script, said) = Script::start(run, folder);
            (bot.script, bot.said) = (Some(script), said);
        }
        for m in bot.known.not_given(&snapshot.history) {
            bot.message(&m);
        }
        Ok(bot)
    }

    /// Until `stop`.
    pub async fn run(mut self, stop: impl Future<Output = ()>) -> Result<()> {
        tokio::pin!(stop);
        let ended = loop {
            tokio::select! {
                () = &mut stop => break Ok(()),
                e = self.client.events.recv() => match e {
                    Ok(e) => self.event(e),
                    Err(_) => break Err(anyhow::anyhow!("the client stopped")),
                },
                Some(said) = self.said.recv() => self.said(said),
                Some(post) = self.posts.recv() => self.post(post),
            }
        };
        if let Some(script) = self.script.take() {
            // it may still be writing
            self.said.close();
            script.stop().await;
        }
        let client = self.client;
        let saved = tokio::task::spawn_blocking(move || client.stop(TO_STOP)).await?;
        ended?;
        ensure!(saved, "the bot could not save everything in time");
        Ok(())
    }

    // ------------------------------------------------------- the program

    fn tell(&mut self, told: &Told, read: Option<Place>) {
        let Some(script) = &self.script else {
            return;
        };
        let line = Line {
            json: json(told),
            read: read.clone(),
        };
        let told = script.tell(line);
        if let Some(place) = read.filter(|_| told) {
            self.unread.given(place);
        }
        if let Some(why) = self.left_out.note(told) {
            tracing::warn!("{why}");
        }
    }

    fn said(&mut self, said: Said) {
        match said {
            Said::Starts(tell) => {
                let _ = tell.send(json(&self.known.ready()));
            }
            Said::Asked(Asked { tag, what }) => {
                let waits = Waits::Program(tag);
                match self.known.command(what) {
                    Ok(c) => self.start_doing(c, waits),
                    Err(why) => self.answer(waits, Err(why)),
                }
            }
            Said::Wrong(why) => {
                tracing::warn!("the program wrote what is not understood: {why}");
                self.tell(&Told::Failed { tag: None, why }, None);
            }
            Said::Read(place) => {
                if self.unread.taken(&place) {
                    self.client.send(match (place.conv, place.channel) {
                        (ConvId::Group(g), Some(channel)) => Command::ReadChannel(g, channel),
                        (conv, _) => Command::MarkRead(conv),
                    });
                }
            }
        }
    }

    // ------------------------------------------------------- the webhooks

    fn post(&mut self, p: Post) {
        let waits = Waits::Webhook(p.answer);
        match self.known.place_named(&p.to) {
            Ok(place) => self.start_doing(say(place, p.text, None, None), waits),
            Err(why) => {
                tracing::warn!("a webhook goes nowhere: {why}");
                self.answer(waits, Err(why));
            }
        }
    }

    // --------------------------------------------------------- the client

    fn start_doing(&mut self, c: Command, waits: Waits) {
        self.client.send(c);
        self.client.send(Command::Search(MARK.into()));
        self.doing.push_back(Doing {
            waits,
            sent: None,
            failed: None,
        });
    }

    fn answer(&mut self, waits: Waits, how: Result<Option<Ref>, String>) {
        match (waits, how) {
            (Waits::Webhook(w), how) => {
                let _ = w.send(how.map(|_| ()));
            }
            (Waits::Program(Some(tag)), Ok(message)) => {
                self.tell(&Told::Done { tag, message }, None);
            }
            (Waits::Program(None), Ok(_)) => {}
            (Waits::Program(tag), Err(why)) => self.tell(&Told::Failed { tag, why }, None),
        }
    }

    fn event(&mut self, e: Event) {
        match e {
            Event::Found { query, .. } if query.text == MARK => {
                let Some(d) = self.doing.pop_front() else {
                    return;
                };
                let sent = d.sent.map(|m| reference(&m));
                self.answer(d.waits, d.failed.map_or(Ok(sent), Err));
            }
            Event::Message(m) if m.outgoing => {
                self.known.channels.note(&m);
                // a file shows once it was opened, in the middle of other things
                let first = self.doing.front_mut().filter(|_| m.attachment.is_none());
                if let Some(d) = first {
                    d.sent = Some(m);
                }
            }
            Event::Message(m) if self.known.tells(&m) => self.message(&m),
            Event::MessageStatus {
                conv,
                id,
                status: MessageStatus::Failed,
            } => self.not_sent(conv, id),
            Event::MessageChanged(m) => {
                let told = Told::Changed(Box::new(self.known.view(&m)));
                self.tell(&told, None);
            }
            Event::MessageDeleted { conv, id } => {
                let message = Ref { conv, id };
                self.tell(&Told::Deleted { message }, None);
            }
            Event::Contact(mut c) => {
                if self.known.takes(c.accepted, &c.id) {
                    self.client.send(Command::Accept(ConvId::Direct(c.id)));
                    // the program may answer before the client says so
                    c.accepted = true;
                }
                self.known.contacts.insert(c.id, c);
            }
            Event::ContactRemoved(id) => {
                self.known.contacts.remove(&id);
            }
            Event::Group(mut g) => {
                if self.known.takes(g.accepted, &g.by) {
                    self.client.send(Command::Accept(ConvId::Group(g.id)));
                    g.accepted = true;
                }
                for t in self.known.group_changed(g) {
                    self.tell(&t, None);
                }
            }
            Event::GroupRemoved(id) => {
                if let Some(group) = self.known.group_gone(id) {
                    self.tell(&Told::Left { group }, None);
                }
            }
            Event::Acted {
                conv,
                channel,
                from,
                on,
                act,
            } => {
                let told = self.known.act(Place { conv, channel }, &from, on, act);
                self.tell(&told, None);
            }
            Event::FileSaved { conv, id } => {
                let message = Ref { conv, id };
                self.tell(&Told::Saved { message }, None);
            }
            Event::FileFailed { reason, .. } => {
                let why = reason.to_string();
                self.tell(&Told::Failed { tag: None, why }, None);
            }
            Event::IncomingCall { call, .. } => self.client.send(Command::DeclineCall(call)),
            Event::Connection(ConnState::Connected { .. }) => tracing::info!("connected"),
            Event::Connection(ConnState::Offline { reason, .. }) => {
                tracing::warn!("not connected: {reason}");
            }
            Event::Door(d) => self.at_door(d),
            Event::Error(why) => {
                let why = why.to_string();
                match self.doing.front_mut() {
                    Some(d) => d.failed = Some(why),
                    None => {
                        tracing::warn!("{why}");
                        self.tell(&Told::Failed { tag: None, why }, None);
                    }
                }
            }
            _ => {}
        }
    }

    /// A private relay: ask to join, and have whoever runs it answer.
    fn at_door(&mut self, d: DoorView) {
        match d.outside {
            Some(Outside::Unknown) => self.client.send(Command::AskToJoin {
                name: self.name.clone(),
                note: "bot".into(),
            }),
            Some(Outside::Waiting) => tracing::warn!(
                "the relay is private: whoever runs it has to accept this bot, in the app or with \
                 `hearth-server requests`"
            ),
            Some(Outside::Refused) => tracing::error!("the relay refused this bot"),
            Some(Outside::Crowded) => {
                tracing::warn!("the relay is private, and takes no more requests for now")
            }
            None => {}
        }
    }

    fn not_sent(&mut self, conv: ConvId, id: MsgId) {
        let ours = |m: &MessageView| (m.conv, m.id) == (conv, id);
        if let Some(d) = self
            .doing
            .front_mut()
            .filter(|d| d.sent.as_ref().is_some_and(ours))
        {
            d.failed = Some("not sent: the bot says too much at once".into());
        }
    }

    fn message(&mut self, m: &MessageView) {
        self.known.channels.note(m);
        let view = self.known.view(m);
        let place = view.place.clone();
        self.tell(&Told::Message(Box::new(view)), Some(place));
    }
}

/// What makes the profile that of the bot which the file describes.
fn set_up(config: &Config, picture: Option<Vec<u8>>, now: &Snapshot) -> Vec<Command> {
    let mut all = vec![
        Command::Watch(false),
        Command::ActAsBot(commands_of(config, now)),
        Command::SetPrivacy(Privacy {
            requests: config.open,
            ..Privacy::default()
        }),
        Command::SetAlerts(AlertSettings {
            enabled: false,
            ..AlertSettings::default()
        }),
        Command::SetPreferences(Preferences {
            history: *Preferences::HISTORY.start(),
            ..Preferences::default()
        }),
    ];
    if now.display_name != config.name {
        all.push(Command::SetDisplayName(config.name.clone()));
    }
    if now.picture.as_deref() != picture.as_ref() {
        all.push(Command::SetPicture(picture));
    }
    let known = |id: &IdentityKey| now.contacts.iter().any(|c| c.id == *id && c.accepted);
    let new = config.owners.iter().filter(|id| !known(id));
    all.extend(new.map(|id| Command::AddContact {
        id: *id,
        name: String::new(),
    }));
    all
}

fn json(told: &Told) -> String {
    serde_json::to_string(told).expect("plain data")
}

// the program is a shell
#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;
    use crate::known::tests::{contact, games, message};
    use hearth_client::commands::BotCommand;
    use hearth_client::{Query, Text};
    use serde_json::{Value, json};
    use tokio::time::timeout;

    const ANN: [u8; 32] = [2; 32];

    #[test]
    fn a_conversation_is_read_once_its_last_message_is_taken() {
        let at = |n| Place {
            conv: ConvId::Group([n; 16]),
            channel: None,
        };
        let mut unread = Unread::default();
        assert!(!unread.taken(&at(1)));
        for n in [1, 1, 1, 2] {
            unread.given(at(n));
        }
        assert!(!unread.taken(&at(1)) && !unread.taken(&at(1)));
        assert!(unread.taken(&at(2)) && unread.taken(&at(1)));
        assert!(!unread.taken(&at(1)));
    }

    #[test]
    fn the_log_says_once_that_events_are_left_out() {
        let mut left_out = LeftOut::default();
        assert_eq!(left_out.note(true), None);
        assert!(left_out.note(false).unwrap().contains("too slow"));
        assert_eq!(left_out.note(false), None);
        assert!(left_out.note(true).unwrap().starts_with("2 events"));
        assert_eq!(left_out.note(true), None);
        assert!(left_out.note(false).is_some());
    }

    /// A bot without a relay, whose program writes what it is told to a file.
    struct Alone {
        bot: Bot,
        dir: std::path::PathBuf,
    }

    impl Alone {
        async fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("hearth-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let config = "name = 'Dice'\ndata = 'd'\nrelay = '127.0.0.1:9'\nopen = true\n\
                          run = ['sh', '-c', 'cat > told']\n";
            let config = Config::parse(config, &dir).unwrap();
            let mut bot = Bot::start(config, None).await.unwrap();
            let starts = bot.said.recv().await.unwrap();
            assert!(matches!(starts, Said::Starts(_)));
            bot.said(starts);
            Self { bot, dir }
        }

        /// What the program was told after it started, once it was told `n`.
        async fn told(&self, n: usize) -> Vec<Value> {
            let all = async {
                loop {
                    let told = std::fs::read_to_string(self.dir.join("told")).unwrap_or_default();
                    if told.matches('\n').count() > n {
                        let lines = told.lines().skip(1);
                        return lines.map(|l| serde_json::from_str(l).unwrap()).collect();
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            };
            timeout(Duration::from_secs(10), all).await.unwrap()
        }
    }

    impl Drop for Alone {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn found(text: &str) -> Event {
        let text = text.into();
        Event::Found {
            query: Query {
                text,
                ..Query::default()
            },
            messages: vec![],
        }
    }

    #[tokio::test]
    async fn the_program_is_told_what_failed() {
        let mut a = Alone::new("failed").await;
        let (conv, id) = (ConvId::Direct(ANN), [3; 16]);
        let doing = |bot: &mut Bot, tag: &str| {
            let waits = Waits::Program(Some(json!(tag)));
            bot.start_doing(Command::Search("x".into()), waits);
        };
        let done = |bot: &mut Bot, text: &str| {
            bot.event(found(text));
        };
        let reason = Text::from("no room".to_string());
        a.bot.event(Event::FileFailed { conv, id, reason });
        doing(&mut a.bot, "one");
        // the answer to a search of someone else is not that of the bot
        done(&mut a.bot, "x");
        a.bot.event(Event::Error(Text::from("wrong".to_string())));
        done(&mut a.bot, MARK);
        done(&mut a.bot, MARK);
        a.bot.event(Event::Error(Text::from("late".to_string())));
        doing(&mut a.bot, "two");
        done(&mut a.bot, MARK);
        let told = a.told(4).await;
        assert_eq!(told[0], json!({"event": "failed", "why": "no room"}));
        assert_eq!(
            told[1],
            json!({"event": "failed", "tag": "one", "why": "wrong"})
        );
        assert_eq!(told[2], json!({"event": "failed", "why": "late"}));
        assert_eq!(told[3], json!({"event": "done", "tag": "two"}));
    }

    #[tokio::test]
    async fn a_message_that_is_not_sent_failed() {
        let mut a = Alone::new("not-sent").await;
        let conv = ConvId::Direct(ANN);
        let sent = |n| MessageView {
            outgoing: true,
            ..message(n, conv, None, "x")
        };
        let status = |bot: &mut Bot, n, status| {
            let id = [n; 16];
            bot.event(Event::MessageStatus { conv, id, status });
        };
        for n in 1..=3 {
            let waits = Waits::Program(Some(json!(n)));
            a.bot.start_doing(Command::Search("x".into()), waits);
            a.bot.event(Event::Message(sent(n)));
            match n {
                1 => status(&mut a.bot, n, MessageStatus::Failed),
                2 => status(&mut a.bot, n, MessageStatus::Sent),
                _ => status(&mut a.bot, 9, MessageStatus::Failed),
            }
            a.bot.event(found(MARK));
        }
        let told = a.told(3).await;
        let events: Vec<_> = told.iter().map(|t| t["event"].as_str().unwrap()).collect();
        assert_eq!(events, ["failed", "done", "done"]);
        assert!(told[1]["message"].is_string());
    }

    #[tokio::test]
    async fn the_program_is_told_where_the_bot_is() {
        let mut a = Alone::new("where").await;
        a.bot.event(Event::Contact(contact(ANN, true)));
        assert!(a.bot.known.contacts.contains_key(&ANN));
        a.bot.event(Event::ContactRemoved(ANN));
        assert!(a.bot.known.contacts.is_empty());
        a.bot.event(Event::Group(games()));
        assert!(json(&a.bot.known.ready()).contains("Games"));
        a.bot.event(Event::GroupRemoved(games().id));
        assert!(!json(&a.bot.known.ready()).contains("Games"));
        let told = a.told(2).await;
        assert_eq!(told[0]["event"], "group");
        assert_eq!(told[1]["event"], "left");
    }

    #[tokio::test]
    async fn the_program_is_told_of_messages_and_files() {
        let mut a = Alone::new("messages").await;
        let (conv, id) = (ConvId::Direct(ANN), [3; 16]);
        let call = Some(hearth_client::CallEnd::Missed);
        a.bot.event(Event::Message(MessageView {
            call,
            ..message(1, conv, None, "")
        }));
        a.bot.event(Event::Message(message(3, conv, None, "hi")));
        a.bot.event(Event::MessageDeleted { conv, id });
        a.bot.event(Event::FileSaved { conv, id });
        a.bot.event(Event::Acted {
            conv,
            channel: None,
            from: ANN,
            on: hearth_client::parts::ActOn::new(id),
            act: hearth_client::parts::Act::Press("again".into()),
        });
        let told = a.told(4).await;
        let events: Vec<_> = told.iter().map(|t| t["event"].as_str().unwrap()).collect();
        assert_eq!(events, ["message", "deleted", "saved", "act"]);
        assert_eq!(told[3]["name"], "again");
        assert_eq!(told[0]["message"], told[1]["message"]);
    }

    #[test]
    fn a_profile_becomes_that_of_the_bot() {
        let dir = std::env::temp_dir().join(format!("hearth-set-up-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _in = runtime.enter();
        let client = start_in_runtime(ClientConfig {
            server: None,
            data_dir: dir.clone(),
            passphrase: None,
            audio: false,
        });
        let client = client.unwrap();
        let mut now = runtime.block_on(async {
            loop {
                if let Event::Ready(now) = client.events.recv().await.unwrap() {
                    return now;
                }
            }
        });
        let ann = hearth_client::identity_to_string(&ANN);
        let config = |more: &str| {
            let text = format!(
                "name = 'Dice'\ndata = 'd'\nrelay = 'r.example:1'\nrun = ['x']\n\
                 owners = ['{ann}']\n{more}"
            );
            Config::parse(&text, &dir).unwrap()
        };
        let done = |all: &[Command], what: fn(&Command) -> bool| all.iter().any(what);
        let named = |c: &Command| matches!(c, Command::SetDisplayName(n) if n == "Dice");
        let pictured = |c: &Command| matches!(c, Command::SetPicture(_));
        let added = |c: &Command| matches!(c, Command::AddContact { id: ANN, .. });
        let quiet = |c: &Command| matches!(c, Command::SetAlerts(a) if !a.enabled);
        let open = |c: &Command| matches!(c, Command::SetPrivacy(p) if p.requests);
        let short = |c: &Command| matches!(c, Command::SetPreferences(p) if p.history == *Preferences::HISTORY.start());

        let all = set_up(&config(""), Some(vec![1]), &now);
        for what in [named, pictured, added, quiet, short] {
            assert!(done(&all, what), "{all:?}");
        }
        assert!(!done(&all, open));
        assert!(done(&set_up(&config("open = true\n"), None, &now), open));

        // the commands of the file, or else the last ones of the program
        let commands = |more: &str, now: &_| -> Vec<String> {
            match &set_up(&config(more), None, now)[..] {
                [_, Command::ActAsBot(all), ..] => all.iter().map(|c| c.name.clone()).collect(),
                other => panic!("{other:?}"),
            }
        };
        let none: [String; 0] = [];
        assert_eq!(commands("", &now), none);
        now.bot = Some(vec![BotCommand::new("roll", "")]);
        assert_eq!(commands("", &now), ["roll"]);
        assert_eq!(commands("[commands]\nflip = ''\n", &now), ["flip"]);

        // nothing again for what is there already
        now.display_name = "Dice".into();
        now.picture = Some(vec![1].into());
        now.contacts = vec![contact([9; 32], true), contact(ANN, false)];
        let all = set_up(&config(""), Some(vec![1]), &now);
        assert!(!done(&all, named) && !done(&all, pictured) && done(&all, added));
        now.contacts[1].accepted = true;
        assert!(!done(&set_up(&config(""), None, &now), added));
        let _ = client.stop(TO_STOP);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
