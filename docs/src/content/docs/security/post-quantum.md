---
title: Post-quantum
description: How Hearth resists an attacker with a quantum computer, and what differs from Signal.
---

A quantum computer able to break X25519 and Ed25519 does not exist yet, but
traffic recorded today could be decrypted once one does, and identities made
today should outlive that day. Hearth pairs a classical algorithm with a
post-quantum one wherever a public key protects people from each other or from
the relay: an attacker has to break both.

- **Sessions** start with a hybrid key agreement. The signed prekey has an
  X25519 key and an ML-KEM-768 (FIPS 203) one, and the root key of the session
  comes from both secrets, salted with a hash of the handshake (both
  identities, all the keys and the ciphertext). Every later key descends from
  that root key, and group keys, call keys and file keys travel inside these
  sessions: contents, files and voice are protected against "record now,
  decrypt later".
- **Signatures** are Ed25519 and ML-DSA-44 (FIPS 204) together. Identities,
  device lists, prekeys, handshakes and signing in to the relay all use them.
  They take 2,484 bytes, so nothing that is sent often carries one: the
  messages of a session or a group are authenticated with shared keys. ML-DSA-44
  rather than a higher level keeps a new contact quick on a slow link; its
  strength is that of AES-128, like the Ed25519 half today.
- **Sealed envelopes** hide who writes with ML-KEM too: see
  [below](../metadata/#sealed-envelopes).
- **The Double Ratchet** heals after a leak even against a quantum computer:
  besides the X25519 exchange of each turn, one turn in sixteen starts an
  ML-KEM one, whose secret goes into the root key. Each half (1.2 kB and
  1.1 kB) goes with the first message of a turn, and again at the next turn
  until the other side has it.
- **The connection to the relay** is TLS 1.3 or QUIC with the hybrid
  X25519MLKEM768 key exchange preferred (rustls on the desktop and the
  relay; Chromium negotiates it too).
- **ML-KEM and ML-DSA keys come from 64 and 32-byte seeds** that the profile
  keeps. ML-KEM is RustCrypto's `ml-kem` on every target, as aws-lc-rs cannot
  derive a key from its seed; ML-DSA is aws-lc-rs on the desktop and
  RustCrypto's `ml-dsa` in the browser. Tests check each against the other.

What stays classical, and why it does no harm to what people say or to whom:
see [known limits](../limits/).

## What differs from Signal

- **The handshake is signed**, by whoever starts a session, instead of mixing
  in X25519 identity keys, which a quantum computer would break. There is no
  X25519 identity key at all. Two consequences. Someone who steals your
  identity key cannot start sessions with you in the name of others, as X3DH
  allows. But the signature proves to anyone you show it to that its author
  started a session with you: X3DH leaves no such proof. It says nothing of
  the messages, which either side could have made.
- **Group messages are not signed**, for the same reason of size: the proofs
  convince the readers and nobody else.
