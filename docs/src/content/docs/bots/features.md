---
title: What a bot can do
description: Commands, buttons, forms, roles and moderation, and how to test them.
---

The examples are in Python. The TypeScript, Go and Rust kits have the same
features under the same names, written as each language does.

## Commands

The type of each parameter is that of an option: the app shows how to write the
command, and the bot answers it by itself when something is missing.

| Option | Python | TypeScript | Go | Rust |
|---|---|---|---|---|
| Text | `str` | `text()` | `string` | `.text(…)` |
| Whole number | `int` | `number()` | `int` | `.number(…)` |
| Someone | `Person` | `person()` | `Person` | `.person(…)` |
| One of a few | `Literal["a", "b"]` | `choice(["a", "b"])` | `` `choices:"a,b"` `` | `.choice(…)` |
| Optional | a default | `.optional()` | a pointer | `.optional()`, for an `Option` |

A bot has 50 commands at most, of 10 options each. The last text option takes
the rest of the line; before that, `"two words"` go in quotes.

## Messages

```python
sent = await message.reply("Pizza tonight?")
await sent.edit("Pizza at eight.")
await sent.react("🍕")
await message.group.channel("news").send("Pizza at eight.")
await message.place.send_file("menu.pdf", "The menu")
```

A message can have a card and up to five rows, each of up to five buttons or one
menu of up to 25 options:

```python
await message.send(
    "Who brings what?",
    card=Card("Saturday", "green", [Field("Where", "At Ann's", short=True)]),
    rows=[
        [Button("I come", "come", "primary"), Link("The place", "https://example.org")],
        Menu("bring", ["Drinks", "Bread", "Salad"], hint="I bring…"),
    ],
)
```

Editing a message replaces all of it: give its card and buttons again to keep
them. Links are `https`.

## Buttons, menus and forms

```python
@bot.button("come")
async def come(press: Press) -> None:
    await press.aside("See you on Saturday!")   # only they see it

@bot.menu("bring")
async def bring(press: Press) -> None:
    await press.ask(Form("details", "What exactly?", [Question("what", "It is")]))

@bot.form("details")
async def details(press: Press) -> None:
    await press.message.edit(f"{press.author.name} brings {press.answers['what']}")
```

What follows a `:` in the name of a button is for the bot: `Button("Join",
"join:42")` calls the handler of `join`, with `42` in `press.data`. The bot has
nothing to remember, and the button still works after it restarts.

Answer within 15 minutes, five times at most. What someone presses while the bot
is off is lost: they see that it did not answer.

## People and groups

```python
@bot.on_join
async def welcome(event: Event) -> None:
    await event.group.send(f"Welcome {event.who.name}!")
```

`bot.groups` has the groups that the bot is in, with their channels, members and
roles, kept up to date. Names are chosen by people: compare the `id`.

| | |
|---|---|
| `group.give_role(who, "Player")`, `take_role` | Roles of `group.gives`: those that an admin leaves to bots. An admin has to be online. |
| `message.delete()`, `group.remove(who)`, `group.ban(who)` | If `group.moderates`: an admin gave the bot a role that moderates |

The other events: a message that is no command, one that changed (its reactions
too) or was deleted, someone who left or whose roles changed, a group that
changed, that the bot joined or left.

A bot is told of messages that are no command only if they name it or answer it,
until an admin lets it read everything.

## When something fails

What a bot asks is done, or fails with a reason: too many messages, a message too
long, no right to do it. In Python and TypeScript, a failure that nobody waits
for goes to the log. In Go and Rust, the handler returns it, and it goes there too.

One handler that fails does not stop the others. What the program prints goes to
the log.

## Test it

A trial plays the group, without a relay nor a network:

```python
from hearth_bot.testing import Trial

def test_hello():
    trial = Trial(bot)
    [answer] = trial.command("hello", word="Good evening")
    assert answer.text == "Good evening Ann!"
    [aside] = trial.press(answer.buttons[0], trial.bob)
    assert aside.text == "Good evening Bob!"
```

`Trial(bot, refuses=["edit"])` has the edits of the bot fail, to test that too.

## How fast

A bot may write 120 messages a minute in each group, after a burst of 1000; a
person, 30. Measured in 500 groups of 200 members, with 100,000 messages kept, a
command takes 40 µs of the processor once it is decrypted.
