---
title: Why Hearth
description: What Hearth is for, the choices behind it, and what it does not do yet.
---

Hearth is Discord the way it should be: the channels, the voice room you drop
into, the screen you share, for friends, a team or a club. Without the account,
the phone number, or trust in whoever runs the server.

## Principles

**No account.** Your identity is a key pair made on your device the first
time you start Hearth. There is nothing to sign up for, no email or phone
number, no password to leak. You share your ID, a short base58 string, with
the people you want to talk to.

**End-to-end encrypted, everything.** Messages, files, group membership and
voice are encrypted on your device and decrypted on your contacts' devices.
The relay that carries them cannot read them, and neither can whoever runs
it. Hearth uses well-studied protocols: PQXDH (X3DH with ML-KEM, against
future quantum computers) and the Double Ratchet for
conversations between two people, Sender Keys for groups, and a key per
participant for calls. See the [security model](../reference/security/).

**A relay you can run yourself.** The relay is a single small program, or a
container, that anyone can host. It routes encrypted messages, keeps them for
contacts who are offline, and forwards voice. It is built to be untrusted:
it never holds a key that would let it read anything.

**Room for your files.** A file can be 5 GB, and whoever runs the relay can
allow more or less. It goes from your disk to your friends' disks, encrypted
on the way, and goes on after a cut or a restart.

**Voice that holds up.** Calls use Opus with neural redundancy and
enhancement, echo cancellation and neural noise suppression. The bitrate
adapts from 6 to 48 kb/s to the network, and when a network blocks UDP,
Hearth falls back to TLS over TCP on its own. See [voice](../reference/voice/).

**Fast on every platform.** The interface is drawn on the GPU (Vulkan, Metal,
DirectX 12, WebGPU) and the client is written in Rust. The same code runs as a
desktop app on Windows, macOS and Linux, and in Chromium as WebAssembly.

**Open.** Hearth is Apache-2.0. Its protocol, its tests and its measurements
are in the repository; [performance](../reference/testing/) is checked
against recorded baselines on every change.

## Who it is for

- Groups who want a private place to talk and call, hosted by one of them or
  by someone they trust to keep it running, not to keep it private.
- People who would rather not hand a phone number or an email address to a
  chat service.
- Teams who need voice that stays clear on hotel Wi-Fi and mobile networks.

## What Hearth does not do yet

Hearth is young. Before you rely on it, know its limits:

- The relay sees **metadata**: who receives messages and when, and that a call
  takes place. Messages, files and calls go over an anonymous connection, but
  from the same address as the signed-in one. It cannot read content.
- **One device is the main one.** Your profile lives on your devices only, and
  only the main one can add or remove others. Keep a backup of its profile.
- **One service per conversation**: everyone in a conversation uses the same
  relay, or [several run together](../guides/deploy/#several-relays) by the
  same people. Relays run by different people do not talk to each other.
- The cryptography has **not been independently audited**.

The full list is in [known limits](../reference/security/#known-limits), and
what comes next is in the
[roadmap](https://github.com/mgl/hearth/blob/main/ROADMAP.md).
