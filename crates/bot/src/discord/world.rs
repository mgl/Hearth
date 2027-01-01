//! What the bot knows, as Discord tells it: groups are servers, people are
//! users, commands and presses are interactions.

use super::commands::{Commands, GROUP_ONLY};
use super::ids::{Ids, time_of};
use super::words::{Names, items, str_of};
use hearth_client::parts::MAX_OPTIONS;
use hearth_crypto::prims::random;
use hearth_proto::hex;
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, VecDeque};
use time::format_description::well_known::Rfc3339;
use tokio::sync::mpsc;

/// Messages and interactions kept, and events that wait for the program.
const KEPT: usize = 5_000;
const WAITING: usize = 1_000;

pub const ADMIN: u64 = 1 << 3;
const MANAGE_ROLES: u64 = 1 << 28;
/// Kick, ban, delete the messages of others.
const MODERATE: u64 = 1 << 1 | 1 << 2 | 1 << 13;
/// React, see, write, embed, attach, read what was written, name everyone, use
/// commands.
pub const ALL: u64 = 1 << 6 | 1 << 10 | 1 << 11 | 1 << 14 | 1 << 15 | 1 << 16 | 1 << 17 | 1 << 31;
/// For only one person to see.
pub const HIDDEN: u64 = 1 << 6;

