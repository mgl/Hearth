---
title: Video
description: How cameras and screens are captured, encoded, sent and shown in calls.
---

In any call, each member can show a camera and a screen (or a window) at the
same time. Video is end-to-end encrypted like voice, and always comes
after it: a call that has no room for video keeps its sound.

<ol class="flow">
	<li>Camera, screen</li>
	<li>Encode</li>
	<li>Seal</li>
	<li>Datagrams, paced</li>
</ol>

<ol class="flow">
	<li>Datagrams</li>
	<li>Open</li>
	<li>Frames in order</li>
	<li>Decode</li>
	<li>Window</li>
</ol>

Nothing queues on the way. Between two stages there is at most one picture,
the latest: a slow encoder or a slow window skips pictures instead of falling
behind.

## Codec

Each video takes the most efficient codec that everyone in the call decodes:

| | Encoded | Decoded |
|---|---|---|
| AV1 | by the graphics card, or by the processor | by everyone, but some browsers on Apple devices |
| HEVC | by the graphics card | by the graphics card |
| H.264 | by the graphics card | by the graphics card, and by browsers |

Members say which ones they decode when someone shows something, when that
changes, and every 5 s. The sender picks:

1. A video large enough for the card (1280 × 720 at 30 per second, 1920 × 1080
   at 15) takes AV1 if the card encodes it, otherwise HEVC. For the same
   picture, HEVC takes about a third more bits than AV1, and H.264 twice as many.
2. Without either, and for smaller videos, AV1 on the processor. It keeps text
   sharp, with its tools made for screens (palettes, copies within a picture).
   If the processor cannot follow, H.264 on the card takes over.
3. When someone does not decode AV1, HEVC, or else H.264.

When someone comes or leaves, the video goes on in another codec if it has to,
from a key frame. A member whose graphics card stops decoding a codec says so,
and gets another one.

