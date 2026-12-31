//! Commands for bots: `/roll 2d6`, or `/roll@Dice 2d6` when several bots have
//! the same.

use crate::clean::clean;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// Commands of a bot, at most.
pub const MAX_COMMANDS: usize = 50;
/// Longest text that says what a command does, in characters.
pub const MAX_ABOUT: usize = 100;
/// Longest name of a command, in characters.
pub const MAX_COMMAND: usize = 32;

/// A command that a bot answers to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotCommand {
    /// Without the slash.
    pub name: String,
    /// What it does.
    pub about: String,
    /// What comes after its name, in this order. Without any, the bot gets the
    /// text as it is.
    pub options: Vec<Opt>,
}

/// Something that a command is given.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opt {
    pub name: String,
    pub about: String,
    pub kind: Kind,
    /// Those after one that is not are not either.
    pub required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    /// A word, or several between quotes. The last option takes all that is
    /// left.
    Text,
    /// A whole number.
    Number,
    /// `@` and a name.
    Person,
    /// One of these words.
    Choice(Vec<String>),
}

/// Options of a command, at most.
pub const MAX_OPTIONS: usize = 10;
/// Words to choose from, at most.
pub const MAX_CHOICES: usize = 25;

impl BotCommand {
    /// One that the bot reads by itself.
    pub fn new(name: &str, about: &str) -> Self {
        Self {
            name: name.into(),
            about: about.into(),
            options: Vec::new(),
        }
    }

    /// How to write it: `<that>` it needs, `[that]` it does not.
    pub fn usage(&self) -> String {
        let options = self.options.iter().map(|o| {
            let what = match &o.kind {
                Kind::Choice(all) => all.join("|"),
                Kind::Person => format!("@{}", o.name),
                Kind::Text | Kind::Number => o.name.clone(),
            };
            match o.required {
                true => format!(" <{what}>"),
                false => format!(" [{what}]"),
            }
        });
        format!("/{}{}", self.name, options.collect::<String>())
    }

    /// What `args` gives for each option, in order, or the name of the first
    /// that is wrong or missing. `people` are those who may be named.
    pub fn read<'a>(&'a self, args: &str, people: &[&str]) -> Result<Vec<Given>, &'a str> {
        let mut rest = args.trim();
        let mut all = Vec::new();
        for (i, o) in self.options.iter().enumerate() {
            if rest.is_empty() {
                if o.required {
                    return Err(&o.name);
                }
                all.push(Given::Nothing);
                continue;
            }
            let last = i + 1 == self.options.len();
            let (given, after) = o.kind.read(rest, last, people).ok_or(&o.name[..])?;
            all.push(given);
            rest = after.trim_start();
        }
        match self.options.last() {
            Some(o) if !rest.is_empty() => Err(&o.name),
            _ => Ok(all),
        }
    }

    fn clean(self) -> Option<Self> {
        let name = self.name.to_ascii_lowercase();
        let mut once = HashSet::new();
        let mut required = true;
        let options = self.options.into_iter().filter_map(|o| {
            let name = o.name.to_ascii_lowercase();
            let kind = o.kind.clean()?;
            (is_command(&name) && once.insert(name.clone())).then(|| {
                required &= o.required;
                let about = clean(&o.about, MAX_ABOUT, false);
                Opt {
                    name,
                    about,
                    kind,
                    required,
                }
            })
        });
        is_command(&name).then(|| Self {
            about: clean(&self.about, MAX_ABOUT, false),
            options: options.take(MAX_OPTIONS).collect(),
            name,
        })
    }
}

/// What an option was given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Given {
    Nothing,
    Text(String),
    Number(i64),
    /// Among those who may be named.
    Person(usize),
}

impl Kind {
    fn clean(self) -> Option<Self> {
        let Self::Choice(all) = self else {
            return Some(self);
        };
        let good = |c: &String| is_command(c);
        let all: Vec<_> = all.into_iter().filter(good).take(MAX_CHOICES).collect();
        (!all.is_empty()).then_some(Self::Choice(all))
    }

    /// What `s`, which is not empty, begins with, and what is after.
    fn read<'a>(&self, s: &'a str, last: bool, people: &[&str]) -> Option<(Given, &'a str)> {
        let word = || s.split_once(char::is_whitespace).unwrap_or((s, ""));
        match self {
            Self::Text => {
                let quoted = s.strip_prefix('"').and_then(|s| s.split_once('"'));
                let quoted = quoted.filter(|(_, after)| {
                    after.is_empty() || !last && after.starts_with(char::is_whitespace)
                });
                let (text, after) = quoted.unwrap_or_else(|| if last { (s, "") } else { word() });
                Some((Given::Text(text.into()), after))
            }
            Self::Number => {
                let (n, after) = word();
                Some((Given::Number(n.parse().ok()?), after))
            }
            Self::Choice(all) => {
                let (chosen, after) = word();
                let chosen = all.iter().find(|c| c.eq_ignore_ascii_case(chosen))?;
                Some((Given::Text(chosen.clone()), after))
            }
            Self::Person => {
                let name = s.strip_prefix('@')?;
                let named = people.iter().enumerate().filter_map(|(i, p)| {
                    let after = after_name(name, p)?;
                    Some((i, p.len(), after))
                });
                // "Ann Lee" rather than "Ann"
                let (i, _, after) = named.max_by_key(|(_, len, _)| *len)?;
                Some((Given::Person(i), after))
            }
        }
    }
}

