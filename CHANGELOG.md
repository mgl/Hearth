# Changelog

All notable changes to this project are documented in this file. The format
follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the
project uses [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Changed

- Security: Hearth now resists quantum computers throughout, not only for what
  was recorded. Identities sign with Ed25519 and ML-DSA-44 together, envelopes
  hide who writes with ML-KEM too, and a conversation whose keys leaked heals
  with ML-KEM exchanges. Updates of the desktop app are signed with both too.
  Whoever steals someone's identity key can no longer
  write to them in the name of others, nor learn who had written to them. The
  proof of who writes in a group now takes 16 bytes per member instead of a
  signature. A new contact costs about 10 kB more, once, and clients no longer
  send their keys and device lists again each time they connect. The next
  messages to a person take 14 to 20 times less computing than before. Protocol
  version 10; earlier profiles and relay state are not read, so everyone gets a
  new ID.
- Calls: a queue that soon goes away, as after a message to a new contact, no
  longer keeps the camera off for the first 20 s of a call.
- Relay: it keeps queues, prekeys and device lists in an embedded store on
  disk instead of in memory. With a million messages waiting, it takes 340 MiB
  of memory instead of 3.9 GiB, and no longer writes them all again every
  15 s. One-time prekeys survive a crash. `messages.storage` (4 GiB) is the
  space for the messages that wait, with metrics, a dashboard panel and an
  alert; the chart's volume is now 20 GiB. Relays that make one service only
  send each other what is missing. Thousands of clients that reconnect at once
  get in within a tenth of a second instead of seconds. Earlier relay state is
  not read, but for the certificate and the files.
- Relay: stress tests (`stress`) that start relays and measure what they take,
  in small on every change, and a guide to size a relay.
- A new logo: a flame that is a speech bubble, with a keyhole. The app shows it
  too. `scripts/demo.sh` starts a relay, a few friends and the app in one
  command, to try Hearth alone.
- Security: in a group call, a participant can no longer make voice or video
  that the others take as someone else's. Each packet now proves to each of
  the others who sent it, with 4 bytes per other participant; nothing changes
  in a call of two. Protocol version 9.
- Identities: an ID now names a person, who can have up to eight devices. Each
  has keys of its own, and a message goes to all of them. The main device adds
  another with a code to type on it, gives it a copy of the profile, and can
  remove it. They keep each other up to date: messages sent, conversations
  read, contacts, groups and calls. See **Devices…** in the settings. The relay
  keeps the sealed list of someone's devices: it cannot tell whose list it is,
  nor how many devices are on it. Protocol version 7; earlier profiles and
  relay state are not read, so everyone gets a new ID.
- Browser: the video and voice workers are now Rust, as the client core
  already was, and the few scripts left are TypeScript. When the video worker
  cannot start, the call says so. Building the browser client now takes
  Node.js and pnpm.
- Relay: when saving its state fails, it tries again 15 s later, not only once
  something else has changed. A message is told to be sent once it is on disk,
  so a relay that crashes loses none; before, it lost those of the last 15 s.
  A damaged state is kept aside instead of being replaced.
- Reliability: an app that crashes no longer forgets messages it just sent, and
  the next ones can always be read: nothing leaves before it is saved. When the
  disk is full, messages wait. After a relay crashes, the apps reconnect as
  soon as it is back instead of up to 30 s later, and new contacts can write
  to them again. Earlier profiles without a passphrase are not read.
- Performance: a new message no longer writes the whole profile to disk, only
  its conversation: 5 ms instead of 120 ms with 250,000 messages. Earlier
  profiles are not read. Messages and files take 5 to 10 times less work to
  frame, and the relay keeps one copy of a message sent to many, and no
  longer holds everyone up while it encodes its queues to save them. Drawing
  a conversation takes less work, and the videos of a call, or who is
  speaking, no longer draw the whole window again.
- Privacy: the relay no longer learns who is in a call. Clients enter a
  call's room over their anonymous connection, under a name made for that
  call that only its members can recognise, and audio packets no longer
  carry the first bytes of the sender's identity. Protocol version 6.
- Privacy: the relay no longer learns who uploads a file. Clients upload over
  their anonymous connection and pay with tokens (RFC 9497, as in Privacy
  Pass), which the relay grants to each identity within its daily limit but
  cannot recognise when they are spent. Each file counts in whole MiB
  against the limit. Protocol version 5; earlier profiles are not read.
- Installers: a setup program for Windows, which needs no administrator
  rights and closes the app to update it, and `.deb` and `.rpm` packages for
  Linux. They replace the Windows `.zip`. Installing
  registers the `hearth://` links, which the app no longer does itself.
- Relay: its settings go in a TOML file (`--config`), every one of them
  documented by `hearth-server config --default`, and each can be set from
  the environment (`HEARTH_FILES_MAX_SIZE`) or the command line (`--set
  files.max_size="20 MiB"`). `hearth-server config` checks them. The relay
  applies changes to the file, and renewed certificates, without a restart
  or a closed connection. The previous options and variables are gone, and
  the connection limit counts QUIC and TCP together.
- Privacy: the relay no longer learns who sends a message. Clients keep a
  second, anonymous connection to the relay and send over it; they also
  fetch prekey bundles and download files through it. The relay refuses
  anything else on an anonymous connection. Protocol version 4.
- Calls: on a lossy path, voice carries redundancy from the start of a
  call. The loss rate is known from the first 20 packets and the encoder
  follows it at once; under 10 % loss or more between 20 and 32 kb/s,
  in-band FEC gives way to Deep Redundancy, which libopus otherwise leaves
  out below 32 kb/s. At 30 % loss, 2 % of the audio is concealed instead of
  7 %; at 50 %, 6 to 7 % instead of 12 to 18 %.
- Post-quantum key agreement: sessions start with PQXDH. The signed prekey
  carries an ML-KEM-768 key under the same signature, the first message an
  encapsulation to it, and the session key depends on both the X25519
  exchanges and the ML-KEM secret, so recorded traffic stays private against
  a future quantum computer. Protocol version 3; earlier profiles and relay
  state are not read.
- Calls: when losses are frequent and come in bursts, the playout delay
  grows up to 240 ms (120 ms before) to wait for the packet after a burst,
  whose redundancy rebuilds it; and the loss rate is learnt from the first
  frames of a call. In bursts of 200 ms, a third less audio is concealed.
- Calls: the first DTX packet of each pause is sent, and receivers stop on
  it instead of concealing for 250 ms after every sentence. A frame played
  while waiting for a late packet no longer counts as lost.
- Calls: the relay measures the packet loss on each member's downlink and
  sends the worst one to the senders, which add redundancy (FEC and DRED) to
  match. A listener on a lossy link hears as well as if the loss were on the
  speaker's side: in the bench, 10 % of the audio concealed instead of 16 %
  at 30 % loss on the listener's downlink.
- Desktop: the relay is chosen in the app, on first launch and in the
  settings, and saved in the profile; it can be changed without restarting.
  An address on the command line or in `HEARTH_SERVER` replaces the saved
  one. Without either, the app no longer assumes `127.0.0.1:7443`.
- Sealed envelopes: every message the relay carries is sealed again, a
  direct message to the recipient's X25519 identity key and a group message
  under a key derived from the group secret. The relay no longer sees the
  ratchet and X3DH headers, the group id, the group sender or the chain
  counters, and cannot tell a direct message from a group message. It no
  longer names the sender of a delivered message nor keeps it in its queues.
  Protocol version 2; profiles and relay state of earlier versions are not
  read.
- A group's secret changes when a member leaves or is removed, so the
  member who left can no longer open the group's envelopes or find its voice
  room; members in the voice channel move to the new room.

### Added

- Several relays that make one service (`[cluster]`, or `relay.replicas` in
  the Helm chart), for more people than one takes, and to go on when one
  stops: queues, prekeys and files are each on two of them, and calls cross
  them. When a relay's name has several addresses, the desktop app tries them
  in turn.
- Calls: show your camera and your screen, or a window, in calls between two
  and in groups, on the desktop and in the browser. Video is AV1, end-to-end
  encrypted under keys of its own, and goes after voice: it takes what the
  network has left, lowers its size and rate, and stops before the voice
  suffers. The settings choose the camera, and Ctrl+Shift+E turns it on or
  off. Protocol version 8. Building needs nasm on x86-64.
- Formal verification: ProVerif models of PQXDH, the Double Ratchet, sealed
  envelopes, groups, files, calls, several devices and signing in to the
  relay, proved in CI with a mutant for each check of the code
  (`formal/README.md`).
- Formal verification of the code: the media and record parsers, the replay
  window, padding, the sealing of files, the memory of messages already taken
  and the rules of a group's administrators are translated from Rust to Lean by
  Aeneas and proved there, in CI. A ProVerif model shows that the relay cannot
  link an upload to who got the token that pays for it.
- Several administrators in a group. They manage it alike; over each other,
  the one named first decides. Changes they make at the same time are both
  kept.
- Invite links for groups: whoever has one joins, once an administrator is
  online. It can be replaced or removed, and changes when someone is removed.
- Pictures for profiles and groups. The members of a group see each other's
  name and picture without being contacts.
- Push-to-talk: in a call, be heard only while you hold a key, also while
  another app is in front (on Linux, where the desktop has global shortcuts).
- Back up a profile to a file sealed with a passphrase, and restore it on
  another device. The device it replaces stays offline.
- Disappearing messages: from an hour to 30 days, chosen for each conversation.
- Rename a group, and remove a channel with its messages, for everyone.
- Name someone in a group with `@`: Hearth completes the name, and tells them
  even if they muted the group.
- Pin conversations before the others, and clear one from this device.
- Calls stay in the conversation: missed, declined, without an answer, or how
  long they were. A missed one is unread and raises a notification.
- A volume for each person in a call: click them.
- Shortcuts to mute (<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>M</kbd>) and deafen
  (<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>D</kbd>).
- Search, at the top of the sidebar: people, channels and messages, by their
  text or the name of their file.
- Links in messages open. An invite to Hearth opens the form to add the
  contact.
- Paste a picture or files in the composer to send them (not in the
  browser), and pick an emoji from it.
- Messages: reply to one, react to it with an emoji, copy its text. Edit
  yours (<kbd>↑</kbd> takes the last one), and delete them for everyone, or
  someone else's for you. They show under the pointer.
- What you were writing in a conversation is still there when you come back
  to it.
- Emojis show in color in the browser, which had none, and on any Linux.
- Notifications: messages, requests and calls show as system notifications
  while you look elsewhere, and a click opens the conversation or answers
  the call. Messages that come close together make one. The text of messages
  can be left out.
- Calls ring.
- **Do not disturb**, at the bottom of the sidebar: no notifications, and
  calls do not ring. A single conversation can be muted too.
- The window's title counts the unread messages.
- Requests: a stranger who writes, or adds you to a group, waits under
  **Requests** until you accept, refuse or block them. Until now, anyone who
  had your ID could put you in a group.
- Block someone: nothing more comes from them, messages, calls, invitations
  or their voice, in the groups you share either.
- Updates: the desktop app looks for a new version once a day, tells of it,
  and on Windows and macOS installs it when asked to. It accepts only
  releases signed by the project. A setting turns it off.
- Voice messages: record one with the microphone button of the composer
  and play it in the conversation, on the desktop and in the browser. A
  message is a standard Ogg Opus file of up to 10 minutes at 16 kb/s,
  recorded through the call's echo cancellation and noise suppression, and
  sent like any file: end-to-end encrypted and kept by the relay for an
  offline friend. Playing one does not open the microphone.
- A passphrase for the profile, set, changed or removed in the settings
  (Settings → Set a passphrase…), on the desktop and in the browser. Hearth
  then asks for it at each start, and the key of the state is derived from
  it instead of stored beside it. `HEARTH_PASSPHRASE` still gives it on the
  desktop.
- Groups: the admin can hand the role to another member (**Make admin** in
  the member list), and an admin who leaves hands it to the next member,
  with a new group secret, instead of leaving a group nobody can change.
- Desktop: the TLS/TCP fallback goes through the HTTP proxy that
  `HTTPS_PROXY`, `ALL_PROXY` or the Windows and macOS settings name
  (`CONNECT`, with basic authentication; `NO_PROXY` and the system's
  exceptions are honoured). The proxy also resolves the relay's name when the
  network cannot. The deployment guide shows a relay on port 443.
- Desktop: the TLS/TCP fallback goes through the proxy chosen by the script
  (PAC) of the system settings, on Windows, macOS and Linux desktops, and
  signs in to proxies that ask for NTLM: with the password in `HTTPS_PROXY`,
  or as the Windows user (NTLM or Kerberos). A password is never sent in
  clear to a proxy that takes NTLM.
- Browser: on a network that blocks UDP, the page falls back to a WebSocket
  on the relay's TCP port, which carries the records of the desktop TCP
  fallback. It needs a relay with a CA certificate (`--web-cert`).
- Desktop: `hearth://` invite links open in Hearth. The macOS app declares
  the scheme, the Windows app registers it for the user at each start and
  the Linux `install.sh` makes the app its handler. A launch on a profile
  that is already open hands its link to the running app, which shows its
  window, instead of failing on the profile lock.
- Invite links: **Copy my invite link** gives
  `hearth://add/<ID>?relay=…&pin=…&name=…`, with the relay's certificate
  fingerprint. Pasted on first launch (in the relay field) or in **Add
  contact**, it joins that relay, pinned, and adds the contact; with another
  relay already set, the contact is added with a warning. The desktop app
  also takes one as its argument.
- Voice: a lifeline below 12 kb/s, down to 6 kb/s of narrowband speech in
  120 ms packets (12.3 kb/s on the wire), so a call holds on a 16 kb/s
  uplink. A long queue still drops to 12 kb/s in 60 ms packets at once; the
  lifeline is only reached when the queue keeps growing there or the
  bottleneck is measured that narrow.
- Documentation site at https://mgl.github.io/hearth/, built with Starlight
  from `docs/` and published to GitHub Pages.
- Files and images in direct messages and group channels, end-to-end
  encrypted: sealed in 64 KiB AES-256-GCM chunks under a per-file key and
  stored on the relay as opaque blobs. Up to 100 MB per file, resumable
  uploads and downloads, inline previews for images, drag and drop on the
  desktop, and a sealed local cache.
- Relay: blob storage on disk with limits on file size, total storage, daily
  uploads per identity and bytes per second, and a retention period
  (`--blob-max-mb`, `--blob-storage-gb`, `--blob-daily-mb`,
  `--blob-ttl-days`). New metrics for blob traffic and storage.
- Memory checks in CI: the unit tests that reach C code (libopus, aws-lc,
  the DSP, socket options) run under Valgrind, and the protocol and
  cryptography tests under Miri. Neither finds anything today.
- Test coverage in CI: lines, functions and regions per crate in the job
  summary, an `lcov.info` artifact, and a floor per crate
  (`perf/coverage.json`) that fails the job when coverage drops.
- The performance report compares every metric with the latest successful
  run on `main`, and flags one more than 25 % worse.

### Fixed

- A relay stops within seconds even when a client gave up connecting to it
  just before: it could take 35 s.
- Security: a first message that the relay replays is refused, also once
  the session it opened has made way for newer ones. It could open that
  session again, and the conversation then went on in a session that the
  other side may no longer have. Earlier profiles are not read.
- A call on a very slow uplink (16 kb/s) no longer starts too fast, seconds
  behind, when the link was already busy before it.
- Messages older than the last 500 of a conversation could no longer be seen
  after a restart: they load when you scroll up to them.
- A message that arrives while Hearth is in the background stays unread, even
  in the open conversation.
- A relay whose certificate changed is reachable again as soon as its new
  hash is entered, not only after a restart. In the browser, choosing
  another relay no longer checks it against the previous one's certificates.
- A client stopped while it was connecting closes that connection.
- A client the relay turns away over QUIC, such as one of another version, is
  told why instead of only losing its connection.
- What a peer sends can no longer break a group or a conversation:
  - a message dated in the future stayed the latest of its conversation, and
    the conversation at the top, for ever. It now has the date at which the
    relay received it;
  - a group could list the same member twice, or take the highest version
    number and never change again;
  - an administrator who left without naming another left a group that nobody
    could change.
- A member who left a group, or was removed from it, stayed shown in its voice
  channel.
- A received file whose name starts with several dots and spaces no longer
  keeps some of them (`. .profile` was saved as ` .profile`).
- Relay: with a port chosen by the system (port 0), the TLS/TCP fallback was
  off when that port, free for UDP, was taken for TCP. The relay now picks a
  port that is free for both.
- On a clean link, the loss shown by the call quality indicator rose to 5 %
  after every sentence, and the encoder added redundancy for it: the pause
  was counted as lost audio.
- A keyboard shortcut pressed right after confirming a dialog (Ctrl+N after
  the first-run dialog) did nothing: the dialog gave the focus back only once
  it had faded out.
- Connecting over a narrow link (16 kb/s): the deadline of a connection
  attempt doubles after each attempt that runs out of time (8, 16, then
  32 s), instead of giving up after 8 s every time while the abandoned
  attempts' packets still fill the link.
- Browser: the attach button opened the file picker from a task run after
  the click. On a busy page the browser could refuse it, as no longer in
  response to the user. The picker now opens during the click.
- Clients acknowledge the last messages they receive before they close.
  Those acknowledgements were lost when the connection closed right after
  them, so the relay kept the messages and delivered them again at every
  start.
- Desktop: a client stopped with `start()` kept its runtime, four threads
  and its sockets until the app quit.
- Relay: shutting down returned before the UDP and TCP sockets were closed,
  so a relay restarted in place could fail to bind its port or start
  without its TLS/TCP fallback, and TLS/TCP connections stayed open after
  the shutdown. They are now closed, and the port is free once `shutdown`
  returns.
- Desktop: quitting waited 200 ms at most for the final save (GPUI's limit
  for quit handlers), so the last changes could be lost, and an app opened
  again at once found its profile still in use. Quitting now waits until
  the client has saved and closed, 3 s at most.
- Desktop: identity keys that are not valid Ed25519 points are rejected, as
  in the browser.
- Voice: a lost frame an odd number of frames before the next packet (a
  single loss, the first of three...) was concealed instead of rebuilt from
  Deep Redundancy, which is decoded in 40 ms chunks.

### Changed

- Dependencies updated to their latest versions, including new major versions
  of argon2, dirs, jiff, parking_lot and rtrb.

## [0.1.0] - 2026-12-19

First release.

### Added

- Direct messages and group channels, end-to-end encrypted with X3DH, the
  Double Ratchet and Sender Keys. No account: an identity is a key pair
  generated on the device.
- 1:1 and group voice calls (up to 32 people), end-to-end encrypted, with
  libopus 1.6 (DRED, OSCE), adaptive bitrate from 12 to 48 kb/s and 40 and
  60 ms packets on congested links.
- Desktop capture processing: WebRTC AEC3 echo cancellation, DeepFilterNet3
  noise suppression and AGC2, with voice settings and device selection.
- Desktop app for Windows 11, macOS 27 and Linux (Wayland), built with GPUI
  and gpui-component.
- Browser client for Chromium (WebGPU, WebTransport), with voice calls.
- Relay over QUIC, WebTransport and a TLS/TCP fallback on one port, with
  offline queues, prekeys, rate limits and per-listener downlink caps.
- Relay metrics over OpenTelemetry, a Grafana dashboard and Prometheus alert
  rules.
- Distroless container images for the relay and the browser client, a Helm
  chart, and a Docker Compose stack with Prometheus and Grafana.
- Desktop packages for Linux, Windows and macOS, published with checksums by
  a tag-driven release workflow.

[Unreleased]: https://github.com/mgl/hearth/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/mgl/hearth/releases/tag/v0.1.0
