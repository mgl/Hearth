---
title: Bots
description: What bots do in a group, and what they get to read.
---

A bot is a member that a program runs. It answers commands, sends messages with
buttons, welcomes newcomers, gives roles or moderates. It runs on a machine of
its owner: the relay hosts no bot, since it would have to read what the bot
reads. To write one, see [Create a bot](../../bots/create/).

## In a group

An admin adds the bot like anyone else, from their contacts. It has a **Bot**
badge, and the list of members says what it reads:

- **Only what is addressed to it**, at first: messages that start with `/` or
  name it with `@`, and replies to its own messages. The app of each member
  sends it nothing else: this does not rest on the bot's good will.
- **Everything**, if an admin allows it in **Members and settings**. The group
  is told, and the bot reads what is written from then on.

It gets a message as it was sent: editing one to add a command does not call it,
and neither does forwarding one.
A private channel is closed to a bot like to any member without the role for it.

Type <kbd>/</kbd> to see the commands of the bots of the group, and what each
one expects. When two of them have the same command, `/roll@Dice 2d6` says which
one is asked.

## Buttons, menus and forms

A bot can put buttons and menus under its messages, and open a form. What you
press, choose or fill in goes to the bot alone: the others do not see it. What it
answers to that, only you see, until the app is closed.

If the bot is off, the app says that it did not answer, and the bot does not catch
up later.

## Roles and moderation

- A bot gives a role only if an admin turned on **Bots may give it** for that
  role. One that moderates is never left to a bot. The app of an admin makes the
  change, so one of them has to be online.
- A bot with a role that moderates deletes messages, removes and bans members as
  that role allows.

Bots stay out of calls, cannot be admins, and do not answer each other.

:::caution[Who runs the bot]
What a bot reads, its owner can read. Add only bots of people that you would
let read those messages.
:::
