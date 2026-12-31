//! Bots: what tells them from people, what they read, and their commands,
//! offered while a message that starts with `/` is typed.

use super::*;
use gpui_component::menu::PopupMenuItem;
use hearth_client::BotView;
use hearth_client::commands::{BotCommand, is_command};

/// Commands offered at once.
const OFFERED: usize = 8;

/// A command of a bot, as it is offered.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Offer {
    /// What to write, with the name of the bot when another has the same.
    pub text: String,
    pub about: String,
    pub bot: String,
}

/// The name of the command being typed at `cursor`, all that there is before
/// it.
pub(super) fn typed(text: &str, cursor: usize) -> Option<&str> {
    let name = text[..cursor].strip_prefix('/')?;
    (name.is_empty() || is_command(name)).then_some(name)
}

/// The commands that `query` begins, by name.
pub(super) fn offered(bots: &[(String, &[BotCommand])], query: &str) -> Vec<Offer> {
    let query = query.to_ascii_lowercase();
    let all = || {
        bots.iter()
            .flat_map(|(bot, all)| all.iter().map(move |c| (bot, c)))
    };
    let mut found: Vec<_> = all()
        .filter(|(_, c)| c.name.starts_with(&query))
        .map(|(bot, c)| {
            let several = all().filter(|(_, o)| o.name == c.name).count() > 1;
            Offer {
                text: match several {
                    true => format!("/{}@{bot}", c.name),
                    false => format!("/{}", c.name),
                },
                about: c.about.clone(),
                bot: bot.clone(),
            }
        })
        .collect();
    found.sort_by(|a, b| a.text.cmp(&b.text));
    found.truncate(OFFERED);
    found
}

/// What a bot reads in a group.
pub(super) fn access(bot: &BotView) -> Cow<'static, str> {
    match bot.reads_all {
        true => t!("Reads everything"),
        false => t!("Reads what is addressed to it"),
    }
}

/// Beside the name of a bot.
pub(super) fn badge(p: Pal) -> Div {
    small(t!("Bot"), p)
        .flex_none()
        .px_1()
        .rounded(px(4.))
        .border_1()
        .border_color(p.border)
}

impl HearthApp {
    /// Whether `id` is a bot, in this conversation.
    pub(super) fn is_bot(&self, conv: &ConvId, id: &IdentityKey) -> bool {
        let contact = self.contacts.get(id);
        contact.is_some_and(|c| c.bot.is_some())
            || matches!(conv, ConvId::Group(g) if self.groups.get(g).is_some_and(|g| g.bot(id).is_some()))
    }

    /// The bots of the open conversation, by the names they give themselves,
    /// and their commands.
    fn bots_here(&self) -> Vec<(String, &[BotCommand])> {
        let named = |id: &IdentityKey| {
            let to_us = self.contacts.get(id).and_then(|c| c.announced_name.clone());
            to_us.or_else(|| self.own_name(id)).unwrap_or_default()
        };
        match self.current {
            Some(ConvId::Direct(id)) => {
                let bot = self.contacts.get(&id).and_then(|c| c.bot.as_deref());
                bot.map(|all| (named(&id), all)).into_iter().collect()
            }
            Some(ConvId::Group(g)) => {
                let bots = self.groups.get(&g).into_iter().flat_map(|g| &g.bots);
                bots.map(|b| (named(&b.id), &b.commands[..])).collect()
            }
            None => Vec::new(),
        }
    }

    /// The commands that would complete what is typed.
    pub(super) fn commands_for(&self, text: &str, cursor: usize) -> Vec<Offer> {
        let Some(query) = typed(text, cursor) else {
            return Vec::new();
        };
        let mut found = offered(&self.bots_here(), query);
        // once it is whole, Enter sends it
        found.retain(|o| o.text != text);
        found
    }

    /// Have a bot read all of a group, or what is addressed to it alone.
    pub(super) fn access_item(&self, group: GroupId, bot: &BotView) -> PopupMenuItem {
        let label = match bot.reads_all {
            true => t!("Let it read only what is addressed to it"),
            false => t!("Let it read everything"),
        };
        menus::item(I::MailOpen, label).on_click(self.sends(Command::SetBotAccess {
            group,
            bot: bot.id,
            reads_all: !bot.reads_all,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_offered_where_a_message_starts_with_one() {
        for (text, query) in [
            ("/", Some("")),
            ("/ro", Some("ro")),
            ("/ro|ll 2", Some("ro")),
            ("/roll 2", None),
            ("|/roll", None),
            ("hi /roll", None),
            ("/etc/hosts", None),
            ("", None),
        ] {
            let cursor = text.find('|').unwrap_or(text.len());
            assert_eq!(typed(&text.replace('|', ""), cursor), query, "{text}");
        }
        let command = |name: &str| BotCommand {
            name: name.into(),
            about: format!("does {name}"),
        };
        let dice = [command("roll"), command("help")];
        let cards = [command("deal"), command("help")];
        let bots = [("Dice".into(), &dice[..]), ("Cards".into(), &cards[..])];
        let texts = |query| -> Vec<String> {
            let all = offered(&bots, query).into_iter();
            all.map(|o| o.text).collect()
        };
        assert_eq!(texts(""), ["/deal", "/help@Cards", "/help@Dice", "/roll"]);
        assert_eq!(texts("RO"), ["/roll"]);
        assert!(texts("x").is_empty());
        let roll = &offered(&bots, "roll")[0];
        assert_eq!((&roll.bot[..], &roll.about[..]), ("Dice", "does roll"));
        let many: Vec<_> = (0..20).map(|n| command(&format!("c{n}"))).collect();
        assert_eq!(offered(&[("Many".into(), &many)], "").len(), OFFERED);
    }
}
