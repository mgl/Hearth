---
title: Voice
description: How the voice pipeline handles echo, noise, codec, jitter and lossy networks.
---

## Echo and noise (desktop)

The microphone goes through three stages (crate `dsp`), in 10 ms slices at
48 kHz, before the Opus encoder:

```
mic -> high-pass + AEC3 (echo) -> DeepFilterNet3 (noise) -> AGC2 (level, limiter) -> Opus
             ^
             reference: the exact mix sent to the speakers
```

- **Echo**: AEC3, WebRTC's echo canceller, the one in Chromium, through
  sonora, a pure-Rust port validated against the 2,400 tests of the C++
  version. It runs at 48 kHz internally (sonora defaults to 32 kHz, which would
  cut the high band). Its reference is the mix that the mixing thread sends to
  the sound card, passed through a lock-free ring: no loopback capture, no
  dependency on system processing. AEC3 estimates the acoustic delay itself
  and becomes transparent with a headset.
- **Noise**: DeepFilterNet3 (Schröter et al., Interspeech 2023, MIT/Apache-2.0),
  a full-band 48 kHz neural noise suppressor. It also removes non-stationary
  noise (keyboard, dishes, traffic) that statistical suppressors let through.
  Hearth uses the variant without lookahead: 10 ms of delay instead of 30 ms
  for the standard model. It also scores better on the project's reference
  sample: SI-SDR of 17.5 dB against 6.7 dB for the standard model (6.1 dB at
  the input). The networks run on tract (AVX2/FMA or NEON kernels chosen at
  run time). The signal processing around them (STFT, ERB bands, deep
  filtering) is rewritten in `crates/dsp/src/dfn.rs` from the reference
  implementation, libDF, which requires an old tract. On the same recording
  the output matches libDF's to within −105 dB. The networks are prepared once,
  in the background at startup: picking up a call waits for nothing.
- **Level**: WebRTC's AGC2 (adaptive digital gain driven by an RNN voice
  detector, then a limiter), after noise suppression so it never amplifies
  noise.

Cost, one core of an x86-64 desktop: AEC3 + AGC2 0.08 ms per 10 ms frame,
the full chain with DeepFilterNet3 0.79 ms, 7.9 % of real time (checked in CI,
see [testing](../testing/)). Tests (`cargo test -p hearth-dsp`, on synthetic
signals):

- once AEC3 has converged, the echo of a simulated room (40 ms, multipath)
  drops by 30 dB;
- in double talk, the local voice passes intact (−0.8 dB);
- a voice at 3 dB SNR comes out with an SDR of 11 dB, and noise alone is
  removed.

The model (36 MB) is not in the repository. The build downloads it once from
the DeepFilterNet repository, at a pinned commit, checks its SHA-256 and caches
it in `$CARGO_HOME/hearth-models`. Offline, `HEARTH_DFN_MODEL` can point at a
local copy.

Each stage can be turned off in **Settings › Voice and video** (Ctrl+, or the gear):

- echo cancellation is useless with a headset;
- noise suppression is best off to share music;
- automatic gain, for a studio microphone that is already set.

Settings apply to the current call between two frames, without cutting it.
Only the stage that changed is rebuilt: the echo canceller keeps its
convergence when noise or gain settings change. They are saved with the
profile, encrypted like the rest of the state, in an extension block after the
postcard state. Profiles created before this block load as they are, and an
older version ignores blocks it does not know (test
`settings_extensions_are_backward_and_forward_compatible`).

## Devices

**Settings › Voice and video** also picks the microphone and the speakers, with a
"System default" entry that follows the system's default device (under
PipeWire and in Chromium, even when it changes during a call). The lists update
themselves when a device is plugged in or out while the dialog is open. A
chosen device that is unplugged stays listed as "(absent)", so that saving
does not lose the choice.

During a call, a chosen device that is unplugged is replaced by the default
device, with a notification. As soon as it comes back, the call takes it
again, with another notification.

