---
title: Look after a relay
description: Be told of problems, see how the relay does, announce a maintenance, update it, and move it to another machine.
---

A relay needs little attention. It reports its own problems, and a few commands
show its state, announce a maintenance and back up its keys.

## Be told of problems

Give the relay an address where it can write to you:

```toml title="relay.toml"
[alerts]
url = "https://ntfy.sh/a-name-nobody-can-guess"
```

| To hear of it in | `url` | `format` |
|---|---|---|
| [ntfy](https://ntfy.sh), on a phone | the address of your topic | `"text"` (the default) |
| Discord | the address of a webhook of the channel | `"discord"` |
| Slack, Mattermost, Rocket.Chat | the address of an incoming webhook | `"slack"` |
| Clos | the [webhook of a bot](../../bots/run/#webhooks), best on another relay | `"text"` |

```bash
clos-server try-alert --config relay.toml
```

sends one at once. An alert says what is wrong, what to do about it, and later
that it is over. It holds counts and sizes, never who does what. Whoever knows
the address can write there too: keep it to yourself.

A relay that is down cannot tell you so. To hear of that, have another machine
try its TCP port, as most uptime monitors can.

## See how it does

On the machine of the relay, with the same settings as the relay (`--config`,
`--data` or the environment):

```bash
clos-server status
docker exec clos-relay clos-server status               # with Docker
kubectl exec clos-relay-0 -- clos-server status         # with the chart
```

```
Chess club, Clos relay 0.1.0, up for 12 days 4 hours

  connections  214 of 50000
  calls        3, with 11 people
  messages     12.4 MiB of 4.0 GiB, 3120 waiting
  files        21.7 GiB of 50.0 GiB, 1804 stored
  disk         31.0 GiB left of 78.0 GiB
  processor    4 %
  memory       96.2 MiB

All is well.
```

It ends with 0 when all is well, 1 when something is wrong, and 2 when the relay
does not run: enough for a scheduled check. `--json` is for other programs.

## Choose who uses it

Anyone with the address can, unless the relay is [private](../private/): people
then ask to join, and you answer in the app or with a command.

## What can go wrong

The relay looks at itself every 15 seconds. What passes by itself is not told.

| The relay says | People see in their app | What to do |
|---|---|---|
| it answers late | that it is slow, and that their connection is not the cause | It names what it lacks: a faster disk, more processor. Or run [several relays](../cluster/) |
| much is lost in calls | the same | The network is saturated: lower `calls.video_rate` or `files.rate`, or take a faster one |
| the disk is nearly full | nothing, until files are refused | Free some space, or lower `files.storage` |
| `messages.storage` is full | that people who are away get no more messages | Raise it if the disk has room |
| files are refused | that the relay takes no more files | Raise `files.storage`, or lower `files.keep_at_least` |
| the disk refuses what it stores | that their messages may not be sent | Is the disk full, gone or read-only? The relay goes on by itself once it works |
| the machine is short of memory | nothing | Lower `connections.max`, or take a larger machine |
| nearly at a limit: connections, messages, files, open files | nothing yet | Raise it while there is time |
| the bucket fails | files that do not arrive | The log has the error |
| `browsers.certificate` expires | nothing yet; then browsers cannot connect | Renew it: the relay takes the new one by itself |
| a relay of the cluster is not reached | nothing | Start it again before another one stops |

**The disk never fills with files.** The relay leaves a tenth of it free, at most
2 GiB, for the messages: when something else takes the space, the oldest files
go early, then new ones are refused, whatever `files.storage` says.

## Announce a maintenance

```bash
clos-server maintenance --starts-in "2 hours" --lasts "30 minutes" \
  --note "A larger disk, for larger files."
clos-server maintenance --lasts "10 minutes"   # from now on
clos-server maintenance --over                 # done early, or called off
```

Everyone sees it above their messages, with the time on their own clock, those
who connect later too. While the relay is stopped, an app that was open says that it
is being maintained rather than only offline. What people write meanwhile is
sent when it is back. The announcement outlives a restart, and ends by itself.

With several relays, each tells its own clients: run the command on each. One
relay at a time can be updated without telling anyone.

## Update it

1. Read what is marked **Breaking** in the
   [changelog](https://github.com/mgl/clos/blob/main/CHANGELOG.md).
2. Announce it, if it takes more than a moment. A restart takes a few seconds:
   the apps connect again by themselves, and calls start again.
3. Replace the program or the image, and start it with the same data folder.
4. `clos-server status`, then `clos-server maintenance --over`.

## Keep a copy of its keys

The apps know a relay by its certificate. Without it, a new machine is another
relay, which they refuse.

```bash
clos-server backup /root/clos-relay-keys
```

copies the certificate and the keys, a few small files, while the relay runs.
They are secret: whoever has them can pass for your relay. Once is enough for the
apps. For browsers without a CA certificate, do it again each week, or they will need
[new hashes](../browser/#relay-certificates-for-browsers).

With several relays, keep a copy of the file of `cluster.secret` instead.

**After a disk is lost**, put these files in the new, empty data folder before the
relay starts. The apps come back by themselves and give it again what it needs to
know of them. The messages that waited and the files that it stored are lost,
and people ask to join a [private relay](../private/) again.

**To move to another machine** and lose nothing, announce a maintenance, stop the
relay, copy the whole data folder, start the relay there, then change the address in the DNS.
