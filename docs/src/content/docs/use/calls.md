---
title: Calls and screen sharing
description: Voice calls, voice rooms, push to talk, camera and screen sharing.
---

## Call a contact

Click the phone icon at the top right of the conversation. It rings on their
side, and they can answer or decline.

A call stays in the conversation once it is over: how long it was, or that
nobody answered. One you missed counts as unread.

## Voice rooms

Each group has one. Click **Join voice** to enter it: the others in the room
hear you at once, and anyone can join or leave at any time.

## During a call

The call bar at the bottom left shows:

- a **signal icon**, good, fair or poor: hover it for the round-trip time,
  the loss, and the bitrate in use;
- **who is there**: click someone to change how loud you hear them, from
  nothing to twice as loud. Hearth remembers it. Someone shown faded is still
  connecting: they may hear you already;
- **Mute** (your microphone) and **Deafen** (your speakers too);
- **camera** and **screen** buttons, to show them;
- **Hang up**.

## Camera and screen

Click the camera or the screen button of the call bar, or press
<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>E</kbd> for the camera. For a screen,
choose the whole screen or one window. Click again to stop.

Everyone's videos appear above the conversation, yours too. Click one to see it
large, and click it again to go back. The button in the corner hides the
conversation to give them more room.

### The sound of your screen

From the desktop app, the others also hear what your other programs play:
everything on Linux and macOS, and on Windows the program whose window you
share, or everything with a whole screen. Turn it off with **Share the sound of
your screen** in the settings.

Wear a headset, or your microphone picks it up too.

## Push to talk

Turn it on in the settings to be heard only while you hold a key,
<kbd>F8</kbd> unless you choose another. The call bar says when you are heard.

On the desktop, the key also works while another app is in front, and only
during a call:

- **Linux**: through the desktop's global shortcuts (GNOME 48 and later, KDE
  Plasma, Hyprland), which may ask you first. Elsewhere, Hearth must be in
  front.
- **Windows and macOS**: no other app sees the key during the call. If another
  one already uses it, Hearth must be in front.

In the browser, the key works while Hearth's tab is in front.

## On a slow network

Voice adapts by itself, from 48 down to 6 kb/s, and lost packets are rebuilt.
Videos get smaller, and stop before the voice suffers: one marked as paused
comes back by itself. If your network blocks UDP, Hearth switches to TLS over
TCP.

[Bad networks](../../internals/bad-networks/) says what a call survives. When no
call is possible, send a [voice message](../messages/#voice-messages).
