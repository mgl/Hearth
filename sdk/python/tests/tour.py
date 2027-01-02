"""The bot that every kit writes: it answers `sdk/protocol/told.jsonl` with
`sdk/protocol/asked.jsonl`."""

from typing import Annotated, Literal

from clos_bot import (
    Bot,
    Button,
    Card,
    Event,
    Field,
    Form,
    Link,
    Menu,
    Message,
    Option,
    Person,
    Press,
    Question,
)

type Paint = Literal["red", "blue"]

bot = Bot()


@bot.command()
async def roll(
    message: Message,
    dice: Annotated[str, "Like 2d6"],
    times: Annotated[int, "How many times"] = 1,
    who: Annotated[Person | None, "For whom"] = None,
) -> None:
    """Roll dice"""
    if who is None:
        await message.reply(f"{message.author.name} rolls {dice}")
        await message.react("🎲")
        return
    await message.reply(
        f"{message.author.name} rolls {dice} {times} times for {who.name}",
        card=Card("Dice", "blue", [Field("Dice", dice, short=True), Field("Note", "Good luck")]),
        rows=[
            [
                Button("Again", f"again:{dice}", "primary"),
                Button("Why?", "why"),
                Link("Rules", "https://example.org/rules"),
                Button("Stop", "stop", "danger", off=True),
            ],
            Menu("color", [Option("red", "Red", "Warm"), "blue"], hint="Colors", least=0, most=2),
        ],
    )


@bot.command("paint", "Choose a color")
def paint(message: Message, color: Paint) -> None:
    message.reply(color)


@bot.on_message
async def message(m: Message) -> None:
    if m.mentioned and m.file and m.reply_to:
        # not waited for: nothing has to be
        m.save_file(m.file.name)
        m.delete()
    elif m.group is None:
        await m.send(f"hello {m.author.name}")
        await m.place.send_file("rules.txt", "The rules")


@bot.button("again")
async def again(press: Press) -> None:
    await press.message.edit(f"{press.author.name} rolls {press.data} again")
    await press.aside("Done")


@bot.button("why")
async def why(press: Press) -> None:
    questions = [
        Question("reason", "Your reason", hint="In a few words", long=True),
        Question("more", "Anything else?", value="No", required=False),
    ]
    await press.ask(Form("because", "Why?", questions))


@bot.menu("color")
async def color(press: Press) -> None:
    assert press.group
    await press.group.give_role(press.author, press.group.gives[0])
    await press.aside(", ".join(press.values))


@bot.form("because")
async def because(press: Press) -> None:
    await press.aside(f"Because {press.answers['reason']}")


@bot.on_change
async def changed(m: Message) -> None:
    if m.mine and m.reactions[0].by[0].name == "Bob":
        await m.unreact(m.reactions[0].emoji)


@bot.on_join
async def joined(e: Event) -> None:
    assert e.who and e.who.id in e.group.members
    await e.group.send(f"Welcome {e.who.name}!")


@bot.on_member
async def member(e: Event) -> None:
    assert e.who
    [role] = e.group.members[e.who.id].roles
    await e.group.take_role(e.who, role)


@bot.on_leave
async def gone(e: Event) -> None:
    dice = e.group.channel("dice")
    assert e.who and dice and e.who.id not in e.group.members
    await dice.send(f"{e.who.name} left")
    await e.group.ban(e.who)


if __name__ == "__main__":
    bot.run()
