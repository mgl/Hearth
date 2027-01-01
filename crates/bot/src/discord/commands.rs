//! Slash commands. Hearth has no subcommands: `/role give` is `/role-give`.

use super::words::{items, number, str_of};
use super::world::{ADMIN, ALL, World};
use serde_json::{Map, Value, json};

/// Commands of a bot, at most.
const MOST: usize = 50;
pub const GROUP_ONLY: &str = "This command is for groups.";

#[derive(Default)]
pub struct Commands {
    /// As the program declared them, with their scope: everywhere, or a server.
    declared: Vec<(String, Value)>,
    known: Vec<Command>,
    /// Where the files of messages are, which is asked here to be told.
    pub files: String,
}

#[derive(Clone)]
pub struct Command {
    /// The one it comes from.
    whole: Value,
    /// The names inside that one.
    path: Vec<(String, u64)>,
    pub name: String,
    about: String,
    options: Vec<Opt>,
    /// Who may use it: with one of these rights.
    needs: Option<u64>,
    pub group_only: bool,
}

#[derive(Clone)]
struct Opt {
    /// As Discord has it, and as Hearth does.
    of: Value,
    name: String,
    choices: Vec<String>,
}

impl Commands {
    pub fn all(&self, scope: &str) -> Vec<&Value> {
        let here = self.declared.iter().filter(|(s, _)| s == scope);
        here.map(|(_, c)| c).collect()
    }

    /// Replace all those of `scope`, or add one in the place of its namesake.
    pub fn declare(&mut self, scope: &str, mut new: Vec<Value>, all: bool) {
        for c in &mut new {
            if c["type"].is_null() {
                c["type"] = 1.into();
            }
        }
        self.declared.retain(|(s, c)| {
            s != scope
                || !all
                    && !new
                        .iter()
                        .any(|n| n["name"] == c["name"] && n["type"] == c["type"])
        });
        self.declared
            .extend(new.into_iter().map(|c| (scope.into(), c)));
        self.read();
    }

    pub fn remove(&mut self, id: &str) {
        self.declared.retain(|(_, c)| c["id"] != id);
        self.read();
    }

    fn read(&mut self) {
        self.known.clear();
        let mut left = 0;
        for (_, c) in &self.declared {
            if c["type"] != 1 {
                left += 1;
                continue;
            }
            let mut all = Vec::new();
            flatten(c, c, Vec::new(), &mut all);
            for c in all {
                if self.known.iter().any(|k| k.name == c.name) {
                    continue;
                }
                if self.known.len() == MOST {
                    left += 1;
                } else {
                    self.known.push(c);
                }
            }
        }
        if left > 0 {
            tracing::warn!(
                "{left} commands are left out: those of menus, or after the first {MOST}"
            );
        }
    }

    pub fn find(&self, name: &str) -> Option<&Command> {
        self.known
            .iter()
            .find(|c| c.name.eq_ignore_ascii_case(name))
    }

    /// For `hearth-bot`.
    pub fn told(&self) -> Value {
        let all = self.known.iter().map(|c| {
            let options = c.options.iter().map(|o| {
                let mut made = json!({
                    "name": o.name,
                    "about": short(str_of(&o.of["description"])),
                    "required": o.of["required"] == true,
                    "kind": o.kind(),
                });
                if !o.choices.is_empty() {
                    made["choices"] = o.choices.clone().into();
                }
                made
            });
            json!({ "name": c.name, "about": short(&c.about), "options": options.collect::<Vec<_>>() })
        });
        json!({ "do": "commands", "commands": all.collect::<Vec<_>>() })
    }
}

fn short(s: &str) -> String {
    s.chars().take(100).collect()
}

fn flatten(whole: &Value, at: &Value, path: Vec<(String, u64)>, all: &mut Vec<Command>) {
    let inside = |o: &&Value| matches!(o["type"].as_u64(), Some(1 | 2));
    let mut any = false;
    for o in items(&at["options"]).filter(inside) {
        any = true;
        let mut path = path.clone();
        path.push((str_of(&o["name"]).into(), o["type"].as_u64().unwrap_or(1)));
        flatten(whole, o, path, all);
    }
    if any {
        return;
    }
    let names = [str_of(&whole["name"])]
        .into_iter()
        .chain(path.iter().map(|(n, _)| n.as_str()));
    let name = word(&names.collect::<Vec<_>>().join("-"));
    let mut options: Vec<Opt> = Vec::new();
    for (i, o) in items(&at["options"]).take(10).enumerate() {
        let mut name = word(str_of(&o["name"]));
        if name.is_empty() || options.iter().any(|o| o.name == name) {
            name = format!("option-{}", i + 1);
        }
        let mut choices: Vec<String> = match o["type"].as_u64() {
            Some(5) => vec!["yes".into(), "no".into()],
            _ => items(&o["choices"])
                .map(|c| word(str_of(&c["name"])))
                .collect(),
        };
        let twice = |i: usize, c: &String| c.is_empty() || choices[..i].contains(c);
        if choices.iter().enumerate().any(|(i, c)| twice(i, c)) {
            choices = (1..=choices.len()).map(|n| n.to_string()).collect();
        }
        options.push(Opt {
            of: o.clone(),
            name,
            choices,
        });
    }
    if name.is_empty() {
        tracing::warn!("a command is left out: its name has no letter from a to z");
        return;
    }
    let contexts = &whole["contexts"];
    let anywhere = contexts.is_null() || items(contexts).any(|c| *c != 0);
    all.push(Command {
        whole: whole.clone(),
        about: str_of(&at["description"]).into(),
        needs: number(&whole["default_member_permissions"]),
        group_only: whole["dm_permission"] == false || !anywhere,
        path,
        name,
        options,
    });
}

