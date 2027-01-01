---
title: Bots written for Discord
description: Run a discord.py or discord.js bot on Hearth without changing its code, and what does not work.
---

Put `hearth-bot discord` before the program of the bot in `bot.toml`:

```toml
name = "Dice"
owners = ["hearth://add/..."]
data = "bot-data"
run = ["hearth-bot", "discord", "python3", "bot.py"]   # or "node", "bot.js"
```

Then start [`hearth-bot`](../run/) in this folder, and add the bot to your contacts
and to a group. Its code stays as it is.

`hearth-bot` answers the bot in the place of Discord, on the same machine. Nothing
goes to Discord: no account there is needed, and the token is not used.

This is a best effort. For a new bot, use [the kits of Hearth](../create/): they have
all that Hearth can do, and less to install.

## Libraries

- **discord.py** 2.7 and **discord.js** 14 are tested.
- **nextcord** and **disnake** are redirected in the same way, but not tested.
- Any other library works if it can be given the address of the API: it is in
  `DISCORD_API`, and that of the gateway in `DISCORD_GATEWAY`. `DISCORD_TOKEN` has a
  value too, if the environment has none.

If a program of its own declares the commands, run it before the bot:
`run = ["hearth-bot", "discord", "sh", "-c", "node deploy-commands.js && node bot.js"]`.

## What works

| On Discord | On Hearth |
|---|---|
| Servers, text channels, direct messages | Groups, channels, conversations |
| Slash commands, their options and choices | The same. `/role give` becomes `/role-give`. |
| Commands with a prefix, such as `!roll` | See [below](#commands-with-a-prefix) |
| Embeds | A card. Its pictures are links. |
| Buttons, menus, modals | The same |
| Files, sent and received | The same, up to 100 MB |
| Reactions, mentions, replies, edits | The same |
| Members who join and leave, roles, kick, ban | The same, with the [rights](../features/#people-and-groups) that an administrator gives |

## What is different

- **An answer for one person** (`ephemeral`) to a button is a text, without buttons
  nor files. To a command, it is a private message: the person must have the bot
  as a contact, and is told so otherwise.
- **A modal** opened by a command comes as a button to press.
- **Rights**: a command that asks for a permission which not everyone has is for the
  administrators of the group alone.
- **The bot does not read everything.** It gets its commands, the messages that
  name it or answer it, and what is pressed, until an administrator lets it read the
  rest.
- **History** starts when the bot does. After a restart, editing an older message
  replaces all of it: give its embeds and buttons again.
- **Menus** of people, roles or channels show the first 25.
- **Numbers** of servers, channels and roles are not those of Discord. If some are
  written in the bot, `hearth-bot discord --ids …` prints the new ones as it starts.

## What does not work

Voice, threads, forums, polls, stickers, emojis of a server, scheduled events,
completion while one types, commands in the menu of a message or a person, pins,
timeouts, nicknames, and creating or changing channels and roles. What the bot asks
of these fails, as it does on Discord when it has no right, and the log says what
it was.

## Commands with a prefix

To read `!roll 2d6`, the bot must be allowed to read everything. Without that, name
its commands in `bot.toml`, and give their prefix:

```toml
run = ["hearth-bot", "discord", "--prefix", "!", "python3", "bot.py"]

[commands]
roll = "Roll dice, for example /roll 2d6"
```

People write `/roll 2d6`, which the app completes, and the bot reads `!roll 2d6`. A
bot that also declares slash commands has only those.