pub type Event = (&'static str, Value);

/// A message, as Discord has it.
pub struct Kept {
    pub json: Value,
    /// As Hearth has them.
    reactions: Value,
}

/// What an interaction answers to.
#[derive(Clone)]
pub struct Act {
    /// The message of the command, or the act.
    pub to: String,
    /// The message that holds what was pressed; none for a command.
    pub on: Option<u64>,
    /// The address of the place, and that of who did it.
    pub place: String,
    pub who: String,
    /// What `@original` is.
    pub original: Option<u64>,
    /// Whether the first answer that comes late is for them alone.
    pub hidden: bool,
}

pub struct World {
    pub ids: RefCell<Ids>,
    /// `id` and `name`.
    pub bot: Value,
    pub groups: BTreeMap<String, Value>,
    people: HashMap<String, String>,
    pub messages: HashMap<u64, Kept>,
    order: VecDeque<u64>,
    pub acts: HashMap<String, Act>,
    act_order: VecDeque<String>,
    /// The forms that were shown, by who and name: what comes back has their
    /// shape.
    pub forms: HashMap<(String, String), Value>,
    pub commands: Commands,
    /// What takes the place of `/` in commands that the program did not declare.
    prefix: Option<String>,
    socket: Option<mpsc::UnboundedSender<Event>>,
    waiting: VecDeque<Event>,
}

impl World {
    pub fn new(ids: Ids, prefix: Option<String>, ready: &Value) -> Self {
        let mut world = Self {
            ids: RefCell::new(ids),
            bot: ready["bot"].clone(),
            groups: BTreeMap::new(),
            people: HashMap::new(),
            messages: HashMap::new(),
            order: VecDeque::new(),
            acts: HashMap::new(),
            act_order: VecDeque::new(),
            forms: HashMap::new(),
            commands: Commands::default(),
            prefix,
            socket: None,
            waiting: VecDeque::new(),
        };
        for g in items(&ready["groups"]) {
            world.groups.insert(str_of(&g["in"]).into(), g.clone());
        }
        world
    }

    /// The numbers of all there is.
    pub fn list(&self) -> String {
        let mut all = String::new();
        let mut add = |deep: &str, id: &Value, name: &Value| {
            all.push_str(&format!("{deep}{} {}\n", str_of(id), str_of(name)));
        };
        for g in self.groups.values() {
            add("", &self.guild(g, false)["id"], &g["name"]);
            for c in self.channels(g) {
                add("  # ", &c["id"], &c["name"]);
            }
            for r in self.roles(g) {
                add("  & ", &r["id"], &r["name"]);
            }
            for m in items(&g["members"]) {
                add("  @ ", &self.user(m)["id"], &m["name"]);
            }
        }
        all
    }

    // ------------------------------------------------------- the gateway

    fn dispatch(&mut self, name: &'static str, what: Value) {
        if let Some(socket) = &self.socket {
            let _ = socket.send((name, what));
        } else if self.waiting.len() < WAITING {
            self.waiting.push_back((name, what));
        }
    }

    /// The program is there: it is told who it is, then what it missed.
    pub fn connect(&mut self, to: mpsc::UnboundedSender<Event>, gateway: &str) {
        let guilds = (self.groups.keys())
            .map(|g| json!({ "id": self.text_id(g), "unavailable": true }))
            .collect::<Vec<_>>();
        let ready = json!({
            "v": 10,
            "user": self.me(),
            "guilds": guilds,
            "session_id": hex(&random::<16>()),
            "resume_gateway_url": gateway,
            "application": { "id": self.text_id(str_of(&self.bot["id"])), "flags": 0 },
            "shard": [0, 1],
        });
        let _ = to.send(("READY", ready));
        for g in self.groups.values() {
            let _ = to.send(("GUILD_CREATE", self.guild(g, true)));
        }
        for e in self.waiting.drain(..) {
            let _ = to.send(e);
        }
        self.socket = Some(to);
    }

    pub fn disconnect(&mut self, from: &mpsc::UnboundedSender<Event>) {
        if self.socket.as_ref().is_some_and(|s| s.same_channel(from)) {
            self.socket = None;
        }
    }

    // --------------------------------------------- things of Discord

    pub fn id(&self, address: &str) -> u64 {
        self.ids.borrow_mut().of(address)
    }

    pub fn text_id(&self, address: &str) -> String {
        self.id(address).to_string()
    }

    pub fn address(&self, n: u64) -> Option<String> {
        self.ids.borrow().address(n).map(Into::into)
    }

    fn user(&self, who: &Value) -> Value {
        let id = str_of(&who["id"]);
        json!({
            "id": self.text_id(id),
            "username": who["name"],
            "global_name": who["name"],
            "discriminator": "0",
            "avatar": null,
            "bot": id == str_of(&self.bot["id"]),
        })
    }

    pub fn me(&self) -> Value {
        self.user(&self.bot)
    }

    /// Someone by their address, as the bot last saw them.
    pub fn person(&self, id: &str) -> Value {
        let of_groups = || {
            let all = self.groups.values().flat_map(|g| items(&g["members"]));
            all.into_iter()
                .find(|m| m["id"] == id)
                .map(|m| m["name"].clone())
        };
        let name = self
            .people
            .get(id)
            .map(|n| n.as_str().into())
            .or_else(of_groups);
        self.user(&json!({ "id": id, "name": name.unwrap_or_else(|| "?".into()) }))
    }

    pub fn group_of(&self, place: &str) -> Option<&Value> {
        self.groups.get(place.split(['/', '#', '&']).next()?)
    }

    pub fn member_of<'a>(&self, group: &'a Value, id: &str) -> Option<&'a Value> {
        items(&group["members"]).find(|m| m["id"] == id)
    }

    fn admins(group: &Value) -> String {
        format!("{}&", str_of(&group["in"]))
    }

    fn role_of_bot(group: &Value) -> String {
        format!("{}&&", str_of(&group["in"]))
    }

    pub fn role(group: &Value, name: &str) -> String {
        format!("{}&{name}", str_of(&group["in"]))
    }

    pub fn permissions(&self, group: &Value, member: &Value) -> u64 {
        if member["admin"] == true {
            return ALL | ADMIN;
        }
        if member["id"] != self.bot["id"] {
            return ALL;
        }
        let moderate = if group["moderates"] == true {
            MODERATE
        } else {
            0
        };
        let gives = items(&group["gives"]).next().map_or(0, |_| MANAGE_ROLES);
        ALL | moderate | gives
    }

    pub fn member(&self, group: &Value, m: &Value) -> Value {
        let mut roles: Vec<_> = (items(&m["roles"]))
            .map(|r| self.text_id(&Self::role(group, str_of(r))))
            .collect();
        if m["admin"] == true {
            roles.push(self.text_id(&Self::admins(group)));
        }
        if m["id"] == self.bot["id"] {
            roles.push(self.text_id(&Self::role_of_bot(group)));
        }
        json!({
            "user": self.user(m),
            "nick": null,
            "avatar": null,
            "roles": roles,
            "joined_at": "2015-01-01T00:00:00+00:00",
            "premium_since": null,
            "deaf": false,
            "mute": false,
            "flags": 0,
            "pending": false,
            "permissions": self.permissions(group, m).to_string(),
        })
    }

    pub fn roles(&self, group: &Value) -> Vec<Value> {
        let everyone = (str_of(&group["in"]).to_string(), "@everyone", ALL);
        let named = items(&group["roles"]).map(|r| (Self::role(group, str_of(r)), str_of(r), 0));
        let bot = json!({ "id": self.bot["id"] });
        let bot = (
            Self::role_of_bot(group),
            str_of(&self.bot["name"]),
            self.permissions(group, &bot),
        );
        let admins = (Self::admins(group), "Administrator", ALL | ADMIN);
        let all = [everyone].into_iter().chain(named).chain([bot, admins]);
        all.enumerate()
            .map(|(i, (address, name, permissions))| {
                json!({
                    "id": self.text_id(&address),
                    "name": name,
                    "permissions": permissions.to_string(),
                    "position": i,
                    "color": 0,
                    "colors": { "primary_color": 0, "secondary_color": null, "tertiary_color": null },
                    "hoist": false,
                    "icon": null,
                    "unicode_emoji": null,
                    "managed": name == str_of(&self.bot["name"]),
                    "mentionable": true,
                    "flags": 0,
                })
            })
            .collect()
    }

    pub fn channels(&self, group: &Value) -> Vec<Value> {
        let all = items(&group["channels"]).enumerate();
        all.map(|(i, c)| {
            json!({
                "id": self.text_id(str_of(&c["in"])),
                "type": 0,
                "guild_id": self.text_id(str_of(&group["in"])),
                "name": c["name"],
                "position": i,
                "permission_overwrites": [],
                "nsfw": false,
                "topic": null,
                "last_message_id": null,
                "parent_id": null,
                "rate_limit_per_user": 0,
            })
        })
        .collect()
    }

    /// By its address.
    pub fn channel(&self, place: &str) -> Option<Value> {
        if let Some(who) = place.strip_prefix("person:") {
            return Some(json!({
                "id": self.text_id(place),
                "type": 1,
                "last_message_id": null,
                "recipients": [self.person(who)],
            }));
        }
        let id = self.text_id(place);
        let all = self.channels(self.group_of(place)?);
        all.into_iter().find(|c| c["id"] == *id)
    }

    /// `whole`: with who and what is there, as it is told once.
    pub fn guild(&self, g: &Value, whole: bool) -> Value {
        let place = str_of(&g["in"]);
        let owner = items(&g["members"]).find(|m| m["admin"] == true);
        let first = items(&g["channels"]).next();
        let members = items(&g["members"]).count();
        let mut made = json!({
            "id": self.text_id(place),
            "name": g["name"],
            "icon": null,
            "splash": null,
            "discovery_splash": null,
            "owner_id": owner.map_or("0".into(), |o| self.text_id(str_of(&o["id"]))),
            "afk_channel_id": null,
            "afk_timeout": 300,
            "verification_level": 0,
            "default_message_notifications": 0,
            "explicit_content_filter": 0,
            "roles": self.roles(g),
            "emojis": [],
            "stickers": [],
            "features": [],
            "mfa_level": 0,
            "application_id": null,
            "system_channel_id": first.map(|c| self.text_id(str_of(&c["in"]))),
            "system_channel_flags": 0,
            "rules_channel_id": null,
            "public_updates_channel_id": null,
            "vanity_url_code": null,
            "description": null,
            "banner": null,
            "premium_tier": 0,
            "premium_subscription_count": 0,
            "premium_progress_bar_enabled": false,
            "preferred_locale": "en-US",
            "nsfw_level": 0,
            "approximate_member_count": members,
        });
        if whole {
            let all = items(&g["members"]).map(|m| self.member(g, m));
            made["members"] = all.collect();
            made["channels"] = self.channels(g).into();
            made["member_count"] = members.into();
            made["joined_at"] = "2015-01-01T00:00:00+00:00".into();
            made["large"] = false.into();
            made["unavailable"] = false.into();
            for none in [
                "voice_states",
                "threads",
                "presences",
                "stage_instances",
                "guild_scheduled_events",
                "soundboard_sounds",
            ] {
                made[none] = json!([]);
            }
        }
        made
    }

    // --------------------------------------------------------- messages

    /// Keep a message: the program may come back to it.
    fn keep(&mut self, n: u64, json: Value, reactions: Value) {
        if self.messages.insert(n, Kept { json, reactions }).is_none() {
            self.order.push_back(n);
        }
        if self.order.len() > KEPT
            && let Some(old) = self.order.pop_front()
        {
            self.messages.remove(&old);
        }
    }

    /// The last messages of a place, from the newest.
    pub fn written_in(&self, channel: u64) -> Vec<&Value> {
        let channel = channel.to_string();
        let all = self.messages.values().map(|k| &k.json);
        let mut all: Vec<_> = all.filter(|m| m["channel_id"] == *channel).collect();
        all.sort_by_key(|m| std::cmp::Reverse(super::words::number(&m["id"])));
        all
    }

    fn blank(&self, n: u64, place: &str, author: Value) -> Value {
        let guild = self.group_of(place).map(|g| self.text_id(str_of(&g["in"])));
        let mut made = json!({
            "id": n.to_string(),
            "channel_id": self.text_id(place),
            "author": author,
            "content": "",
            "timestamp": iso(time_of(n)),
            "edited_timestamp": null,
            "tts": false,
            "mention_everyone": false,
            "mentions": [],
            "mention_roles": [],
            "attachments": [],
            "embeds": [],
            "components": [],
            "pinned": false,
            "type": 0,
            "flags": 0,
        });
        if let Some(guild) = guild {
            made["guild_id"] = guild.into();
        }
        made
    }

    /// What the bot wrote: `address` is where Hearth has it, if it is there.
    pub fn wrote(
        &mut self,
        address: Option<&str>,
        place: &str,
        body: &Value,
        to: Option<u64>,
    ) -> Value {
        let now = std::time::SystemTime::UNIX_EPOCH.elapsed();
        let now = now.map_or(0, |t| t.as_millis() as u64);
        let none = || format!("none:{}", hex(&random::<8>()));
        let (address, there) = (address.map_or_else(none, Into::into), address.is_some());
        let n = self.ids.borrow_mut().message(&address, now, there);
        let mut made = self.blank(n, place, self.me());
        lay(&mut made, body);
        if let Some(to) = to {
            made["type"] = 19.into();
            self.refer(&mut made, to);
        }
        if there {
            self.keep(n, made.clone(), json!([]));
            let mut told = made.clone();
            if let Some(g) = self.group_of(place)
                && let Some(m) = self.member_of(g, str_of(&self.bot["id"]))
            {
                told["member"] = self.member(g, m);
            }
            self.dispatch("MESSAGE_CREATE", told);
        } else {
            made["flags"] = HIDDEN.into();
        }
        made
    }

    /// What the bot changed in one of its messages.
    pub fn changed(&mut self, n: u64, place: &str, body: &Value) -> Value {
        let blank = self.blank(n, place, self.me());
        let kept = self.messages.remove(&n);
        let (mut made, reactions) = kept.map_or((blank, Value::Null), |k| (k.json, k.reactions));
        lay(&mut made, body);
        let now = std::time::SystemTime::UNIX_EPOCH.elapsed();
        made["edited_timestamp"] = iso(now.map_or(0, |t| t.as_millis() as u64)).into();
        // it is still in the order, if it was
        if self.order.contains(&n) {
            let json = made.clone();
            self.messages.insert(n, Kept { json, reactions });
        } else {
            self.keep(n, made.clone(), reactions);
        }
        self.dispatch("MESSAGE_UPDATE", made.clone());
        made
    }

    fn refer(&self, message: &mut Value, to: u64) {
        let mut reference = json!({
            "type": 0,
            "message_id": to.to_string(),
            "channel_id": message["channel_id"],
        });
        if let Some(g) = message.get("guild_id") {
            reference["guild_id"] = g.clone();
        }
        message["message_reference"] = reference;
        message["referenced_message"] = self
            .messages
            .get(&to)
            .map_or(Value::Null, |k| k.json.clone());
    }

    /// A message that someone wrote, and its number.
    fn heard(&mut self, e: &Value, text: &str) -> (u64, Value) {
        let (address, place) = (str_of(&e["message"]), str_of(&e["in"]));
        let time = e["time"].as_u64().unwrap_or(0);
        let n = self.ids.borrow_mut().message(address, time, false);
        let mut made = self.blank(n, place, self.user(&e["from"]));
        let group = self.group_of(place);
        let alone = [self.bot.clone()];
        let people: Vec<&Value> = match group {
            Some(g) => items(&g["members"]).collect(),
            None => alone.iter().collect(),
        };
        let (text, named) = self.numbered(text, &people);
        made["content"] = text.into();
        made["mentions"] = (named.iter())
            .map(|m| {
                let mut user = self.user(m);
                if let Some(g) = group {
                    user["member"] = self.member(g, m);
                }
                user
            })
            .collect();
        made["mention_everyone"] = (!hearth_client::mentions::mentions(
            str_of(&e["text"]),
            hearth_client::mentions::EVERYONE,
        )
        .is_empty())
        .into();
        if let Some(to) = e["reply_to"].as_str() {
            // its date is not told
            let to = self.ids.borrow_mut().message(to, time, false);
            made["type"] = 19.into();
            self.refer(&mut made, to);
        }
        if let Some(name) = e["file"]["name"].as_str() {
            let base = &self.commands.files;
            let safe: String = (name.chars())
                .map(|c| {
                    if c.is_ascii_alphanumeric() || ".-_".contains(c) {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();
            let url = format!("{base}/{n}/{safe}");
            made["attachments"] = json!([{
                "id": self.text_id(&format!("file:{address}")),
                "filename": name,
                "content_type": e["file"]["mime"],
                "size": e["file"]["size"],
                "url": url,
                "proxy_url": url,
            }]);
        }
        (n, made)
    }

    /// `@Ann` as `<@1>`, and who is named.
    fn numbered<'a>(&self, text: &str, people: &[&'a Value]) -> (String, Vec<&'a Value>) {
        let mut found = Vec::new();
        let people = if text.contains('@') { people } else { &[] };
        for p in people {
            let named = hearth_client::mentions::mentions(text, str_of(&p["name"]));
            found.extend(named.into_iter().map(|at| (at, *p)));
        }
        // "Ann Lee" rather than "Ann"
        found.sort_by_key(|(at, _)| (at.start, std::cmp::Reverse(at.end)));
        let (mut out, mut from, mut named) = (String::new(), 0, Vec::<&Value>::new());
        for (at, p) in found {
            if at.start < from {
                continue;
            }
            out.push_str(&text[from..at.start]);
            out.push_str(&format!("<@{}>", self.text_id(str_of(&p["id"]))));
            from = at.end;
            if !named.iter().any(|n| n["id"] == p["id"]) {
                named.push(p);
            }
        }
        out.push_str(&text[from..]);
        (out, named)
    }

    // ------------------------------------------------- what happens

    /// An event of `hearth-bot`. Gives what to ask it, if that is not for the
    /// program.
    pub fn told(&mut self, e: &Value) -> Option<Value> {
        if let (Some(id), Some(name)) = (e["from"]["id"].as_str(), e["from"]["name"].as_str()) {
            self.people.insert(id.into(), name.into());
        }
        match str_of(&e["event"]) {
            "message" if e["mine"] != true => return self.message(e),
            "changed" => self.message_changed(e),
            "deleted" => {
                let n = self.ids.borrow().known(str_of(&e["message"]))?;
                let m = self.messages.remove(&n)?.json;
                self.order.retain(|o| *o != n);
                let mut told = json!({ "id": m["id"], "channel_id": m["channel_id"] });
                if let Some(g) = m.get("guild_id") {
                    told["guild_id"] = g.clone();
                }
                self.dispatch("MESSAGE_DELETE", told);
            }
            "act" => self.act(e),
            "group" => self.group(e),
            "left" => {
                let g = self.groups.remove(str_of(&e["group"]))?;
                let id = self.text_id(str_of(&g["in"]));
                self.dispatch("GUILD_DELETE", json!({ "id": id }));
            }
            what @ ("joined" | "member" | "gone") => {
                let mut group = self.groups.remove(str_of(&e["group"]))?;
                let who = if what == "gone" {
                    &e["who"]
                } else {
                    &e["member"]
                };
                let all = group["members"].as_array_mut()?;
                all.retain(|m| m["id"] != who["id"]);
                let name = match what {
                    "gone" => "GUILD_MEMBER_REMOVE",
                    _ => {
                        all.push(who.clone());
                        ["GUILD_MEMBER_UPDATE", "GUILD_MEMBER_ADD"][usize::from(what == "joined")]
                    }
                };
                let mut told = self.member(&group, who);
                told["guild_id"] = self.text_id(str_of(&group["in"])).into();
                self.groups.insert(str_of(&group["in"]).into(), group);
                self.dispatch(name, told);
            }
            _ => {}
        }
        None
    }

    fn group(&mut self, new: &Value) {
        let place = str_of(&new["in"]);
        let Some(old) = self.groups.insert(place.into(), new.clone()) else {
            let told = self.guild(new, true);
            return self.dispatch("GUILD_CREATE", told);
        };
        let guild = self.text_id(place);
        self.dispatch("GUILD_UPDATE", self.guild(new, false));
        let (before, now) = (self.channels(&old), self.channels(new));
        for (name, c) in differences(
            &before,
            &now,
            ["CHANNEL_CREATE", "CHANNEL_UPDATE", "CHANNEL_DELETE"],
        ) {
            self.dispatch(name, c);
        }
        let (before, now) = (self.roles(&old), self.roles(new));
        for (name, r) in differences(
            &before,
            &now,
            [
                "GUILD_ROLE_CREATE",
                "GUILD_ROLE_UPDATE",
                "GUILD_ROLE_DELETE",
            ],
        ) {
            let told = match name {
                "GUILD_ROLE_DELETE" => json!({ "guild_id": guild, "role_id": r["id"] }),
                _ => json!({ "guild_id": guild, "role": r }),
            };
            self.dispatch(name, told);
        }
    }

    fn message(&mut self, e: &Value) -> Option<Value> {
        let command = &e["command"];
        let known = command["name"].as_str().and_then(|n| self.commands.find(n));
        if let Some(known) = known.cloned() {
            let say = |text: &str| Some(json!({ "do": "reply", "to": e["message"], "text": text }));
            if let Some(how) = command["wrong"].as_str() {
                return say(how);
            }
            let place = str_of(&e["in"]);
            let group = self.group_of(place);
            let member =
                group.and_then(|g| Some((g, self.member_of(g, str_of(&e["from"]["id"]))?)));
            let may = member.map_or(ALL, |(g, m)| self.permissions(g, m));
            if !known.allows(may) {
                return say("Only administrators can use this command.");
            }
            if known.group_only && group.is_none() {
                return say(GROUP_ONLY);
            }
            let people: Vec<Value> = command["options"]
                .as_object()
                .into_iter()
                .flat_map(Map::values)
                .filter(|v| v.is_object())
                .cloned()
                .collect();
            // the answers name it
            let time = e["time"].as_u64().unwrap_or(0);
            let address = str_of(&e["message"]);
            self.ids.borrow_mut().message(address, time, false);
            let mut data = match known.data(&command["options"], self, place) {
                Ok(data) => data,
                Err(why) => return say(&why),
            };
            let ids = people.iter().map(|p| str_of(&p["id"]).to_string());
            data["resolved"] = self.resolved(place, &ids.collect::<Vec<_>>(), &data);
            let act = Act {
                to: str_of(&e["message"]).into(),
                on: None,
                place: place.into(),
                who: str_of(&e["from"]["id"]).into(),
                original: None,
                hidden: false,
            };
            self.interaction(2, act, data, None);
            return None;
        }
        let text = str_of(&e["text"]);
        let text = match &self.prefix {
            Some(prefix) if command.is_object() => {
                let args = str_of(&command["args"]);
                format!("{prefix}{} {args}", str_of(&command["name"]))
                    .trim()
                    .to_string()
            }
            _ => text.to_string(),
        };
        let (n, made) = self.heard(e, &text);
        self.keep(n, made.clone(), e["reactions"].clone());
        let place = str_of(&e["in"]);
        let mut told = made;
        if let Some(g) = self.group_of(place)
            && let Some(m) = self.member_of(g, str_of(&e["from"]["id"]))
        {
            told["member"] = self.member(g, m);
        }
        self.dispatch("MESSAGE_CREATE", told);
        None
    }

    fn message_changed(&mut self, e: &Value) {
        let (n, mut made) = self.heard(e, str_of(&e["text"]));
        let before = self.messages.get(&n);
        let old = before.map_or(json!([]), |k| k.reactions.clone());
        let same = before.is_some_and(|k| k.json["content"] == made["content"]);
        if e["mine"] == true {
            // what it says is what the program had it say
            if let Some(k) = before {
                made = k.json.clone();
            }
        } else if !same {
            made["edited_timestamp"] = iso(time_of(n)).into();
            self.dispatch("MESSAGE_UPDATE", made.clone());
        }
        self.keep(n, made.clone(), e["reactions"].clone());
        let place = str_of(&e["in"]);
        let pairs = |all: &Value| -> Vec<(String, Value)> {
            let of = |r: &Value| {
                let emoji = str_of(&r["emoji"]).to_string();
                let by = items(&r["by"]).cloned().collect::<Vec<_>>();
                by.into_iter().map(move |p| (emoji.clone(), p))
            };
            items(all).flat_map(of).collect()
        };
        let (old, new) = (pairs(&old), pairs(&e["reactions"]));
        let missing = |from: &[(String, Value)], r: &(String, Value)| {
            !from.iter().any(|o| o.0 == r.0 && o.1["id"] == r.1["id"])
        };
        let gone = old.iter().filter(|r| missing(&new, r));
        let come = new.iter().filter(|r| missing(&old, r));
        let all = gone
            .map(|r| ("MESSAGE_REACTION_REMOVE", r))
            .chain(come.map(|r| ("MESSAGE_REACTION_ADD", r)));
        for (name, (emoji, who)) in all {
            let mut told = json!({
                "user_id": self.text_id(str_of(&who["id"])),
                "channel_id": made["channel_id"],
                "message_id": made["id"],
                "message_author_id": made["author"]["id"],
                "emoji": { "id": null, "name": emoji },
                "burst": false,
                "type": 0,
            });
            if let Some(g) = self.group_of(place) {
                told["guild_id"] = self.text_id(str_of(&g["in"])).into();
                if let Some(m) = self.member_of(g, str_of(&who["id"])) {
                    told["member"] = self.member(g, m);
                }
            }
            self.dispatch(name, told);
        }
    }

    // ---------------------------------------------------- interactions

    fn act(&mut self, e: &Value) {
        let (place, who) = (str_of(&e["in"]), str_of(&e["from"]["id"]));
        let n = self
            .ids
            .borrow_mut()
            .message(str_of(&e["message"]), 0, false);
        let blank = self.blank(n, place, self.me());
        let message = self.messages.get(&n).map_or(blank, |k| k.json.clone());
        let name = str_of(&e["name"]);
        let act = Act {
            to: str_of(&e["act"]).into(),
            on: Some(n),
            place: place.into(),
            who: who.into(),
            original: Some(n),
            hidden: false,
        };
        if let Some(answers) = e["answers"].as_object() {
            let form = self.forms.remove(&(who.into(), name.into()));
            let rows = |_| -> Value {
                let all = answers.iter().map(|(name, value)| {
                    json!({ "type": 1, "components": [{"type": 4, "custom_id": name, "value": value}] })
                });
                all.collect()
            };
            let components = form.map_or_else(|| rows(()), |f| filled(&f["components"], answers));
            let data = json!({ "custom_id": name, "components": components });
            return self.interaction(5, act, data, Some(message));
        }
        let menu = e["values"].is_array();
        let kind = find(&message["components"], name).and_then(|c| c["type"].as_u64());
        let kind = kind.unwrap_or(if menu { 3 } else { 2 });
        let mut data = json!({ "custom_id": name, "component_type": kind });
        if menu {
            data["values"] = e["values"].clone();
            let mut people = Vec::new();
            if kind != 3 {
                let all = items(&e["values"]).filter_map(super::words::number);
                people.extend(all.filter_map(|n| self.address(n)));
            }
            if kind != 3 {
                data["resolved"] = self.resolved(place, &people, &Value::Null);
            }
        }
        self.interaction(3, act, data, Some(message));
    }

    /// The people, roles and channels that an interaction names.
    fn resolved(&self, place: &str, addresses: &[String], data: &Value) -> Value {
        let mut all = json!({ "users": {}, "members": {}, "roles": {}, "channels": {} });
        let group = self.group_of(place);
        let mut addresses = addresses.to_vec();
        addresses.extend(super::commands::named(data).filter_map(|n| self.address(n)));
        for a in &addresses {
            let id = self.text_id(a);
            if a.contains('/') {
                let channel = self.channel(a).map(|mut c| {
                    c["permissions"] = ALL.to_string().into();
                    c
                });
                all["channels"][&id] = channel.into();
            } else if a.starts_with("group:") {
                let roles = group.map(|g| self.roles(g)).unwrap_or_default();
                all["roles"][&id] = roles.into_iter().find(|r| r["id"] == *id).into();
            } else {
                all["users"][&id] = self.person(a);
                if let Some(g) = group
                    && let Some(m) = self.member_of(g, a)
                {
                    all["members"][&id] = self.member(g, m);
                }
            }
        }
        all
    }

    fn interaction(&mut self, kind: u64, act: Act, data: Value, message: Option<Value>) {
        let token = hex(&random::<16>());
        let id = self.text_id(&format!("act:{token}"));
        let mut told = json!({
            "id": id,
            "application_id": self.text_id(str_of(&self.bot["id"])),
            "type": kind,
            "token": token,
            "version": 1,
            "data": data,
            "channel_id": self.text_id(&act.place),
            "channel": self.channel(&act.place),
            "locale": "en-US",
            "app_permissions": ALL.to_string(),
            "entitlements": [],
            "attachment_size_limit": super::api::MAX_BODY,
            "authorizing_integration_owners": {},
            "context": 1,
        });
        match self.group_of(&act.place) {
            Some(g) => {
                let id = self.text_id(str_of(&g["in"]));
                let who = self.member_of(g, &act.who).cloned();
                let who = who
                    .unwrap_or_else(|| json!({ "id": act.who, "name": self.people.get(&act.who) }));
                let bot = json!({ "id": self.bot["id"] });
                told["member"] = self.member(g, &who);
                told["guild"] = json!({ "id": id, "locale": "en-US", "features": [] });
                told["guild_locale"] = "en-US".into();
                told["app_permissions"] = self.permissions(g, &bot).to_string().into();
                told["authorizing_integration_owners"] = json!({ "0": id });
                told["guild_id"] = id.into();
                told["context"] = 0.into();
            }
            None => told["user"] = self.person(&act.who),
        }
        if let Some(message) = message {
            told["message"] = message;
        }
        self.acts.insert(token.clone(), act);
        self.act_order.push_back(token);
        if self.act_order.len() > KEPT
            && let Some(old) = self.act_order.pop_front()
        {
            self.acts.remove(&old);
        }
        self.dispatch("INTERACTION_CREATE", told);
    }
}