/// What Hearth takes as the name of a command, an option or a choice.
fn word(s: &str) -> String {
    let mut out = String::new();
    for c in s.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
        if out.len() == 32 {
            break;
        }
    }
    out.trim_end_matches('-').into()
}

impl Opt {
    fn kind(&self) -> &'static str {
        match self.of["type"].as_u64() {
            _ if !self.choices.is_empty() => "choice",
            Some(4) => "number",
            Some(6 | 9) => "person",
            _ => "text",
        }
    }

    /// What the program is given for it.
    fn value(&self, given: &Value, world: &World, place: &str) -> Result<Value, String> {
        let text = str_of(given);
        if !self.choices.is_empty() {
            let chosen = self
                .choices
                .iter()
                .position(|c| c.eq_ignore_ascii_case(text));
            let at = chosen.ok_or("not one of the choices")?;
            return Ok(match self.of["type"] == 5 {
                true => (at == 0).into(),
                false => self.of["choices"][at]["value"].clone(),
            });
        }
        let group = world.group_of(place);
        let bounds = |n: f64, unit: &str| {
            let (min, max) = (
                &self.of[format!("min_{unit}")],
                &self.of[format!("max_{unit}")],
            );
            if min.as_f64().is_some_and(|m| n < m) || max.as_f64().is_some_and(|m| n > m) {
                let or = |v: &Value, none: &str| {
                    if v.is_null() {
                        none.into()
                    } else {
                        v.to_string()
                    }
                };
                return Err(format!(
                    "{}: from {} to {}",
                    self.name,
                    or(min, "any"),
                    or(max, "any")
                ));
            }
            Ok(())
        };
        let named = |sign| text.trim_start_matches(sign);
        Ok(match self.of["type"].as_u64() {
            Some(4) => {
                bounds(given.as_i64().unwrap_or(0) as f64, "value")?;
                given.clone()
            }
            Some(6 | 9) => world.text_id(str_of(&given["id"])).into(),
            Some(7) => {
                let all = group.into_iter().flat_map(|g| items(&g["channels"]));
                let mut all = all.filter(|c| str_of(&c["name"]).eq_ignore_ascii_case(named('#')));
                let channel = all
                    .next()
                    .ok_or(format!("{}: no such channel", self.name))?;
                world.text_id(str_of(&channel["in"])).into()
            }
            Some(8) => {
                let role = group.and_then(|g| {
                    let mut all = items(&g["roles"]).map(str_of);
                    let role = all.find(|r| r.eq_ignore_ascii_case(named('@')))?;
                    Some(World::role(g, role))
                });
                world
                    .text_id(&role.ok_or(format!("{}: no such role", self.name))?)
                    .into()
            }
            Some(10) => {
                let n = text.replace(',', ".").parse::<f64>();
                let n = n.map_err(|_| format!("{}: a number is expected", self.name))?;
                bounds(n, "value")?;
                n.into()
            }
            Some(11) => return Err("Hearth has no command that takes a file.".into()),
            _ => {
                bounds(text.chars().count() as f64, "length")?;
                text.into()
            }
        })
    }
}

impl Command {
    pub fn allows(&self, rights: u64) -> bool {
        self.needs.is_none_or(|needs| {
            rights & ADMIN != 0 || needs != 0 && needs & !ADMIN & rights & ALL == needs
        })
    }

    /// The `data` of an interaction, or what to tell who wrote it.
    pub fn data(&self, given: &Value, world: &World, place: &str) -> Result<Value, String> {
        let empty = Map::new();
        let given = given.as_object().unwrap_or(&empty);
        let mut options = Vec::new();
        for o in &self.options {
            if let Some(v) = given.get(&o.name) {
                options.push(json!({
                    "name": o.of["name"],
                    "type": o.of["type"],
                    "value": o.value(v, world, place)?,
                }));
            }
        }
        for (name, kind) in self.path.iter().rev() {
            options = vec![json!({ "name": name, "type": kind, "options": options })];
        }
        Ok(json!({
            "id": self.whole["id"],
            "name": self.whole["name"],
            "type": 1,
            "options": options,
        }))
    }
}

/// The numbers of the people, channels and roles among the options.
pub fn named(data: &Value) -> Box<dyn Iterator<Item = u64> + '_> {
    Box::new(items(&data["options"]).flat_map(|o| {
        let here = matches!(o["type"].as_u64(), Some(6..=9)).then(|| number(&o["value"]));
        here.flatten().into_iter().chain(named(o))
    }))
}

