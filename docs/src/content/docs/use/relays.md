---
title: Several relays
description: Keep up with people on different relays in one app, and go from one to another.
---

You can be on several relays at once: the one of your friends, the one of your
club, your own. Each has a place in the bar at the left of the window, which shows
once you have two. All of them stay connected: messages arrive, notifications show
and calls ring from those that are not on screen too.

- **A click** goes to a relay, and so do <kbd>Ctrl</kbd>+<kbd>1</kbd> to
  <kbd>9</kbd>. In a narrow window, the bar is beside the list of
  conversations.
- **A number** counts the unread messages there. Other marks tell that you are in
  a call on that relay, that it is unreachable, or that its profile is locked.
- **+** adds one: its address, or an invite link from someone there. A link opened
  in Hearth goes to the right relay by itself, and offers to add it if you are
  not on it.
- **A right click** renames a relay for you, moves it, or removes it. Settings,
  **Connection** has the same list.

**While the bar is hidden**, the name of the relay, above your conversations,
opens the list of your relays, with their unread messages, and adds one. Settings,
**Connection** can keep the bar always shown, or always hidden.

A relay can [announce its name](../../relay/configuration/), and you can give it one
that only you see, when you add it or later. Without either, Hearth shows its
address.

## Private relays

Some relays only open to the people that their operator lets in. Hearth then asks
who you are: write your name, and how they know you. They see that and a short
code, which Hearth shows you too, so that you can tell it to them. Nothing else
of you reaches them.

You can close Hearth while you wait. Once they accept, you are in, and so is each
device that you [link](../devices/) later. If they refuse, you can ask again after
30 days.

If you already use this relay on another device, do not ask: choose **Link to my
other device**.

To run one yourself, see [Private relay](../../relay/private/).

## One identity for each relay

You have another identity on each relay, made when you add it. The people who
run two relays cannot tell from it that you are the same person. This also means that:

- someone you know on two relays is two contacts, with two conversations and
  two safety numbers;
- each relay has its own [linked devices](../devices/). One
  [backup](../devices/#back-up-and-move-your-profile) holds all your relays;
- your name and picture are copied when you add a relay, then change on each
  one separately. Your contacts see them, the relays do not;
- both relays see your IP address, and could compare it
  ([what else a relay sees](../../security/overview/#what-the-relay-sees)).

The settings and the passphrase are the same for all of them, and
[the lock](../settings/#lock-hearth) closes them all at once. Only what is about
the people of a relay is set on each one: who can reach you, who sees when you
are online, read receipts, the typing indicator, and whom you blocked. You are in
one call at a time: entering another one, on any relay, leaves the first.

## Remove a relay

**Remove…** deletes from this device your identity on that relay, with its
contacts, groups and messages. Only a backup, or another device linked to that
identity, brings them back. The others are not told. The last relay cannot be
removed; its address can be changed in **Settings**, **Connection**.

An app holds at most 16 relays: each one keeps its own connection open.