/// What the program sees of the place where it writes.
pub struct Here<'a> {
    pub world: &'a World,
    pub place: &'a str,
}

impl Names for Here<'_> {
    fn named(&self, sign: &str, n: u64) -> Option<String> {
        let address = self.world.address(n)?;
        match sign {
            "@" => Some(format!(
                "@{}",
                str_of(&self.world.person(&address)["username"])
            )),
            "@&" => match address.split_once('&') {
                Some((_, "")) => Some("@Administrator".into()),
                Some((_, name)) => Some(format!("@{name}")),
                None => Some("@everyone".into()),
            },
            "#" => Some(format!("#{}", address.split_once('/')?.1)),
            _ => None,
        }
    }

    fn choices(&self, kind: u64) -> Vec<Value> {
        let alone = || {
            let who = self.place.strip_prefix("person:").unwrap_or_default();
            let name = &self.world.person(who)["username"];
            json!({ "members": [{ "id": who, "name": name }, self.world.bot] })
        };
        let g = self.world.group_of(self.place);
        let g = g.cloned().unwrap_or_else(alone);
        let mut all = Vec::new();
        let mut add = |address: String, name: &Value| {
            all.push(json!({ "value": self.world.text_id(&address), "label": name }));
        };
        if matches!(kind, 5 | 7) {
            for m in items(&g["members"]) {
                add(str_of(&m["id"]).into(), &m["name"]);
            }
        }
        if matches!(kind, 6 | 7) {
            for r in items(&g["roles"]) {
                add(World::role(&g, str_of(r)), r);
            }
        }
        if kind == 8 {
            for c in items(&g["channels"]) {
                add(str_of(&c["in"]).into(), &c["name"]);
            }
        }
        if all.len() > MAX_OPTIONS {
            tracing::warn!(
                "a menu has {} choices: it shows the first {MAX_OPTIONS}",
                all.len()
            );
            all.truncate(MAX_OPTIONS);
        }
        all
    }
}