#[cfg(test)]
mod tests {
    use super::super::ids::Ids;
    use super::*;

    #[test]
    fn commands_take_names_that_hearth_has() {
        assert_eq!(word("Été à Rome!"), "t-rome");
        assert_eq!(word("set_up"), "set_up");
        assert_eq!(word(&"ab".repeat(20)).len(), 32);
        assert_eq!(word("日本"), "");

        let mut all = Commands::default();
        let option = json!({
            "type": 3, "name": "日本", "description": "d", "required": true,
            "choices": [{"name": "A b", "value": "1"}, {"name": "a-b", "value": "2"}]
        });
        let set = json!({ "type": 2, "name": "set", "options": [
            {"type": 1, "name": "one", "description": "First", "options": [option]},
            {"type": 1, "name": "two", "description": "Second"}
        ]});
        let role = json!({ "name": "role", "options": [set] });
        let menu = json!({ "type": 2, "name": "Report" });
        all.declare("", vec![role.clone(), menu], true);
        all.declare("7", vec![role], true);
        assert_eq!(
            all.told()["commands"],
            json!([
                {"name": "role-set-one", "about": "First", "options": [
                    {"name": "option-1", "about": "d", "required": true, "kind": "choice",
                     "choices": ["1", "2"]}
                ]},
                {"name": "role-set-two", "about": "Second", "options": []}
            ])
        );
        let world = world();
        let one = all.find("Role-Set-One").unwrap();
        let data = one.data(&json!({ "option-1": "2" }), &world, "").unwrap();
        assert_eq!(
            data["options"],
            json!([{"name": "set", "type": 2, "options": [{"name": "one", "type": 1, "options": [
                {"name": "日本", "type": 3, "value": "2"}
            ]}]}])
        );
        all.declare("", Vec::new(), true);
        all.declare("7", Vec::new(), true);
        assert!(all.find("role-set-one").is_none());
    }

    fn world() -> World {
        let ready = json!({ "bot": {"id": "bot", "name": "Bot"}, "groups": [{
            "in": "group:g", "name": "G", "roles": ["Red"], "gives": [], "moderates": false,
            "channels": [{"in": "group:g/news", "name": "news"}],
            "members": [{"id": "bot", "name": "Bot", "admin": false}]
        }]});
        World::new(Ids::open("/nowhere/ids".into()), None, &ready)
    }

    #[test]
    fn options_are_read() {
        let world = world();
        let read = |option: Value, given: Value| {
            let mut all = Commands::default();
            all.declare("", vec![json!({ "name": "c", "options": [option] })], true);
            let known = &all.find("c").unwrap();
            let given = json!({ "o": given });
            let data = known.data(&given, &world, "group:g/news")?;
            Ok::<_, String>(data["options"][0]["value"].clone())
        };
        let of = |kind: u64| json!({ "type": kind, "name": "o" });
        assert_eq!(read(of(5), json!("Yes")), Ok(json!(true)));
        assert_eq!(read(of(5), json!("no")), Ok(json!(false)));
        assert_eq!(read(of(10), json!("1,5")), Ok(json!(1.5)));
        assert!(read(of(10), json!("x")).unwrap_err().contains("number"));
        let id = |address: &str| Ok(json!(world.text_id(address)));
        assert_eq!(read(of(7), json!("#News")), id("group:g/news"));
        assert_eq!(read(of(8), json!("@red")), id("group:g&Red"));
        assert_eq!(read(of(6), json!({"id": "bot"})), id("bot"));
        assert!(read(of(7), json!("other")).is_err());
        assert!(read(of(8), json!("other")).is_err());
        assert!(read(of(11), json!("x")).is_err());
        let bound = json!({ "type": 4, "name": "o", "min_value": 1, "max_value": 6 });
        assert_eq!(read(bound.clone(), json!(6)), Ok(json!(6)));
        assert_eq!(read(bound.clone(), json!(7)).unwrap_err(), "o: from 1 to 6");
        assert!(read(bound, json!(0)).is_err());
        let long = json!({ "type": 3, "name": "o", "max_length": 2 });
        assert!(read(long.clone(), json!("été")).is_err());
        assert_eq!(read(long, json!("né")), Ok(json!("né")));
    }

    #[test]
    fn rights_are_those_of_administrators_or_of_all() {
        let allows = |needs: Value, rights| {
            let mut all = Commands::default();
            let c = json!({ "name": "c", "default_member_permissions": needs });
            all.declare("", vec![c], true);
            all.find("c").unwrap().allows(rights)
        };
        assert!(allows(Value::Null, ALL));
        assert!(allows((1 << 11).to_string().into(), ALL));
        for needs in ["0", "8", "2", "8192", "2050", "2056"] {
            assert!(!allows(needs.into(), ALL), "{needs}");
            assert!(allows(needs.into(), ALL | ADMIN), "{needs}");
        }
    }
}
