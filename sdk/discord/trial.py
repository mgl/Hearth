"""Plays Hearth to a bot written for Discord, and checks what it does there.

trial.py <hearth-bot> <program>...
"""

import json
import queue
import subprocess
import sys
import tempfile
import threading
import time
from typing import Any

GROUP = "group:" + "ab" * 16
GENERAL = f"{GROUP}/general"
ANN = {"id": "4vJ9JU1bJJE96FWSJKvHsmmFADCg4gpZQff4P3bkLKi", "name": "Ann"}
BOB = {"id": "8qbHbw2BbbTHBW1sbeqakYXVKRQM8Ne7pLK7m6CVfeR", "name": "Bob Lee"}
CAT = {"id": "9qbHbw2BbbTHBW1sbeqakYXVKRQM8Ne7pLK7m6CVfeR", "name": "Cat"}
BOT = {"id": "cGfHiC6Kgg3FpFZvgwGcswsCRtp4aBP2fzuXRQPizuN", "name": "Dice"}
Json = dict[str, Any]


class Hearth:
    def __init__(self, hearth_bot: str, program: list[str]) -> None:
        self.folder = tempfile.TemporaryDirectory()
        self.run = subprocess.Popen(
            [hearth_bot, "discord", "--prefix", "!", *program],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            cwd=self.folder.name,
        )
        self.asked: queue.Queue[Json] = queue.Queue()
        self.n = 0
        threading.Thread(target=self.read, daemon=True).start()

    def read(self) -> None:
        assert self.run.stdout
        for line in self.run.stdout:
            self.asked.put(json.loads(line))

    def tell(self, **event: Any) -> None:
        assert self.run.stdin
        self.run.stdin.write(json.dumps(event) + "\n")
        self.run.stdin.flush()

    def address(self, place: str = GROUP) -> str:
        self.n += 1
        return f"{place.split('/')[0]}#{self.n:032x}"

    def next(self, do: str, why: str | None = None, **has: Any) -> Json:
        """What the bot asks next, which is then done, or fails."""
        what = self.asked.get(timeout=20)
        tag = what.pop("tag", None)
        sent = {}
        if what["do"] in ("send", "reply"):
            sent["message"] = self.address(what.get("in") or what["to"].split("#")[0])
            what["sent"] = sent["message"]
        if why:
            self.tell(event="failed", tag=tag, why=why)
        elif tag is not None:
            self.tell(event="done", tag=tag, **sent)
        if what["do"] == "form":
            # discord.py expects its answer only once Discord took the form, and
            # nobody fills one in at once
            time.sleep(0.5)
        got = {k: what.get(k) for k in has}
        assert (what["do"], got) == (do, has), f"expected {do} {has}, got {what}"
        return what

    def says(self, text: str, who: Json = ANN, place: str = GENERAL, **more: Any) -> str:
        message = self.address(place)
        alone = place.startswith("person:")
        event = {
            "message": message, "in": place, "from": who, "mine": False,
            "group": None if alone else "Games", "channel": None if alone else "general",
            "text": text, "command": None, "mentioned": False, "reply_to": None, "file": None,
            "reactions": [], "time": 1_800_000_000_000 + self.n,
        }  # fmt: skip
        self.tell(event="message", **event | more)
        return message

    def command(self, name: str, by: Json = ANN, wrong: str | None = None, **given: Any) -> str:
        command = {"name": name, "args": "", "options": given, "wrong": wrong}
        return self.says(f"/{name}", by, command=command)

    def act(self, on: str, name: str, who: Json = BOB, **more: Any) -> str:
        act = f"{on}!{self.n:032x}!{who['id']}"
        self.tell(
            event="act", act=act, message=on, **{"in": GENERAL, "from": who}, name=name, **more
        )
        return act


