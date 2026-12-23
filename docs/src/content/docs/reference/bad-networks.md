---
title: Very bad networks (study)
description: Where Hearth's calls and messages stop working, measured, and what a fallback for very bad networks should look like.
---

This page is a study, not a description of shipped behaviour. It measures
where the current stack stops working and proposes what to build, in order.
[Voice](../voice/) describes what exists today.

## What "very bad" means

Hearth already handles the usual weak networks: 15 % loss in bursts, a
congested 32 kb/s uplink, a slow listener, a UDP-blocking firewall. "Very
bad" here means the links where that is not enough:

| Kind | Typical case | What it breaks |
| --- | --- | --- |
| Heavy loss | Wi-Fi at the edge of range, a crowded event, interference | Loss recovery |
| Narrow link | 2G/EDGE, a cellular cell at its edge, rationed data | The bitrate floor, connection setup |
| Long delay | Geostationary satellite, links routed far away | Interactivity |
| Hostile middlebox | HTTP-only proxies, deep packet inspection, port 443 only | Reachability |

## Measurements

The weak network bench (`crates/client/tests/weak_network.rs`, see
[Testing](../testing/)) runs a real relay and two clients through a userspace
emulator. The scenarios below are in the bench behind `HEARTH_HARSH=1`; they
impair the caller's uplink only:

```bash
HEARTH_HARSH=1 cargo test --release -p hearth-client --test weak_network -- --nocapture
```

One run on a Linux container, 12 s of synthetic speech per scenario.
"Concealed" is the share of audio that FEC and DRED could not rebuild and
that neural concealment had to invent; above roughly 10 % speech starts to
sound broken, above 30 % it is hard to follow.

| Scenario | Opus | On the wire | Delivered | Latency p50 / p95 | Concealed |
| --- | --- | --- | --- | --- | --- |
| 30 % loss, 80 + 60 ms jitter | 41 kb/s, 20 ms | 71 kb/s | 70.5 % | 116 / 140 ms | 10.9 % |
| 50 % loss, 80 + 60 ms jitter | 41 kb/s, 20 ms | 70 kb/s | 52.1 % | 116 / 140 ms | 21.0 % |
| 33 % loss in 200 ms bursts | 41 kb/s, 20 ms | 70 kb/s | 72.7 % | 119 / 140 ms | 13.9 % |
| Uplink 24 kb/s, 300 ms | 12 kb/s, 60 ms | 21 kb/s | 100 % | 451 / 560 ms | 4.3 % |
| Uplink 16 kb/s, 300 ms | 12 kb/s, 60 ms | 20 kb/s | 76.3 % | 2294 / 3400 ms | 35.9 % |
| Uplink 10 kb/s, 300 ms | 12 kb/s, 60 ms | 20 kb/s | 47.4 % | 3390 / 3472 ms | 66.7 % |
| Satellite, 600 ms RTT, 2 % loss | 39 kb/s, 20 ms | 69 kb/s | 96.0 % | 318 / 332 ms | 6.1 % |

Connecting to the relay took 10 s at 10 kb/s and 23 s at 16 kb/s, where the
first two attempts hit the 8 s connection timeout.

:::note[Since this study]
The lifeline mode (step 2 below) and a connection deadline that doubles
after each timeout (step 3) hold a call on the 16 kb/s uplink: 100 %
delivered at 6 to 13 kb/s, p95 450 to 620 ms once settled, 9 % concealed.
That scenario now runs in every CI run, with limits in `perf/baseline.json`.
:::

What the numbers say:

1. **The bitrate floor is too high for narrow links.** At its floor the
   client sends 12 kb/s of Opus in 60 ms packets, 20 kb/s on the wire once
   about 95 bytes of headers per packet are counted. On a 16 kb/s link the
   queue fills up, latency reaches seconds and the link's buffer drops what
   does not fit. The rate controller does its job, it simply has nowhere
   lower to go.
2. **Connecting is fragile on narrow links.** The connection attempt has a
   fixed 8 s deadline. When the handshake is slower than that, the attempt
   is abandoned, but its packets are still in the link's queue and slow the
   next attempt down.
