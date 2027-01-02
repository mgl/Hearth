---
title: Known limits
description: What Clos does not protect, and what the relay still sees.
---

The cryptography has **not been independently audited**. The limits below are
known; to report anything else, see
[SECURITY.md](https://github.com/mgl/clos/blob/main/SECURITY.md).

## What the relay can learn

- The relay sees **metadata** while it runs: the recipients, sizes and
  times of messages, that a call takes place between so many members, and
  the addresses connections come from. A client's anonymous connection shares
  its address with its signed-in one: a relay that correlates addresses and
  times can guess whose it is. It can also guess who is in a call from the
  messages that members send each other as they enter it: each one's media key
  goes to the others over the same anonymous connection. See [sealed envelopes](../metadata/#sealed-envelopes).
- For files, the relay also sees each blob's **size** (16 bytes more than the
  file per 64 KiB chunk). A file over 64 MB is several blobs, which follow each
  other on one connection. Anyone who
  learns a blob id can download the ciphertext, but not open it without the
  key. Blobs expire after the relay's retention period (30 days by default).
  A relay that keeps them in a bucket shows its provider the same sizes and
  times, but not who sends or fetches.
- The envelope around each message, which hides its sender, its group and
  its counters from the relay, is sealed with AES-256-GCM under a key that
  lasts as long as its session or as the secret of its group, with 96 random
  bits for each envelope. Past 2^32 envelopes under one key (four billion,
  the bound that NIST gives for random numbers of that size), two of them
  could come to share theirs: the relay could then read what these two
  envelopes hide, and make envelopes of its own that open and hold nothing
  anyone takes for a message. What people say is sealed again inside, with a
  key for each message, and stays out of its reach.
- The relay is not told which devices belong together, unless it is
  [private](../metadata/#private-relays), but it can guess when
  they get the same messages at the same time. It could also give someone who
  has just added you an old list of your devices, until your first message to
  them.

## What the network can learn

- An internet provider, or whoever runs the network, sees that your device talks
  to the relay: its address, its host name, when, and how much. Nothing they
  read names Clos, but they can block the address or the name.
- The disguise is light. Someone who studies the traffic can tell it from a
  web site: a call sends small packets at a steady pace, and a relay that is
  probed answers with no page. A VPN hides the relay from the network, and
  you from the relay.

## Your devices

- Without a passphrase, the key of the state is stored beside it: whoever
  can read the profile folder or the browser's storage can open it.
- Only the main device can add and remove devices. If it is lost, only a
  backup of its profile gives this back; the others go on working. If it is
  stolen unlocked, so is the identity.
- Whoever reads a link code before it is used can ask to join in place of the
  new device, or answer the new device in place of the main one and give it a
  profile of theirs. The two devices then show different numbers, or the new
  one none: add a device, and go on with the new one, only when both show the
  same six digits. Someone who has the code and tries has one chance in a
  million that they are the same, once for each code: a code serves one
  exchange, and the digits it gave do not change. When the digits are the
  same, the two devices talk to each other and to nobody else: the copy of
  the profile goes under a key that only these two have, so that it is
  theirs alone even for someone who has the code and runs the relay. A code
  that stays secret does the same by itself. A device that is removed keeps
  what it had received.
- A device that is offline for longer than the relay keeps messages misses
  them for good, even if your other devices have them.
- Contacts can see how many devices someone has, and which one wrote.
- A backup is as strong as its passphrase (Argon2id): it holds the identity
  key, and the messages. It has none of the keys that encrypt what the profile
  sends, so that a copy never uses a key twice: once restored, it starts new
  sessions with everyone. Without the passphrase, the file of several relays
  shows how many there are, and how large each profile is, not which ones.
- A passphrase can be guessed away from your device. Whoever has one file, a
  profile with a passphrase or a backup, tries passphrases on it for as long
  as they like: the file itself says when one is right. Each try costs them
  64 MiB of memory and a fraction of a second of one processor (Argon2id), and nothing
  else slows them: a long passphrase that nobody else uses is the only
  protection. The backups made each day are all sealed with one key, which
  the profile keeps: whoever opens the profile opens them all.
- Nothing tells the last saved state of a profile from an older one. If the
  folder of a profile is put back as it was earlier, by a copy of the disk,
  a tool that synchronises folders, or someone who can write there without
  knowing the passphrase, Clos opens it. It then goes on from sessions that
  have moved on since, and would seal new messages with keys that already
  sealed others. Do not copy a profile folder back: restore a backup made by
  Clos, which holds no key to send with, and starts new sessions.
- The file that holds the backups of several relays puts them end to end.
  Each one is sealed and cannot be changed, but someone who can write the
  file can take one out, or put an older backup of the same profile in its
  place: after a restoration, check that every relay you had is there.

## The people you talk to

- A message that disappears, or that its author deletes, goes from the devices
  that run Clos unmodified: someone who wants to keep it can.
- A session proves who started it, to anyone the other side shows it to (see
  [what differs from Signal](../post-quantum/#what-differs-from-signal)).
- On Windows and macOS, the desktop app has the graphics card decode the large
  videos of a call when it can: a member of the call then reaches the driver,
  which is not written in Rust and runs in the app. **Hardware acceleration for
  video**, in the settings, turns that off.

## Bots

- What a [bot](../../use/bots/) reads, whoever runs it can read. A bot limited to
  what is addressed to it still knows who is in the group, its name and its
  channels. It reads as a person would until its program first says that it is a
  bot, when it is added to a group right after it became a contact.
- The badge is for bots that say they are: nothing tells a person from a program
  that uses a person's identity.

## Floods

- An attack from many networks at once can delay the requests of strangers
  ([what stays possible](../abuse/#what-stays-possible)).

## A quantum computer

What one could still do is against the service, and not against what people say
or to whom. It could pass for the relay, whose TLS certificate is classical like
all of them: it then sees what the relay sees. It could make itself upload
tokens. From the ID of someone, or from their sealed device list as the relay
sees it, it could compute the key that writes that list, and replace it with
bytes that nobody accepts, for good if it gives them the highest version. It
could also put back there an older list that the person signed, under a later
version: the relay compares the version that this key signs, and cannot see
the one of the list inside. Those who know a later list keep it; someone who
asks for the first time takes the old one, with a device that was removed
since. A relay can do the same anyway. Updates of the desktop app are
signed as identities sign, with both algorithms.

## Updates

The desktop app installs only what the release key signed, for its system, as
a version after its own: a version before a release (`1.2.0-rc.1`) takes that
release and those after it, and nothing older. The signed list of a release
has no date and is never withdrawn. So whoever serves the files to your app
(GitHub, a mirror, a proxy on the way) can answer with an older list: the app
then sees no update, and stays at its version for as long as they do it, or
it installs a release between its own and the last one, with what was repaired
since. It cannot be given anything older than what it runs, nor anything that
the project did not release. **Settings**, **About** shows the version:
compare it with the [releases](https://github.com/mgl/clos/releases) when
in doubt.
