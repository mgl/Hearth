---
title: Encryption
description: How messages, groups, calls, files and the profile are encrypted.
---

## Identities

An ID stands for two public keys, Ed25519 and ML-DSA-44: it is the Ed25519 key
moved, as a point of its curve, by a hash of both. Finding other keys for an ID
takes breaking the hash, with or without a quantum computer. A signature is one
of each key, and both must be right ([post-quantum](../post-quantum/)).

## Direct messages

A handshake derived from PQXDH starts a session, then the Double Ratchet changes
the key at every message.

- **PQXDH** is X3DH (signed prekey and one-time prekeys) with an ML-KEM-768 key
  next to the signed prekey, under the same signature. Where X3DH proves who
  starts a session with X25519 identity keys, Clos signs the handshake: see
  [what differs from Signal](../post-quantum/#what-differs-from-signal).
- **The Double Ratchet** uses AES-256-GCM and padding to 64 bytes. A forged or
  corrupted message never changes the state. Skipped keys are capped (against
  denial of service), replays are detected, and both sides may start at once.

## Groups

Each member has a hash chain (Sender Keys), sent to the others over the direct
sessions.

- **Who writes**: all members have the chain, so each message also comes with a
  proof for each reader: 16 bytes of HMAC-SHA256, under a key that only the
  writer and that reader have. No member can pass for another. The relay hands
  each device its own proof, which differs from the others.
- **Who reads**: the group takes a new secret whenever someone leaves or is
  removed, who then reads nothing more. The chains that every member reads
  go on: what they give opens nothing without that secret. Those of a channel
  that only some read, which whoever left had, are replaced as soon as a member
  does not read that channel: with the secret alone, such a member opens
  nothing there. Someone who comes back is given yet another secret, not that
  of what was said meanwhile, and no chain from before. A newcomer has no key to the past; the group may have
  whoever lets them in [give them the last messages](#roles-and-channels).
- **Who decides**: only the group's [administrators](#group-administrators)
  change it.

## Calls

Each participant has a media key, sent end to end only to those entitled to it:
the contact, or the group's members. A malicious relay cannot slip in a
listener.

- **Who listens**: whoever is given your key is shown in the call, even if their
  app keeps its own key back to listen unnoticed: they stay *connecting*.
- **When keys change**: whenever someone joins or leaves. The previous key is
  erased 10 s after the new one arrives.
- **Each frame** is encrypted with AES-256-GCM, with a counter-based nonce and a
  128-packet anti-replay window.
- **Who talks**: everyone in a call has that key, so it does not tell who made a
  packet. In a call of more than two, each packet of voice or video carries a
  proof for each of the others: 4 bytes of an HMAC-SHA256 of the packet, with a
  key that only the sender and that one have. A participant who makes a packet in
  the name of another passes with one chance in 2³² per packet sent.

## Files and pictures

Each file gets a random 256-bit key and is sealed in 64 KiB AES-256-GCM chunks.

- The nonce holds the chunk index and the associated data the chunk count, so the
  relay cannot reorder, swap, drop or append chunks.
- Photos (JPEG, PNG, WebP, GIF) lose their metadata before they are sealed, unless
  the sender asks for the original: only the parts that draw the picture are kept,
  so unknown ones go too. Their recipients do not learn where they were taken.
  A color profile stays, up to 8 KiB: it can name the screen or the camera it
  comes from.
- The relay stores only the sealed blob. The key, the blob id, the name, the type
  and the image dimensions travel inside the end-to-end encrypted message that
  announces the file.
- Received names lose their directories and their control and bidirectional
  characters.
- The desktop caches files sealed with their own key, next to the encrypted
  state.

## Group administrators

The relay knows nothing of groups, so each member works out by itself the result
of changes that two administrators make at once.

- The state of a group lists its administrators, oldest first, each with the
  number of changes they made. Of two states, members take the one where the
  oldest administrator who differs made more changes. This is a total order:
  whatever the order of arrival, everyone ends with the same state, and an old
  one never comes back. An administrator whose change lost makes it again on
  top of the state that won.
- Two devices of one administrator may count the same: a hash of the states
  then decides, and the device whose change lost makes it again. If one of
  them made more changes while the other was offline, those of the other are
  lost.
- A change is sent as what differs from the state before it, with a hash of
  both. A member who has another one before asks that administrator for all of
  it.
- Members take a state only from an administrator of the one they have, and
  one that leaves those before them as they are: their role, and the number of
  their changes. What an administrator did is taken from that administrator
  alone: a state that counts a change of an older one waits until the member
  has that change, and asks the older one for it. One who was removed, or lost
  the role, changes nothing any more.
- So nobody leaves for an administrator: one who leaves the group gives the
  role up first, by a change of their own, and the last one names the next
  member before. An administrator who is never online again stays on the
  list, and only an older one can take the role from them. If all
  administrators leave at the same moment, each before hearing of the others,
  the group may be left with none who is still there.
- Any administrator can add members, and remove those who are not older
  administrators.
  Name only people you trust with that.

### Roles and channels

Roles, bans, and whom each channel is for are part of the group's state, so only
administrators change them. Each member's app applies them to what it receives.

- **Who reads a channel**: a channel that not everyone reads has its own Sender
  Keys, sent only to its readers and renewed when one of them loses access or
  leaves the group, and for a bot that read everything, those of all channels. The others get none of its messages. Its name is in the state, which
  all members have.
- **Who writes**: the readers' apps drop what comes from someone who may not
  write there.
- **Voice rooms**: each has its own call, and apps give their media key only to
  members who may enter it. Its identifier comes from the group's secret: a
  member with a modified app can see on the relay that a call goes on in a room
  closed to them, but not hear it.
- **Moderators** do not change the state. They tell every member what they do,
  and each app checks that they may. One who removes a member is obeyed at once,
  but the group's secret changes only when an administrator is online: until
  then, that member can still open the outside of the group's envelopes, not the
  messages, for whoever writes takes another chain first.
- **In a group of more than 100**, members do not introduce themselves to each
  other. Who joins tells their name to the administrator who let them in, who
  tells the others: until someone writes, an administrator could give them
  another name. Their ID is what counts.
- **The last messages, given to a newcomer**, are a copy made by the
  administrator who lets them in. Nothing proves who wrote them, nor that none is
  missing: the app says who gave them.
- **A ban** names an ID. Its owner can make another one.

### Invite links

A link holds a random 128-bit secret, which every member's copy of
the group's state has, and the IDs of up to three administrators. Whoever
joins sends the secret to these, over a direct session; the first one online adds
them. The relay sees neither the link nor what is asked. A link is as good as
an invitation to anyone who reads it, until an administrator replaces or
removes it; removing a member, or a device of one, replaces it, and so does
taking the role from an administrator, whom it may name. Nothing in a link is
signed: who joins takes as the group what the first of those it names answers.
If one of them answers that the link no longer works, the request ends there;
if another one already answered, the app says that this may not be the group
that was meant. A link is to be taken only from someone you trust.

### Pictures and names

Those of the members travel over the direct sessions. A picture
is made on the device that chose it: scaled down to 128 pixels and encoded
again, which leaves out where and when it was taken. Those received are at
most 12 KiB, and refused if they are not JPEG images of that size.

## Authentication to the relay

- **Desktop**: a signature over a TLS exporter (channel binding), so
  it can be neither replayed nor relayed. The relay's certificate is pinned on
  first use (TOFU), or explicitly with `host:port#fingerprint`.
- **Browser**: browsers expose no TLS exporter. The client signs a fresh nonce
  from the relay, bound to the certificate hashes it accepted (or to the host
  name under the Web PKI), so a malicious relay cannot reuse the signature with
  another relay.

## At rest

- The client state is encrypted with AES-256-GCM, under a key derived with
  Argon2id (64 MiB, 3 passes) from a passphrase the app asks for at start,
  or, without one, under a random key stored beside the state. A
  passphrase can be set, changed or removed in the settings: the state is
  sealed again under the new key. A stored key is written before the state it
  opens, in a file of its own, and the one it replaces is deleted after, so
  the state always opens whenever the save stops.
- Each of your [relays](../../use/relays/) has a profile of its own, sealed the same
  way. The app keeps the passphrase in memory while it runs, to open and seal all of
  them with it. Whoever reads the disk sees how many there are, not which relays.
- The messages of each conversation are in a file of their own, sealed under
  a random key that only the state holds. Whoever reads the disk without the
  key of the state sees how many conversations there are, their sizes and
  when each last changed, but not whose they are.
- **The lock** of a running app asks for the same passphrase, and hides what it
  shows and what notifications say. The app goes on behind it, so its keys stay in
  memory: the lock stops someone at the screen, not someone who can read the memory
  of the computer. Quit Clos for that.
- **Desktop**: writes are atomic (fsync then rename). An exclusive lock
  stops two instances from making the ratchets diverge.
- **Browser**: IndexedDB (state and key in one transaction per save) and a
  Web Locks lock that refuses a second tab on the same profile.