3. **Heavy random loss is only partly recovered.** The sender does not react
   to loss (rightly: loss without delay is not congestion), and DRED rebuilds
   many lost frames, but 21 % of the audio is still concealed at 50 % loss.
   With random loss, gaps longer than the redundancy each packet carries
   (about 100 ms at full rate) are rare, so the limit is probably the playout delay (at most 120 ms plus
   one packet), which is too short to wait for the packet that carries the
   redundancy. This needs a measurement before any change.
4. **Long delay alone is fine.** On a satellite path latency is the path's
   own; there is nothing to recover, only physics.

### Loss on the listener's side

The bench also impairs the callee's downlink, the relay-to-listener hop
(same run conditions, the caller's uplink clean):

| Scenario | Delivered | Latency p95 | Concealed | Rebuilt by FEC / DRED | Connect |
| --- | --- | --- | --- | --- | --- |
| Caller uplink 30 % loss | 70.8 % | 140 ms | 10.9 % | 88 / 50 frames | 1.8 s |
| Callee downlink 30 % loss | 70.1 % | 151 ms | 16.0 % | 86 / 28 frames | 1.5 s |
| Caller uplink 33 % in bursts | 73.3 % | 140 ms | 12.2 % | 13 / 51 frames | 0.6 s |
| Callee downlink 33 % in bursts | 70.7 % | 151 ms | 23.8 % | 6 / 11 frames | 9.4 s |
| 30 % loss both ways | 49.8 % | 265 ms | 23.6 % | 86 / 123 frames | 1.5 s |

The same loss leaves 1.5 times as much audio concealed when it hits the
listener, and twice as much in bursts. The encoder sizes its redundancy from the loss it can see: the loss its
transport measures on its own uplink, and the loss of the media it receives.
Nothing tells it what its listeners lose on their downlinks, so with a clean
uplink it announces the minimum expected loss to libopus, which then carries
little Deep Redundancy: in bursts, a fifth of the DRED recoveries of the
uplink case. Each receiver already measures its loss (it shows in the call
quality indicator); it only needs to reach the senders.

:::note[Since this study]
The relay now measures the loss on each member's downlink from its own QUIC
statistics and sends the worst one to the senders with the rate cap. With
it, the callee's downlink at 30 % loss conceals 10.4 % of the audio (FEC 99,
DRED 51 frames), as on the caller's uplink, and 16.1 % in bursts (FEC 8, DRED
31 frames).
:::

Connecting took under 2 s in these scenarios, except with loss in bursts on
the downlink: 9.4 s, and 8.8 s in an earlier run, as a burst that swallows
handshake packets costs retransmission timeouts. Connection times on narrow
links vary from run to run (9 s and 18 s on the 16 kb/s uplink).

### Where the concealed audio comes from

The bench now counts, among the concealed frames, the underruns: frames
played while waiting for a packet, nothing newer having arrived. A one-off
run that also logged each lost frame the jitter buffer could not rebuild
(when it was sent, its level, and what redundancy the next packet held)
shows three sources (12 s of speech, 600 frames, per scenario):

| Scenario | Concealed | Underruns | Lost frames not rebuilt |
| --- | --- | --- | --- |
| Clean | 5.4 % | 31 | 0 |
| 30 % loss | 10.8 % | 32 | 30; in a second run, all in the first 3.2 s |
| 50 % loss | 18.6 % | 67 | 40; in a second run, all but 6 in the first 3.2 s |
| 33 % in 200 ms bursts | 13.2 % | 63 | 13; in a second run, all in the first 3.2 s |

1. **The end of each sentence.** The synthetic speech pauses every 2 s.
   The sender sends nothing during silence (DTX), so the receiver cannot
   tell a pause from a loss: it conceals for 250 ms before it stops the
   stream. That is the 31 frames, 5 % of the audio, of every scenario, the
   clean one included. They are not lost audio, but they are counted as
   loss: the measured loss rises to 5 % after each sentence on a
   clean link, which the call quality indicator shows and the encoder
   answers with redundancy.
2. **The start of a call.** A call starts at 24 kb/s and ramps up, and
   libopus adds no DRED below about 32 kb/s; once it does, its depth grows
   over the next second. Every frame lost at random that nothing rebuilt
   was lost in the first 3 to 5 s. After that, FEC and DRED rebuilt all of
   them, at 50 % loss too. The DRED depth is not the limit.
