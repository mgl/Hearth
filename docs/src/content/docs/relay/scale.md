---
title: Size a relay
description: What to plan for a relay, reference measurements, and how to measure your own.
---

One relay on a small machine serves thousands of people.

## What to plan for

| For | Plan |
|---|---|
| **Memory** | 300 MiB, and 80 KiB per connection. An app holds two: one signed in, one anonymous. |
| **Processor** | One core for each 100,000 voice packets sent per second (500 calls of five people, one of them talking), or each 5,000 messages per second. |
| **Files** | What people send in `files.keep` (30 days): 20 MB a day each is 600 MB per person, twice that over all with several relays. Beyond one disk, use [a bucket](../bucket/). |
| **Disk space** | `files.storage`, `messages.storage` and a quarter more, and 13 KB per person for their keys. |
| **Disk speed** | An SSD: the relay answers a sender once the message is on disk. Those that arrive together share a write. |
| **Network** | Of voice and video, what each talker sends, times the listeners. |

Messages that wait take disk, not memory: the relay holds little more than a
counter for each person with something waiting.

### Settings

- `connections.max` (50,000) is 25,000 apps, and takes 4 GiB of memory.
- `messages.storage` (4 GiB) is the space for all the messages that wait. Once
  it is full, messages to people who are away are refused, and their senders
  see an error. One device's queue is at most 10,000 messages or 64 MiB,
  unless [the settings](../configuration/) say otherwise.
- `connections.per_ip` (32), `connections.new_per_ip` (100 a day),
  `connections.requests_per_ip` (10 a day, on a [private relay](../private/)) and
  `files.daily_upload_per_ip` (30 GiB) are low for an office behind one address.

### System limits

- **Open files.** Clients over QUIC share one socket. Each one over TCP takes
  a file: raise `LimitNOFILE` (or `ulimit -n`) above the number you expect.
- **UDP buffers.** When everyone reconnects at once, packets wait for the relay
  to read them. It asks the system for 8 MiB, and logs when it gets less than a
  quarter of it. On Linux, allow it on the host:

  ```bash
  echo 'net.core.rmem_max = 8388608
  net.core.wmem_max = 8388608' | sudo tee /etc/sysctl.d/90-clos.conf
  sudo sysctl --system
  ```

## Reference measurements

These figures come from the stress tests [below](#measure-your-own), on a
4-core x86-64 virtual machine that ran both the relays and the clients. The
clients used more than half of the processor, so a relay on a machine of its
own has more headroom. They speak the real protocol over QUIC, without
encrypting. Use the figures as orders of magnitude, and measure on your own
hardware before you commit to a size.

| Test | Result | Relay |
|---|---|---|
| 5,000 clients connect at once | 3,200 per second, 99 % of them within 86 ms | 0.5 ms of processor each, 74 KiB of memory each |
| 2,000 messages per second | none lost, 99 % confirmed within 0.9 ms | 0.45 core |
| 20,000 messages per second | none lost, 99 % confirmed within 30 ms | 1.7 cores |
| 2,000 messages per second to 50 people each | 86,000 deliveries per second, limited by the test machine | 2.2 cores |
| 500 calls of 5 people | 99.9 % of 100,000 packets per second, 99 % within 1.8 ms | 1.05 cores |
| 4 million messages waiting for 1 million people | 99 % of new messages confirmed within 37 ms | 400 MiB of memory, 900 MiB at the peak; starts again in 1.9 s |
| 20 files of 32 MiB sent at once, then fetched | 660 MiB per second sent, 790 fetched | 2 cores while they are sent, 83 MiB of memory |
| One of three relays killed, 1,000 messages per second | none lost, all delivered within 17 s | |

## When to run several relays

Run [several relays](../cluster/) for one of two reasons:

- **So that the service goes on** when a machine stops or is updated. Take
  three.
- **For more people** than one machine can hold. Connections and calls spread
  over the relays, and so does what is stored.

Two relays store each message, so a service of several uses about twice the
processor of a single one per message: 1.5 cores for 4,000 messages per second,
against 0.7 for one relay. Beyond two, that cost barely grows, and capacity
follows the number of relays, up to 32.

## How it synchronises and stores

- Each person's queue is on two relays, chosen from the hash of their key. Both
  store a message before its sender is told that it is sent. There is no
  database to run.
- Each relay has an embedded store ([fjall](https://github.com/fjall-rs/fjall)).
  What a message costs does not depend on how many wait.

[Architecture](../../internals/relay/#what-the-relay-stores) has the
details.

## Measure your own

The stress tests start the relays themselves:

```bash
cargo build --release -p clos-server --bins --example stress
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
