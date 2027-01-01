"""Test a bot without Hearth.

from hearth_bot.testing import Trial
from dice import bot

def test_roll():
    trial = Trial(bot)
    [answer] = trial.command("roll", dice="2d6")
    assert answer.text.startswith("🎲")
"""

from __future__ import annotations

import asyncio
import itertools
import json
from collections.abc import Sequence
from dataclasses import dataclass
from typing import Any, TypeAlias

from ._bot import Bot, unheard
from ._model import Json, Person

GROUP = "group:" + "ab" * 16


@dataclass(frozen=True)
class Did:
    """Something the bot asked for: `what["do"]`, and the rest of it."""

    what: Json

    @property
    def do(self) -> str:
        return str(self.what["do"])

    @property
    def text(self) -> str:
        return str(self.what.get("text", ""))

    @property
    def buttons(self) -> list[str]:
        """The names of the buttons of a message."""
        rows = [r for r in self.what.get("rows", ()) if isinstance(r, list)]
        return [b["name"] for r in rows for b in r if "name" in b]


All: TypeAlias = list[Did]


class Trial:
    """A bot in a group called Games, with Ann, an administrator, and Bob.

    Each method returns what the bot did about it, once its handlers are done.
    Everything it asks for is done, but what `refuses` names, such as "edit".
    """

    def __init__(self, bot: Bot, refuses: Sequence[str] = ()) -> None:
        self.bot = bot
        self.refuses = refuses
        self.ann = Person("ann", "Ann")
        self.bob = Person("bob", "Bob")
        self.on = f"{GROUP}#1"
        """The message whose parts are used: the last that the bot sent with
        some. Keep it to come back to that one."""
        self._did: All = []
        self._told: list[Json] = []
        self._ids = itertools.count(1)
        bot._write = self._asked
        me = {"id": "bot", "name": "Bot"}
        people: list[Json] = [
            {"id": "ann", "name": "Ann", "admin": True},
            {"id": "bob", "name": "Bob", "admin": False},
            {**me, "admin": False},
        ]
        channel = {"in": f"{GROUP}/general", "name": "general"}
        self._group: Json = {
            "in": GROUP,
            "name": "Games",
            "channels": [channel],
            "members": people,
            "roles": ["Player"],
            "gives": ["Player"],
            "moderates": True,
            "reads_all": True,
        }
        self.started = self.tell({"event": "ready", "bot": me, "groups": [self._group]})
        """What the bot did as it started."""

    def says(
        self, text: str, author: Person | None = None, *, private: bool = False, **more: Any
    ) -> All:
        """Someone writes this: Ann, unless told otherwise. `more` is what
        else the event holds."""
        return self.tell(self._message(text, author or self.ann, private, more))

    def command(
        self, name: str, author: Person | None = None, *, private: bool = False, **options: Any
    ) -> All:
        """Someone gives a command, with these options."""
        given = {
            k: {"id": v.id, "name": v.name} if isinstance(v, Person) else v
            for k, v in options.items()
        }
        args = " ".join(f"@{v.name}" if isinstance(v, Person) else str(v) for v in options.values())
        command = {"name": name, "args": args, "options": given, "wrong": None}
        text = f"/{name} {args}".strip()
        return self.tell(self._message(text, author or self.ann, private, {"command": command}))

    def press(self, name: str, author: Person | None = None) -> All:
        """Someone uses a button."""
        return self._act(name, author, {})

    def choose(self, name: str, *values: str, author: Person | None = None) -> All:
        """Someone chooses in a menu."""
        return self._act(name, author, {"values": list(values)})

    def fill(self, name: str, author: Person | None = None, **answers: str) -> All:
        """Someone fills a form."""
        return self._act(name, author, {"answers": answers})

    def joins(self, who: Person) -> All:
        member = {"id": who.id, "name": who.name, "admin": False}
        return self.tell({"event": "joined", "group": GROUP, "member": member})

    def leaves(self, who: Person) -> All:
        return self.tell({"event": "gone", "group": GROUP, "who": {"id": who.id, "name": who.name}})

    def tell(self, *events: Json) -> All:
        """Tell the bot anything `hearth-bot` can."""
        self._did = []
        self._told = list(events)
        asyncio.run(self._play())
        return self._did

    def _message(self, text: str, author: Person, private: bool, more: Json) -> Json:
        conv = f"person:{author.id}" if private else GROUP
        return {
            "event": "message",
            "message": f"{conv}#{next(self._ids)}",
            "in": conv if private else f"{GROUP}/general",
            "from": {"id": author.id, "name": author.name},
            "mine": False,
            "group": None if private else "Games",
            "channel": None if private else "general",
            "text": text,
            "command": None,
            "mentioned": False,
            "reply_to": None,
            "file": None,
            "reactions": [],
            "time": 0,
            **more,
        }

    def _act(self, name: str, author: Person | None, more: Json) -> All:
        who = author or self.ann
        conv = self.on.split("#")[0]
        event = {
            "event": "act",
            "act": f"{self.on}!{next(self._ids)}!{who.id}",
            "message": self.on,
            "in": f"{GROUP}/general" if conv == GROUP else conv,
            "from": {"id": who.id, "name": who.name},
            "name": name,
            **more,
        }
        return self.tell(event)

    async def _play(self) -> None:
        asyncio.get_running_loop().set_exception_handler(unheard)
        while self._told or self.bot._tasks:
            for event in self._told[:1]:
                self._told.pop(0)
                self.bot._tell(json.dumps(event))
            if self.bot._tasks:
                await asyncio.wait(self.bot._tasks, timeout=0.01)

    def _asked(self, line: str) -> None:
        what: Json = json.loads(line)
        tag = what.pop("tag")
        self._did.append(Did(what))
        if what["do"] in self.refuses:
            self._told.insert(0, {"event": "failed", "tag": tag, "why": "refused"})
            return
        done: Json = {"event": "done", "tag": tag}
        if what["do"] in ("send", "reply", "send_file"):
            conv = str(what.get("in") or what["to"]).split("#")[0].split("/")[0]
            done["message"] = f"{conv}#{next(self._ids)}"
            if what.get("rows"):
                self.on = done["message"]
        self._told.insert(0, done)
        if what["do"] == "save_file":
            self._told.insert(1, {"event": "saved", "message": what["message"]})
