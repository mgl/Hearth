---
title: Known limits
description: What Hearth does not protect, and what the relay still sees.
---

The cryptography has **not been independently audited**. The limits below are
known; to report anything else, see
[SECURITY.md](https://github.com/mgl/hearth/blob/main/SECURITY.md).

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
- The relay is not told which devices belong together, unless it is
  [private](../metadata/#private-relays), but it can guess when
  they get the same messages at the same time. It could also give someone who
  has just added you an old list of your devices, until your first message to
  them.

## What the network can learn

- An internet provider, or whoever runs the network, sees that your device talks
  to the relay: its address, its host name, when, and how much. Nothing they
  read names Hearth, but they can block the address or the name.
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
  million that they are the same. A device that is removed keeps what it had
  received.
- A device that is offline for longer than the relay keeps messages misses
  them for good, even if your other devices have them.
- Contacts can see how many devices someone has, and which one wrote.
- A backup is as strong as its passphrase (Argon2id): it holds the identity
  key, and the messages. It has none of the keys that encrypt what the profile
  sends, so that a copy never uses a key twice: once restored, it starts new
  sessions with everyone. Without the passphrase, the file of several relays
  shows how many there are, and how large each profile is, not which ones.

## The people you talk to

- A message that disappears, or that its author deletes, goes from the devices
  that run Hearth unmodified: someone who wants to keep it can.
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
bytes that nobody accepts, for good if it gives them the highest version. A
relay can do the same anyway. Updates of the desktop app are
signed as identities sign, with both algorithms.
