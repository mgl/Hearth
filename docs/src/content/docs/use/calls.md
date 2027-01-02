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

Each group has one or more, in the list under its channels. Click one to enter it,
or **Join voice** to go where most people are: the others in the room hear you at
once, and anyone can join or leave at any time. When someone enters an empty one,
those who chose **All messages** for the group
[are told, without a sound](../status/#choose-which-messages-notify-you).

## During a call

The call bar at the bottom left shows:

- a **signal icon**, good, fair or poor: hover it for the round-trip time,
  the loss, and the bitrate in use;
- **who is there**: click someone to change how loud you hear them, from
  nothing to twice as loud. Clos remembers it. Someone shown faded is still
  connecting: they may hear you already;
- **Mute** (your microphone) and **Deafen** (your speakers too);
- **camera** and **screen** buttons, to show them;
- **Hang up**.

## Camera and screen

Click the camera or the screen button of the call bar, or press
<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>E</kbd> for the camera. For a screen,
choose the whole screen or one window. The apps for Windows and macOS show a
small picture of each, kept up to date: click one, then **Share**, or double
click it. Click the button again to stop.

Everyone's videos appear above the conversation, yours too. Click one to see it
large, and click it again to go back. The button in the corner hides the
conversation to give them more room.

The button in the corner of a video opens it in its own window, to read a screen
while you write, or on another display. There, <kbd>F11</kbd> or a double click
fills the display. Close that window to bring the video back. The page in a
browser has no such button.

### Sharp or smooth

On your own screen, as Clos shows it above the conversation:

- **Sharp**, the usual choice, keeps text readable, with up to 24 pictures a
  second;
- **Smooth** is for a film or a game: up to 30 pictures a second, in 1080p at
  most.

It changes at once, and the next screen you share is sharp again.

### The sound of your screen

From the desktop app, the others also hear what your other programs play:
everything on Linux and macOS, and on Windows the program whose window you
share, or everything with a whole screen. Turn it off with **Share the sound of
your screen** in the settings.

Wear a headset, or your microphone picks it up too.

## When you are away

A video nobody looks at still takes bandwidth, yours and the relay's. In a
call, once nobody has used your computer for 10 minutes:

- the videos of the others stop coming to you;
- your camera is paused: the others no longer see it.

Voices go on, so anyone can call you back, and so does a screen you share.
Clos warns you a minute before, over the videos. Everything comes back as soon
as you move the mouse, press a key or speak, and a notice says that it was
paused.

You are not away while you use another program, or talk. While someone's screen
is shown to you, Clos waits for an hour. In the browser, and on the few Linux
desktops that do not tell when the computer is used, only what you do in Clos
counts.

Choose the delay, or **Never**, in **Settings › Voice and video › Save bandwidth
when I am away**.

With the window closed, videos do not come at all; the sound of a shared screen
does.

## Push to talk

Turn it on in the settings to be heard only while you hold a key,
<kbd>F8</kbd> unless you choose another. The call bar says when you are heard.

On the desktop, the key also works while another app is in front, and only
during a call:

- **Linux**: through the desktop's global shortcuts (GNOME 48 and later, KDE
  Plasma, Hyprland), which may ask you first. Elsewhere, Clos must be in
  front.
- **Windows and macOS**: no other app sees the key during the call. If another
  one already uses it, Clos must be in front.

In the browser, the key works while Clos's tab is in front.

## On a slow network

Voice adapts by itself, from 48 down to 6 kb/s, and lost packets are rebuilt.
Videos get smaller, and stop before the voice suffers: one marked as paused
comes back by itself. If your network blocks UDP, Clos switches to TLS over
TCP.

[Bad networks](../../internals/bad-networks/) says what a call survives. When no
call is possible, send a [voice message](../messages/#voice-messages).