/// What comes after `name` in `s`, if it begins with that, as a word.
fn after_name<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = s.chars();
    for c in name.chars() {
        if !rest.next()?.to_lowercase().eq(c.to_lowercase()) {
            return None;
        }
    }
    let rest = rest.as_str();
    let ends = rest.is_empty() || rest.starts_with(char::is_whitespace);
    (ends && !name.is_empty()).then_some(rest)
}

/// The commands that a bot says it has, without those that cannot be.
pub fn clean_commands(all: Vec<BotCommand>) -> Vec<BotCommand> {
    let mut once = HashSet::new();
    let known = all.into_iter().filter_map(|c| {
        let c = c.clean()?;
        once.insert(c.name.clone()).then_some(c)
    });
    known.take(MAX_COMMANDS).collect()
}

/// Whether `body` calls the bot of this name, which has these commands. A bot
/// that tells of none is called by any.
pub fn calls(body: &str, bot: &str, commands: &[BotCommand]) -> bool {
    Called::parse(body).is_some_and(|c| {
        let mut all = commands.iter();
        c.args(bot).is_some()
            && (commands.is_empty() || all.any(|k| k.name.eq_ignore_ascii_case(c.name)))
    })
}

/// A message that starts with a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Called<'a> {
    /// Without the slash.
    pub name: &'a str,
    rest: &'a str,
}

impl<'a> Called<'a> {
    pub fn parse(body: &'a str) -> Option<Self> {
        let body = body.strip_prefix('/')?;
        let end = body.find(|c| !is_part(c)).unwrap_or(body.len());
        let (name, rest) = body.split_at(end);
        // a path such as /etc/hosts is no command
        let ends = rest.is_empty() || rest.starts_with(|c: char| c == '@' || c.is_whitespace());
        (ends && is_command(name)).then_some(Self { name, rest })
    }

    /// What comes after the command, if it may be for the bot of this name:
    /// not when it names another.
    pub fn args(&self, bot: &str) -> Option<&'a str> {
        let Some(named) = self.rest.strip_prefix('@') else {
            return Some(self.rest.trim());
        };
        after_name(named, bot).map(str::trim)
    }
}

