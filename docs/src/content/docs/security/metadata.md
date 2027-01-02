---
title: Metadata
description: "What the relay is not told, and how: sealed envelopes, anonymous connections and upload tokens."
---

The relay has to know where a message goes. It is not told who sends it, and what
it sees is [listed here](../overview/#what-the-relay-sees).

## Sealed envelopes

Every message the relay carries is sealed a second time, around the layers
above, so the relay never sees their headers:

- **The first messages of a session** are sealed to the recipient's signed
  prekey, with X25519 and ML-KEM-768 together. The public key of the sender and
  its signature of the handshake are inside, with the Double Ratchet header
  (ratchet key and counters). Signed prekeys are replaced every week, and the
  old ones forgotten after three: whoever steals the keys of a device later
  does not learn who had written to it.
- **The next ones**, as soon as the recipient has answered or the relay has
  stored a first one, are sealed under a key that both derived from the
  session.
- **Group messages** are sealed under a key derived from the group's secret,
  which only members hold. The group id, the sender and the chain counters
  are inside. An 8-byte keyed hint, different for every envelope, lets the
  recipient find the group or the session without trying each key; the relay
  cannot link two envelopes by it.
  When a member leaves, is removed, or takes a device off their list, an
  administrator draws a new group secret, which the member who left, or the
  device, does not get: it can neither open the
  group's later envelopes nor find its calls. Members keep the last
  two secrets to open envelopes sent before they heard of the change.
- All look like random bytes: the relay cannot tell a direct message from a
  group message, except by the number of recipients. A channel that only some
  members read has fewer: the relay sees how many, and which mailboxes. Sizes do tell the first
  messages of a session (10 kB, which other messages may have too) and a
  half of an ML-KEM exchange (1 kB more).
- The relay does not tell a recipient who sent a message, and does not keep
  the sender of a queued message: what it stores on disk is recipients,
  sizes, times and ciphertext.
- Clients send over a second, **anonymous connection**, which carries no
  identity: the relay learns recipients, not the sender. They also fetch
  prekey bundles (who is about to write to whom), upload and download files
  and make calls over it. Both connections come from the same address, so a relay that records
  addresses and times can still guess that they belong together; sending
  through a different network path (Tor, a VPN) would prevent that.

## Several relays

The app has [another identity](../../use/relays/#one-identity-for-each-relay), with
keys of its own, on each relay, and nothing it sends to one names the other. Two
relays that compare what they log can still guess that a person is on both, by
the IP address and by the times of connection. Through the same proxy or VPN as
many others, the address says less.

## Upload tokens

The relay limits what each identity uploads in a day, without knowing which
uploads are whose:

- A signed-in client asks for tokens worth 1 MiB each, by sending blinded
  random numbers. The relay counts them against the identity and evaluates
  them with its key: a verifiable oblivious pseudorandom function
  ([RFC 9497](https://www.rfc-editor.org/rfc/rfc9497), over ristretto255),
  the function that Privacy Pass is built on. The tokens themselves are
  Clos's own, not those of RFC 9578: a random number and half of what the
  function gives for it.
- The client unblinds the answers and spends the tokens over its anonymous
  connection. The relay checks that it made each one, and that it was not
  spent before, but cannot tell to whom it gave it.
- A relay could mark a client by using a key of its own for it. So clients
  ask for the key over the anonymous connection, and check the proof that
  their tokens were made with that same key.
- The key changes every day at midnight UTC, and tokens with it.

Clients ask for 128 tokens at a time, and those who send files fill up in the
background when they connect: most uploads do not follow a request for tokens.
The first one does, and so do those of more than 128 MB, which ask for more as
they go.

## Private relays

A [private relay](../../relay/private/) checks that each connection is that of
someone it let in, the anonymous ones too, without learning whose they are:

- A signed-in member gets **entries**, blind like the upload tokens: the relay
  counts how many each member takes, and cannot tell later who shows one. Each
  opens one anonymous connection, at one relay of a cluster.
- When someone is removed, the entries of everyone stop counting, and all
  anonymous connections have to show a new one within a minute. The same
  happens when a member takes a device off their list, and when a device that
  was let in by a link code for an hour is not added. Only members get entries.
- The app asks for the next entries before it has shown the last, at a moment
  drawn at random. The first ones, and those that follow such a change, are
  asked for while a connection waits: a relay where few people come at that
  moment can tell whose connection it is, as it can by the address.
- The relay tells an anonymous connection the key of the entries it takes, and
  the app uses only entries proved to be made with that key. A relay that
  tells each connection another key, and makes someone's entries with one of
  them, learns whose connection that is when it enters. The app does not let
  it try key after key: after two answers that do not match, it stops, stays
  outside and tells you. It cannot see a relay that is right the first time.

It costs some privacy elsewhere: the app tells a private relay which devices are
those of one person, so that they come in and leave together. Another relay is
[not told](../limits/#what-the-relay-can-learn). Whoever runs it also sees the
name and the note of each request.

## Waking a device

A phone closes the connection of an app that is not on screen, and a browser
that of a page. Only the push service of its system can wake it: that of Google,
Apple, Mozilla or Microsoft. Someone turns this on for each device. Computers
keep their connection, and need none of it.

- The device gets an address from its push service, for the key of one relay,
  and gives it to that relay. It has another address for each relay.
- When something waits for a device that is away, the relay asks its push
  service to wake it ([Web Push](https://www.rfc-editor.org/rfc/rfc8030)), with
  nobody in between. What it sends has always the same size, and says that there
  is something, not what.
- **The push service** learns which device is woken, when, and by which relay.
- **The relay** learns which push service a device uses. Senders tell it which
  messages are worth waking someone, messages and calls alike: a relay can so
  tell them from receipts and the like, but not a message from a call.
- Strangers wake nobody, and a device is woken six times in a row at most, then
  once every 20 seconds.

The operator chooses the services that the relay may ask, or none
([`wake`](../../relay/configuration/#every-setting)).

## Who can reach someone

Someone can refuse requests from strangers, being added to groups, or calls
from some contacts
([user guide](../../use/contacts/#who-can-reach-you)). Their app applies
the choice: the relay is not told, and still delivers what is dropped.

Those refused learn as little as possible, but never believe that all went well:

- **A stranger** gets no answer. Their app says, of any contact who never
  answered, that they may take no requests. So a refusal looks like an absence.
- **A contact who may not call** gets no refusal: sent at once, it would tell that
  the app runs, even to those from whom one hides being online. They read "No
  answer" after 45 seconds, as when nobody is there.
- **A contact who adds someone to a group** they refuse is told by their app.
  Otherwise they would show among its members, who would write to them in vain.
  This tells the contact that the app runs, as joining would. The administrator
  then draws a new secret for the group, since the one refused had it.

Whoever refuses sees how many people were turned away (up to 1,000), and the calls
that did not ring as missed.

## Who looks at the videos of a call

The relay is told when a member of a call stops looking at its videos, and when
they look again: without this, it could not spare them. So it can guess that someone left
their computer or closed the window. It knows them by a name for this call
only, and by their address. **Never**, in **Save bandwidth when I am away**,
leaves only the window. The other members see a camera that is paused as one
that was turned off.

## Who is online

Nobody is told that you are online unless you choose to. The status you write is
a message like the others.

- Each of your devices gives each device it tells a random key, in a message.
  No contact can then pass for another, or for you.
- Every four minutes, it sends each of them a **signal** sealed with that key:
  online, not to be disturbed, or gone. All have the same length. The relay
  hands it over at once or drops it, and stores nothing.
- A signal carries its time, and counts only if it is later than the last one
  and within ten minutes of the clock of who receives it: the relay cannot
  replay old ones. It can hold them back, and so show someone as offline.

What it costs: the relay sees an anonymous connection write to the same
devices every few minutes, that is, to the people you share with. It
learns who they are together, and may guess whose connection it is by its
address. Leave the option off if this matters to you.

## Who has read what

Read receipts are off by default. When they are on, your app sends one to the
author of the messages you read, and to nobody else in a group: they are
encrypted messages like the others, and the relay cannot tell them apart by
their content. It does see that your anonymous connection sends something small
to someone soon after you were sent a message, which can hint that you are
reading. Leave the option off if this matters to you.

## Who is typing

The typing indicator is off by default. When it is on, your app sends a signal to
those you write to, every four seconds at most while you type. It is sealed with the
same keys as [who is online](#who-is-online), is as long, and is not stored either.
But it is sent more often: the relay can guess that someone is writing to these
devices, before the message leaves. Leave the option off if this matters to you.

Even if you do not show when you are online, those who get this signal learn that you
are there while you type.

## Links in messages

The sites of the links you send see the address of your device, which opens them
to [show what they lead to](../../use/messages/#links). The relay only sees that
something small follows your message. Those who receive a link contact
nobody until they click it. This can be turned off, in **Settings**, **Messages**.

## Relays of a cluster

[Relays that make one service](../../relay/cluster/) are as
untrusted as one: they pass each other what any of them could see, over
encrypted links, and nothing more. Together they still see that a client's
signed-in and anonymous connections, which may be with different relays, come
from the same address. Whoever has their secret can pass for one of them, to
clients and to the other relays: that is, do what a malicious relay can, not
read anything.

## Telemetry

The app sends no telemetry and no crash report. The desktop app keeps a
[log file](../../start/install/#when-something-goes-wrong) on the computer, not
encrypted, with nothing of what you write, to whom, or your keys. It does show
when the app ran and the address of each relay.

No service runs beside the app. With its window closed, Clos itself goes on, for
messages and calls, until you quit it; **Settings**, **Notifications** turns that
off. It does not watch which apps or games you run. Of what you do outside Clos, it
asks the system only:

- on Windows, which windows are open, when you choose what to share in a call.
  The list stays on your computer;
- for how long nobody has used the computer, to
  [pause the videos](../../use/calls/#when-you-are-away) of a call when you are
  away. The relay then knows that you are not watching;
- on Windows, whether something fills the screen when a call rings, so as not to
  cover it. This stays on your computer too.

Once a day it looks for a new version, which shows your IP address to GitHub:
**Settings**, **About** turns that off.

A relay sends metrics only if its operator gives it an address for them, one of
their choice. These OpenTelemetry metrics are aggregate counts only: no identity,
room, address or per-user message size is ever an attribute. Its traces have one entry
per connection: when it opened and closed, and over which transport, not whose
it was. Its log names no client either, unless the operator asks for `debug`,
which shows IP addresses.
[deploy/README.md](https://github.com/mgl/clos/blob/main/deploy/README.md#observability) lists every metric.
