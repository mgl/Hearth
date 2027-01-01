---
title: Messages and files
description: Write, react, reply, quote, pin, search, send files and voice messages, and make messages disappear.
---

## Write

Type in the composer and press <kbd>Enter</kbd> to send;
<kbd>Shift</kbd>+<kbd>Enter</kbd> starts a new line. **Settings**, **Messages** can
swap this: <kbd>Enter</kbd> then starts a line, and <kbd>Ctrl</kbd>+<kbd>Enter</kbd>
sends.

### Bold, code and more

Signs around words give them a form. The **B** button of the composer puts them
around what you selected:

| You type | It shows |
| --- | --- |
| `**bold**` | **bold** |
| `*italic*` or `_italic_` | *italic* |
| `~~struck out~~` | ~~struck out~~ |
| `` `code` `` | `code` |
| `||hidden||` | covered until someone clicks it |
| `> ` before a line | a quoted line |
| ```` ``` ```` on a line before and after | a block of code, with a button to copy it |

Nothing else is read as a form. A backslash before a sign keeps the sign:
`\*` shows a star.

### Emojis

Type `:` and the first letters of its name, such as `:fire`, then choose with the
arrows and <kbd>Enter</kbd>. `:fire:` in full becomes the emoji at once.

The button beside the field has every emoji, by category or by name:
<kbd>Enter</kbd> takes the first one found, and <kbd>Shift</kbd>+click picks
several. The hand at the bottom sets the skin tone. <kbd>Esc</kbd> or a click
beside closes it.

Messages to someone who is offline wait on the relay, encrypted, until they
connect. If you are offline yourself, Hearth says so at the top of the
conversation and sends your messages when you reconnect; a message that
could not be sent is marked **Not sent**.

## How long messages are kept

The relay keeps what waits for you for 30 days, unless its owner chose
otherwise: **Settings**, **Connection** says how long. If you come back later
than that, Hearth tells you between which dates messages are missing. When too
many messages already wait for someone, yours is refused and Hearth says so.

On your device, each conversation keeps its last 5,000 messages, or from 1,000
to 50,000 in **Settings**, **Messages**. When older ones were deleted, a line at
the top of the conversation says so. In a group where one member writes nearly
everything, their own messages make place first.

## React, reply, edit, delete

Point at a message to react to it, reply to it or copy its text; a right click
on it offers the same, and more on a link, a picture or a file. Drag over the
text of one or several messages to select it, then copy it with
<kbd>Ctrl</kbd>+<kbd>C</kbd> (<kbd>Cmd</kbd>+<kbd>C</kbd> on macOS). A reply
shows the message it answers: click that to go to it. Click a reaction to
add yours, or to take it back.

You can edit your own messages, which then say **Edited**, and delete them:
they go from everyone's conversation, but those who have read them may have
kept a copy. Someone else's message is deleted for you only.

What you have not sent yet stays in the field of its conversation or channel,
even after you close Hearth, on that device only.

## Forward a message

**Forward…**, with a right click on a message, sends it again to someone else or
to a group, with its file. It then says **Forwarded**, not who wrote it. A file
goes at once, however large: the relay has it already. Once the relay has
deleted it, the message can no longer be forwarded.

## Links

When you send a link, the desktop app opens the page and adds its title, a few
words and a small picture to your message. It does so itself, so the site sees
your address, as if you had opened the page. Those who get the message contact no
site: what they see comes from you, encrypted. Only the first link of a message
is shown so, if it starts with `https://` and leads to the internet, not to your
own network, and a link in a hidden passage never is. The browser version shows
these cards but cannot make them.

Before it opens a link that may lead elsewhere than it seems to, Hearth shows the
site it really leads to, and asks. It does so when:

- the link starts with the name of another site, as `https://bank.com@evil.io` and
  `https://bank.com.evil.io` do;
- letters of the site pass for others, such as a Cyrillic `а` in place of an `a`;
- the site is a number of the internet, without a name.

The rest opens at once: Hearth keeps no list of dangerous sites, and asks nobody
about the links you open. The links of a stranger open only once you accept their
request.

To send links alone, turn off **Show what your links lead to** in **Settings**,
**Messages**.

## Quote a message

**Quote**, with a right click on a message, answers it and shows its text above
your answer. To quote a part of it, select that part first, then choose **Quote
the selection**. A quote has at most 1,000 characters.

A quote shows only what the message really says: nobody can put words in
someone's mouth, and it goes when the message is edited or deleted.

## Pin a message

**Pin**, with a right click on a message, keeps it at hand for everyone in the
conversation. Any of you can pin or unpin, up to 50 messages in a conversation.
A pinned message stays when older ones leave the history; one that is set to
disappear still does.

## Media, files and pins

The folder at the top of a conversation, or **Media, files and pins** with a
right click on its name, lists what was shared there: pictures and videos,
other files, and pinned messages. In a group, each channel has its own. Click a
picture to see it on its own, or a name to go to the message.

## Read and unread

When you come back to a conversation, a line shows where the new messages start.

To keep one for later, right click its name and choose **Mark as unread**, or
right click a message and choose **Mark as unread from here**. **Mark as read**
does the opposite, without opening it. A channel can be marked on its own. Your
other devices follow.

**Read receipts** are off by default. Turn them on in **Settings**, **Privacy and
security**: two ticks beside a message of yours then say that it was read, and
in a group, by whom. It works both ways: those who do not tell when they read are
not told either. Strangers whose request you have not accepted are never told,
and groups of more than 50 people have no receipts. Marking a message as unread
does not take back a receipt that was sent.

