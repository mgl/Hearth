//! What programs ask of Discord over HTTP, done on Hearth.

use super::words::{items, number, str_of, written};
use super::world::{Act, HIDDEN, Here, World};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

/// Largest request, and largest file given back, in bytes.
pub const MAX_BODY: usize = 100 << 20;
/// For a file to come.
const PATIENCE: Duration = Duration::from_secs(120);
/// On the button that stands for a form, which a command cannot open.
const FORM: &str = "hearth-form:";
/// To someone whom the bot may not write to.
const ADD_ME: &str = "My answer is for you alone: add me to your contacts, then try again.";

/// Why something is not done: status, code of Discord, and text.
#[derive(Debug, PartialEq)]
pub struct No(pub u16, pub u32, pub String);

type Done = Result<Value, No>;
/// The message that something sent, or why it is not done.
type Went = Result<Option<String>, String>;

pub struct File {
    pub name: String,
    pub data: Vec<u8>,
}

/// What the program asks: a method, a path, what follows its `?`, a body.
pub struct Call<'a> {
    pub method: &'a str,
    pub path: &'a [&'a str],
    pub query: &'a str,
    pub body: Value,
    pub files: Vec<File>,
}

impl Call<'_> {
    fn asks(&self, name: &str) -> Option<&str> {
        let all = self.query.split('&').filter_map(|p| p.split_once('='));
        all.into_iter().find(|(n, _)| *n == name).map(|(_, v)| v)
    }
}

/// The talk with `hearth-bot`.
pub struct Talk {
    out: mpsc::UnboundedSender<String>,
    next: AtomicU64,
    waits: Mutex<HashMap<u64, oneshot::Sender<Went>>>,
    saving: Mutex<Vec<(String, oneshot::Sender<()>)>>,
}

impl Talk {
    pub fn new(out: mpsc::UnboundedSender<String>) -> Self {
        Self {
            out,
            next: AtomicU64::new(1),
            waits: Mutex::default(),
            saving: Mutex::default(),
        }
    }

    /// The message that it sent, if it sent one.
    async fn ask(&self, mut what: Value) -> Result<Option<String>, No> {
        let tag = self.next.fetch_add(1, Ordering::Relaxed);
        what["tag"] = tag.into();
        let (done, wait) = oneshot::channel();
        lock(&self.waits).insert(tag, done);
        let _ = self.out.send(what.to_string());
        match wait.await {
            Ok(Ok(message)) => Ok(message),
            Ok(Err(why)) if why.contains("too much at once") => Err(No(429, 0, why)),
            Ok(Err(why)) if why.contains("the bot is not there") => Err(No(403, 50007, why)),
            Ok(Err(why)) => Err(No(400, 50035, why)),
            Err(_) => Err(No(400, 0, "the bot stops".into())),
        }
    }

    /// Without waiting, nor hearing how it went.
    fn tell(&self, what: &Value) {
        let _ = self.out.send(what.to_string());
    }

