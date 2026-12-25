---
title: Bad networks
description: What Hearth's calls survive, measured, how they do it, and where they stop.
---

Hearth is built for calls on hotel Wi-Fi, a train or the edge of a cell. This
page says what a call survives and what it does not. How each mechanism works
is in [Voice](../voice/#resilience).

## What a call survives

Each scenario is 12 s of synthetic speech through a real relay and an emulated
link. "Concealed" is the share of the audio that nothing could rebuild, and
that the decoder had to invent: speech sounds broken above 10 %, and is hard to
follow above 30 %.

| Link | Concealed | |
|---|---|---|
| Clean | 0 % | |
| 5 % loss | 1.7 % | |
| 30 % loss | 1.4 to 2.1 % | the same when the loss is on the listener's side |
| 50 % loss | 5.7 to 7.2 % | |
| 33 % loss, in 200 ms bursts | 8.2 to 9.5 % | up to 120 ms more latency |
| Satellite, 600 ms round trip, 2 % loss | 1.0 % | the latency is the path's own |
| Uplink 16 kb/s, 300 ms | 9 % | everything arrives, p95 latency 450 to 620 ms |

To run them, very bad networks included:

```bash
HEARTH_HARSH=1 cargo test --release -p hearth-client --test weak_network -- --nocapture
```

The usual weak networks run in CI with limits: see
[Testing](../testing/#weak-networks).

## How

| Problem | Answer |
|---|---|
| **Loss** | Each packet carries a compressed copy of the last moments of speech (FEC, then DRED), from the start of a call. The relay tells the senders what the listeners lose. |
| **Bursts** | The playout delay grows up to 240 ms, to wait for the packet that rebuilds the burst. |
| **Narrow link** | Down to 6 kb/s of Opus in 120 ms packets, 12 kb/s on the wire. Connecting gets more time after each timeout. |
| **Blocked UDP** | TLS over TCP on the same port; a WebSocket in the browser. |
| **Web-only firewall** | [Put the relay on port 443](../../guides/deploy/#restrictive-networks). |
| **HTTP proxy** | A tunnel through the system's proxy, with PAC, basic authentication, and NTLM or Kerberos on Windows. |
| **No call possible** | [Voice messages](../../guides/user-guide/#voice-messages), which wait for the network. |

## Where it stops

- **Under about 12 kb/s**, a call does not fit: what is sent waits in the
  link's queue, and arrives seconds late. Send a voice message.
- **Long bursts** outlast the playout delay. A longer delay would rebuild them,
  and make every conversation slower.
- **Kerberos proxies** are only supported on Windows.
- **A browser behind a UDP block** needs a relay with a CA certificate: a
  WebSocket cannot pin one.

## Considered

- **Several links at once** (QUIC multipath, Wi-Fi with cellular): quinn does
  not implement it. Worth another look when it does.
- **QUIC through a proxy** (MASQUE, RFC 9298): few proxies support it.
- **Another codec** (Codec2, Lyra): little gain over Opus at 6 kb/s with DRED
  and OSCE, and twice the decoders on every platform.
- **Error correction across packets** (Reed-Solomon, RaptorQ): DRED already
  covers bursts of up to 1 s, for a fraction of the bitrate.