- **Desktop**: on Linux, cpal talks to PipeWire directly (falling back to ALSA
  when the daemon is not running). The lists keep only real sources and sinks:
  neither other applications' streams nor output monitors. A device is
  identified by its PipeWire node name (cpal's identifier on Windows and
  macOS). If the identifier changed, the device is found again by name;
  otherwise the call switches to the default device with a notification.
  Switching during a call reopens the sound card streams (about 100 ms); the
  keys, the room and the peers' decoders stay as they are. Not every backend
  reports an unplugged device (and none reports its return): during a call on
  a chosen device, the audio thread checks that it is present every 2 s, on
  top of cpal's stream errors. With the dialog open, the lists are read again
  every 2 s.
- **Browser**: `enumerateDevices` on the page, since the worker has no
  `navigator.mediaDevices`. Chromium only names devices once the microphone is
  allowed: if it is not, opening the settings asks for it. The microphone is
  reopened with the exact `deviceId` and hot-swapped into the AudioWorklet, as
  for processing settings. Output goes through `AudioContext.setSinkId`,
  without touching the audio graph. Plugging events arrive through
  `devicechange`, which refreshes the lists without asking for the microphone
  again, and reopens the microphone if its track stopped.

The choice is saved with the profile, in a second extension block.

## Resilience

- **Packet loss**: a lost frame is rebuilt, from best to worst, by the FEC of
  the next packet (1 frame), by the neural DRED redundancy of the next packet
  received (bursts up to 1 s), or else by neural concealment (PLC). The
  playout delay (40 to 120 ms, plus the length of a long packet) follows the
  observed loss rate and only changes between sentences. When losses are
  frequent and come in bursts, it grows up to 240 ms, enough to wait for the
  packet after the longest recent burst instead of running dry. The loss rate
  is the plain mean of the first 200 frames (4 s), so the delay fits the
  network from the first sentences, then a moving average. If packets are late
  rather than lost (jitter, a blocked thread), the buffer covers the gap
  without skipping the expected frame: it is played a little later instead of
  being dropped, and the accumulated delay is caught up in silences by
  skipping silent frames (test `stall_is_absorbed_not_dropped`). On the
  receiving side, OSCE (LACE/NoLACE) improves low-bitrate voice and extends
  the bandwidth. Over a 200 ms gap, DRED keeps about 87 % of the voice's
  energy, against 3 % for concealment alone (test
  `dred_beats_concealment_on_long_bursts`).
- **Pauses**: in silence the encoder sends nothing (DTX), except the first
  DTX packet of each pause, which tells the receivers the talker stopped:
  they stop at once instead of concealing until a timeout (250 ms, kept for
  when that packet is lost). A frame played while waiting for a late packet
  is not counted as lost; the loss rate counts each frame once, when it is
  played, rebuilt or concealed.
- **Redundancy sent**: libopus 1.6 only produces DRED when the bitrate and the
  announced loss allow it. Measured, with in-band FEC: from about 15 %
  announced loss at 48 kb/s, 30 % at 32 kb/s, never at 24 kb/s or below
  (with FEC, DRED gets 70 % of the bitrate above 20 kb/s; without it, 80 %
  above 12 kb/s). At full rate the encoder
  therefore always announces at least 15 %: each packet carries about 100 ms of
  DRED for 15 bytes (test `full_rate_packets_carry_dred`). Above that, the
  announced loss is 5 % + 2 × the measured loss, capped at 30 %. The
  measured loss is the worst of three: our own path's (QUIC statistics, not
  available in the browser), the loss of the media we receive, and the loss
  the relay measures on the other members' downlinks, sent with its rate cap.
  Without the last, a sender on a clean link would protect its voice too
  little for a listener on a lossy one. The encoder follows the measured
  loss as soon as it changes, and the first 20 packets of a call give it in
  full, so a call on a lossy path is protected from its first second.
  Between 20 and 32 kb/s (a call starts at 24), a measured loss of 10 % or
  more turns in-band FEC off so that DRED gets the bits: FEC only carries
  the previous frame, DRED rebuilds bursts (test
  `heavy_loss_brings_dred_from_the_start`). Below 20 kb/s, FEC and neural
  concealment take over.
