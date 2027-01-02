---
title: Several devices
description: How the devices of a person find, trust and update each other.
---

An ID stands for the public half of a key that only signs a numbered list of devices
(`clos_crypto::devices`). It is a point of the curve of Ed25519: the Ed25519
half of that key, moved by a hash of the whole of it (`clos_crypto::identity`).
Other keys under the same ID would take breaking the hash, as if the ID were a
plain hash, and the owner of the key has the secret number of the ID itself. Each device has keys, prekeys and sessions of its
own, and it is a device that signs in to the relay. The client adds people and
devices up (`engine/devices.rs`): a message for someone is encrypted for each
of their devices, and one from any of them is from that person. Contacts,
group members and those in a call are people.

A first message carries the sender's ID and list, with the handshake of the
session: about 10 kB. So do the next ones, until the device they go to has
answered or the relay has stored one of them, which it delivers first. After an
hour without an answer, one more message carries them. A device is believed only if it is on a list
signed by the ID, and its own ID says that it belongs to it: the ID of a device
is made the same way from its keys and from the ID it speaks for. Nobody can list the device of
someone else as theirs. It then speaks for
that person until a later list leaves it out: its sessions are dropped, and
the groups it was in change their keys.

The relay keeps a **record** of the list for those who only have the ID. The
client writes it when it connects to a relay that may not have it, and reads that of a new contact or
group member before its first message to them.

- It is sealed under a key made from the ID, always at the same size. The relay
  knows neither whose list it is nor how many devices are on it.
- It is signed by its **writer**: the ID multiplied by a number that is a hash
  of the ID. Only the main device has the secret number of the ID, so only it
  signs as that writer; whoever has the ID computes the writer, and cannot
  sign. The relay sees the writer and cannot find the ID from it.
- Its slot is a hash of the writer. The relay keeps a record only in the slot
  of the key that signed it: nobody else can write where a list is expected,
  whether one is there or not.
- `PutRecord` and `GetRecord` go over the anonymous connection. The first
  record of a slot takes an upload token. A later one must have a higher
  version. The same list always gives the same record, which the relay takes
  again.
- A record that nobody reads or writes for 180 days goes.

The first device is the main one: it alone has the key of the ID, and adds and
removes the others (`engine/linking.rs`).

1. It shows a **link code** of 26 characters, which serves one device for ten
   minutes. From this secret of 128 bits come an address on the relay, where
   the main device then receives, and the keys that seal what both say
   (`clos_crypto::link`).
2. The new device, still a new profile, uses the same relay. The user types the
   code there, and it writes to that address: first its keys, with an X25519
   key and an ML-KEM key that it makes for this exchange, then, once it knows
   the ID, that it asks to belong to it, and its name. The main device answers
   the first with the ID, an X25519 key of its own and a secret for the ML-KEM
   key. It answers one device for a code, always the same.
3. Both devices show six digits, which the user compares: the code alone would
   let whoever read it answer for either device. The digits are a hash of the
   ID, of the keys of the new device, of 32 random bytes from each device and
   of the four keys of the exchange (`clos_crypto::link::check`). The new
   device sends the hash of its bytes with its keys, and the bytes themselves
   only once it has those of the main device; the main device gives its own
   only after that hash, and holds the new device to it. Neither can so choose
   its bytes to reach given digits: someone between the two has one chance in
   a million, once for a code. The main device answers one device for a code
   and shows its digits once; the new device refuses a code whose digits it
   has shown, for as long as the code could serve.
4. The user accepts it on the main device, which signs the new list, tells
   everyone it knows, and gives a copy of the profile: contacts, groups,
   messages and the keys of files, but none of its own keys. The copy goes
   through the relay as a file does. It has the latest messages that fit in
   16 MiB. Where it is and the key that opens it go to the new device under
   the key that the four keys of the exchange give (`link::CopyKey`), then
   under the keys of the code.
5. Once the user has said on the new device that the digits match, it takes the
   copy, keeps its own keys, and starts again under the ID that these keys have
   as a device of that person.

What each gives: the code, as long as nobody else has it, keeps the exchange
to the two devices, against a quantum computer too, since its keys come from
no key agreement. The digits do so when someone else has the code, and runs
the relay: a device that the user did not compare is not added, the new
device joins no other ID, and only the two devices that showed the same
digits can read the copy or make one that the new device takes. That part
rests on X25519 and ML-KEM together.

To remove a device, the main one signs a list without it. The device learns it
from that list and disconnects. Versions of the list follow the clock, so that
a main device restored from a backup signs later ones than before; it also
takes from the relay the list it had signed since.

The devices of a person keep each other up to date over their own sessions
(`engine/sync.rs`):

- What one sends in a conversation goes to the others too. In a group, they
  receive it as the members do.
- Reading, muting, pinning or clearing a conversation, adding, renaming,
  removing or blocking a contact, leaving a group and changing the name shown
  are done again on the others. Of two that disagree, the later one wins, by
  the clock of the device where it was done.
- An incoming call rings on all of them until one answers or refuses. A person
  is in a call with one device at a time.
- Audio devices, volumes, voice settings, alerts, the passphrase and the relay
  stay those of each device.
- A contact who has not heard of a new device yet writes to the others. The
  main one passes it on: each message says which list its sender knows.
- Two devices of a group's administrator may change it at the same time
  ([what happens then](../../security/encryption/#group-administrators)).
