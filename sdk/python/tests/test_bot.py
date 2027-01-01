import json
import logging
import subprocess
import sys
from pathlib import Path
from typing import Any

import pytest

from hearth_bot import Bot, Button, Event, Failed, Message, Person, Press
from hearth_bot.testing import Trial

HERE = Path(__file__).parent
PROTOCOL = HERE.parent.parent / "protocol"


def lines(name: str) -> list[dict[str, Any]]:
    return [json.loads(line) for line in (PROTOCOL / name).read_text("utf-8").splitlines()]


def test_the_tour_asks_what_every_kit_asks() -> None:
    from tour import bot

    trial = Trial(bot)
    did = [d.what for event in lines("told.jsonl") for d in trial.tell(event)]
    assert did == lines("asked.jsonl")
    assert bot.groups == {} and bot.me.name == "Dice"


def test_it_talks_over_its_standard_input_and_output() -> None:
    told = (PROTOCOL / "told.jsonl").read_bytes().splitlines(keepends=True)
    more = b'not json\n{"event": "new one"}\n'
    p = subprocess.run(
        [sys.executable, HERE / "tour.py"],
        input=told[0] + more + told[2],
        capture_output=True,
        timeout=20,
        check=False,
    )
    asked = [json.loads(line) for line in p.stdout.splitlines()]
    # nothing says that the answer is sent: it does not go on
    assert [a["do"] for a in asked] == ["commands", "reply"]
    assert len({a["tag"] for a in asked}) == 2
    assert p.returncode == 0 and b"not understood" in p.stderr


def test_a_handler_need_not_be_async_and_printing_is_harmless(tmp_path: Path) -> None:
    script = tmp_path / "bot.py"
    script.write_text(
        "from hearth_bot import Bot\nbot = Bot()\n"
        "@bot.on_message\ndef m(message):\n    print('note')\n    message.reply('é')\nbot.run()\n",
        "utf-8",
    )
    told = lines("told.jsonl")
    said = "".join(json.dumps(e) + "\n" for e in (told[0], told[5]))
    p = subprocess.run(
        [sys.executable, script], input=said.encode(), capture_output=True, timeout=20, check=False
    )
    [asked] = p.stdout.decode().splitlines()
    assert json.loads(asked)["text"] == "é"
    assert p.stderr.strip() == b"note"


def test_what_fails_is_raised_or_logged(caplog: pytest.LogCaptureFixture) -> None:
    bot = Bot()
    seen = []

    @bot.command()
    async def waits(message: Message) -> None:
        try:
            await message.reply("a")
        except Failed as why:
            seen.append(str(why))
        await message.react("b")

    @bot.command()
    def leaves(message: Message) -> None:
        message.reply("a")

    @bot.command()
    def breaks(message: Message) -> None:
        raise ValueError("oops")

    trial = Trial(bot, refuses=["reply"])
    assert [d.do for d in trial.command("waits")] == ["reply", "react"]
    assert seen == ["reply: refused"]
    with caplog.at_level(logging.WARNING):
        trial.command("leaves")
        assert "reply: refused" in caplog.text
        trial.command("breaks")
        assert "oops" in caplog.text


def test_a_trial_plays_people() -> None:
    bot = Bot()

    @bot.command()
    async def poll(message: Message, about: str, who: Person) -> None:
        sent = await message.send(f"{about} {who.name}?", rows=[[Button("Yes", "yes")]])
        await sent.edit("changed")

    @bot.button("yes")
    def yes(press: Press) -> None:
        press.aside(press.author.name + press.data)

    @bot.button("where")
    def where(press: Press) -> None:
        press.aside(press.message.address)

    @bot.on_join
    def welcome(e: Event) -> None:
        assert e.who
        bot.person(e.who).send("hi")

    trial = Trial(bot)
    assert [d.do for d in trial.started] == ["commands"]
    sent, edited = trial.command("poll", about="Pizza", who=trial.bob)
    assert (sent.text, edited.text) == ("Pizza Bob?", "changed")
    assert trial.press("yes:1", trial.bob)[0].text == "Bob1"
    first = trial.on
    trial.command("poll", private=True, about="Pasta", who=trial.ann)
    for on in (trial.on, first):
        trial.on = on
        assert trial.press("where")[0].text == on
    assert trial.on == first
    eve = Person("eve", "Eve")
    assert trial.joins(eve)[0].what["in"] == "person:eve"
    assert trial.leaves(eve) == [] and trial.says("hello") == []


def test_an_option_has_a_type_that_can_be_asked() -> None:
    bot = Bot()
    with pytest.raises(TypeError, match="much"):

        @bot.command()
        def pay(message: Message, much: float) -> None: ...