- **Congested network**: a saturated link (a cellular buffer, busy Wi-Fi) first
  loses nothing: it queues packets, and seconds of delay build up before any
  loss. The client measures the path's RTT every 250 ms. On the desktop, a
  congestion controller wrapping BBR (`proto::quic`) records at each ACK
  QUIC's conservative RTT (the worse of the smoothed and the latest) and its
  minimum; in the browser, a ping per second on the control stream does.
  When the RTT exceeds its 30 s minimum by more than 100 ms, the send budget
  drops by 25 % (at most once per second, unless the queue still grows).
  Beyond 400 ms it drops at once to 12 kb/s in 60 ms packets, still clear
  wideband speech. It only goes lower (the lifeline, below) on evidence of a
  narrow link: the queue still growing a second after the last decrease, or
  a measured bottleneck rate that low. A long path whose RTT merely looks
  like a queue, or a queue still draining, does not push it there. After 2
  calm seconds it rises
  by 5 % per second, only while talking. A call starts at 24 kb/s and reaches
  48 kb/s in about 8 s if the path allows. The RTT minimum is also learned
  outside calls, so a call started on an already congested link sees the
  queue. For the first 30 seconds, that minimum is at most the one QUIC
  has measured (in the browser: at most 200 ms, for 10 seconds): an RTT
  inflated from the handshake on cannot hide a queue. The
  RTT also contains our downlink's queue (ACKs wait there): it is measured
  separately (below) and subtracted. The budget counts everything that goes
  on the link: each datagram carries about 95 bytes of headers (media header
  and tag, QUIC, UDP/IP), 38 kb/s at one packet every 20 ms. A group call adds
  4 bytes per other participant, the [proofs](../security/#encryption) of who
  sent it: 1.6 kb/s each, which the voice gives up. With one other, below 62 kb/s
  packets therefore become 40 ms long, 60 ms below 35 kb/s, and 120 ms below
  23 kb/s. The media counter counts 20 ms frames, and the receiver places
  each packet on the timeline whatever its length. The lifeline floor,
  6 kb/s of narrowband speech in 120 ms packets, fits in 12.3 kb/s on the
  link: a call holds on a 16 kb/s uplink (2G, a cell at its edge). Send queues are bounded in time: about 100 ms of audio
  in the client's QUIC queue, 150 ms per member on the relay, 100 ms in the
  browser's (`outgoingMaxAge` of WebTransport). Beyond that a packet is
  dropped (and rebuilt by the receiver) instead of waiting.
- **Saturated downlink**: when a listener's link saturates, the sender does not
  see it on its own path. The relay timestamps each datagram it forwards
  (4 bytes added outside the end-to-end encryption, protected by QUIC on the
  relay–listener hop). The listener derives the one-way delay from the relay:
  its excess over the minimum is its downlink's queue, without the noise of the
  sender's uplink. The same control (thresholds, decreases, recovery) yields a
  receive budget, with one difference: on a decrease, the budget drops straight
  to 85 % of the rate actually received over the last 500 ms, below the
  bottleneck's capacity. The listener sends this budget to the relay when it
  changes by at least 2 kb/s. The relay immediately derives a cap for each
  sender: the smallest budget of the other members, divided by the number of
  people talking to them, and sends it to the sender, which applies it from the
  next packet. A budget with no news for 10 s no longer counts. The cap applies
  to the whole room: a listener on a slow link lowers the quality for everyone,
  the price of a relay that does not transcode (it only sees encrypted audio).
- **Visible call quality**: every second the client core sends the interface a
  call report (`Event::CallQuality`): bitrate and length of packets sent,
  round trip, losses received, share of concealed audio, downlink queue, cap
  set by the relay. The call panel turns it into a three-level indicator (good,
  fair, poor), with details in a tooltip. In the browser the report crosses the
  worker boundary like any event.
- **No UDP** (corporate firewalls, some hotels): the desktop client starts
  QUIC, then, without an answer after 1.5 s or on failure, a TLS 1.3
  connection over TCP to the same port. The first one established wins. The
  same protocol runs over it: the control stream and media datagrams share the
  TCP stream as records (`proto::tcp`). Datagrams wait in a bounded queue, and
  those that do not fit are dropped, as with QUIC, instead of delaying voice.
  The kernel keeps only 2 KB unsent (`TCP_NOTSENT_LOWAT` on Linux and macOS, a
  small send buffer on Windows), and Nagle is off. Authentication is the same,
  bound to the TLS session, with the same pinned certificate. The RTT, which
  TCP does not expose, then comes from a ping per second during calls. A
  client that had to fall back to TCP afterwards starts both connections at
  once, and the interface shows "TCP" next to the latency. Over TCP a loss
  delays everything after it instead of being concealed: voice stays usable on
  a clean link but degrades faster than over QUIC on a lossy one.

Also:

- Automatic reconnection (exponential backoff with jitter) and resumption of
  ongoing calls
- A persisted outbox: messages survive a restart while offline
- Messages and receipts sent **after** the write to disk: a crash loses no
  message and desynchronizes no ratchet
- Relay: bounded queues (10,000 messages or 64 MB per recipient, 30-day
  retention), rate limits per connection (frames, bytes, datagrams), limits per
  IP address, disconnection of stalled readers, and messages
  [on disk](../architecture/#what-survives-a-crash) before their sender is told

## Voice messages

When a call cannot hold, a recorded message still gets through: it goes
through the relay's store-and-forward queue like any file. A voice message
is a standard Ogg Opus file (RFC 7845, `audio/ogg`), so a saved one plays
in any player.

- **Encoding**: mono, 16 kb/s VBR in 60 ms packets, DTX for the pauses:
  clear wideband speech, about 120 KB a minute. The transport is reliable,
  so there is no FEC and no DRED. A message lasts at most 10 minutes.
- **Container**: one `OpusHead` page (pre-skip 312 samples, the encoder's
  lookahead), one `OpusTags` page, then the audio, about 3 s per page. The
  last packet is padded with silence; the granule position of the last page
  says where the recording ends, so the decoder gives back exactly the
  samples recorded.
- **Reading**: every page's CRC, sequence number and flags are checked, and
  packets split across pages are put back together. Before decoding, the
  packet lengths are added up: a small file claiming more than 10 minutes
  is refused instead of decoded into gigabytes.

- **Recording**: the call's capture chain records, after echo cancellation
  and noise suppression (in the browser, Chromium's), so a message sounds
  like a call. The sound devices open for the recording and close after
  it; there is no recording during a call. A message shorter than half a second is dropped,
  and one that reaches 10 minutes is sent.
- **Playback**: the file is decoded off the engine's task (in the browser,
  in the voice worker), then added to what the mixer plays, which is also
  the echo canceller's reference. Only the output opens: playing a message
  does not open the microphone. A message not downloaded yet is fetched
  first. During a call it plays over the call.
- **Sending**: the length travels in the file's reference, inside the
  encrypted message. A receiver keeps it only for an `audio/ogg` file of 10
  minutes at most; any other file is shown as a file.

The format is `hearth_voice::note`; the client's commands are
`RecordVoice`, `StopRecording`, `SendVoice`, `PlayVoice` and `StopVoice`.
In the browser, the voice worker records and plays (`Voice::record`,
`finish`, `play`), and the client worker follows it through the reports it
sends ten times a second.

## Known limits

- The bitrate adapts in steps (−25 %, then +5 % per second): on a 64 kb/s
  uplink it oscillates and uses about 44 kb/s, in favour of latency. The first
  queue spike of a slow downlink (0.6 s on the bench) lasts until the listener
  measures it and the cap reaches the sender. The per-room cap does not tell
  listeners apart: one slow link lowers everyone's quality (no transcoding nor
  layers; the relay only sees ciphertext).
- In the browser the RTT comes from a ping per second (WebTransport exposes no
  path statistics in Chromium): reaction to uplink congestion is slower than
  on the desktop. The downlink is measured the same way everywhere (relay
  timestamps). This path is not measured by the bench, which emulates native
  clients only.
- TCP fallback exists on the desktop only; the bench does not measure voice
  over TCP.