/// Put what a program gave over what a message has.
fn lay(message: &mut Value, body: &Value) {
    for part in ["content", "embeds", "components"] {
        match body.get(part) {
            None => {}
            Some(Value::Null) => {
                message[part] = if part == "content" {
                    "".into()
                } else {
                    json!([])
                }
            }
            Some(new) => message[part] = new.clone(),
        }
    }
    if let Some(all) = message["embeds"].as_array_mut() {
        for e in all {
            e["type"] = "rich".into();
        }
    }
    if let Some(flags) = body["flags"].as_u64() {
        message["flags"] = flags.into();
    }
}

/// The component of this name, wherever it is.
pub fn find<'a>(all: &'a Value, name: &str) -> Option<&'a Value> {
    items(all).find_map(|c| {
        if c["custom_id"] == name {
            return Some(c);
        }
        let inside = [&c["accessory"], &c["component"]];
        let inside = inside.into_iter().find(|i| i["custom_id"] == name);
        inside.or_else(|| find(&c["components"], name))
    })
}

/// A form with its answers.
fn filled(all: &Value, answers: &Map<String, Value>) -> Value {
    let fill = |c: &Value| {
        let mut made = json!({ "type": c["type"], "id": c["id"].as_u64().unwrap_or(0) });
        if let Some(name) = c["custom_id"].as_str() {
            let answer = answers.get(name).cloned().unwrap_or_else(|| "".into());
            made["custom_id"] = name.into();
            if c["type"] == 3 {
                // asked as a text
                let chosen = items(&c["options"]).find(|o| {
                    [&o["label"], &o["value"]]
                        .map(|v| str_of(v).eq_ignore_ascii_case(str_of(&answer)))
                        .contains(&true)
                });
                made["values"] = chosen.map(|o| o["value"].clone()).into_iter().collect();
            } else {
                made["value"] = answer;
            }
        }
        if c["components"].is_array() {
            made["components"] = filled(&c["components"], answers);
        }
        if c["component"].is_object() {
            made["component"] = filled(&json!([c["component"]]), answers)[0].clone();
        }
        made
    };
    items(all).map(fill).collect()
}

/// What to tell of each thing that is new, changed or gone.
fn differences(before: &[Value], now: &[Value], names: [&'static str; 3]) -> Vec<Event> {
    let of = |all: &[Value], one: &Value| all.iter().find(|o| o["id"] == one["id"]).cloned();
    let mut all = Vec::new();
    for one in now {
        match of(before, one) {
            None => all.push((names[0], one.clone())),
            Some(old) if old != *one => all.push((names[1], one.clone())),
            Some(_) => {}
        }
    }
    let gone = before.iter().filter(|o| of(now, o).is_none());
    all.extend(gone.map(|o| (names[2], o.clone())));
    all
}

fn iso(ms: u64) -> String {
    let t = time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000);
    let text = t.ok().and_then(|t| t.format(&Rfc3339).ok());
    text.unwrap_or_else(|| "2015-01-01T00:00:00Z".into())
        .replace('Z', "+00:00")
}