3. **Bursts longer than the playout delay.** A 200 ms burst outlasts the
   delay (at most 120 ms), so the buffer runs dry and conceals while it
   waits; the frames themselves are rebuilt from the DRED of the first
   packet after the burst, and the extra delay is trimmed later. In bursts,
   the underruns beyond the sentence ends (about 30 frames) are the
   concealment: the playout delay is the limit there.

:::note[Since this study]
The first DTX packet of each pause is now sent, and the receiver stops on
it; an underrun no longer counts as a loss. Concealed audio: 0.0 % on a
clean link (5.4 % before), 1.7 % at 5 % loss (6.2 %), 6.2 % at 30 % loss
(10.8 %), 14.1 % at 50 % loss (18.6 %), 1.0 % over the satellite hop
(6.1 %). Bursts are unchanged (13.4 %): the playout delay is next.
:::

:::note[Since this study]
When losses are frequent and come in bursts, the playout delay now grows up
to 240 ms, to wait for the packet after the longest recent burst, and the
loss rate is learnt from the first frames of a call. In 200 ms bursts,
8.8 % of the audio is concealed instead of 13.4 % (44 underruns instead of
72); 6.4 % instead of 7.9 % in the 15 % bursts. The cost is latency: up to
120 ms more on such networks.
:::

:::note[Since this study]
Two changes carry redundancy from the start of a call. The loss rate is
taken in full from the first 20 packets (it was averaged with an assumed
zero, and took seconds to catch up), and the encoder follows it at once
(it did once a second). Under 10 % loss or more between 20 and 32 kb/s,
in-band FEC gives way to Deep Redundancy: with FEC, libopus 1.6 gives DRED
70 % of the bitrate above 20 kb/s, nothing usable at 24 kb/s; without it,
80 % above 12 kb/s. Concealed audio, two runs each:

| Scenario | Before | After |
| --- | --- | --- |
| 30 % loss | 6.7 to 7.0 % | 1.4 to 2.1 % |
| 50 % loss | 12.4 to 18.4 % | 5.7 to 7.2 % |
| Callee downlink 30 % loss | 5.0 to 5.3 % | 1.5 to 2.4 % |
| 33 % in 200 ms bursts | 8.6 to 9.1 % | 8.2 to 9.5 % |

Starting calls at 32 kb/s instead of 24, where DRED comes with FEC, did
slightly better under loss (0.7 to 0.9 % at 30 %), but cost on links
narrower than the start: when the uplink fell from 1 Mb/s to 40 kb/s, 5.6
to 8.4 % concealed instead of 3 %, and a p95 latency of 579 to 906 ms
instead of 352. Calls still start at 24 kb/s.
:::

Not measured yet: loss during the handshake on its own, and the TCP
fallback under loss.

## Options

### Lower the floor: a lifeline mode

Opus goes down to 6 kb/s (narrowband SILK) and packs up to 120 ms of audio in
one packet. At 120 ms the 95 bytes of headers cost 6.3 kb/s instead of
12.7 kb/s at 60 ms:

| Opus | Packet | Headers | On the wire |
| --- | --- | --- | --- |
| 12 kb/s | 60 ms | 12.7 kb/s | 24.7 kb/s |
| 8 kb/s | 120 ms | 6.3 kb/s | 14.3 kb/s |
| 6 kb/s | 120 ms | 6.3 kb/s | 12.3 kb/s |

A lifeline mode below today's floor would keep a call intelligible on a
16 kb/s link, at the price of narrowband voice and 120 ms more latency.
OSCE (LACE/NoLACE) on the receiver already improves low-bitrate SILK. The
receiver already places packets of any length on its timeline and the rate
controller already trades bitrate for packet length, so this is mostly a
change to the rate tuning (`proto::rate`, `client::congestion`), the minimum
cap the relay can set, and tests.

Shrinking the media header (8-byte sender tag and counter) saves at most
about 10 bytes per packet, under 1 kb/s at 120 ms: not worth a protocol
change on its own.

### Make connecting work on narrow links

- Replace the fixed 8 s deadline by one that tolerates progress: keep the
  attempt alive while handshake bytes keep arriving, and only time out after
  a period with no progress.
- Measure what a connection sends before the first message can flow
  (handshake, certificate, authentication, prekeys, profile) and trim it. The
  certificate is pinned, so raw public keys (RFC 7250) instead of an X.509
  certificate would save most of the server's first flight; this depends on
  support in rustls and in browsers, and the browser path cannot use it.

