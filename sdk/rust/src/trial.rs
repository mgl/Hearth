//! Test a bot without Hearth.
//!
//! ```
//! # use hearth_bot_sdk::{Bot, Command, Message};
//! # use hearth_bot_sdk::trial::Trial;
//! # use serde_json::json;
//! # let runtime = tokio::runtime::Runtime::new().unwrap();
//! # runtime.block_on(async {
//! # #[derive(serde::Deserialize)] struct Roll { dice: String }
//! # let mut bot = Bot::new();
//! # bot.command(Command::new("roll", "").text("dice", ""), |m: Message, o: Roll| async move {
//! #     m.reply(format!("🎲 {}", o.dice)).await?;
//! #     Ok(())
//! # });
//! let mut trial = Trial::new(bot).await;
//! let did = trial.command("roll", json!({"dice": "2d6"})).await;
//! assert!(did[0].text().starts_with("🎲"));
//! # });
//! ```

use crate::bot::{Bot, note};
use crate::model::Person;
use serde_json::{Value, json};
use std::collections::VecDeque;

const GROUP: &str = "group:abababababababababababababababab";

/// Something the bot asked for.
#[derive(Debug, Clone, PartialEq)]
pub struct Did(pub Value);

impl Did {
    /// What: `reply`, `aside`…
    pub fn what(&self) -> &str {
        self.0["do"].as_str().unwrap_or_default()
    }

    pub fn text(&self) -> &str {
        self.0["text"].as_str().unwrap_or_default()
    }

    /// The names of the buttons of a message.
    pub fn buttons(&self) -> Vec<&str> {
        let rows = self.0["rows"].as_array().into_iter().flatten();
        let buttons = rows.filter_map(Value::as_array).flatten();
        buttons.filter_map(|b| b["name"].as_str()).collect()
    }
}

/// A bot in a group called Games, with Ann, an administrator, and Bob.
///
/// Each method gives what the bot did about it, once its handlers are done.
/// Everything it asks for is done, but what `refuses` names, such as `edit`.
pub struct Trial {
    pub ann: Person,
    pub bob: Person,
    /// Who does what follows: Ann, at first.
    pub author: Person,
    /// Whether what follows is in a conversation with the bot alone.
    pub private: bool,
    pub refuses: Vec<String>,
    /// The message whose parts are used: the last that the bot sent with some.
    /// Keep it to come back to that one.
    pub on: String,
    /// What the bot did as it started.
    pub started: Vec<Did>,
    bot: Bot,
    ids: u64,
}

fn person(name: &str) -> Person {
    Person {
        id: name.to_lowercase(),
        name: name.into(),
    }
}

impl Trial {
    pub async fn new(bot: Bot) -> Self {
        let (ann, bob) = (person("Ann"), person("Bob"));
        let mut trial = Self {
            author: ann.clone(),
            ann,
            bob,
            private: false,
            refuses: Vec::new(),
            on: format!("{GROUP}#1"),
            started: Vec::new(),
            bot,
            ids: 0,
        };
        let group = json!({
            "in": GROUP,
            "name": "Games",
            "channels": [{"in": format!("{GROUP}/general"), "name": "general"}],
            "members": [
                {"id": "ann", "name": "Ann", "admin": true},
                {"id": "bob", "name": "Bob", "admin": false},
                {"id": "bot", "name": "Bot", "admin": false},
            ],
            "roles": ["Player"],
            "gives": ["Player"],
            "moderates": true,
            "reads_all": true,
        });
        let ready = json!({"event": "ready", "bot": person("Bot"), "groups": [group]});
        trial.started = trial.tell(ready).await;
        trial
    }

    /// `author` writes this.
    pub async fn says(&mut self, text: &str) -> Vec<Did> {
        self.message(text.into(), Value::Null).await
    }

    /// `author` gives a command, with these options by name.
    pub async fn command(&mut self, name: &str, options: Value) -> Vec<Did> {
        let command = json!({"name": name, "args": "", "options": options, "wrong": null});
        self.message(format!("/{name}"), command).await
    }

