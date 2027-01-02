---
title: Voice
description: Echo, noise, codec, loss recovery and rate control in calls.
---

## Microphone (desktop)

<ol class="flow">
	<li>Microphone</li>
	<li>AEC3<br>echo</li>
	<li>DeepFilterNet3<br>noise</li>
	<li>AGC2<br>level</li>
	<li>Opus</li>
</ol>

The crate `clos-dsp` works on 10 ms slices at 48 kHz.

- **Echo**: AEC3, WebRTC's echo canceller, in its Rust port sonora. Its
  reference is the exact mix sent to the speakers. It finds the acoustic delay
  by itself.
- **Noise**: DeepFilterNet3, a neural noise suppressor, in the variant without
  lookahead: 10 ms of delay. The networks run on tract, with AVX2 or NEON.
  They take about 40 MB, loaded when the microphone opens and released with
  it; until they are loaded, the voice passes through unprocessed.
- **Level**: WebRTC's AGC2, after noise suppression, so that it never amplifies
  noise.

The whole chain runs in real time on a fraction of one core; its cost per
slice is [measured in CI](../../contribute/benchmarks/#cpu). Each stage can be
turned off in the settings, during a call too.

The build downloads the model of DeepFilterNet3 (36 MB) once, checks its
SHA-256 and keeps it in `$CARGO_HOME/clos-models`. Offline, point
`CLOS_DFN_MODEL` at a copy.

In the browser, Chromium does this work (`echoCancellation`,
`noiseSuppression`, `autoGainControl`). So does Android in its app, which opens
the microphone and the speaker itself and passes the sound to the core.

## Codec

libopus 1.6, mono at 48 kHz, from 6 to 48 kb/s, in packets of 20 to 120 ms. In
silence, nothing is sent. The first packet of each pause tells the receivers to
stop, so that they do not take the pause for a loss.

At the receiver, OSCE (LACE and NoLACE) enhances voice sent at a low bitrate.

## Resilience

### Lost packets

A lost frame is rebuilt from the first of these that has it:

1. **FEC**: the next packet carries a coarse copy of the previous frame.
2. **DRED**: a packet carries a neural summary of what came before it, up to
   1 s.
3. **Concealment**: the decoder invents what is missing.

The sender decides how much redundancy to carry from the worst of three
measures: the loss on its own path, the loss of what it receives, and the loss
that the relay measures on the listeners' downlinks. The first 20 packets of a
call give the first estimate. From 10 % loss, between 20 and 32 kb/s, DRED
takes the place of FEC.

The playout delay goes from 40 to 120 ms with the loss, and up to 240 ms when
losses come in bursts. It changes in silences only.

### Slow uplink

A saturated link queues packets before it loses any, so the client watches the
round-trip time against its minimum:

| Round trip | Send budget |
|---|---|
| More than 100 ms above the minimum | 25 % less, once per second at most |
| More than 400 ms above | 12 kb/s at once |
| Still growing at 12 kb/s | down to 6 kb/s |
| Calm for 2 s | 5 % more per second, while talking |

A call starts at 24 kb/s and reaches 48 kb/s in about 8 s.

The budget counts the headers, about 95 bytes per packet. Packets get longer as
it shrinks: 40 ms below 62 kb/s, 60 ms below 35 kb/s, 120 ms below 23 kb/s. The
lowest rate takes 12.3 kb/s on the wire. In a group, the
[proofs](../../security/encryption/) of who sent a packet take 1.6 kb/s for each
other participant.

Send queues hold about 100 ms of audio in the client and 150 ms per member on
the relay. A packet that would wait longer is dropped, and rebuilt by the
receiver.

### Slow downlink

The relay adds a timestamp to each packet it forwards. From it, the listener
measures the queue of its own downlink, and tells the relay what it can take.
The relay divides that budget by the number of talkers, which gives the rate that
fits this listener. An open microphone in a silent room is not a talker. With
videos, voice has at least the room for one talker at full quality, and up to a
quarter of a larger budget.

The relay cannot make a lighter version of what it cannot decrypt, so the
senders make it. When some listeners can take much less than the others, the
relay (`crates/server/src/rooms/versions.rs`) splits them in two groups, and
tells each sender the rate and the loss of both. The sender encodes its voice
twice, and the relay forwards to each listener the version of their group:

- Each version has the rate of the slowest of its group. Of all the ways to
  split them, the relay takes the one with the highest product of the rates.
- There are two versions only when the full one has at least 1.5 times the rate
  of the light one. Otherwise everyone gets the same.
- Who gets the light version goes back to the full one once they have a margin of
  25 %, so that nobody goes back and forth.
- A sender whose uplink has no room for both makes the light one only.

Both versions number their packets by the place of their first frame in time, so a
listener who changes version hears no gap. They have a key each.

### Large rooms

In a room of more than 8 members, the relay does not forward every voice
packet (`Room::turn` in `crates/server/src/rooms.rs`). It reads none of them:
it goes by when they come.

- An open microphone in a silent room sends two packets every 400 ms. In a
  room of 32 that is 155 packets a second to each member, for nothing to hear.
  The relay keeps the first two packets of a voice, and forwards them with the
  third if that one follows within 200 ms, as when someone talks. Nothing of
  what they say is lost, and silence is not forwarded.
- Three voices are forwarded at once: that of who began first, who has the
  floor, and those of the last two who began. Someone who keeps a microphone
  busy, with music for example, then shuts nobody out. The place of one who
  stops is free 200 ms later.
- A member whose voice is not forwarded is told so (`Unheard`), once in three
  seconds while it lasts, and the app shows it.
- The budget of a slow downlink is divided by three voices at most.

### No UDP

If QUIC has no answer after 1.5 s, the desktop app also tries TLS 1.3 over TCP
on the same port, and keeps the first connection that works. The browser does
the same with a WebSocket. Voice still drops what is late, but over TCP a loss
delays everything behind it. The interface shows "TCP" next to the latency.

### Lost connection

The client reconnects by itself, with a growing and random delay, and takes its
place in the call back.

### What the user sees

A signal icon with three levels: good, fair, poor. Its tooltip gives the round
trip, the loss and the bitrate.

## Devices

The settings list the microphones and the speakers, and a "System default" that
follows the system. When a chosen device is unplugged, the call goes on with
the default one, and takes the chosen one back when it returns.

- **Linux**: cpal talks to PipeWire, or to ALSA without it. A device is known
  by its PipeWire node name.
- **Browser**: Chromium names the devices once the microphone is allowed.
  Opening the settings asks for it.

## Voice messages

A voice message is an Ogg Opus file (RFC 7845) that any player opens: mono,
16 kb/s in 60 ms packets, about 120 KB a minute, 10 minutes at most. It is sent
like a [file](../protocol/#files).

- Recording goes through the same echo and noise processing as a call. It is
  not available during a call.
- Playing one opens the speakers only. During a call, it plays over it.
- The reader checks every page, and adds the packet lengths up before it
  decodes: a small file cannot claim hours of audio.

The format is `clos_voice::note`.

## Known limits

- There are two versions at most. With listeners at three very different rates,
  those in between get the light one, or hold back the faster ones.
- What a downlink can take is what its app says. A modified app that claims to
  have a poor one gets the light version, and costs the others a second encoding.
- Rate control is conservative on narrow uplinks: on a 64 kb/s link, the
  bitrate oscillates around 44 kb/s.
- The first queue of a slow downlink lasts up to 0.6 s, until the cap reaches
  the sender.
- The browser gives no statistics on its path: it reacts to a slow uplink from
  one ping per second.
- The benchmarks do not cover voice over TCP.
- Automated tests use virtual audio devices, not sound cards.
