---
title: Private relay
description: Choose who uses your relay. People ask to join, and you let them in.
---

Anyone who has the address of a relay can use it. Make it private, and only the
people you let in can:

```toml title="relay.toml"
private = true
```

or `-e CLOS_PRIVATE=true` with Docker. It applies at once. Those who already
use the relay stay, and nobody else comes in until you say so.

## How someone joins

1. They give the address of the relay to Clos, or open an invite link from
   someone there. Clos says that the relay is private.
2. They write who they are and, if they like, how you know them. Clos shows
   them a code of sixteen characters, in groups of four.
3. You get the request, and accept or refuse it. They can close Clos
   meanwhile: they are let in as soon as you accept.

A name proves nothing. When in doubt, ask the person for their code, by phone
for example, and compare all of it with the one of the request: nobody can make
a request with the code of someone else.

If you set an address for [alerts](../operate/#be-told-of-problems), the relay
also writes there when someone asks.

Their other devices need no request of their own: [linking
them](../../use/devices/) is enough.

## Answer from the server

```bash
clos-server requests               # who asks to join
clos-server accept 3FA9-C27B-K0QM-7XTD  # let them in
clos-server refuse 3FA9-C27B-K0QM-7XTD  # or not; also removes someone who is in
clos-server refuse --all           # refuse all those who wait
clos-server members                # who is in, and who was refused
```

Give these the same settings as the relay (`--config`, or `--data`), like its
[other commands](../operate/). With Docker:
`docker exec clos-relay clos-server requests`.

## Answer from the app

Let your own request in from the server, as an **operator**:

```bash
clos-server accept 3FA9-C27B-K0QM-7XTD --operator
```

Clos then tells you when someone asks to join. **Settings › Who uses the
relay** has the requests and the members: accept, refuse, remove someone, or let
another member answer requests too.

An operator in the app answers requests, and nothing else: the settings of the
relay stay on the server.

## Remove someone

**Remove**, or `clos-server refuse`, disconnects them at once with all their
devices. What they have on their devices stays there. They can ask again after
30 days, and so can those whose request you refused.

Nobody is told whose connection an [anonymous
one](../../security/metadata/#sealed-envelopes) is, not even the relay. So
removing someone closes the door to those of everyone, who get new ones by
themselves within a minute.

## Against attacks

The relay does nothing for someone who was not let in, except take one request:

- it reads only a request to join, the code of another device and a sign of
  life, of at most 8 KiB, one every two seconds. Anything else closes the
  connection;
- nothing they send is stored but their name and note, once: asking again
  changes nothing;
- they never take more than a quarter of `connections.max`, nor half of
  `connections.per_ip`. Members always find room;
- an address sends at most `connections.requests_per_ip` requests a day (10);
- at most `connections.requests` people wait (500). Beyond it, the others are
  told that the relay takes no requests now. `0` closes the door to all new
  requests;
- you are alerted once an hour at most, however many ask.

After a flood, `clos-server refuse --all` empties the list.

## What it changes for privacy

On a private relay, the devices of a person come in together: the relay, and you,
know which ones are theirs. It still does not know who writes to whom
([how](../../security/metadata/#private-relays)).
