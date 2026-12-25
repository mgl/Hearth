---
title: Size a relay
description: What a Hearth relay needs for thousands of people, measured; how it stores and synchronises, and how to measure your own machine.
---

One relay on a small machine serves thousands of people. This page says what
each of them costs, when to add relays, and how to check it on your hardware.

## What to plan for

| For | Plan |
|---|---|
| **Memory** | 300 MiB, and 80 KiB per connection. An app holds two: one signed in, one anonymous. |
| **Processor** | One core for each 100,000 voice packets sent per second (500 calls of five people, one of them talking), or each 5,000 messages per second. |
| **Files** | What people send in `files.keep` (30 days): 20 MB a day each is 600 MB per person, twice that over all with several relays. Beyond one disk, use [a bucket](../deploy/#files-in-a-bucket). |
| **Disk space** | `files.storage`, `messages.storage` and a quarter more, and 6 KB per person for their keys. |
| **Disk speed** | An SSD: the relay answers a sender once the message is on disk. Those that arrive together share a write. |
| **Network** | Of voice and video, what each talker sends, times the listeners. |

Messages that wait take disk, not memory: the relay holds little more than a
counter for each person with something waiting.

### Settings

- `connections.max` (50,000) is 25,000 apps, and takes 4 GiB of memory.
- `messages.storage` (4 GiB) is the space for all the messages that wait. Once
  it is full, messages to people who are away are refused, and their senders
  see an error. One person's queue is at most 10,000 messages or 64 MB.
- `connections.per_ip` (32) is low for an office behind one address.

### System limits

- **Open files.** Clients over QUIC share one socket. Each one over TCP takes
  a file: raise `LimitNOFILE` (or `ulimit -n`) above the number you expect.
- **UDP buffers.** When everyone reconnects at once, packets wait for the relay
  to read them. It asks the system for 8 MiB, and logs when it gets less than a
  quarter of it. On Linux, allow it on the host:

  ```bash
  echo 'net.core.rmem_max = 8388608
  net.core.wmem_max = 8388608' | sudo tee /etc/sysctl.d/90-hearth.conf
  sudo sysctl --system
  ```

## What was measured

One machine with 4 cores ran both the relays and the clients, which take
more than half of it: a relay on a machine of its own does better. The
clients speak the real protocol over QUIC, without encrypting the content.

| Test | Result | Relay |
|---|---|---|
| 5,000 clients connect at once | 3,200 per second, 99 % of them within 86 ms | 0.5 ms of processor each, 74 KiB of memory each |
| 2,000 messages per second | none lost, 99 % confirmed within 0.9 ms | 0.45 core |
| 20,000 messages per second | none lost, 99 % confirmed within 30 ms | 1.7 cores |
| 2,000 messages per second to 50 people each | 86,000 deliveries per second, the most this machine did | 2.2 cores |
| 500 calls of 5 people | 99.9 % of 100,000 packets per second, 99 % within 1.8 ms | 1.05 cores |
| 4 million messages waiting for 1 million people | 99 % of new messages confirmed within 37 ms | 400 MiB of memory, 900 MiB at the peak; starts again in 1.9 s |
| 20 files of 32 MiB sent at once, then fetched | 660 MiB per second sent, 790 fetched | 2 cores while they are sent, 83 MiB of memory |
| One of three relays killed, 1,000 messages per second | none lost, all delivered within 17 s | |

## When to run several relays

Run [several relays](../deploy/#several-relays) for one of two reasons:

- **So that the service goes on** when a machine stops or is updated. Take
  three.
- **For more people** than one machine can hold. Connections and calls spread
  over the relays, and so does what is stored.

More relays do not make each message cheaper: two of them store it, and it
travels between them. The work for 4,000 messages per second, all relays
together:

| Relays | Processor | 99 % confirmed within |
|---:|---:|---:|
| 1 | 0.7 core | 2 ms |
| 2 | 1.5 cores | 3 ms |
| 4 | 1.9 cores | 32 ms (8 processes on 4 cores with the clients: noisy) |
| 8 | 2.2 cores | 5 ms |

From two relays on, a message costs almost the same however many there are, so
capacity grows with their number. A service has at most 32, as each keeps a
connection to all the others.

## How it synchronises and stores

- **No shared database.** Each person's queue belongs to two relays, chosen
  from the hash of their key, and both store a message before its sender is
  told that it is sent. A database would hold every message once more, be one
  more service to run and back up, and have to scale too. Hearth needs no
  transaction across people: a queue only grows at one end and shrinks at the
  other, and the apps drop a message that comes twice.
- **An embedded store on each relay.** It writes one journal, one entry after
  the other, and sorts in the background
  ([fjall](https://github.com/fjall-rs/fjall), a log-structured merge tree in
  Rust). What a message costs does not depend on how many wait.

[Architecture](../../reference/architecture/#what-the-relay-stores) has the
details.

## Measure your own

The stress tests start the relays themselves:

```bash
cargo build --release -p hearth-server --bins --example stress
stress=target/release/examples/stress

$stress connections --count 5000
$stress messages --rate 20000                    # --fanout 50 for groups
$stress --set "messages.storage=20 GiB" backlog --away 1000000 --seconds 10
$stress calls --rooms 500 --members 5
$stress files --clients 20 --size 32             # with --set bucket.…, through a bucket
$stress --relays 3 failover                      # kills one, and starts it again
```

`--at HOST:PORT` tests a relay that runs elsewhere, from a machine of its own;
its processor and memory are then not measured. Raise its
`connections.per_ip` for the test, and use a relay that nobody depends on: the
messages of `backlog` stay on it for 30 days.
