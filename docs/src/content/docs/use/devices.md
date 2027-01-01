---
title: Devices and backup
description: Use Hearth on several devices, back up your profile and move it.
---

## Use Hearth on several devices

One person can use up to eight devices. All of them get your messages and
calls, and show what you send, read or change on the others.

1. On your main device, the one you started with, open **Settings › Devices**, then **Add a
   device**. It shows a code, which serves once and for ten minutes.
2. On the new device, start Hearth. If it asks for a relay, give the same one.
   Before you add anyone, choose **Link to my other device** and type the code.
3. Both devices now show a number of six digits. Check that it is the same on
   both, then choose **They match** on the new device and **Add it** on the
   first one, in either order. If the numbers differ, or if the new device
   shows none, someone else used the code: refuse, and start again with a new
   code.

On an Android phone, start the app and scan the QR code shown beside the code:
it holds the relay too. The phone then shows the number to compare. Once linked,
it offers to notify you of messages and calls, with Hearth closed too: the bell
at the top turns this on or off
([what others learn](../../security/metadata/#waking-a-device)).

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

**Settings › Security › Backup** makes a file with your identity,
contacts, groups and messages, sealed with a passphrase you choose. Files you received
are not in it. Take a long passphrase: whoever has the file and guesses it
becomes you. Keep a recent backup: messages since the last one are lost with
the device. Hearth reminds you of it above your name when you have none after
three days, or when the last one is a month old. Do not copy the profile folder in its place: a copy put back later
would encrypt with keys that have already served, which a backup never does.

In the desktop app, **Back up every day** makes one by itself while Hearth runs,
in a folder you choose. Take one on another disk, or that is synchronised with
another computer. Each backup takes the place of the last, and is sealed with
the passphrase you chose then: Hearth asks after a week, then twice a year,
whether you still know it. If a backup cannot be made, the settings say why, and
Hearth tells you after three days.

In a browser, the profile is in the data of the site: clearing them erases it,
and a private window forgets it once closed. A backup matters even more there.

With [several relays](../relays/), one file holds your identity on each of them.
An identity that is already in Hearth where you restore it stays as it is there.

On another device, start Hearth and choose **Restore a backup** on the
welcome screen, before you add anyone. The profile then opens with the
passphrase of the backup, which you can change or remove in the settings.
Your contacts have nothing to do.

Hearth opens the backups and the profiles of earlier versions, not those of a
later one: update it first.

A backup is for a device that takes the place of another: the one you had says
**In use on another device** and stays offline. Reconnecting it cuts off the new one.
To use it for something else, delete its profile folder.