### Recover more under heavy loss

- Measured (see above): random loss is fully recovered once a call has
  ramped up; what remains is the sentence ends, the call start and bursts.
- Sentence ends: do not count the wait after the last packet as loss, and
  send the first DTX packet of a silence so the receiver stops at once
  instead of concealing for 250 ms.
- Call start: carry redundancy from the first packet. Done (see above):
  the loss is known from the first 20 packets, and DRED replaces FEC under
  heavy loss at the starting bitrate.
- Bursts: let the playout delay grow past 120 ms when losses come in
  bursts, as it already does between sentences.
- Packet duplication (each packet sent twice, spaced apart) is the simplest
  tool and costs double the bitrate. It only pays off in the lifeline mode,
  where packets are small and rare, and on independent losses.

### Get through hostile middleboxes

- **Port 443.** The relay listens on 7443. A deployment on 443 (UDP and TCP)
  gets through most "web only" firewalls with no code change; the deployment
  guide shows it. Done.
- **HTTP proxies.** Corporate networks that only allow an HTTP proxy need the
  TCP fallback to go through `CONNECT`. Done for proxies named by
  `HTTPS_PROXY`, `ALL_PROXY` or the Windows and macOS settings, with basic
  authentication and the exceptions (`NO_PROXY`); the proxy also resolves
  the relay's name, for networks without outside DNS. Done too for proxies
  a script chooses (PAC), which the system fetches and runs, and for those
  that ask for NTLM; on Windows, the app signs in to them as the user, with
  Kerberos where the domain has it. Left: Kerberos on Linux and macOS.
- **Browsers.** WebTransport over HTTP/2 would be the natural fallback, but
  its specification is still an IETF draft and no browser ships it that we
  could confirm. Done instead: a WebSocket to the relay's TCP port carries
  the same records as the desktop TCP fallback, raced against WebTransport
  after 1.5 s. It needs a relay with a CA certificate, since a WebSocket
  cannot pin one.
- **MASQUE.** `CONNECT-UDP` (RFC 9298) tunnels QUIC through an HTTP proxy
  that supports it, keeping QUIC's loss behaviour. Few proxies do today, so
  this comes after the TCP options.

### Use several links at once

QUIC multipath sends over Wi-Fi and cellular at the same time and could
duplicate voice across both, which covers the moment one of them fails.
quinn 0.11 does not implement it; noq, a quinn fork by the iroh team, does.
Switching QUIC stacks is a large change for a gain limited to devices with
two working links, so it waits until the options above are done.

### Fall back to asynchronous voice

Below about 12 kb/s, or when loss and delay make a conversation impossible,
no real-time protocol helps. The honest fallback is the one messaging apps
use: record a voice message and send it like a file. Messages already go
through the relay's store-and-forward queue and survive disconnections, and
Opus at 6 to 12 kb/s makes a minute of speech 45 to 90 KB. The call screen
could offer it when the lifeline mode itself fails.

### Not recommended

- **Another codec** (Codec2, Lyra and other neural codecs). They reach lower
  bitrates, but the gain over Opus at 6 kb/s with DRED and OSCE is small
  for voice that must stay natural, and a second codec doubles the decoder
  work on every platform, including the browser build.
- **Forward error correction across packets** (Reed-Solomon, RaptorQ). DRED
  already covers bursts up to 1 s inside the codec, where it costs a
  fraction of the bitrate.

## Recommended plan

1. Measure: add the missing scenarios (downlink loss, loss during the
   handshake, TCP under loss) and per-frame recovery logging. Downlink loss
   is measured, and the relay now reports it to the senders.
2. Lifeline mode: 6 to 8 kb/s in 120 ms packets, so a call fits in 16 kb/s.
3. Progress-based connection timeout, then trim the bytes sent while
   connecting.
4. Heavy loss: measured. Sentence ends, bursts and the start of a call
   are fixed.
5. Reachability: deployment on 443, desktop `CONNECT` through HTTP
   proxies and a WebSocket fallback for the browser are done; left: PAC
   files.
6. Voice messages as the asynchronous fallback.
7. Later: QUIC multipath.

Each step is a pull request with the bench scenario that proves it.
