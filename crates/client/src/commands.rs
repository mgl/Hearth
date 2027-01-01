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
}

/// The commands that a bot says it has, without those that cannot be.
pub(crate) fn clean_commands(all: Vec<BotCommand>) -> Vec<BotCommand> {
    let mut once = HashSet::new();
    let known = all.into_iter().filter_map(|c| {
        let name = c.name.to_ascii_lowercase();
        let about = clean(&c.about, MAX_ABOUT, false);
        (is_command(&name) && once.insert(name.clone())).then_some(BotCommand { name, about })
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
        let mut rest = named.chars();
        for c in bot.chars() {
            if !rest.next()?.to_lowercase().eq(c.to_lowercase()) {
                return None;
            }
        }
        let rest = rest.as_str();
        let ends = rest.is_empty() || rest.starts_with(char::is_whitespace);
        (ends && !bot.is_empty()).then(|| rest.trim())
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
        let known = [BotCommand {
            name: "roll".into(),
            about: String::new(),
        }];
        assert!(calls("/ROLL 6", "Dice", &known));
        assert!(!calls("/poll", "Dice", &known) && calls("/poll", "Dice", &[]));
        assert!(!calls("/roll@Cards", "Dice", &known));
        assert!(!calls("roll", "Dice", &[]));
    }
}