    /// Whether this event was an answer.
    fn answered(&self, e: &Value) -> bool {
        match str_of(&e["event"]) {
            "done" | "failed" => {
                let wait = e["tag"].as_u64().and_then(|t| lock(&self.waits).remove(&t));
                match (wait, e["why"].as_str()) {
                    (Some(w), None) => drop(w.send(Ok(e["message"].as_str().map(Into::into)))),
                    (Some(w), Some(why)) => drop(w.send(Err(why.into()))),
                    (None, why) => tracing::warn!("{}", why.unwrap_or("an answer to nothing")),
                }
                true
            }
            "saved" => {
                let mut saving = lock(&self.saving);
                for (_, done) in saving.extract_if(.., |(m, _)| *m == str_of(&e["message"])) {
                    let _ = done.send(());
                }
                true
            }
            _ => false,
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub struct Bridge {
    world: Mutex<World>,
    talk: Talk,
    /// For the files on their way.
    folder: PathBuf,
    pub gateway: String,
    files: AtomicU64,
}

impl Bridge {
    pub fn new(world: World, talk: Talk, folder: PathBuf, gateway: String) -> Self {
        Self {
            world: Mutex::new(world),
            talk,
            folder,
            gateway,
            files: AtomicU64::new(0),
        }
    }

    pub fn world(&self) -> MutexGuard<'_, World> {
        lock(&self.world)
    }

    /// An event of `hearth-bot`.
    pub fn told(&self, e: &Value) {
        if self.talk.answered(e) {
            return;
        }
        // the button that we put in the place of a form
        if let Some(token) = str_of(&e["name"]).strip_prefix(FORM) {
            let form = self
                .world()
                .forms
                .get(&(FORM.into(), token.into()))
                .cloned();
            match form {
                Some(form) => self.show(str_of(&e["act"]), str_of(&e["from"]["id"]), &form),
                None => self.talk.tell(&json!({
                    "do": "aside", "to": e["act"], "text": "Too old: give the command again."
                })),
            }
            return;
        }
        let asked = self.world().told(e);
        if let Some(what) = asked {
            self.talk.tell(&what);
        }
    }

    // ---------------------------------------------------------- where

    /// The address of a thing of this number.
    fn address(&self, n: &str, what: (u32, &str)) -> Result<String, No> {
        let known = n.parse().ok().and_then(|n| self.world().address(n));
        known.ok_or_else(|| No(404, what.0, format!("Unknown {}", what.1)))
    }

    fn place(&self, n: &str) -> Result<String, No> {
        self.address(n, (10003, "Channel"))
    }

    fn message(&self, n: &str) -> Result<String, No> {
        self.address(n, (10008, "Message"))
    }

    fn who(&self, n: &str) -> Result<String, No> {
        if n == "@me" {
            return Ok(str_of(&self.world().bot["id"]).into());
        }
        self.address(n, (10007, "Member"))
    }

    fn group(&self, n: &str) -> Result<Value, No> {
        let address = self.address(n, (10004, "Guild"))?;
        let group = self.world().groups.get(&address).cloned();
        group.ok_or_else(|| No(404, 10004, "Unknown Guild".into()))
    }

    // ----------------------------------------------------------- calls

    pub async fn answer(&self, c: Call<'_>) -> Done {
        let body = &c.body;
        match (c.method, c.path) {
            ("GET", ["gateway", ..]) => Ok(json!({
                "url": self.gateway,
                "shards": 1,
                "session_start_limit": {
                    "total": 1000, "remaining": 1000, "reset_after": 0, "max_concurrency": 1
                },
            })),
            ("GET", ["users", "@me"]) => Ok(self.world().me()),
            ("GET", ["users", id]) => {
                let id = self.address(id, (10013, "User"))?;
                Ok(self.world().person(&id))
            }
            ("POST", ["users", "@me", "channels"]) => {
                let who = body.get("recipient_id").unwrap_or(&body["recipients"][0]);
                let who = self.who(str_of(&number(who).unwrap_or(0).to_string().into()))?;
                let channel = self.world().channel(&format!("person:{who}"));
                channel.ok_or_else(|| No(404, 10013, "Unknown User".into()))
            }
            ("GET", ["applications", "@me"] | ["oauth2", "applications", "@me"]) => {
                let world = self.world();
                let me = world.me();
                Ok(json!({
                    "id": me["id"], "name": me["username"], "icon": null, "description": "",
                    "bot_public": false, "bot_require_code_grant": false, "flags": 0,
                    "verify_key": "", "owner": self.owner(&world), "team": null,
                }))
            }
            (method, ["applications", app, "commands", rest @ ..]) => {
                self.commands(method, app, "", rest, c.body.clone()).await
            }
            (method, ["applications", app, "guilds", guild, "commands", rest @ ..]) => {
                self.commands(method, app, guild, rest, c.body.clone())
                    .await
            }
            ("POST", ["interactions", _, token, "callback"]) => {
                let (whole, token) = (
                    c.asks("with_response")
                        .is_some_and(|w| matches!(w, "1" | "true" | "True")),
                    token.to_string(),
                );
                self.callback(&token, c, whole).await
            }
            (_, ["webhooks", _, token, rest @ ..]) => {
                let (token, rest) = (token.to_string(), rest.to_vec());
                let act = self.world().acts.get(&token).cloned();
                let act = act.ok_or_else(|| No(404, 10015, "Unknown Webhook".into()))?;
                self.follow(&token, act, c, &rest).await
            }
            (_, ["channels", channel, rest @ ..]) => {
                let place = self.place(channel)?;
                let rest = rest.to_vec();
                self.channel(&place, c, &rest).await
            }
            (_, ["guilds", guild, rest @ ..]) => {
                let group = self.group(guild)?;
                let rest = rest.to_vec();
                self.guild(group, c, &rest).await
            }
            _ => no(&c),
        }
    }

    /// Discord says who owns the bot: the first administrator it knows.
    fn owner(&self, world: &World) -> Value {
        let mut all = world.groups.values().flat_map(|g| items(&g["members"]));
        let admin = all.find(|m| m["admin"] == true);
        admin.map_or_else(|| world.me(), |m| world.person(str_of(&m["id"])))
    }

    async fn commands(
        &self,
        method: &str,
        app: &str,
        scope: &str,
        rest: &[&str],
        body: Value,
    ) -> Done {
        let made = {
            let mut world = self.world();
            let number = |name: &Value, kind: &Value| {
                world.text_id(&format!("command:{scope}:{kind}:{}", str_of(name)))
            };
            let complete = |mut c: Value| {
                let kind = if c["type"].is_null() {
                    1.into()
                } else {
                    c["type"].clone()
                };
                c["id"] = number(&c["name"], &kind).into();
                c["type"] = kind;
                c["application_id"] = app.into();
                c["version"] = "1".into();
                if !scope.is_empty() {
                    c["guild_id"] = scope.into();
                }
                for none in ["default_member_permissions", "contexts"] {
                    if c.get(none).is_none() {
                        c[none] = Value::Null;
                    }
                }
                if c.get("options").is_none() {
                    c["options"] = json!([]);
                }
                if c.get("description").is_none() {
                    c["description"] = "".into();
                }
                c
            };
            let unknown = || No(404, 10063, "Unknown application command".into());
            match (method, rest) {
                ("GET", []) => return Ok(world.commands.all(scope).into_iter().cloned().collect()),
                ("GET", [id]) => {
                    let all = world.commands.all(scope);
                    let one = all.into_iter().find(|c| c["id"] == **id);
                    return one.cloned().ok_or_else(unknown);
                }
                ("PUT", []) => {
                    let all: Vec<_> = items(&body).cloned().map(complete).collect();
                    world.commands.declare(scope, all.clone(), true);
                    all.into()
                }
                ("POST", []) => {
                    let one = complete(body);
                    world.commands.declare(scope, vec![one.clone()], false);
                    one
                }
                ("PATCH", [id]) => {
                    let all = world.commands.all(scope);
                    let old = all
                        .into_iter()
                        .find(|c| c["id"] == **id)
                        .ok_or_else(unknown)?;
                    let mut one = old.clone();
                    for (k, v) in body.as_object().into_iter().flatten() {
                        one[k] = v.clone();
                    }
                    let one = complete(one);
                    world.commands.remove(id);
                    world.commands.declare(scope, vec![one.clone()], false);
                    one
                }
                ("DELETE", [id]) => {
                    world.commands.remove(id);
                    Value::Null
                }
                _ => return Err(No(400, 0, "Hearth has no such thing for commands".into())),
            }
        };
        let told = self.world().commands.told();
        self.talk.ask(told).await?;
        Ok(made)
    }

    // -------------------------------------------------------- messages

    fn written(&self, place: &str, body: &Value) -> Value {
        let world = self.world();
        let here = Here {
            world: &world,
            place,
        };
        written(&here, body)
    }

    /// Write a message, in answer to another or not.
    async fn say(&self, place: &str, to: Option<&str>, body: &Value, files: Vec<File>) -> Done {
        let mut ask = self.written(place, body);
        let has = |ask: &Value, part| ask.get(part).is_some();
        let parts = has(&ask, "card") || has(&ask, "rows");
        let mut text = str_of(&ask["text"]).to_string();
        let mut sent = None;
        if files.is_empty() || parts || to.is_some() && !text.is_empty() {
            if text.is_empty() && !parts {
                return Err(No(400, 50006, "Cannot send an empty message".into()));
            }
            match to {
                Some(to) => (ask["do"], ask["to"]) = ("reply".into(), to.into()),
                None => (ask["do"], ask["in"]) = ("send".into(), place.into()),
            }
            sent = self.talk.ask(ask).await?;
            text.clear();
        }
        for f in files {
            let path = self.put(&f)?;
            let ask = json!({ "do": "send_file", "in": place, "path": path, "text": text });
            let file = self.talk.ask(ask).await?;
            sent = sent.or(file);
            text.clear();
        }
        let mut world = self.world();
        let to = to.and_then(|to| world.ids.borrow().known(to));
        // a file is not told where it went: the program gets a number for it
        let none = format!(
            "{place}#file-{}",
            self.files.fetch_add(1, Ordering::Relaxed)
        );
        let sent = sent.unwrap_or(none);
        Ok(world.wrote(Some(&sent), place, body, to))
    }

    /// Where a file waits to be sent: in a folder of its own, for its name.
    fn put(&self, f: &File) -> Result<PathBuf, No> {
        let name = f.name.rsplit(['/', '\\']).next().unwrap_or_default();
        let name: String = name
            .chars()
            .filter(|c| !c.is_control() && *c != ':')
            .collect();
        let name = if name.trim_matches('.').is_empty() {
            "file".into()
        } else {
            name
        };
        let folder = self.room();
        let path = folder.join(name);
        let made = std::fs::create_dir(&folder).and_then(|()| std::fs::write(&path, &f.data));
        made.map_err(|e| No(400, 0, format!("the file cannot wait here: {e}")))?;
        Ok(path)
    }

    fn room(&self) -> PathBuf {
        let n = self.files.fetch_add(1, Ordering::Relaxed);
        self.folder.join(n.to_string())
    }

    async fn change(&self, message: &str, place: &str, body: &Value) -> Done {
        let (n, whole) = {
            let world = self.world();
            let n = world.ids.borrow().known(message);
            let n = n.ok_or_else(|| No(404, 10008, "Unknown Message".into()))?;
            let old = world.messages.get(&n).map(|k| &k.json);
            let mut whole = json!({});
            // Hearth replaces all of it
            for part in ["content", "embeds", "components"] {
                let new = body.get(part).or(old.and_then(|o| o.get(part)));
                whole[part] = new.cloned().unwrap_or(Value::Null);
            }
            (n, whole)
        };
        let mut ask = self.written(place, &whole);
        (ask["do"], ask["message"]) = ("edit".into(), message.into());
        self.talk.ask(ask).await?;
        Ok(self.world().changed(n, place, &whole))
    }

    async fn channel(&self, place: &str, c: Call<'_>, rest: &[&str]) -> Done {
        let unknown = || No(404, 10008, "Unknown Message".into());
        match (c.method, rest) {
            ("GET", []) => {
                let channel = self.world().channel(place);
                channel.ok_or_else(|| No(404, 10003, "Unknown Channel".into()))
            }
            ("POST", ["typing"]) => Ok(Value::Null),
            ("POST", ["messages"]) => {
                let to = number(&c.body["message_reference"]["message_id"]);
                let to = to.filter(|_| c.body["message_reference"]["type"] != 1);
                let to = to.map(|n| self.message(&n.to_string())).transpose()?;
                self.say(place, to.as_deref(), &c.body, c.files).await
            }
            ("GET", ["messages"]) => {
                let bound = |name| c.asks(name).and_then(|n| n.parse::<u64>().ok());
                let (before, after) = (bound("before"), bound("after"));
                let most = bound("limit").unwrap_or(50) as usize;
                let world = self.world();
                let all = world.written_in(world.id(place)).into_iter().filter(|m| {
                    let n = number(&m["id"]).unwrap_or(0);
                    before.is_none_or(|b| n < b) && after.is_none_or(|a| n > a)
                });
                let all: Vec<_> = all.cloned().collect();
                // those right after, rather than the last ones
                let skip = if after.is_some() {
                    all.len().saturating_sub(most)
                } else {
                    0
                };
                Ok(all.into_iter().skip(skip).take(most).collect())
            }
            ("POST", ["messages", "bulk-delete"]) => {
                for n in items(&c.body["messages"]).filter_map(number) {
                    let message = self.message(&n.to_string())?;
                    self.talk
                        .ask(json!({ "do": "delete", "message": message }))
                        .await?;
                }
                Ok(Value::Null)
            }
            ("GET", ["messages", n]) => {
                let n = n.parse().map_err(|_| unknown())?;
                let world = self.world();
                let kept = world.messages.get(&n).map(|k| k.json.clone());
                kept.ok_or_else(unknown)
            }
            ("PATCH", ["messages", n]) => {
                let message = self.message(n)?;
                self.change(&message, place, &c.body).await
            }
            ("DELETE", ["messages", n]) => {
                let message = self.message(n)?;
                self.talk
                    .ask(json!({ "do": "delete", "message": message }))
                    .await?;
                Ok(Value::Null)
            }
            (method @ ("PUT" | "DELETE"), ["messages", n, "reactions", emoji, "@me"]) => {
                let message = self.message(n)?;
                if emoji.contains(':') {
                    return Err(No(400, 10014, "Hearth has no emoji of a server".into()));
                }
                let on = method == "PUT";
                let ask = json!({ "do": "react", "message": message, "emoji": emoji, "on": on });
                self.talk.ask(ask).await?;
                Ok(Value::Null)
            }
            _ => no(&c),
        }
    }

    async fn guild(&self, group: Value, c: Call<'_>, rest: &[&str]) -> Done {
        let place = str_of(&group["in"]);
        match (c.method, rest) {
            ("GET", []) => Ok(self.world().guild(&group, false)),
            ("GET", ["channels"]) => Ok(self.world().channels(&group).into()),
            ("GET", ["roles"]) => Ok(self.world().roles(&group).into()),
            ("GET", ["members", "search"]) => {
                let start = unescape(c.asks("query").unwrap_or_default());
                let start = String::from_utf8_lossy(&start).to_lowercase();
                let world = self.world();
                let all = items(&group["members"])
                    .filter(|m| str_of(&m["name"]).to_lowercase().starts_with(&start));
                Ok(all.map(|m| world.member(&group, m)).collect())
            }
            ("GET", ["members"]) => {
                let most = c.asks("limit").and_then(|n| n.parse().ok()).unwrap_or(1);
                let after = c.asks("after").and_then(|n| n.parse().ok()).unwrap_or(0);
                let world = self.world();
                let mut all: Vec<_> = (items(&group["members"]))
                    .map(|m| (world.id(str_of(&m["id"])), m))
                    .filter(|(n, _)| *n > after)
                    .collect();
                all.sort_by_key(|(n, _)| *n);
                Ok(all
                    .into_iter()
                    .take(most)
                    .map(|(_, m)| world.member(&group, m))
                    .collect())
            }
            ("GET", ["members", id]) => {
                let who = self.who(id)?;
                let world = self.world();
                let member = world.member_of(&group, &who);
                let member = member.ok_or_else(|| No(404, 10007, "Unknown Member".into()))?;
                Ok(world.member(&group, member))
            }
            (method @ ("PUT" | "DELETE"), ["members", id, "roles", role]) => {
                let who = self.who(id)?;
                let role = self.address(role, (10011, "Role"))?;
                let role = role.split_once('&').map_or("", |(_, name)| name);
                let on = method == "PUT";
                let ask = json!({
                    "do": "give_role", "group": place, "who": who, "role": role, "on": on
                });
                self.talk.ask(ask).await.map_err(denied)?;
                Ok(Value::Null)
            }
            ("DELETE", ["members", id]) => {
                let who = self.who(id)?;
                let ask = json!({ "do": "remove", "group": place, "who": who });
                self.talk.ask(ask).await.map_err(denied)?;
                Ok(Value::Null)
            }
            ("PUT", ["bans", id]) => {
                let who = self.who(id)?;
                let ask = json!({ "do": "remove", "group": place, "who": who, "ban": true });
                self.talk.ask(ask).await.map_err(denied)?;
                Ok(Value::Null)
            }
            _ => no(&c),
        }
    }

    // ---------------------------------------------------- interactions

    fn show(&self, act: &str, who: &str, form: &Value) {
        let mut questions = Vec::new();
        ask_of(&form["components"], "", &mut questions);
        let name = str_of(&form["custom_id"]);
        self.world()
            .forms
            .insert((who.into(), name.into()), form.clone());
        self.talk.tell(&json!({
            "do": "form", "to": act, "name": name, "title": form["title"], "questions": questions,
        }));
    }

    fn note(&self, token: &str, f: impl FnOnce(&mut Act)) {
        if let Some(a) = self.world().acts.get_mut(token) {
            f(a);
        }
    }

    async fn callback(&self, token: &str, c: Call<'_>, whole: bool) -> Done {
        let act = self.world().acts.get(token).cloned();
        let act = act.ok_or_else(|| No(404, 10062, "Unknown interaction".into()))?;
        let data = c.body["data"].clone();
        let hidden = data["flags"].as_u64().unwrap_or(0) & HIDDEN != 0;
        let kind = c.body["type"].as_u64().unwrap_or(0);
        let mut message = Value::Null;
        match kind {
            4 => message = self.respond(token, &act, &data, c.files, hidden).await?,
            5 => self.note(token, |a| (a.hidden, a.original) = (hidden, None)),
            6 => {}
            7 => {
                let on = act.on.and_then(|n| self.world().address(n));
                let on =
                    on.ok_or_else(|| No(400, 50035, "there is no message to change".into()))?;
                message = self.change(&on, &act.place, &data).await?;
            }
            9 if act.on.is_some() => self.show(&act.to, &act.who, &data),
            9 => {
                // only a press opens a form
                self.world()
                    .forms
                    .insert((FORM.into(), token.into()), data.clone());
                let body = json!({ "components": [{ "type": 1, "components": [{
                    "type": 2, "style": 1, "label": data["title"],
                    "custom_id": format!("{FORM}{token}"),
                }]}]});
                self.say(&act.place, Some(&act.to), &body, Vec::new())
                    .await?;
            }
            _ => return Err(No(400, 50035, "Hearth has no such answer".into())),
        }
        if !whole {
            return Ok(Value::Null);
        }
        let mut resource = json!({ "type": kind });
        if message.is_object() {
            resource["message"] = message.clone();
        }
        let id = self.world().text_id(&format!("act:{token}"));
        Ok(json!({
            "interaction": {
                "id": id, "type": if act.on.is_some() { 3 } else { 2 },
                "response_message_id": message["id"],
                "response_message_loading": kind == 5,
                "response_message_ephemeral": hidden,
            },
            "resource": resource,
        }))
    }

    /// Answer an interaction: for all, or for who it comes from alone.
    async fn respond(
        &self,
        token: &str,
        act: &Act,
        body: &Value,
        files: Vec<File>,
        hidden: bool,
    ) -> Done {
        let made = match (hidden, act.on) {
            (false, None) => self.say(&act.place, Some(&act.to), body, files).await?,
            (false, Some(on)) => {
                let on = self.world().address(on);
                self.say(&act.place, on.as_deref(), body, files).await?
            }
            (true, Some(_)) => {
                let ask = self.written(&act.place, body);
                if ask.get("rows").is_some() || !files.is_empty() {
                    tracing::warn!("what one person alone sees is a text: the rest is left out");
                }
                let text = flat(&ask);
                self.talk
                    .ask(json!({ "do": "aside", "to": act.to, "text": text }))
                    .await?;
                self.world().wrote(None, &act.place, body, None)
            }
            (true, None) => {
                // Hearth answers a command in front of all, or in private
                let private = format!("person:{}", act.who);
                let to = (act.place == private).then_some(act.to.as_str());
                match self.say(&private, to, body, files).await {
                    // the program did nothing wrong, and cannot do better
                    Err(No(403, ..)) => {
                        self.talk.tell(&json!({
                            "do": "reply", "to": act.to, "text": ADD_ME,
                        }));
                        self.world().wrote(None, &act.place, body, None)
                    }
                    said => said?,
                }
            }
        };
        self.note(token, |a| {
            a.original = a
                .original
                .filter(|o| Some(*o) != a.on)
                .or(number(&made["id"]))
        });
        Ok(made)
    }

    /// What comes after the first answer.
    async fn follow(&self, token: &str, act: Act, c: Call<'_>, rest: &[&str]) -> Done {
        let unknown = || No(404, 10008, "Unknown Message".into());
        let hidden = c.body["flags"].as_u64().unwrap_or(0) & HIDDEN != 0;
        let n = match rest {
            [] if c.method == "POST" => {
                let hidden = hidden || act.hidden && act.original.is_none();
                return self.respond(token, &act, &c.body, c.files, hidden).await;
            }
            ["messages", "@original"] => match act.original {
                // it was to come later
                None if c.method == "PATCH" => {
                    return self
                        .respond(token, &act, &c.body, c.files, act.hidden)
                        .await;
                }
                n => n.ok_or_else(unknown)?,
            },
            ["messages", n] => n.parse().map_err(|_| unknown())?,
            _ => return no(&c),
        };
        let address = self.world().address(n).ok_or_else(unknown)?;
        if address.starts_with("none:") {
            // what one person saw cannot be taken back: they are told again
            return match c.method {
                "PATCH" => self.respond(token, &act, &c.body, c.files, true).await,
                _ => Ok(Value::Null),
            };
        }
        let place = {
            let world = self.world();
            let channel = world
                .messages
                .get(&n)
                .and_then(|k| number(&k.json["channel_id"]));
            channel.and_then(|c| world.address(c)).unwrap_or(act.place)
        };
        let n = n.to_string();
        self.channel(&place, c, &["messages", &n]).await
    }

    // ----------------------------------------------------------- files

    /// The file of a message, for a program that reads what it was sent.
    pub async fn file(&self, n: &str) -> Result<Vec<u8>, No> {
        let message = self.message(n)?;
        let size = {
            let world = self.world();
            let kept = n.parse().ok().and_then(|n| world.messages.get(&n));
            kept.and_then(|k| k.json["attachments"][0]["size"].as_u64())
        };
        let size = size.ok_or_else(|| No(404, 10008, "Unknown Message".into()))?;
        if size > MAX_BODY as u64 {
            return Err(No(413, 40005, "the file is too large".into()));
        }
        let path = self.room();
        let (done, saved) = oneshot::channel();
        lock(&self.talk.saving).push((message.clone(), done));
        self.talk
            .ask(json!({ "do": "save_file", "message": message, "path": path }))
            .await?;
        let late = |_| No(404, 0, "the file did not come".into());
        timeout(PATIENCE, saved)
            .await
            .map_err(|e| late(e.to_string()))?
            .map_err(|e| late(e.to_string()))?;
        let data = std::fs::read(&path).map_err(|e| late(e.to_string()));
        let _ = std::fs::remove_file(&path);
        data
    }
}

/// The questions of a form: its texts, and its menus as texts.
fn ask_of(all: &Value, label: &str, questions: &mut Vec<Value>) {
    for c in items(all) {
        let label = c["label"].as_str().unwrap_or(label);
        match c["type"].as_u64() {
            Some(4) => questions.push(json!({
                "name": c["custom_id"], "label": label, "hint": str_of(&c["placeholder"]),
                "value": str_of(&c["value"]), "required": c["required"] != false,
                "long": c["style"] == 2,
            })),
            Some(3) => {
                let options = items(&c["options"]).map(|o| str_of(&o["label"]));
                questions.push(json!({
                    "name": c["custom_id"], "label": label,
                    "hint": options.collect::<Vec<_>>().join(", ").chars().take(100).collect::<String>(),
                    "required": c["required"] != false,
                }));
            }
            _ => {
                ask_of(&c["components"], label, questions);
                if c["component"].is_object() {
                    ask_of(&json!([c["component"]]), label, questions);
                }
            }
        }
    }
}

/// A card as a text.
fn flat(made: &Value) -> String {
    let card = &made["card"];
    let title = str_of(&card["title"]);
    let mut lines = vec![match title {
        "" => String::new(),
        t => format!("**{t}**"),
    }];
    lines.push(str_of(&made["text"]).into());
    lines.extend(
        items(&card["fields"])
            .map(|f| format!("**{}** {}", str_of(&f["name"]), str_of(&f["value"]))),
    );
    lines.retain(|l| !l.is_empty());
    match lines.is_empty() {
        true => "…".into(),
        false => lines.join("\n"),
    }
}

fn denied(no: No) -> No {
    match no {
        No(400, _, why) => No(403, 50013, why),
        other => other,
    }
}

/// What Hearth does not have. The log says which, without what it is about.
fn no(c: &Call<'_>) -> Done {
    let plain = |p: &&str| match p.len() < 20
        && p.bytes()
            .all(|b| b.is_ascii_lowercase() || b"@-".contains(&b))
    {
        true => p.to_string(),
        false => "…".into(),
    };
    let path = c.path.iter().map(plain).collect::<Vec<_>>().join("/");
    let why = format!("Hearth has nothing for {} /{path}", c.method);
    tracing::warn!("{why}");
    Err(No(400, 0, why))
}

/// `%20`.
pub fn unescape(s: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut rest = s.as_bytes();
    while let Some((b, after)) = rest.split_first() {
        let hex = after.get(..2).and_then(|h| std::str::from_utf8(h).ok());
        match hex
            .and_then(|h| u8::from_str_radix(h, 16).ok())
            .filter(|_| *b == b'%')
        {
            Some(c) => {
                out.push(c);
                rest = &after[2..];
            }
            None => {
                out.push(*b);
                rest = after;
            }
        }
    }
    out
}
