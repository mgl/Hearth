---
title: Bots
description: Add a bot to a group, and write one in any language.
---

A bot is a member like the others, with its own identity, that a program runs.
It runs on a machine of its owner: the relay hosts no bot, since it would have
to read what the bot reads.

## In a group

An admin adds the bot like anyone else, from their contacts. It has a **Bot**
badge, and the list of members says what it reads:

- **Only what is addressed to it**, at first: messages that start with `/` or
  name it with `@`, and replies to its own messages. The app of each member
  sends it nothing else: this does not rest on the bot's good will.
- **Everything**, if an admin allows it in **Members and settings**. The group
  is told, and the bot reads what is written from then on.

It gets a message as it was sent: editing one to add a command does not call it.
A private channel is closed to a bot like to any member without the role for it.

Type <kbd>/</kbd> to see the commands of the bots of the group. When two of
them have the same command, `/roll@Dice 2d6` says which one is asked.

Bots stay out of calls, cannot be admins, and do not answer each other.

:::caution[Who runs the bot]
What a bot reads, its owner can read. Add only bots of people that you would
let read those messages.
:::

## Run a bot

`hearth-bot` is in the archive of the same name on the
[releases page](https://github.com/mgl/hearth/releases), with an example that
rolls dice. Until the first release, build it with
`cargo build --release -p hearth-bot`.

```bash
hearth-bot --example > bot.toml   # every setting, explained
hearth-bot --config bot.toml
```

In `bot.toml`, set at least `name` and `owners`: your own link, from **Copy my
link** in the app. `hearth-bot` prints the bot's link when it starts. Add it to
your contacts, then to a group.

| Setting | |
|---|---|
| `owners` | Who can write to the bot and add it to groups. Others are not answered. |
| `open` | `true` lets anyone do so. |
| `data` | The folder of the bot's identity. Keep it: without it, the bot is someone else. |
| `run` | The program that decides what the bot says. |
| `[commands]` | What the `/` menu shows. |
| `[webhooks]` | [What other programs can have it say](#webhooks). |

`HEARTH_BOT_PASSPHRASE`, in the environment, encrypts the folder. The bot must
stay on to answer; what it is sent while it is off waits on the relay, as for
anyone.

## Write a bot

The program reads one JSON object per line on its standard input, and writes one
per line on its standard output. What it writes on its standard error goes to
the log. This one answers `/hello`:

```python
import json, sys

for line in sys.stdin:
    event = json.loads(line)
    if event["event"] == "message" and event["command"]:
        print(json.dumps({
            "do": "reply",
            "to": event["message"],
            "text": f"Hello {event['from']['name']}!",
        }), flush=True)
```

`flush` matters: without it, many languages keep the line for later. If the
program stops, `hearth-bot` starts it again, after a delay that grows from 1 s to
1 min.

### What it is told

| `event` | Fields |
|---|---|
| `ready` | First, at each start: `bot`, `groups` |
| `message` | See below |
| `changed` | The same fields, when the text or the reactions of a message changed |
| `deleted` | `message` |
| `group` | A new group, or one that changed: `in`, `name`, `channels`, `members`, and `reads_all`: whether the bot is told everything there |
| `left` | `group`: the bot is no longer in it |
| `done` | `tag`, and `message` when one was sent |
| `failed` | `why`, and `tag` |
| `saved` | `message`: its file is where the program asked |

A message has:

| Field | |
|---|---|
| `message` | What to give back to answer, edit or react |
| `in` | Where it is: what to give to `send` |
| `from` | `id` and `name`. Names are chosen by people, and two may have the same: check the `id`. |
| `text`, `time` | What it says, and when, in milliseconds since 1970 |
| `command` | `name` and `args`, or `null`. `/roll 2d6` gives `roll` and `2d6`. |
| `mentioned` | Whether it names the bot |
| `group`, `channel` | Their names, or `null` in a conversation with one person |
| `mine` | Whether the bot wrote it |
| `reply_to`, `file`, `reactions` | What it answers, its file (`name`, `mime`, `size`), its reactions |

New fields can come: ignore those you do not know.

### What it can ask

| `do` | Fields |
|---|---|
| `send` | `in`, `text` |
| `reply` | `to`, `text` |
| `edit` | `message`, `text`: one of the bot's own |
| `delete` | `message`: one of the bot's own |
| `react` | `message`, `emoji`, and `on`: `false` to take it back |
| `send_file` | `in`, `path`, and a `text` |
| `save_file` | `message`, `path` |

Add a `tag`, of any value, to be told when it is done or why it failed.

## Webhooks

With a `[webhooks]` part, `hearth-bot` listens for what other programs post, and
says it in the channel that you chose:

```bash
curl http://127.0.0.1:8790/<secret> -d "The build is green"
```

It also takes the JSON that these programs would send to Slack (`text`) or
Discord (`content`, `embeds`). Anyone who knows the address can post: the secret
in it is the only check. It speaks plain HTTP: to receive webhooks from the
Internet, put it behind a proxy that has a certificate.

## Keep it running

With systemd, in `/etc/systemd/system/hearth-bot.service`:

```ini
[Unit]
After=network-online.target
Wants=network-online.target

[Service]
ExecStart=/usr/local/bin/hearth-bot --config /etc/hearth-bot/bot.toml
DynamicUser=yes
StateDirectory=hearth-bot
Restart=on-failure

[Install]
WantedBy=multi-user.target
```

Set `data = "/var/lib/hearth-bot"` in `bot.toml`, and give full paths in `run`.
