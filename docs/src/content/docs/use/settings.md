---
title: Settings and shortcuts
description: Every part of the settings, and every keyboard shortcut.
---

## Settings

<kbd>Ctrl</kbd>+<kbd>,</kbd> opens the settings:

| Part | |
|---|---|
| **Profile** | your name, your status, your picture (cropped to a square and made small on your device) and your ID |
| **Devices** | the devices that share your identity |
| **Security** | passphrase, lock, backup |
| **Privacy** | who can reach you, who sees when you are online, read receipts, the typing indicator, blocked people |
| **Appearance** | light, dark, or the theme of the system; the language, by default that of the system or browser; the size of texts, a 12-hour clock, fewer animations |
| **Messages** | what <kbd>Enter</kbd> does, whether pictures show as they arrive, whether your links show what they lead to, the folder of saved files, how many messages each conversation keeps |
| **Voice and video** | microphone, speakers, their volumes, a trial of the microphone, camera, voice processing, push to talk, the quality of your videos |
| **Notifications** | which messages notify you, `@everyone`, do not disturb, what notifications show, whether calls ring, sounds and their volume, whether Clos goes on without its window and starts when you log in; in a browser, whether to be told of messages when Clos is closed |
| **Connection** | the relay you use and how long it keeps your messages, [your other relays](../relays/), and the proxy to reach them |
| **Keyboard shortcuts** | the list below, also with <kbd>Ctrl</kbd>+<kbd>/</kbd> |
| **About** | the version, whether there is a newer one, where to report a problem, and the [log](../../start/install/#when-something-goes-wrong) |

What you change applies at once, to the call in progress too. With
[several relays](../relays/), the first two parts, who sees when you are
online and being told when Clos is closed are for the one on screen, and the rest is for all of them.

**Microphone** and **Speakers** are the devices for calls, or the system's
default. Clos switches back on its own when a device you chose is unplugged
and plugged in again. Each has a volume, from nothing to twice as loud: that of
the microphone is how loud the others hear you, and that of Clos is for all
that it plays. **Try the microphone** listens to you for five seconds, shows how
loud you are, then plays what the others would hear. Nothing of it is kept or
sent.

Three switches process your voice:

- **Echo cancellation** removes your speakers' sound from the microphone. Not
  needed with a headset.
- **Noise suppression** removes keyboard, fans and street. Turn it off to share
  music.
- **Automatic gain** keeps your voice at a steady level, near or far from the
  microphone.

**Quality of your camera and screen** is the most that your videos send: all
that the connection takes, 1 Mb/s, or 0.3 Mb/s on a slow or metered connection.
What you receive does not change.

**Save bandwidth when I am away** stops the videos of a call after 5, 10 (by
default), 30 or 60 minutes without you: see
[When you are away](../calls/#when-you-are-away).

Two more switches, in the desktop app, are about video:

- **Hardware acceleration for video** has the graphics card encode and decode
  large videos when it can, which spares the processor. On by default and
  recommended: turn it off only if videos look broken. On Windows and macOS.
- **Share the sound of your screen** lets the others hear what your other
  programs play while you share a screen.

In a narrow window, Clos shows either the list of conversations or the open
one; the arrow at the top left goes back to the list.

## Lock Clos

With a passphrase, Clos can lock while it runs: **Settings ›
Security**, **Lock when I am away**, after 1, 5 or 15 minutes, or an hour,
without the mouse or the keyboard in its window. Off by default.
<kbd>Ctrl</kbd>+<kbd>L</kbd> locks it at once.

While it is locked:

- messages and files still arrive, and calls ring: unlock to answer;
- notifications say that there is a message, not from whom nor what it says;
- the passphrase opens it again.

It does not lock during a call, nor while a voice message plays or is recorded.
Each device has its own setting. The lock keeps people away from your screen; see
[what it does not do](../../security/encryption/#at-rest).

## Keyboard shortcuts

On macOS, use <kbd>Cmd</kbd> instead of <kbd>Ctrl</kbd>. These are the keys
until you choose others.

| Shortcut | Action |
|---|---|
| <kbd>Enter</kbd> / <kbd>Shift</kbd>+<kbd>Enter</kbd> | send / new line (can be changed in the settings) |
| <kbd>↑</kbd> in an empty composer | edit your last message |
| <kbd>Esc</kbd> | stop replying, editing or searching; go back in the settings |
| <kbd>Alt</kbd>+<kbd>↑</kbd> / <kbd>Alt</kbd>+<kbd>↓</kbd> | previous or next conversation in the list |
| <kbd>Ctrl</kbd>+<kbd>1</kbd> to <kbd>9</kbd> | go to another [relay](../relays/) |
| <kbd>Ctrl</kbd>+<kbd>F</kbd> | search |
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>M</kbd> | mute or unmute your microphone, in a call |
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>D</kbd> | stop hearing the call, or hear it again |
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>E</kbd> | turn your camera on or off, in a call |
| <kbd>Ctrl</kbd>+<kbd>V</kbd> | paste text, a picture or files |
| <kbd>Ctrl</kbd>+<kbd>N</kbd> | add a contact |
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>N</kbd> | new group |
| <kbd>Ctrl</kbd>+<kbd>I</kbd> | conversation details: safety number, members |
| <kbd>Ctrl</kbd>+<kbd>,</kbd> | settings |
| <kbd>Ctrl</kbd>+<kbd>/</kbd> | this list, in the app |
| <kbd>Ctrl</kbd>+<kbd>L</kbd> | lock Clos, if it has a passphrase |
| <kbd>Ctrl</kbd>+<kbd>Q</kbd> | quit |

### Choosing other keys

In **Settings → Keyboard shortcuts**, click the keys of a shortcut, then press
the new ones: a function key, <kbd>Insert</kbd> or <kbd>Pause</kbd>, or any key
with <kbd>Ctrl</kbd> or <kbd>Alt</kbd>. <kbd>Esc</kbd> leaves it as it was.
While you choose, **Remove** leaves the shortcut without keys and **Reset**
gives it back its usual ones; **Reset all shortcuts** does so for all of them.

Clos refuses keys that already do something else, and names what. The keys
for sending, editing, pasting, <kbd>Esc</kbd> and going to a relay stay as they
are, and quitting always has keys. Your choice is kept with your profile, on
this device.

## Without the mouse

- <kbd>Tab</kbd> and <kbd>Shift</kbd>+<kbd>Tab</kbd> go from one element to the
  next, <kbd>Enter</kbd> or <kbd>Space</kbd> presses it. A line shows where you
  are.
- In the list of conversations, <kbd>↑</kbd> and <kbd>↓</kbd> go from row to row.
- <kbd>Shift</kbd>+<kbd>Tab</kbd> from where you write goes up through the
  messages. <kbd>Enter</kbd> on one opens its menu: reply, react, copy, delete.

## With a screen reader

The apps for Windows, macOS and Linux tell a screen reader (NVDA, Narrator,
VoiceOver, Orca) the name and the role of what is on screen, the text of each
message, and who wrote it and when. Two limits:

- A new message is not read aloud by itself: its notification is, if your system
  reads notifications.
- The page in a browser draws everything as one picture, which a screen reader
  cannot read. Use one of the apps.
