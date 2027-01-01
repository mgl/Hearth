---
title: Status and notifications
description: Show when you are online, set a status, and choose what notifies you.
---

## Status

Click your name at the bottom of the sidebar.

- **Set a status**: a few words beside your name, such as "In a meeting", for an
  hour, four hours, the day, or until you change it. Your contacts and the
  members of your groups see it, in a [large group](../groups/#create-a-group)
  once you write there.
- **Show when I am online** is off at first. In **Settings ›
  Privacy**, choose who sees it: nobody, your contacts, or also the members of
  your groups of up to 100 people. It works both ways: with nobody, you do not see who is online
  either.
- Then choose **Online**, **Do not disturb**, or **Invisible**: you appear
  offline, and still see the others.

A green mark on a picture means online, a red one with a bar that they do not
want to be disturbed. The header of a group shows who is there, and the list of
its members starts with them. Someone who loses their connection is shown for up
to ten minutes more. The relay cannot read any of it
([what it can guess](../../security/metadata/#who-is-online)).

## Notifications

While you look at something else, Hearth shows new messages, requests and
calls as system notifications. Click one to open the conversation, or
**Answer** or **Decline** a call right there (where the system shows
buttons). Messages that come close together make one notification, and they
get rarer until you read them. The window's title counts what is unread.

On Windows, a call shows in a small window in the corner of the screen until it
stops ringing, even if you turned off the notifications of Windows. Over a
program in full screen, it is a notification like the others, which Windows may
hide.

- **Turn notifications off**: in **Settings › Notifications**. Messages make no
  sound either; calls still ring.
- **Do not disturb**: the bell at the bottom of the sidebar. No
  notifications, and calls do not ring; they still show in the window.
- **Hide what messages say**: turn off **Settings › Notifications › Show
  messages**.
- **Sounds**: a message you are not reading makes a short one, and so do
  calling, hanging up, and someone who joins or leaves a call. Each kind has
  its switch in **Settings › Notifications**.

### Choose which messages notify you

**Settings › Notifications** has a choice for your contacts, all messages or
nothing, and one for your groups:

- **All messages**;
- **Mentions only**: those that
  [name you](../messages/#name-someone-in-a-group), and those that name
  `@everyone` unless you turn that off;
- **Nothing**, not even when someone names you.

One conversation can differ: open its **⋮** menu, or right-click its name, then
**Notifications**. A group has its own choice for `@everyone` there too. An icon
beside the name shows that a conversation differs, and the settings list them
all.

To hear from a few people only, choose **Nothing** for contacts and groups, then
**All messages** in the menu of each conversation that matters.

A group on **All messages** also tells you, without a sound, when someone enters
its voice room while nobody is there: at most once in five minutes.

Messages that do not notify you are still counted beside the conversation, and
its calls still ring. With **Nothing** for contacts or groups, new requests or
invitations do not notify you either: they wait in the sidebar.

## With the window closed

Closing the window does not quit Hearth: you still get calls and messages, and
a call goes on. Hearth then only shows as an icon, near the clock on Windows and
Linux, in the menu bar on macOS. The icon has a dot when something is unread.
Its menu opens the window as you left it, mutes or ends the call, and quits.
**Ctrl+Q** (**⌘Q** on macOS) in the window quits too. All your relays go on, and
share that icon.

Without its window, Hearth uses less memory, and does nothing until something
arrives. If you set it to lock when you are away, it still does.

To quit when you close the window, turn off **Settings › Notifications › Keep
running when the window is closed**.

Some Linux desktops show no such icons: GNOME needs the
[AppIndicator extension](https://extensions.gnome.org/extension/615/appindicator-support/).
Start Hearth again to open the window. The settings say so where it is the case.

## When you log in

**Settings › Notifications › Start Hearth when I log in** has it start with your
session, without its window, so that messages and calls reach you. The first
window offers it too. The window opens if the profile has a passphrase, to ask
for it, or if Hearth quits when its window is closed. Off by default; Windows,
macOS and the Linux desktops list it with the other programs that start by
themselves.

## In the browser

Hearth asks for the permission to show notifications when you send your first
message, and shows them while its tab is open. Once it is closed, neither
messages nor calls reach you there: messages wait on the relay until you open it
again.