- **AV1 on the processor**: libaom encodes, with the settings WebRTC uses for
  calls. [rav1d](https://github.com/memorysafety/rav1d), the Rust port of dav1d,
  decodes: what comes from others is better read by Rust. The last release of
  rav1d, 1.1.0, stops the program on some malformed frames, so Clos uses
  `turbo-dom-rav1d`, the same code with that fixed. If the decoder panics on
  a frame, that video ends and nothing else does. In a debug build run with
  `RUST_BACKTRACE` set, also set `RUST_LIB_BACKTRACE=0`: the decoder otherwise
  captures a backtrace per borrow, about a second per picture.
- **HEVC and H.264** in calls: the app only uses the encoders and decoders of the
  system, on the graphics card, and reads the size and the colors in their
  headers itself, in Rust.
- **Browser**: WebCodecs, in a worker of its own. The browser says what it
  encodes and decodes, and whether the hardware does the work. When it fails
  to decode HEVC or H.264, it reads that codec no more for ten minutes, then
  again, as the app does with the graphics card.

The videos of messages are read by `clos_client::player`: containers and
sounds with [Symphonia](https://github.com/pdeljanov/Symphonia), in Rust, AV1
with rav1d, and H.264 with [OpenH264](https://github.com/cisco/openh264), in
C++, only once someone clicks on the file.

On Windows and macOS, the graphics card comes first (`hardware::films`), for
HEVC of any size and for the others from 960 × 540. In a file, a frame may be made
from one that shows later, so the card is tried apart from calls, with a sample of
such frames: each picture has to come once, right, at its time. If it then fails on a
file, that file goes on with rav1d or OpenH264 from the picture that was due; HEVC
has no other decoder, so it stops and the message says that it cannot be played. An MP4 in fragments does not say its times in
a way that we read: its H.264 is left to the processor.

A card takes a few tenths of a second to open a video: the processor makes its first
picture meanwhile, but not in HEVC. A search shows only the picture asked for, or, after
0.3 s, where it is.

Pictures are made no larger than the place they have in the window. A decoder that
gets late first leaves out the frames from which no other is made, then shows one
picture in a tenth of a second until it is in time again.

A browser plays them itself, in an
element out of the page whose pictures are copied to the canvas.

In calls, pictures of more than 4096 × 2304 pixels are refused, and so
is an AV1 frame that makes more than four pictures.

### On the graphics card

| | Encodes | Decodes |
|---|---|---|
| Windows | AV1, HEVC, H.264: Media Foundation, with the driver of the card | AV1, HEVC, H.264: Media Foundation and Direct3D 11. AV1 and HEVC take the *Video Extension* of Windows for them |
| macOS | HEVC, H.264: VideoToolbox | HEVC, H.264, and AV1 on an M3 and later: VideoToolbox |
| Linux | nothing | nothing |

On Linux, the processor does it all, in AV1: the Rust crates that drive the
cards there are too young and too little used to be given what others send. A
Linux desktop therefore cannot send video to a member who does not decode AV1.

AV1 is decoded by the card from 960 × 540, by the processor below.

Drivers differ, and some make frames that nobody can read, so none is
trusted:

- The first video starts on the processor. Meanwhile, a thread of its own has
  the card work on a few pictures. What it encodes must look like the
  original once decoded, with key frames where they were asked for: AV1 is
  decoded by rav1d, the others by the card, once it has decoded a sample made
  with another encoder. AV1 decoded by the card must be, to the bit, what rav1d
  makes.
- At the first error of the encoder, another one goes on with a key frame, and
  the card encodes that codec no more until the app starts again.
- When the card fails to decode a video in AV1, rav1d takes that video over from
  the next key frame. When it fails on HEVC or H.264, which nothing else reads,
  the card decodes that codec no more for ten minutes, then is checked and used
  again: the frame may have been what was wrong.

**Hardware acceleration for video**, in the settings, is on by default, and
recommended. Without it, the processor does both, in AV1. A driver that
decodes reads what other members of the call send, in C and in the process of
the app; turned off, only Rust does. See [Security](../../security/overview/).

To see what a card does, and how long it takes:

```bash
cargo run --release -p clos-video --features hardware --example card
```

## Size and rate

The bit rate decides the size and the frame rate:

| Camera | | Screen | |
|---|---|---|---|
| under 180 kb/s | 320 × 180, 15 per second | under 250 kb/s | 1280 × 720, 5 per second |
| 180 kb/s | 640 × 360, 24 | 250 kb/s | 1920 × 1080, 8 |
| 450 kb/s | 960 × 540, 30 | 700 kb/s | 1920 × 1080, 15 |
| 900 kb/s | 1280 × 720, 30 | 1.8 Mb/s | 2560 × 1440, 24 |

A step down is taken at once. A step up waits for 4 s of comfortable rate,
since each change costs a key frame. A machine that spends 70 % of
the time between two frames or more encoding them, over 30 frames, goes a step
down. It tries that step again after 30 s, then twice as long each time it is
still too slow, up to 8 min. When the graphics card takes over from a slow
processor, the size goes up again without that wait. A screen that stops changing is sent again a few times, so that
what was encoded in haste gets sharp.

A camera takes at most 1.5 Mb/s, or 400 kb/s next to a screen, and a member
sends at most 4 Mb/s of video.

## Voice first

- The send budget (see [Voice](../voice/#resilience)) covers voice and video.
  Voice takes its full quality first, and video gets the rest. Under
  100 kb/s, video stops.
- On a path that never showed a limit, a video starts at once at 250 kb/s,
  then grows by 25 % per second, or 5 % close to the rate that last proved
  too high. When delay builds up, it gives way before voice does. A path
  that could not take video is tried again after 5 s, then 10, up to 80.
- Packets leave every 5 ms at the budget's rate, not a frame at a time, so
  that voice never waits behind a large frame.
- The relay reads the kind of each packet (voice, video, sound of a screen),
  and nothing else. The sound of a screen counts as video.
  Video may fill half of a member's queue at most. A member whose downlink
  has no room for video gets none, and does not lower what the others get.
  When some viewers have room for much less than the others, the sender makes a
  light version too, and the relay forwards to each viewer the one that fits, by
  the same rules as for [voice](../voice/#slow-downlink). Both together take no
  more than a single video may.
- The two versions have their own pictures, key frames and losses. A viewer who
  changes version keeps the picture of the old one until the new one has a key
  frame. The sound of a screen has two versions too.
- A sender whose uplink turns out to have no room for both makes one version,
  at the rate that the slowest viewer takes, and tries again after 10 s, then
  20, up to 80.
- A viewer says how high it shows the videos of each member, in pixels of the
  screen (`VideoSizes`). A video is worth no more than what shows at that
  size: 170 kb/s up to 220 pixels, 440 kb/s up to 420, 880 kb/s up to 620.
  A viewer who shows one small gets its light version, and what that leaves
  of their downlink goes to the videos they show large. When everyone shows a
  video small, its sender makes one small version. A sender without room for
  two versions makes the full one for all: the light one then takes nothing
  from those who look at it large.
- A member who does not look, because they are away or closed the window, says so
  to the relay (`WatchVideos`). They get no picture, only the sound of a
  screen, and hold nobody back. When no other member looks, the relay lowers
  the cap to 64 kb/s: the sender makes no picture, and the sound of its
  screen goes on. Who looks again asks for a key frame.

## Losses

A frame needs those before it. A receiver asks for the pieces it misses
15 ms after it sees the gap, then every 60 ms at most, and the sender has them
at hand for 1.5 s. After 900 ms, or when the sender no longer has them, it
makes a key frame, at most one every 700 ms whatever the number of viewers.

Members also tell each other, every second, which videos they show: a video
that stops coming is marked as paused after 3 s, and disappears
when its sender stops it or has been silent for 5 s.

## Encryption

Each member's media key gives one key for voice, one for video and one for the
sound of a screen, with their own counters, and one more for the light version of
voice and of that sound. The header, with the kind and the version of the packet, is
authenticated. In a
group call, each packet also proves to each viewer who sent it. A
video packet is accepted up to 1024 packets late, once. See
[Security](../../security/overview/).

## Capture

| | Camera | Screen |
|---|---|---|
| Linux | PipeWire | Desktop portal, then PipeWire: the system asks what to show |
| Windows | Media Foundation | Windows Graphics Capture |
| macOS | AVFoundation | The system's screen capture. macOS asks for the *Screen Recording* permission. |
| Browser | `getUserMedia` | `getDisplayMedia`: the browser asks what to show |

### The sound of a screen

The desktop app sends what the computer plays along with a shared screen,
unless **Share the sound of your screen** is off in the settings. It leaves its
own sound out, since the others would hear their own voices come back:

| | How | What is heard |
|---|---|---|
| Linux | PipeWire: the output of each other program is linked to a stream of Clos's | All the other programs, even when a window is shared: the portal does not say whose it is |
| Windows | The loopback of WASAPI for a process, on Windows 11 and on Windows 10 since version 2004 | All the other programs; for a window, its program alone |
| macOS | ScreenCaptureKit, without the sound of the app | All the other programs |

It is one channel of Opus, tuned for music, in packets of 40 ms. It takes an
eighth of the screen's rate, from 24 to 64 kb/s, and nothing while nothing
plays. Its packets have a kind and a key of their own. Who receives it mixes it
with the voices, at the volume set for that member; it does not make them look
like they speak.

The browser plays this sound, but does not send any.

To see what is heard of the other programs, while this one plays a tone that
must not be:

```bash
cargo run -p clos-video --features capture --example sound
```

## Measured

The test `voice_over_weak_networks_beside_a_camera` runs a call with a moving
640 × 360 pattern, hard to compress, through emulated links:

| Link | Video received | Voice |
|---|---|---|
| Clean | 29.5 pictures per second | intact |
| 5 Mb/s, 3 % loss | 17.5 per second | intact |
| Uplink 800 kb/s | 29 per second | p50 47 ms, 2.1 % concealed |
| Uplink 100 kb/s | none: video stops | intact |
| Uplink 2 Mb/s, then 300 kb/s | stops after the change | 10.4 % concealed over the change, then p50 50 ms |

```bash
cargo test --release -p clos-client --test weak_network beside_a_camera -- --nocapture
```

## Known limits

- Capture on macOS compiles, and was never run on a real machine. On Windows,
  screens and their sound were tried on one; cameras too, but before Clos
  read them itself.
- With speakers, the microphone of who shares a screen also picks up the sound
  shared, and the echo canceller, which only knows the voices of the call,
  leaves it in. A headset avoids it.
- Of graphics cards, only an NVIDIA RTX 3080 on Windows was tried: HEVC and
  H.264 both ways, and AV1 decoded. It encodes 1920 × 1080 in 5 ms per frame,
  and decodes it in 2. On Linux, the processor decodes.
- There are two versions of each video at most, and one codec for both, which
  everyone in the call reads.