    async fn message(&mut self, text: String, command: Value) -> Vec<Did> {
        let (conv, place) = match self.private {
            true => {
                let conv = format!("person:{}", self.author.id);
                (conv.clone(), conv)
            }
            false => (GROUP.into(), format!("{GROUP}/general")),
        };
        let message = self.id(&conv);
        let from = &self.author;
        let told = json!({
            "event": "message", "message": message, "in": place, "from": from,
            "text": text, "command": command,
        });
        self.tell(told).await
    }

    /// `author` uses a button.
    pub async fn press(&mut self, name: &str) -> Vec<Did> {
        self.act(name, json!({})).await
    }

    /// `author` chooses in a menu.
    pub async fn choose(&mut self, name: &str, values: &[&str]) -> Vec<Did> {
        self.act(name, json!({"values": values})).await
    }

    /// `author` fills a form, with these answers by name.
    pub async fn fill(&mut self, name: &str, answers: Value) -> Vec<Did> {
        self.act(name, json!({"answers": answers})).await
    }

    async fn act(&mut self, name: &str, mut told: Value) -> Vec<Did> {
        let conv = self.on.split('#').next().unwrap_or_default();
        let place = match conv {
            GROUP => format!("{GROUP}/general"),
            _ => conv.into(),
        };
        let act = self.id(&self.on.clone());
        told["event"] = json!("act");
        told["act"] = json!(act);
        told["message"] = json!(self.on);
        told["in"] = json!(place);
        told["from"] = json!(self.author);
        told["name"] = json!(name);
        self.tell(told).await
    }

    /// Someone is new in the group.
    pub async fn joins(&mut self, who: &Person) -> Vec<Did> {
        self.tell(json!({"event": "joined", "group": GROUP, "member": who}))
            .await
    }

    pub async fn leaves(&mut self, who: &Person) -> Vec<Did> {
        self.tell(json!({"event": "gone", "group": GROUP, "who": who}))
            .await
    }

    /// Tell the bot anything that `hearth-bot` can.
    ///
    /// # Panics
    /// If it is nothing that `hearth-bot` tells.
    pub async fn tell(&mut self, event: Value) -> Vec<Did> {
        let mut told = VecDeque::from([event]);
        let mut did = Vec::new();
        loop {
            while let Some(event) = told.pop_front() {
                let line = event.to_string();
                self.bot.tell(&line).expect("something hearth-bot tells");
            }
            let (lines, running) = self.bot.work();
            // in this order: what a handler asked before it ended counts
            tokio::select! {
                biased;
                Some(line) = lines.recv() => self.answer(&line, &mut told, &mut did),
                ended = running.join_next() => match ended {
                    Some(ended) => note(ended),
                    None => return did,
                },
            }
        }
    }

    fn id(&mut self, conv: &str) -> String {
        self.ids += 1;
        format!("{conv}#{}", self.ids)
    }

    fn answer(&mut self, line: &str, told: &mut VecDeque<Value>, did: &mut Vec<Did>) {
        let mut what: Value = serde_json::from_str(line).expect("the kit writes JSON");
        let tag = what["tag"].take();
        what.as_object_mut().expect("an object").remove("tag");
        let one = Did(what);
        let mut answer = json!({"event": "done", "tag": tag});
        if self.refuses.iter().any(|r| r == one.what()) {
            answer = json!({"event": "failed", "tag": tag, "why": "refused"});
        } else if let "send" | "send_file" | "reply" = one.what() {
            let to = one.0["in"].as_str().or(one.0["to"].as_str());
            let conv = to.and_then(|t| t.split(['/', '#']).next());
            let message = self.id(conv.unwrap_or_default());
            if one.0["rows"].is_array() {
                self.on.clone_from(&message);
            }
            answer["message"] = json!(message);
        }
        let failed = answer["event"] == "failed";
        told.push_back(answer);
        if one.what() == "save_file" && !failed {
            told.push_back(json!({"event": "saved", "message": one.0["message"]}));
        }
        did.push(one);
    }
}