fn is_part(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// Whether a bot can have a command of this name.
pub fn is_command(name: &str) -> bool {
    (1..=MAX_COMMAND).contains(&name.len()) && name.chars().all(is_part)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args<'a>(body: &'a str, bot: &str) -> Option<(&'a str, &'a str)> {
        let called = Called::parse(body)?;
        Some((called.name, called.args(bot)?))
    }

    #[test]
    fn a_command_is_the_first_word() {
        assert_eq!(args("/roll", "Dice"), Some(("roll", "")));
        assert_eq!(args("/roll  2d6 \n", "Dice"), Some(("roll", "2d6")));
        assert_eq!(args("/new-poll_2\na\nb", ""), Some(("new-poll_2", "a\nb")));
        let long = format!("/{}", "a".repeat(MAX_COMMAND));
        assert!(Called::parse(&long).is_some());
        for none in [
            "",
            "/",
            "roll",
            " /roll",
            "/etc/hosts",
            "/é",
            "/a.b",
            "//",
            "/ roll",
        ] {
            assert_eq!(Called::parse(none), None, "{none:?}");
        }
        assert_eq!(Called::parse(&format!("{long}a")), None);
    }

    #[test]
    fn a_command_may_name_its_bot() {
        assert_eq!(args("/roll@dice 6", "Dice"), Some(("roll", "6")));
        assert_eq!(args("/roll@Zoé Bot 6", "zoÉ bot"), Some(("roll", "6")));
        assert_eq!(args("/roll@Dice", "Dice"), Some(("roll", "")));
        for (body, bot) in [
            ("/roll@Dice 6", "Cards"),
            ("/roll@Dices 6", "Dice"),
            ("/roll@Dic", "Dice"),
            ("/roll@ 6", ""),
        ] {
            assert_eq!(args(body, bot), None, "{body}");
        }
    }

    #[test]
    fn commands_that_cannot_be_are_left_out() {
        let command = |name: &str| BotCommand {
            name: name.into(),
            about: "a".repeat(MAX_ABOUT + 1),
            options: Vec::new(),
        };
        let all = ["Roll", "no way", "roll", "", "poll"].map(command);
        let kept = clean_commands(all.to_vec());
        let names: Vec<_> = kept.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["roll", "poll"]);
        assert_eq!(kept[0].about.chars().count(), MAX_ABOUT);
        let many = (0..=MAX_COMMANDS).map(|n| command(&n.to_string()));
        assert_eq!(clean_commands(many.collect()).len(), MAX_COMMANDS);
    }

    #[test]
    fn a_bot_is_called_by_its_commands() {
        let known = [BotCommand::new("roll", "")];
        assert!(calls("/ROLL 6", "Dice", &known));
        assert!(!calls("/poll", "Dice", &known) && calls("/poll", "Dice", &[]));
        assert!(!calls("/roll@Cards", "Dice", &known));
        assert!(!calls("roll", "Dice", &[]));
    }

    fn option(name: &str, kind: Kind, required: bool) -> Opt {
        Opt {
            name: name.into(),
            about: String::new(),
            kind,
            required,
        }
    }

    fn with(options: Vec<Opt>) -> BotCommand {
        BotCommand {
            options,
            ..BotCommand::new("c", "")
        }
        .clean()
        .unwrap()
    }

    #[test]
    fn options_that_cannot_be_are_left_out() {
        let choice = |all: &[&str]| Kind::Choice(all.iter().map(|c| c.to_string()).collect());
        let c = with(vec![
            option("A", Kind::Text, true),
            option("a", Kind::Number, true),
            option("no way", Kind::Text, true),
            option("none", choice(&["a b"]), true),
            option("b", choice(&["x", "y z"]), false),
            option("c", Kind::Person, true),
        ]);
        let kept: Vec<_> = c
            .options
            .iter()
            .map(|o| (&o.name[..], o.required))
            .collect();
        assert_eq!(kept, [("a", true), ("b", false), ("c", false)]);
        assert_eq!(c.options[1].kind, choice(&["x"]));
        assert_eq!(c.usage(), "/c <a> [x] [@c]");
        let many = (0..99).map(|n| option(&n.to_string(), Kind::Text, true));
        assert_eq!(with(many.collect()).options.len(), MAX_OPTIONS);
        let words: Vec<_> = (0..99).map(|n| n.to_string()).collect();
        let Kind::Choice(kept) = Kind::Choice(words).clean().unwrap() else {
            panic!()
        };
        assert_eq!(kept.len(), MAX_CHOICES);
    }

    #[test]
    fn what_is_written_after_a_command_is_read_by_its_options() {
        let text = |s: &str| Given::Text(s.into());
        let c = with(vec![
            option("when", Kind::Text, true),
            option("times", Kind::Number, true),
            option("what", Kind::Text, false),
        ]);
        let read = |args| c.read(args, &[]);
        let all = vec![text("10m"), Given::Number(-2), text("buy  milk")];
        assert_eq!(read(" 10m  -2 buy  milk "), Ok(all.clone()));
        assert_eq!(read("10m\n-2\n\"buy  milk\""), Ok(all));
        let given = vec![text("in an hour"), Given::Number(1), Given::Nothing];
        assert_eq!(read("\"in an hour\" 1"), Ok(given));
        let odd = vec![text("\"a\"b"), Given::Number(1), text("\"c\" d")];
        assert_eq!(read("\"a\"b 1 \"c\" d"), Ok(odd));
        assert_eq!(read(""), Err("when"));
        assert_eq!(read("10m"), Err("times"));
        assert_eq!(read("10m soon"), Err("times"));
        assert_eq!(with(vec![]).read("anything", &[]), Ok(vec![]));
        let one = with(vec![option("n", Kind::Number, true)]);
        assert_eq!(one.read("1 2", &[]), Err("n"));
    }

    #[test]
    fn a_command_is_given_people_and_words_to_choose_from() {
        let choice = Kind::Choice(vec!["mute".into(), "ban".into()]);
        let c = with(vec![
            option("what", choice, true),
            option("who", Kind::Person, true),
            option("why", Kind::Text, false),
        ]);
        let people = ["Ann", "Ann Lee", "", "Zoé"];
        let ban = Given::Text("ban".into());
        for (args, who, why) in [
            ("BAN @ann lee spam", 1, Given::Text("spam".into())),
            ("ban @Ann leeway", 0, Given::Text("leeway".into())),
            ("ban @zoÉ", 3, Given::Nothing),
        ] {
            let all = vec![ban.clone(), Given::Person(who), why];
            assert_eq!(c.read(args, &people), Ok(all), "{args}");
        }
        assert_eq!(c.read("kick @Ann", &people), Err("what"));
        for wrong in ["ban Ann", "ban @Bob", "ban @", "ban @Anna"] {
            assert_eq!(c.read(wrong, &people), Err("who"), "{wrong}");
        }
    }
}
