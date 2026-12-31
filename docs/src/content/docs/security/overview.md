---
title: Security model
description: What Hearth protects, from whom, and where to read more.
---

The relay is not trusted. A malicious one can refuse service: it cannot read
messages, listen to calls or impersonate users.

| | How it is protected |
|---|---|
| **Messages** | [PQXDH and the Double Ratchet](../encryption/#direct-messages), as in Signal |
| **Groups** | [Sender Keys](../encryption/#groups), under a secret changed whenever someone leaves |
| **Calls** | [A key for each participant](../encryption/#calls), changed whenever someone joins or leaves |
| **Files** | [A key for each file](../encryption/#files-and-pictures), sent in a message |
| **Who writes to whom** | [Sealed envelopes](../metadata/#sealed-envelopes), sent over an anonymous connection |
| **Quantum computers** | [A post-quantum algorithm](../post-quantum/) beside each classical one |
| **Your device** | [An encrypted profile](../encryption/#at-rest), with a passphrase if you set one |

The protocols are [proved in ProVerif, and part of the code in Lean](../proofs/).

:::caution[Not audited]
The cryptography has not been independently audited. Read the
[known limits](../limits/) before you rely on Hearth.
:::

## What the relay sees

| | Does the relay see it? |
| --- | --- |
| Message content, file content, call audio and video | No |
| Ratchet and handshake headers, group id, group sender and counters | No (sealed) |
| Sender of a queued message, on disk | No |
| Which identity sends a message | No: it comes over an anonymous connection |
| Who fetches whose prekey bundle, who downloads a blob | No: anonymous connection |
| Recipients, sizes (padded) and times of messages | **Yes** |
| Which messages are worth waking someone, and the push service of a device that [asks to be woken](../metadata/#waking-a-device) | **Yes** |
| Who is in a call | No: anonymous connections, under names made for that call |
| That a call takes place, how many are in it, when each one talks or shows a video, and how much it sends | **Yes** |
| Who is online, and the status they write | No, but it can [guess](../metadata/#who-is-online) |
| Who uploads a blob | No: anonymous connection, paid with [tokens](../metadata/#upload-tokens) |
| Size of a blob | **Yes** |
| IP addresses | **Yes**, like any server: the signed-in and the anonymous connection of a client share one |

## Check who you talk to

Each contact has a 60-digit safety number, to compare in person or over a
trusted channel ([how](../../use/contacts/#verify-a-contact)).

## Report a vulnerability

Privately, as described in
[SECURITY.md](https://github.com/mgl/hearth/blob/main/SECURITY.md).
