---
title: Why Clos
description: What Clos does differently, and what it does not do yet.
---

Clos has the channels, voice rooms and screen sharing of Discord, for friends,
a team or a club. It needs no account, and whoever runs the server cannot read
what you say.

## No account, no identity check

Your identity is a key pair that the app makes the first time it starts. You
give your ID, a short text, to the people you want to talk to.

There is no email, phone number or password. Nobody will ask for your ID card or
a scan of your face either: there is no account to attach them to, and the relay
only knows a key.

## No telemetry

The app sends no usage data and no crash reports, and has no service that
watches which apps or games you run.
[What it looks at on your computer](../../security/metadata/#telemetry) fits in
a short list.

## End-to-end encryption

Messages, files, group names and calls are encrypted on your device, and opened
on those of the people you talk to. Conversations use the protocols of Signal,
PQXDH and the Double Ratchet, and signatures that also hold against future
quantum computers. The
[security model](../../security/overview/) has the details.

## Your own server

The relay is one small program, or a container. It carries encrypted messages,
keeps them for those who are offline, and forwards calls.
[Run one](../../relay/deploy/) for your group, or use that of someone you know.

## Files up to 5 GB

Whoever runs the relay can allow more or less. A file goes from your disk to your
friends' disks, encrypted on the way, and goes on after a cut or a restart.

## Calls on bad networks

Voice goes from 48 down to 6 kb/s with the network, and lost packets are
rebuilt. When a network blocks UDP, Clos goes through TCP.
[Bad networks](../../internals/bad-networks/) says what a call survives.

## A native app

The app is written in Rust and drawn by the graphics card, on Windows, macOS and
Linux. The same code runs in Chromium browsers.

## What it does not do yet

- The cryptography has **not been independently audited**.
- The relay sees **metadata**: who receives messages and when, and that a call
  takes place.
- Your profile is on your devices only: keep a [backup](../../use/devices/#back-up-and-move-your-profile).
- Everyone in a conversation uses the same relay, or
  [several run together](../../relay/cluster/) by the same people. One app can
  be on [several relays](../../use/relays/).
- There are no public communities.

See also the [known limits](../../security/limits/) and the
[roadmap](https://github.com/mgl/clos/blob/main/ROADMAP.md).
