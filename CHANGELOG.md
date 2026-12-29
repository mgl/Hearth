# Changelog

All notable changes to this project are documented in this file. The format
follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the
project uses [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

The first release. Hearth has:

- **Conversations** between two people, and groups with text channels, several
  administrators, invite links and pictures.
- **Messages** that can be edited, deleted, pinned, searched, reacted to,
  replied to, or set to disappear. Mentions, and requests from strangers.
- **Statuses**: a few words beside your name, and who is online among your
  contacts and in your groups. Showing when you are online is off by default.
- **Files** up to 5 GB, or the limit of the relay, that go on after a cut or a
  restart. Images, GIFs that play, and voice messages.
- **Calls** between two and voice rooms in groups, with camera, screen sharing
  with its sound, push-to-talk, echo cancellation and neural noise suppression.
  Video takes the best codec that everyone in the call reads (AV1, HEVC or
  H.264), on the graphics card when it can. They hold on slow and lossy
  networks, and without UDP. Everyone who can hear a call is shown in it.
- **Identities** without an account, on up to eight devices, with backups and
  an optional passphrase.
- **End-to-end encryption** of all of it: PQXDH, the Double Ratchet, sender
  keys and sealed envelopes. Encryption and signatures also hold against quantum
  computers. The relay is not told who sends a message, who
  uploads a file, or who is in a call. The protocols are proved in ProVerif, and
  parts of the code in Lean.
- **Apps** for Windows, macOS and Linux, and for Chromium browsers. A light and
  a dark theme, sounds for calls and messages, a title bar in the app's
  colors, and one pane at a time in a narrow window.
  An Android prototype, to build from source, reads and writes messages while
  it is open.
- **Installation in one step**: one click on Windows, a disk image or one
  command on macOS, one command or a package on Linux.
- **Updates that install themselves**: signed, downloaded in the background,
  and put in place at the next start. A version that fails to start twice
  gives its place back to the one before.
- **A relay** configured by one file, that runs alone or with others as one
  service, with metrics, alerts, a dashboard, container images and a Helm chart.
  It keeps files on its disk or in an S3 bucket, for as long as you choose.
