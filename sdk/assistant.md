# Instructions for AI assistants

This folder is a bot for Hearth, an end-to-end encrypted messenger with groups,
channels and roles. It is written in {language}.

- `{program}` is the bot, and `{tests}` its tests: these are yours to change. They
  hold an example that rolls dice: replace it.
- `bot.toml` has the settings: `hearth-bot --example` explains them all.
- `{kit}` is the kit the bot is written with. Read it when you are unsure of a name or
  a type, but do not change it. Nothing in it comes from Discord or Slack: do not
  guess from their libraries.
- `bot-data/` appears once the bot has run. It is its identity: never read it, delete
  it or commit it.

## How to work

1. If the request leaves something open that changes what people see or who can do
   what, ask before you write. Otherwise choose what is simplest.
2. Write the bot, and a test of each command, button, menu, form and event.
3. Run `{test}` until it passes. It needs no relay, no network and no account.
4. Tell the person what is left to them: put their link in `owners` in `bot.toml`
   ("Copy my link" in the app) if it is not there, start `hearth-bot` in this
   folder, add the bot to their contacts by the link it prints, then to a group.
   Name each right that the bot needs (below): only an administrator gives them.

Do not start `hearth-bot` yourself unless asked: it connects the bot for real.

## Rules

- **The standard output is taken**: `hearth-bot` talks with the program over it.
  Log to the standard error.
- **Only what is for the bot reaches it**: its commands, the messages that name it
  or answer it, and the use of its buttons, menus and forms. An administrator can
  let it read everything, and the group is told. Prefer commands and buttons, which
  need no right.
- **What people write is private.** Do not send it to another service, such as an AI
  or a translator, nor write it to a log or a file, unless the person asked
  for it. If they did, say so in what the command is about, so that
  members know. Never ask for a password in a form.
- **Names are not identities**: anyone can choose any name. Compare and store the
  `id` of a person.
- **Check who asks**: anyone in the group can use a command or press a button. If
  it is not for all, check that the author is an administrator or has the role.
- **The program can restart at any time**, and then forgets its variables. Put what
  a button needs in its name, after a `:` (`again:2d6`), and the rest in a file
  or SQLite, in a folder `state/` beside the program.
- **Events come at the same time**: protect what several handlers change.
- **Secrets**, such as the key of a service, come from the environment, never from
  the code or `bot.toml`.
- **Messages are short**: at most 8000 characters, and better a few lines.
  A bot can write about 120 messages a minute in a group: edit one rather than
  send many.
- **Add no dependency** that a few lines can replace.

## What there is

| | At most |
|---|---|
| Commands, options of each | 50, 10 |
| Name of a command | 32 of `a-z`, `A-Z`, `0-9`, `-` and `_` |
| Rows of a message: buttons, or one menu | 5 |
| Buttons in a row, options in a menu | 5, 25 |
| Lines of a card, questions in a form | 25, 5 |
| Name of a button, menu or form, with what follows its `:` | 100 characters |
| Label of a button | 80 characters |
| Answers to one press, within 15 minutes | 5 |

- An edit replaces the whole message: give its card and its buttons again to keep them.
- Links are `https`.
- An answer to a press (`aside`) is seen by that person alone. A form opens only
  in answer to a press, not to a command: give the command a button.
- The options of a command are texts, whole numbers, people or a choice. The app
  shows them, and the bot answers by itself when one is missing or wrong.
- **Roles**: the bot gives and takes only those that an administrator left to bots
  (`gives`), while an administrator is online.
- **Moderation**: to delete the messages of others, remove or ban, the bot needs a
  role that moderates (`moderates`).
- What someone presses while the bot is off is lost.
- There are no slash subcommands, threads, voice, slow mode or scheduled messages. For
  something that happens later, use a timer in the program and keep its time in a file.

## Tests

A `Trial` plays a group called Games, with one channel, `general`, and two people:
Ann, an administrator, and Bob. Each of its methods returns the list of what the
bot did: what it asked for (`send`, `reply`, `edit`, `aside`, `form`, `give_role`…), its text and the names
of its buttons. It can give a command, press a button, choose in a menu, fill a
form, write a message, and have someone join or leave. It can refuse what the bot
asks, to test failures.

Buttons, menus and forms are used on the last message that the bot sent with some. To
come back to an earlier one, keep `trial.on` (`On` in Go) after it was sent, and
set it again.

{notes}
## Every feature, in one program

The tests of the kit run it. It makes little sense as a bot: take from it how each
thing is written.

```{fence}
{tour}```
