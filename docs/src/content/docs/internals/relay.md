---
title: Inside the relay
description: What the relay stores, what survives a crash, and how several relays make one.
---

`clos-server` is a single Tokio process, or [several](#several-relays):

- It listens on one UDP port (QUIC and WebTransport) and
  on the same TCP port number (TLS fallback).
- Connections, frames, queues, rooms and files all have limits. Each refusal is
  counted in a metric.
- Files are in `blobs/` in the data directory, or in memory without one.
- With a bucket (`crates/server/src/bucket.rs`), the relay a sender is connected
  to stages the file, then stores it whole before it acknowledges the last
  chunk. The object is `<day>/<id>`, and the id starts with that day, so there is
  no list to keep: one relay deletes each day that is over.
- Metrics and traces go out over OTLP (`otel` feature), as totals only. See
  [deploy/README.md](https://github.com/mgl/clos/blob/main/deploy/README.md).

## A private relay

With `private`, a signed-in client gets `Outside` in place of `Welcome` until an
operator lets it in (`crates/server/src/members.rs`, `conn/door.rs`).

- Outside, the relay reads `AskToJoin`, `Vouched` and `Ping`, in small frames and
  at a slow pace, and closes the connection on anything else. Such connections
  have a share of the places of their own.
- An operator answers with `Decide`, in the app or through a command. Any change
  of standing closes the sessions of the person, which connect again.
- Members tell the relay their devices (`MyDevices`), which stand as their owner
  does. A new device shows a ticket derived from the link code (`Vouched`), and is
  a guest for an hour, until the main device adds it to the list.
- An anonymous connection starts with an entry, a blind token that members get with
  `GetEntries` ([why](../../security/metadata/#private-relays)).

## What the relay stores

- Queues, prekeys and device lists are tables in an embedded store
  ([fjall](https://github.com/fjall-rs/fjall), a log-structured merge tree), in
  `store/` in the data directory (`crates/server/src/kv.rs`). Memory holds what
  was read lately, up to 64 MiB, and the size of each queue that is not empty.
- Four threads own a share of the keys each, and do everything that concerns
  one key in order (`store.rs`). Another writes to disk for all who wait at
  that moment. The threads that carry calls never wait for the disk.
- `messages.storage` bounds the messages that wait, all together. A push that
  would go beyond it is refused, like one to a full queue.

## What survives a crash

- A message is on disk before the relay answers `Sent`. Those that arrive
  while the disk is busy share the next write.
- A one-time prekey is off the disk before the relay hands it out, so none is
  handed out twice.
- The rest is on disk within a second. After a crash, messages acknowledged in
  that second may come back; the ratchets drop the copies.
- When a write fails, the relay refuses what it cannot store, and opens the
  store again every 15 s until the disk works.
- A store that makes no sense is kept as `store.damaged`, and the relay
  starts empty. One that cannot be read stops the start.
- The keys of the QUIC endpoint derive from the certificate's, so a relay that
  starts again resets the connections of before at their next packet. An app
  that is sending reconnects within a second. One that only listens sends a
  keep-alive every 15 s, which is what its traffic at rest costs, so it is back
  15 s after a crash at most. A relay that is stopped closes its connections,
  and the apps reconnect at once.

## Several relays

Relays that share a secret make one service (`crates/server/src/cluster`),
without a database or a leader. A relay alone runs the same code, with itself
as the only owner of everything.

- **Links.** Each relay keeps a QUIC connection to each other, with ALPN
  `link/1`, on the port clients use. The certificates derive from the
  secret, so they are the same everywhere; the relay that connects proves that
  it knows the secret with a code bound to the TLS session. A relay silent for
  4 s is gone.
- **Owners.** Each identity, device list, file and upload token has two owners, the first
  two relays of a ranking that every relay computes alike from the key's hash,
  among those it reaches (rendezvous hashing). A relay that comes or goes only
  moves what it owns.
- **Messages.** The relay that a sender is connected to queues the message
  with both owners of each recipient, under the same random id, and answers
  `Sent`. The recipient's relay told both owners where it is: each pushes the
  message, and the relay passes on the first copy. The acknowledgement goes to
  both.
- **Signals** go to the first owner of each recipient, which passes them on to
  the relay the recipient is connected to, or drops them.
- **Prekeys.** Both owners have the bundle. One-time prekeys are with the first
  one only, so that none is handed out twice, even by relays that lost sight
  of each other; meanwhile sessions start without one.
- **Device lists** are written to both owners and read from both; the one with
  the highest version counts, as a relay that comes back may have an old one.
- **Files** are written to both owners, and read from either.
- **Calls.** The relays tell each other who is in which room. A talker's relay
  sends each datagram once to every relay with listeners, with the name of its
  sender in the room; each stamps it with its own clock and forwards it. They
  also share what each downlink can take, of voice and of each video, and
  loses, how high each listener shows the videos, and which version of each
  they get, so that `RateCap` counts everyone. In a large room, a talker's
  relay chooses whether its voice is forwarded.
- **Repair.** When the owners change, each relay asks the new ones which ids they miss, and copies only those:
  messages, bundles and device lists at once, files after `cluster.copy_files_after`. A
  message may reach a client twice that way, as after a lost
  acknowledgement; the ratchets drop the copy.
- **Upload tokens** are signed with a key that derives from the secret and the
  day. The first owner of the identity counts them, and the first owner of the
  token remembers that it was spent. If that relay stops, both start again from
  zero until midnight.
