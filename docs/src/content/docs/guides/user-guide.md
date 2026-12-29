---
title: User guide
description: Contacts, messages, files, groups and channels, calls and voice rooms, verification and settings.
---

Shortcuts below use <kbd>Ctrl</kbd>; on macOS, use <kbd>Cmd</kbd> instead.

## Your profile

The first time Hearth starts, it creates your identity on this device and
asks for your name and a relay. You can change your name and add a picture in
the settings (<kbd>Ctrl</kbd>+<kbd>,</kbd>). Both are only sent, encrypted, to
your contacts and to the members of your groups.

The **relay** is the server that carries your encrypted messages and calls:
`host:port`, for example `relay.example.org:7443`. You and your contacts must
use the same one. If a friend sent you an invite link, paste it in the relay
field: Hearth takes their relay and adds them as a contact. Otherwise
[run your own](../deploy/). Change it in the settings; the browser version
uses the relay of the page it was opened from.

Your **ID** is how people reach you: a base58 string derived from your public
key. It is not secret.

There is no account, and nobody asks who you are. Your identity is the private
key in your profile folder. If you lose it, only a
[backup](#back-up-and-move-your-profile) brings it back.

| System | Profile folder |
|---|---|
| Linux | `~/.local/share/hearth` |
| macOS | `~/Library/Application Support/hearth` |
| Windows | `%LOCALAPPDATA%\hearth` |
| Browser | the site's storage (IndexedDB) |

**Passphrase**: without one, anyone who can read the folder can open your
profile. Set it in **Settings › Privacy and security**: Hearth then asks for it
at each start. Nobody can recover a forgotten passphrase. On the desktop,
`HEARTH_PASSPHRASE` gives it without the prompt.

## Invite a friend

Click **Copy my invite link**, next to your name at the bottom left, and send
the link to your friend any way you like. It looks like
`hearth://add/7Hq3…?relay=relay.example.org:7443&pin=…&name=Alice` and holds
your ID, your relay, the fingerprint of the relay's certificate and your
name. Your friend pastes it:

- on first launch, in the relay field: they join your relay and have you as
  a contact in one step;
- later, in **Add contact** (<kbd>Ctrl</kbd>+<kbd>N</kbd>), which also takes
  a bare ID and [links to groups](#invite-with-a-link).

With the fingerprint, their app accepts your relay only with that
certificate, from the first connection. If they already use another relay,
Hearth adds you and warns them: you cannot reach each other until you use
the same relay.

On the desktop, clicking the link opens it in Hearth, which starts if it is
not running. The packages register `hearth://` links: the macOS app on its
first launch, the Windows app at each start, and `install.sh` on Linux
(through `xdg-mime`). The link can also be given as the app's argument:
`hearth 'hearth://add/…'`. Each profile runs in one app at a time: a second
launch hands its link to the open app and exits.

## Contacts

**Add a contact**: <kbd>Ctrl</kbd>+<kbd>N</kbd>, paste their ID, and give them
a name. That name is yours alone; the contact's own name appears next to it
once they accept.

When someone who is not in your contacts writes to you, or adds you to a
group, it waits under **Requests**, at the top of the sidebar:

- **Accept** makes them a contact, or joins the group.
- **Refuse** deletes the conversation, or leaves the group. They can ask
  again.
- **Block** also drops whatever they send from then on.

Until you accept, they cannot call you, the pictures they send are not
downloaded, and the name they announce is shown with a **(?)**. At most 100 requests
wait at once: those of new strangers are dropped until you answer some.

**Block someone**: in their details (<kbd>Ctrl</kbd>+<kbd>I</kbd>), or in the
list of a group's members. You receive nothing from them any more: no
messages, calls or invitations, and in the groups you share, neither what
they write nor their voice. They are not told, and still receive what you
write in those groups. **Settings › Privacy and security** lists them and
unblocks them; adding them as a contact does too. Your app does the blocking:
the relay cannot tell who writes to you, and knows nothing of your list.

To remove a contact, open the conversation's details (<kbd>Ctrl</kbd>+<kbd>I</kbd>)
and choose **Remove contact**.

## Status

Click your name at the bottom of the sidebar.

- **Set a status**: a few words beside your name, such as "In a meeting", for an
  hour, four hours, the day, or until you change it. Your contacts and the
  members of your groups see it.
- **Show when I am online** is off at first. In **Settings › Privacy and
  security**, choose who sees it: nobody, your contacts, or also the members of
  your groups. It works both ways: with nobody, you do not see who is online
  either.
- Then choose **Online**, **Do not disturb**, or **Invisible**: you appear
  offline, and still see the others.

A green mark on a picture means online, a red one with a bar that they do not
want to be disturbed. The header of a group shows who is there, and the list of
its members starts with them. Someone who loses their connection is shown for up
to ten minutes more. The relay cannot read any of it
([what it can guess](../../reference/security/#who-is-online)).

## Messages

Type in the composer and press <kbd>Enter</kbd> to send;
<kbd>Shift</kbd>+<kbd>Enter</kbd> starts a new line.

Messages to someone who is offline wait on the relay, encrypted, until they
connect. If you are offline yourself, Hearth says so at the top of the
conversation and sends your messages when you reconnect; a message that
could not be sent is marked **Not sent**.

Point at a message to react to it, reply to it or copy its text. A reply
shows the message it answers: click that to go to it. Click a reaction to
add yours, or to take it back.

You can edit your own messages, which then say **Edited**, and delete them:
they go from everyone's conversation, but those who have read them may have
kept a copy. Someone else's message is deleted for you only.

### Name someone in a group

Type `@`, then choose with the arrows and <kbd>Enter</kbd>, or click. The
names are those people gave themselves, and those of your contacts only.
Someone you name is told of it even if they muted the group.

### Pin or clear a conversation

**Pin to the top**, in the **⋮** menu of a conversation or with a right click on
its name, keeps it before the others.

To clear one, open its details and click the eraser: its messages and their
files go from your device, and only from it.

### Disappearing messages

Open the details of a conversation and choose how long its new messages live,
from an hour to 30 days. Either of you can change it, and the header says so;
in a group, the admins choose. Each device counts from when it gets the
message, read or not. Whoever reads a message can still keep a copy.

### Search

The field at the top of the sidebar finds people, channels and messages: those
with every word you type, in their text or the name of their file.
<kbd>Enter</kbd> opens the first result. The search runs on your device: the
relay never sees what you look for.

## Notifications

While you look at something else, Hearth shows new messages, requests and
calls as system notifications. Click one to open the conversation, or
**Answer** or **Decline** a call right there (where the system shows
buttons). Messages that come close together make one notification, and they
get rarer until you read them. The window's title counts what is unread.

- **Mute a conversation**: in its **⋮** menu, or with a right click on its
  name. Its messages are still counted next to it, and its calls still ring.
- **Do not disturb**: the bell at the bottom of the sidebar. No
  notifications, and calls do not ring; they still show in the window.
- **Hide what messages say**: turn off **Settings › Notifications › Show
  messages**.
- **Sounds**: a message you are not reading makes a short one, and so do
  calling, hanging up, and someone who joins or leaves a call. Each kind has
  its switch in **Settings › Notifications**.

In the browser, Hearth asks for the permission to show notifications when you
send your first message, and shows them while its tab is open.

## Files and images

Click the paperclip left of the composer, or drop files on the conversation
(desktop). They are encrypted on your device before they leave it. Images show
inline.

A file can be as large as your relay allows: 5 GB, unless its owner chose
otherwise. The paperclip says how much. The relay keeps files for 30 days by
default, and less if it runs out of space.

To keep a file, click **Save**: the desktop app asks where, the browser puts
it in your downloads. The cross on a file stops its transfer.

Transfers go on by themselves after a disconnection. In the desktop app, they
also go on after you close Hearth and start it again, as long as you leave the
file you send where it is and as it is.

In the browser, files are at most 100 MiB, sent or received.

## Voice messages

Click the microphone right of the composer (outside a call), speak, then click
**Send**, or the bin to drop it. A message lasts up to 10 minutes. It is sent
like a file, end-to-end encrypted, and waits for a friend who is offline.

## Groups and channels

**Create a group**: <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>N</kbd>, name it, and
pick members among your contacts. You are its first **admin**.

A group has text channels. Admins create them with **New channel** in
**Members and settings**, and remove them there: the messages of a channel
go with it, for everyone. They can also rename the group and give it a
picture.

Open **Members and settings** to see who is in the group. Those who are not
your contacts are shown under the name they gave themselves, with a **(?)**.
Admins can **Add members** and **Remove from group**; anyone can **Leave**. A
removed member no longer receives the group's messages.

### Several admins

The crown next to a member makes them an admin, or takes the role back. All
admins have the same rights over the group and its members, but over each
other the oldest decides: an admin can remove, or take the role from, only
those who became admins after them. If two admins change the group at the same
moment, both changes are kept; where they contradict each other, the one of
the older admin holds. When the last admin leaves, the next member takes over,
so a group always has one.

### Invite with a link

In **Members and settings**, **Create a link** makes a `hearth://join/…` link
to the group. Whoever has it can join: they click it, or paste it in **Add
contact**. They need not be anyone's contact, and see the group as soon as one
of its admins is online. They read what is written from then on, not what was
before.

Anyone who gets hold of the link can use it, so send it as you would a key.
An admin can replace it, or remove it, and the old one stops working. It also
changes when an admin removes someone from the group, so that they cannot come
back with it.

## Calls

**Call a contact**: click the phone icon at the top right of the
conversation. It rings on their side, and they can answer or decline.

**Voice rooms**: each group has one. Click **Join voice** to enter it; the
others in the room hear you at once, and anyone can join or leave at any
time.

During a call, the call bar at the bottom left shows:

- a **signal icon**, good, fair or poor: hover it for the round-trip time,
  the loss, and the bitrate in use;
- **who is there**: click someone to change how loud you hear them, from
  nothing to twice as loud. Hearth remembers it. Someone shown faded is still
  connecting: they may hear you already;
- **Mute** (your microphone) and **Deafen** (your speakers too);
- **camera** and **screen** buttons, to show them;
- **Hang up**.

**Push to talk**: turn it on in the settings to be heard only while you hold a
key, <kbd>F8</kbd> unless you choose another. The call bar says when you are
heard. On the desktop the key also works while another app is in front, and
only during a call:

- on Linux, through the desktop's global shortcuts (GNOME 48 and later, KDE
  Plasma, Hyprland), which may ask you first. Elsewhere, Hearth must be in
  front;
- on Windows and macOS, no other app sees the key during the call. If another
  one already uses it, Hearth must be in front.

In the browser, the key works while Hearth's tab is in front.

**Show your camera or your screen**: click the camera or the screen button of
the call bar, or press <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>E</kbd> for the
camera. For a screen, choose the whole screen or one window. Click again to
stop. From the desktop app, the others also hear what your other programs
play: everything on Linux and macOS, and on Windows the program whose window
you share, or everything with a whole screen. Turn it off with **Share the
sound of your screen** in the settings. Wear a headset, or your microphone
picks it up too.

Everyone's videos appear above the conversation, yours too. Click one to see
it large, and click it again to go back. The button in the corner hides the
conversation to give them more room. Hearth lowers the size of the videos when
the network is slow, and stops them before the voice suffers: a video marked as
paused comes back by itself.

A call stays in the conversation once it is over: how long it was, or that
nobody answered. One you missed counts as unread.

Voice adapts to the network on its own: the bitrate goes from 6 to 48 kb/s,
lost packets are rebuilt, and if your network blocks UDP, Hearth switches to
TLS over TCP.

On a network that only lets traffic out through an HTTP proxy, the desktop
app tunnels to the relay through the proxy set in Windows, macOS or your
Linux desktop, chosen by a script (PAC) or not. On Windows, it signs in to
the proxy with your Windows session if asked to, unless the network
announced the proxy by itself (*Automatically detect settings*): anyone on
the network could have.

To use another proxy, or one that asks for a password, set `HTTPS_PROXY`
before starting the app, for example
`http://user:password@proxy.example.com:3128`. Write a Windows account as
`DOMAIN%5Cuser`, and other special characters
[percent-encoded](https://developer.mozilla.org/en-US/docs/Glossary/Percent-encoding)
too. `NO_PROXY` lists the hosts to reach directly. A password the proxy
refuses is not sent again for 15 minutes, so that your account does not get
locked. The proxy sees the relay's address, not what you send.

## Verify a contact

Each conversation has a 60-digit **safety number**, shown in the details
(<kbd>Ctrl</kbd>+<kbd>I</kbd>). You and your contact see the same number only
if nobody, the relay included, has put their own keys between you. Compare it
in person, or over a call where you recognize each other's voice.

## Use Hearth on several devices

One person can use up to eight devices. All of them get your messages and
calls, and show what you send, read or change on the others.

1. On the device you already use, open **Settings › Devices**, then **Add a
   device**. It shows a code, which serves once and for ten minutes.
2. On the new device, start Hearth. If it asks for a relay, give the same one.
   Before you add anyone, choose **Link to my other device** and type the code.
3. On the first device, check that the new one is yours and choose **Add it**.

On an Android phone, start the app and scan the QR code shown beside the code:
it holds the relay too.

The new device then gets your contacts, groups and messages. A file opens on it
as long as the relay keeps it.

The device you started with is the **main device**. It alone adds and removes
the others, and does not have to be on for them to work. If you lose it, only a
backup of its profile gives you this back, so make one. To remove a device you
lost or no longer use, choose **Remove** beside it: it gets nothing more, but
what it had received stays on it.

Audio devices, volumes, push-to-talk, notifications and the passphrase are set
on each device. Set a passphrase on those that others could open.

## Back up and move your profile

**Settings › Privacy and security › Backup** makes a file with your identity,
contacts, groups and messages, sealed with a passphrase you choose. Files you received
are not in it. Take a long passphrase: whoever has the file and guesses it
becomes you. Keep a recent backup: messages since the last one are lost with
the device.

On another device, start Hearth and choose **Restore a backup** on the
welcome screen, before you add anyone. The profile then opens with the
passphrase of the backup, which you can change or remove in the settings.
Your contacts have nothing to do.

A backup is for a device that takes the place of another: the one you had says
**In use on another device** and stays offline. Reconnecting it cuts off the new one.
To use it for something else, delete its profile folder.

## Settings

<kbd>Ctrl</kbd>+<kbd>,</kbd> opens the settings:

| Part | |
|---|---|
| **Profile** | your name, your status, your picture (cropped to a square and made small on your device) and your ID |
| **Devices** | the devices that share your identity |
| **Privacy and security** | who sees when you are online, passphrase, backup, blocked people |
| **Appearance** | light, dark, or the theme of the system |
| **Voice and video** | microphone, speakers, camera, voice processing, push to talk |
| **Notifications** | do not disturb, what notifications show, sounds |
| **Connection** | the relay you use |

What you change applies at once, to the call in progress too.

**Microphone** and **Speakers** are the devices for calls, or the system's
default. Hearth switches back on its own when a device you chose is unplugged
and plugged in again. Three switches process your voice:

- **Echo cancellation** removes your speakers' sound from the microphone. Not
  needed with a headset.
- **Noise suppression** removes keyboard, fans and street. Turn it off to share
  music.
- **Automatic gain** keeps your voice at a steady level, near or far from the
  microphone.

Two more switches, in the desktop app, are about video:

- **Hardware acceleration for video** has the graphics card encode and decode
  large videos when it can, which spares the processor. On by default and
  recommended: turn it off only if videos look broken.
- **Share the sound of your screen** lets the others hear what your other
  programs play while you share a screen.

In a narrow window, Hearth shows either the list of conversations or the open
one; the arrow at the top left goes back to the list.

## Keyboard shortcuts

| Shortcut | Action |
|---|---|
| <kbd>Enter</kbd> / <kbd>Shift</kbd>+<kbd>Enter</kbd> | send / new line |
| <kbd>↑</kbd> in an empty composer | edit your last message |
| <kbd>Esc</kbd> | stop replying, editing or searching; go back in the settings |
| <kbd>Ctrl</kbd>+<kbd>F</kbd> | search |
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>M</kbd> | mute or unmute your microphone, in a call |
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>D</kbd> | stop hearing the call, or hear it again |
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>E</kbd> | turn your camera on or off, in a call |
| <kbd>Ctrl</kbd>+<kbd>V</kbd> | paste text, a picture or files |
| <kbd>Ctrl</kbd>+<kbd>N</kbd> | add a contact |
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>N</kbd> | new group |
| <kbd>Ctrl</kbd>+<kbd>I</kbd> | conversation details: safety number, members |
| <kbd>Ctrl</kbd>+<kbd>,</kbd> | settings |
| <kbd>Ctrl</kbd>+<kbd>Q</kbd> | quit |
