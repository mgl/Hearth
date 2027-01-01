---
title: With an AI assistant
description: A prompt to start from, and what the assistant is told about Hearth.
---

An assistant that writes code, such as Codex, Cursor, Copilot or Claude Code, can
write the whole bot. `hearth-bot new` leaves it an `AGENTS.md` file, which these
read by themselves: how the kit works, its limits, how to test, and what not to
do with what people write.

## The prompt

[Install `hearth-bot`](../create/), open an empty folder in the assistant, and
give it this, with your own description:

```text
Make me a bot for Hearth, an encrypted messenger, in Python.

What it does:
- /poll asks a question, with a button for each answer.
- The message shows the number of votes, and each person has one vote.
- Only who asked can close the poll.

How to go about it:
1. Run `hearth-bot new my-bot --lang python` (or typescript, go, rust). Choose
   a better name than my-bot.
2. Read AGENTS.md in the new folder, and follow it. The kit is in the folder
   too: do not guess names from Discord or Slack.
3. Ask me about what is not clear before you write.
4. Write the bot and its tests, and run them until they pass.
5. Tell me how to start it, and which rights to give it in the group.
```

Then put your link in `bot.toml` and start `hearth-bot`, as for
[any bot](../create/#2-start-it).

In a chat that cannot run commands, run `hearth-bot new` yourself, then give it
`AGENTS.md` with your description, and put its answer in the bot's file.

## Describe it well

- What starts each thing: a command, a button, someone who joins, a time of day.
- Who can do it: everyone, administrators, a role.
- What everyone sees, and what one person alone sees.
- What must still be there after a restart.

## Before you start it

- Run the tests yourself, and read what the bot does with messages. The assistant
  is told not to send them to another service, but only the code shows it.
- Give the bot no right that it does not need. Reading everything is one:
  commands and buttons work without it.
- Keep `bot-data/`, the identity of the bot, out of what you share with the
  assistant.