def play(h: Hearth) -> None:
    people = [ANN | {"admin": True}, BOB | {"admin": False}, BOT | {"admin": False}]
    channels = [{"in": GENERAL, "name": "general"}]
    h.tell(event="ready", bot=BOT, groups=[{
        "in": GROUP, "name": "Games", "channels": channels, "reads_all": True,
        "members": people, "roles": ["Red"], "gives": ["Red"], "moderates": True,
    }])  # fmt: skip
    commands = {c["name"]: c for c in h.next("commands")["commands"]}
    assert sorted(commands) == ["ask", "kick", "roll", "secret", "slow", "team-join"]
    assert [(o["name"], o["kind"], o["required"]) for o in commands["roll"]["options"]] == [
        ("dice", "text", True),
        ("times", "number", False),
    ]
    assert commands["team-join"]["options"][1]["choices"] == ["very-big"]
    here = h.next("send", text="I am here", **{"in": GENERAL})["sent"]

    # commands, with a card, buttons and menus
    asked = h.command("roll", BOB, dice="2d6", times=3)
    rolled = h.next("reply", to=asked, text="2d6 x3")
    assert rolled["card"]["title"] == "Dice" and rolled["card"]["color"] == "green"
    assert rolled["card"]["fields"][0]["value"] == "@Bob Lee"
    [buttons, color, who] = rolled["rows"]
    assert [(b["name"], b["look"]) for b in buttons] == [("again", "primary"), ("why", "plain")]
    assert [o["value"] for o in color["options"]] == ["Red", "Blue"]
    assert [o["label"] for o in who["options"]] == ["Ann", "Bob Lee", "Dice"]
    h.command("roll", wrong="/roll <dice> [times]")
    h.next("reply", text="/roll <dice> [times]")

    # what is pressed: the message keeps its card and its buttons
    on = rolled["sent"]
    h.act(on, "again")
    again = h.next("edit", message=on, text="Again, @Bob Lee\n2d6 x3")
    assert again["rows"] == rolled["rows"]
    h.act(on, "color", values=["Blue"])
    h.next("reply", to=on, text="You like Blue")
    h.act(on, "who", values=[who["options"][0]["value"]])
    h.next("reply", to=on, text="Hello @Ann")
    act = h.act(on, "why")
    form = h.next("form", to=act, title="Why?")
    [question] = form["questions"]
    assert (question["label"], question["hint"]) == ("Your reason", "because")
    act = h.act(on, form["name"], answers={question["name"]: "for fun"})
    h.next("aside", to=act, text="Noted: for fun")

    # an answer for one person goes to them, never to all
    h.command("secret", BOB)
    private = {"in": f"person:{BOB['id']}"}
    h.next("send", text="psst", **private)
    asked = h.command("secret", BOB)
    h.next("send", "the bot is not there", text="psst", **private)
    assert "psst" not in h.next("reply", to=asked)["text"]

    asked = h.command("slow")
    h.next("reply", to=asked, text="done")
    h.next("reply", to=asked, text="and more")

    # a command cannot open a form: a button does
    asked = h.command("ask")
    opens = h.next("reply", to=asked)
    act = h.act(opens["sent"], opens["rows"][0][0]["name"])
    form = h.next("form", to=act, title="Why?")
    act = h.act(opens["sent"], form["name"], answers={form["questions"][0]["name"]: "so"})
    h.next("aside", to=act, text="Noted: so")

    # rights
    h.command("kick", BOB, who=ANN)
    h.next("reply", text="Only administrators can use this command.")
    h.command("kick", ANN, who=BOB)
    h.next("remove", group=GROUP, who=BOB["id"])
    h.next("reply", text="Bob Lee is out")
    h.command("team-join", BOB, role="red", size="very-big")
    h.next("give_role", group=GROUP, who=BOB["id"], role="Red", on=True)
    h.next("reply", text="Red 100")

    # commands with a prefix, files, reactions, people who come
    asked = h.says("!ping @Bob Lee")
    h.next("reply", to=asked, text="pong @Bob Lee")
    h.says("/file", command={"name": "file", "args": "", "options": {}, "wrong": None})
    sent = h.next("send_file", text="here", **{"in": GENERAL})
    with open(sent["path"], encoding="utf-8") as f:
        assert (f.read(), sent["path"][-10:]) == ("from the bot", "/given.txt")
    message = h.says("", file={"name": "my rules.txt", "mime": "text/plain", "size": 8})
    asked_for = h.next("save_file", message=message)
    with open(asked_for["path"], "w", encoding="utf-8") as f:
        f.write("be nice")
    h.tell(event="saved", message=message)
    h.next("send", text="my rules.txt: be nice")
    h.tell(
        event="changed", message=here, mine=True, text="I am here", time=0, command=None,
        mentioned=False, reply_to=None, file=None, group="Games", channel="general",
        reactions=[{"emoji": "🎲", "by": [BOB]}], **{"in": GENERAL, "from": BOT},
    )  # fmt: skip
    h.next("react", message=here, emoji="👍", on=True)
    h.next("send", text="Bob Lee 🎲")
    h.tell(event="joined", group=GROUP, member=CAT | {"admin": False})
    h.next("send", text="Welcome @Cat")
    # what is too fast is asked again
    h.says("!ping @Ann")
    h.next("reply", "not sent: the bot says too much at once", text="pong @Ann")
    h.next("reply", text="pong @Ann")
    assert h.asked.empty()


hearth = Hearth(sys.argv[1], sys.argv[2:])
try:
    play(hearth)
finally:
    # it stops the program of the bot
    assert hearth.run.stdin
    hearth.run.stdin.close()
    assert hearth.run.wait(10) == 0
print("ok")
