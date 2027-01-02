---
title: Formal verification
description: What is proved of the protocols, in ProVerif, and of the code, in Lean.
---

The protocols are modelled in [ProVerif](https://bblanche.gitlabpages.inria.fr/proverif/)
and proved against an attacker who holds the network, the relay included
([formal/README.md](https://github.com/mgl/clos/blob/main/formal/README.md)):

- **Signatures and IDs**: nobody signs for an ID as long as Ed25519 or ML-DSA
  holds, and an ID names one public key, for an attacker who computes on the
  curve as the code does, with a quantum computer too.
- **Starting a session**: the first messages stay secret once both identity
  keys leak, and even if a quantum computer breaks X25519 while the session
  runs, or if ML-KEM is broken instead; each side takes a message as the
  other's only if the other sent it.
- **Double Ratchet**: forward secrecy, and secrecy again one turn after the
  state leaked; against a quantum computer, after an ML-KEM exchange, whose
  secret is tied to the key and the ciphertext that made it.
- **Sealed envelopes**: only the recipient learns who wrote; the relay, even
  with a quantum computer, cannot tell who sent an envelope, whether
  it is of a session or a group, or which envelopes belong together.
- **Groups, files and calls**: a removed member or participant reads
  nothing afterwards, a newcomer nothing before; no member passes for
  another in a group; files are put together only as sealed.
- **Who runs a group**: a member takes a change only from an administrator,
  as that one made it and for that group, nothing from someone who lost the
  role, and what an administrator did from that one alone.
- **Channels that only some read**: what is said there stays secret from the
  other members, and from a reader who loses the role, leaves, or comes back
  without it.
- **Invite links of groups**: the relay learns no secret from a request to
  join, and an administrator lets in only who had the link. A link is as
  good as each administrator it names, and the last messages given to who
  joins are vouched for by who gave them only.
- **Bots**: one that is limited to what is addressed to it reads nothing else,
  even in league with the relay; it gives only the roles that administrators
  left to bots, through one of them.
- **Several devices**: a device counts as someone's only if their root key
  listed it and it speaks for them; the code that adds a device lets in the
  device whose six digits were compared, and the copy of the profile is for
  those two devices alone, even if someone else has the code and runs the
  relay. A device taken off a list no longer speaks for its person to who
  holds the later list.
- **Contacts**: two people who compared their safety numbers hear only each
  other's devices and write to no other key, whatever the relay did to the
  links that gave them their IDs.
- **The list of devices on the relay**: only the owner of an ID writes where
  its list is kept, and whoever reads it takes only a list that the ID signed,
  from a malicious relay or a quantum computer too; the relay cannot tell
  whose list a record is as long as it does not have the ID.
- **Upload tokens and entries**: the relay cannot tell who got the token that
  pays for an upload, nor whose entry opens an anonymous connection to a
  private relay, as long as it gives everyone the same key. A relay takes
  only tokens that it made, for that purpose, and as many as it counted.
- **Private relays**: someone is served only once an operator accepted them,
  by a code that nobody else can have; after a person, a device or a guest
  is gone, they are let in no more. A private relay that gives each
  anonymous connection a key of its own can still tell whose it is: this is
  not proved, and [said with what a relay sees](../metadata/#private-relays).
- **Signing in to the relay**: a malicious relay cannot pass a client's
  signature on to another.
- **Waking a device**: only a message from someone the recipient welcomes
  wakes it, and someone who was blocked is a stranger again.
- **Relays of a cluster**: two relays link only when both prove the secret of
  the cluster, over that connection.
- **Updates**: the desktop app installs only a file that the project
  released, for its system, as a version above its own. That it is the last
  release is not proved: a signed list has no date.
- **Profiles and backups on disk**: what they hold stays secret without the
  passphrase, and only a file saved under it opens. Two properties do
  not hold, and are [known limits](../limits/#your-devices): that an older
  copy put back is noticed, and that a backup file of several profiles is
  whole.

Each model also comes with mutants of the code, which drop one check each:
every one of them must break a property, so the models see what the checks
prevent. CI runs them on changes to the models or to the code that they stand
for, and every week. What the models leave out, and what they showed that is
still open, is listed with them.

Part of the Rust code is proved too: Aeneas translates it to Lean, where the
proofs are checked at each change. They cover the media and record parsers, the
replay window (a packet is taken once), padding, the sealing of files (what
opens is what was sealed, whole), the messages and first messages already
taken, which list of devices is kept, the chain of keys of a sender in a group,
the keys kept for messages that did not come, what a blob and a message cost a
relay, and the rules of a group's administrators. The algebra of the curve that
IDs rest on is proved there as well, and so are three models written by hand of
code that is not translated: which state of a group a member keeps, the roles
that bots give, and the record that a relay keeps of a list of devices. The
same page says what the proofs trust, what is argued on paper only (that a hash
does not give a second key for an ID), and what is not proved.
