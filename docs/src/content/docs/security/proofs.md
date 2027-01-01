---
title: Formal verification
description: What is proved of the protocols, in ProVerif, and of the code, in Lean.
---

The protocols are modelled in [ProVerif](https://bblanche.gitlabpages.inria.fr/proverif/)
and proved against an attacker who holds the network, the relay included
([formal/README.md](https://github.com/mgl/hearth/blob/main/formal/README.md)):

- **Signatures and IDs**: nobody signs for an ID as long as Ed25519 or ML-DSA
  holds, and an ID names one public key, for an attacker who computes on the
  curve as the code does, with a quantum computer too.
- **Starting a session**: the first messages stay secret once both identity
  keys leak, and even if a quantum computer breaks X25519 while the session
  runs, or if ML-KEM is broken instead; each side takes a message as the
  other's only if the other sent it.
- **Double Ratchet**: forward secrecy, and secrecy again one turn after the
  state leaked; against a quantum computer, after an ML-KEM exchange.
- **Sealed envelopes**: only the recipient learns who wrote; the relay, even
  with a quantum computer, cannot tell who sent an envelope, whether
  it is of a session or a group, or which envelopes belong together.
- **Groups, files and calls**: a removed member or participant reads
  nothing afterwards, a newcomer nothing before; no member passes for
  another in a group; files are put together only as sealed.
- **Bots**: one that is limited to what is addressed to it reads nothing else,
  even in league with the relay.
- **Several devices**: a device counts as someone's only if their root key
  listed it and it speaks for them; the code that adds a device lets in that device
  only.
- **The list of devices on the relay**: only the owner of an ID writes where
  its list is kept, and whoever reads it takes only a list that the ID signed,
  from a malicious relay or a quantum computer too; the relay cannot tell
  whose list a record is as long as it does not have the ID.
- **Upload tokens**: the relay cannot tell who got the token that pays for an
  upload, as long as it gives everyone the same key.
- **Signing in to the relay**: a malicious relay cannot pass a client's
  signature on to another.

Each model also comes with mutants of the code, which drop one check each:
every one of them must break a property, so the models see what the checks
prevent. CI runs them on changes to the cryptography and every week. What
the models leave out is listed with them.

Part of the Rust code is proved too: Aeneas translates it to Lean, where the
proofs are checked at each change. They cover the media and record parsers, the
replay window (a packet is taken once), padding, the sealing of files (what
opens is what was sealed, whole), the messages and first messages already
taken, and the rules of a group's administrators. The algebra of the curve that IDs rest on is
proved there as well. The same page says what the proofs trust, what is argued
on paper only (that a hash does not give a second key for an ID), and what
is not proved.
