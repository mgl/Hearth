---
title: Run a bot
description: The settings of a bot, webhooks, and how to keep it running.
---

```bash
hearth-bot                        # reads bot.toml in this folder
hearth-bot --config other.toml
hearth-bot --example              # every setting, explained
```

| Setting | |
|---|---|
| `name`, `picture` | What people see |
| `owners` | Who can write to the bot and add it to groups. Others are not answered. |
| `open` | `true` lets anyone do so. |
| `relay` | Where it connects. Without it, the relay of the first owner's link. |
| `data` | The folder of the bot's identity. Keep it: without it, the bot is someone else. |
| `run` | The program that decides what the bot says |
| `[commands]` | What the `/` menu shows, for a program that does not say it itself |
| `[webhooks]` | [What other programs can have it say](#webhooks) |

`HEARTH_BOT_PASSPHRASE`, in the environment, encrypts the folder. The bot must
stay on to answer; what is written to it while it is off waits on the relay, as
for anyone. If the program stops, `hearth-bot` starts it again, after a delay that
grows from 1 s to 1 min.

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

A bot can have webhooks alone, without `run`.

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
For Go and Rust, build the program first and put the result in `run`.