## Who is typing

**Typing indicator**, in **Settings**, **Privacy and security**, is off by
default. When it is on, those you write to see that you are typing, and you see
when they are. It works both ways, as read receipts do. Strangers whose request
you have not accepted are never told, and groups of more than 20 people have none.

## Name someone in a group

Type `@`, then choose with the arrows and <kbd>Enter</kbd>, or click. The
names are those people gave themselves, and those of your contacts only.
Someone you name is told of it even if only mentions notify them. `@everyone`
names all the members: each decides whether it
[notifies them](../status/#choose-which-messages-notify-you).

## Pin or clear a conversation

**Pin to the top**, in the **⋮** menu of a conversation or with a right click on
its name, keeps it before the others.

To clear one, open its details and click the eraser: its messages and their
files go from your device, and only from it.

## Disappearing messages

Open the details of a conversation and choose how long its new messages live,
from an hour to 30 days. Either of you can change it, and the header says so;
in a group, the admins choose. Each device counts from when it gets the
message, read or not. Whoever reads a message can still keep a copy.

## Search

The field at the top of the sidebar finds people, channels and messages: those
with every word you type, in their text or the name of their file.
<kbd>Enter</kbd> opens the first result. The words you
looked for are marked in the results, and in the message you open. The button at
the end of the field keeps the messages of one person, of the last days, or those with
a picture, a file or a link, with or without words to look for. The search
runs on your device: the relay never sees what you look for.

## Files and images

Click the paperclip left of the composer, or drop files on the conversation
(desktop). They are encrypted on your device before they leave it. Images show
inline: click one to see it on its own, zoom with the wheel, drag to move it,
and go to the next with the arrows. In **Settings**, **Messages**, you can have
them shown only when you ask for each.

Before a photo or a picture you paste leaves, a window shows it small, with a
field to say something with it.

### Photos

A photo often hides where and when it was taken, and with which camera. Hearth
removes this before it sends a JPEG, PNG or WebP photo, and makes photos above
1 MB smaller: 2,560 pixels on the longest side. A GIF loses its comments and the
notes of the app that made it, and keeps its pixels. A window tells you so
before the photo leaves. Tick **Send the original** there to send it exactly as it is,
hidden information included.

Hearth cannot do this for HEIC, AVIF, JPEG XL, TIFF and raw photos, for photos
above 100 MiB, nor for videos, which may hide a place too: it sends them as they
are, and the window says so first. Other files are never changed.

### Sizes and transfers

A file can be as large as your relay allows: 5 GB, unless its owner chose
otherwise. The paperclip says how much. The relay keeps files for 30 days by
default, and less if it runs out of space. One that is gone says **Expired**.

To keep a file, click **Save**, or **Save as…** after a right click on a
picture: the desktop app asks where, or puts it in the folder you chose in
**Settings**, **Messages**; the browser puts it in your downloads. The cross on
a file stops its transfer.

Hearth warns you before it saves a file from someone else that can run a program:
a program or a script, but also a shortcut, the image of a disk or an Office document
with macros. It says so too when the name passes for that of a
document, as `bill.pdf.exe` does. On Windows, each file saved is marked as coming
from the internet, as browsers do, so that Windows and Office check it before they
open it.

On Windows, your antivirus can also look at each file from others before it is
saved: turn on **Scan files before saving them** in **Settings**, **Messages**. It
is off by default. The file says that the scan is in progress, then what it found.
A file with a virus is not saved, unless you choose **Save anyway** after the
warning. Above 128 MiB an antivirus may not read the whole file: if it finds
nothing, Hearth says that the scan is uncertain. Files above 256 MiB are saved
without a scan, and Hearth says so. Hearth
sends the file to nobody; what your antivirus sends depends on its own settings.

Everywhere, the warning before a program has a button, **Check on VirusTotal**: it
opens the page of this file on that site, which then knows your address and the
fingerprint of the file, but does not get the file. Nothing is sent before you click.

Transfers go on by themselves after a disconnection. In the desktop app, they
also go on after you close Hearth and start it again, as long as you leave the
file you send where it is and as it is.

In the browser, files are at most 100 MiB, sent or received. The desktop app
has no such limit.

## Videos and sounds

Click the arrow on a video or a sound: Hearth downloads it, then plays it in the
conversation. Nothing is downloaded before that click. The bar goes to another
moment, and the frame at its right makes a video fill the window. One plays at a
time, and it stops when you go to another conversation.

| | Videos | Sounds |
|---|---|---|
| **Desktop app** | MP4, MOV, MKV and WebM, in H.264 or AV1 | MP3, M4A, OGG, Opus, FLAC and WAV |
| **Browser** | those that your browser plays | those that your browser plays |

On Windows and macOS, the graphics card decodes them when it can, unless you turn off
**Hardware acceleration for video** in the settings; otherwise the processor does.
Without a card, as on Linux, an H.264 video in 4K may be jerky on a slow computer: its
sound stays in time and some pictures are left out. HEVC, which recent iPhones film in,
plays only with such a card, and not in HDR. The
desktop app does not play VP8 and VP9 either. It says so when it cannot play a video,
or not to its end: you can save it and open it in another app. The same goes for a file above 100 MiB.

## Voice messages

Click the microphone right of the composer (outside a call), speak, then click
**Send**, or the bin to drop it. A message lasts up to 10 minutes. It is sent
like a file, end-to-end encrypted, and waits for a friend who is offline.
