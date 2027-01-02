---
title: Bots in any language
description: The lines of JSON between clos-bot and the program of a bot.
---

The kits rest on this, and a script can do without them. The program reads one
JSON object per line on its standard input, and writes one per line on its
standard output. What it writes on its standard error goes to the log.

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

`flush` matters: without it, many languages keep the line for later. When its
standard input ends, the program has 5 s to stop.

[told.jsonl](https://github.com/mgl/clos/blob/main/sdk/protocol/told.jsonl) has
an example of every event, and
[asked.jsonl](https://github.com/mgl/clos/blob/main/sdk/protocol/asked.jsonl) of
every request. The kits are tested with them.

## What it is told

| `event` | Fields |
|---|---|
| `ready` | First, at each start: `bot`, `groups` |
| `message` | See below |
| `changed` | The same fields, when the text or the reactions of a message changed |
| `deleted` | `message` |
| `act` | Someone used a button, a menu or a form: `act`, to answer; `name`; `values` of a menu, `answers` of a form; `message`, `in`, `from` |
| `group` | A new group, or one that changed: `in`, `name`, `channels`, `members`, `roles`, `gives`, `moderates`, `reads_all` |
| `joined`, `member` | `group`, `member`: someone is new, or changed name or roles |
| `gone` | `group`, `who` |
| `left` | `group`: the bot is no longer in it |
| `done` | `tag`, and `message` when one was sent |
| `failed` | `why`, and `tag` |
| `saved` | `message`: its file is where the program asked |

A message has:

| Field | |
|---|---|
| `message` | What to give back to answer, edit or react |
| `in` | Where it is: what to give to `send` |
| `from` | `id` and `name` |
| `text`, `time` | What it says, and when, in milliseconds since 1970 |
| `command` | `null`, or `name`, `args` as written, `options` by name, and `wrong`: how to write it, if it is not written so |
| `mentioned` | Whether it names the bot |
| `group`, `channel` | Their names, or `null` in a conversation with one person |
| `mine` | Whether the bot wrote it |
| `reply_to`, `file`, `reactions` | What it answers, its file (`name`, `mime`, `size`), its reactions |

New events and fields can come: ignore those you do not know.

## What it can ask

| `do` | Fields |
|---|---|
| `send` | `in`, and `text`, `card`, `rows` |
| `reply` | `to`, and the same |
| `edit` | `message`, and the same: one of the bot's own |
| `delete` | `message` |
| `react` | `message`, `emoji`, and `on`: `false` to take it back |
| `send_file` | `in`, `path`, and a `text` |
| `save_file` | `message`, `path`: where nothing is yet, since a file is never replaced |
| `commands` | `commands`: each with a `name`, an `about`, and `options` (`name`, `about`, `kind`, `choices`, `required`) |
| `aside` | `to` an `act`, `text` |
| `form` | `to` an `act`, `name`, `title`, `questions` (`name`, `label`, `hint`, `value`, `required`, `long`) |
| `give_role` | `group`, `who`, `role`, and `on`: `false` to take it back |
| `remove` | `group`, `who`, and `ban` |

Add a `tag`, of any value, to be told when it is done or why it failed.
