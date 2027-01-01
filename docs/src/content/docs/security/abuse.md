---
title: Abuse
description: What keeps a relay, a person or a group safe from floods and from messages made to harm.
---

A connection that sends without naming anyone cannot be banned. So limits apply
to connections and networks, and people's mailboxes tell strangers apart.

## The pass

Each identity draws a random pass, gives it to the people it
accepted and to the members of its groups over their sessions, and tells the
relay. Whoever writes shows the pass of the recipient.

- Messages without it go to a small part of the mailbox (1,000 messages or
  8 MiB) that fills slowly: strangers cannot keep contacts from writing. Online
  signals without it are dropped.
- All the contacts of someone show the same pass: the relay learns that the
  sender knows the recipient, not who it is.
- Blocking someone draws a new pass, which the others receive.

## What the relay limits

For each network (an IPv4 address, or an IPv6 /64), it:

- limits the open connections and how fast new ones come, and has the address
  proved before it spends anything on it when many arrive at once;
- limits new identities and uploads per day, and the share of the free message
  storage that its messages take;
- hands out the one-time prekeys of an identity slowly, only while it has
  published its own; without one, a session starts from the signed prekey;
- takes a place in a full voice channel back from a network that holds more
  than half of them.

A [private relay](../../relay/private/#against-attacks) reads nothing but a request
to join from those it has not let in, and keeps most of its room for the others.

### Modified apps

No relay can tell a modified app from the original: the code is public, and a
modified one can answer whatever the original would. Services that try ask the
maker of the phone or of the system to vouch for the app, which would tell them
who uses Hearth, and would shut out Linux, browsers, bots and whoever builds
Hearth themselves. So the relay checks what a client does, not what it is
(`connections.check_clients`, on by default). It:

- closes a connection that keeps asking for what no app asks for. A few such
  requests are let go, and others behind the same address notice nothing;
- limits the sound and the video that each person sends in a call, each apart,
  so that a flood of one does not drown the voices;
- slows down who joins calls, changes what they can receive or publishes keys
  over and over, which makes the relay and the others in the call work.

This needs no exchange with the client, tells the relay nothing more about
anyone, and costs it a few additions for each packet.

An address counts in memory only, for a day at most, and is neither logged nor
written to disk.

## What the app limits

It:

- counts what each person sends. Past 300 messages, reactions, edits or
  calls at once, then 30 a minute, it drops the rest;
- keeps 100 messages of a request, and forgets the oldest strangers who never
  wrote;
- never lets one member push the messages of the others out of a group;
- asks before it joins more than 50 groups of one contact;
- shows where a link really leads before it opens one that passes for another, and
  opens none from a stranger;
- warns before it saves a program, and marks files as coming from the internet on
  Windows;
- drops a message that makes it fail, instead of stopping at each start (not in
  the browser);
- removes from names the invisible characters and those that change the
  direction of the text, stops marks from piling up on a letter, shows only the
  start of a long message, and does not decode pictures over 64 megapixels;
- keeps at most 1 GiB of decoded pictures: beyond that, those not shown for the
  longest are decoded again when they come back, and one that has no room
  shows as a file, with a button to show it.

## What people are told

Nothing is dropped without a word:

- the sender learns which members of a group had no room for a message, when it
  is their own flood that is stopped (at 250 in a row, before others drop
  anything), and when the relay takes no more from their network;
- the recipient learns how many messages the relay refused, from strangers and
  from others, and each conversation shows how many the app left out. The relay
  keeps these counts in memory, without who wrote;
- the same notice comes at most once in 10 minutes, and all strangers share one:
  a flood of messages does not become one of notices.

## What stays possible

- An attack from many networks at once passes the limits on each. It can fill the
  part of a mailbox kept for strangers, and so delay requests, but not the
  messages of contacts. Each relay of a service counts networks by itself.
- After a new pass, contacts count as strangers until their app receives it.
