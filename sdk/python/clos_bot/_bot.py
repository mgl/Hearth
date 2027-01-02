"""The bot: what it answers to, and its talk with `clos-bot`."""

from __future__ import annotations

import asyncio
import contextlib
import inspect
import json
import logging
import sys
import threading
import types
from collections.abc import Awaitable, Callable
from typing import (
    Annotated,
    Any,
    Literal,
    TypeAliasType,
    Union,
    get_args,
    get_origin,
    get_type_hints,
)

from ._model import (
    Asked,
    Channel,
    Event,
    Failed,
    File,
    Group,
    Json,
    Member,
    Message,
    Person,
    Place,
    Press,
    Reaction,
    Sent,
)

log = logging.getLogger("clos_bot")
Handler = Callable[..., Any]
# clos-bot stops a program that takes 5 s to end
TO_END = 3.0


def option_of(name: str, param: inspect.Parameter, hint: Any) -> Json:
    """What a parameter of a command asks for, by its type."""
    about = ""
    while isinstance(hint, TypeAliasType):
        hint = hint.__value__
    if get_origin(hint) is Annotated:
        hint, *notes = get_args(hint)
        about = next((n for n in notes if isinstance(n, str)), "")
    if get_origin(hint) in (Union, types.UnionType):
        some = [t for t in get_args(hint) if t is not type(None)]
        hint = some[0] if len(some) == 1 else hint
    made: Json = {"name": name}
    if about:
        made["about"] = about
    if get_origin(hint) is Literal:
        made |= {"kind": "choice", "choices": [str(c) for c in get_args(hint)]}
    elif hint in (str, int) or hint in (Person, Member):
        made["kind"] = {str: "text", int: "number"}.get(hint, "person")
    else:
        raise TypeError(f"{name}: an option is a str, an int, a Person or a Literal, not {hint}")
    if param.default is not param.empty:
        made["required"] = False
    return made


class Bot:
    def __init__(self) -> None:
        self.me = Person("", "")
        """The bot, once it is ready."""
        self.groups: dict[str, Group] = {}
        """Those it is in, by address."""
        self._commands: dict[str, tuple[Json, Handler]] = {}
        self._acts: dict[tuple[str, str], Handler] = {}
        self._heard: dict[str, list[Handler]] = {}
        self._waits: dict[int, tuple[asyncio.Future[Any], Json]] = {}
        self._saving: dict[str, list[asyncio.Future[None]]] = {}
        self._tag = 0
        self._stopped = False
        self._tasks: set[asyncio.Task[None]] = set()
        self._write: Callable[[str], None] = lambda _: None

    # -------------------------------------------------- what it answers to

    def command[H: Handler](
        self, name: str | None = None, about: str | None = None
    ) -> Callable[[H], H]:
        """`/name`. The other parameters of the function are its options:

        a `str`, an `int`, a `Person` or a `Literal` to choose from, optional
        with a default. `Annotated[str, "Like 2d6"]` says what one is. When
        something is missing or wrong, the bot answers how to write it.
        """

        def add(f: H) -> H:
            called = name or f.__name__.replace("_", "-")
            doc = (inspect.getdoc(f) or "").split("\n")[0]
            hints = get_type_hints(f, include_extras=True)
            _, *params = inspect.signature(f).parameters.items()
            made: Json = {"name": called}
            if said := about if about is not None else doc:
                made["about"] = said
            if params:
                made["options"] = [option_of(n, p, hints.get(n, str)) for n, p in params]
            self._commands[called.lower()] = (made, f)
            return f

        return add

    def _act[H: Handler](self, kind: str, name: str) -> Callable[[H], H]:
        def add(f: H) -> H:
            self._acts[kind, name] = f
            return f

        return add

    def button[H: Handler](self, name: str) -> Callable[[H], H]:
        """A `Button` of this name, whatever follows a `:` in it."""
        return self._act("button", name)

    def menu[H: Handler](self, name: str) -> Callable[[H], H]:
        return self._act("menu", name)

    def form[H: Handler](self, name: str) -> Callable[[H], H]:
        return self._act("form", name)

    def _on[H: Handler](self, event: str, f: H) -> H:
        self._heard.setdefault(event, []).append(f)
        return f

    def on_ready[H: Handler](self, f: H) -> H:
        """`f()`, each time the bot starts."""
        return self._on("ready", f)

    def on_message[H: Handler](self, f: H) -> H:
        """`f(message)`: any but a command of the bot."""
        return self._on("message", f)

    def on_change[H: Handler](self, f: H) -> H:
        """`f(message)`: its text or its reactions changed. The bot's own too."""
        return self._on("changed", f)

    def on_delete[H: Handler](self, f: H) -> H:
        """`f(sent)`."""
        return self._on("deleted", f)

    def on_join[H: Handler](self, f: H) -> H:
        """`f(event)`: someone is new in a group."""
        return self._on("joined", f)

    def on_leave[H: Handler](self, f: H) -> H:
        """`f(event)`: someone is no longer in a group."""
        return self._on("gone", f)

    def on_member[H: Handler](self, f: H) -> H:
        """`f(event)`: the name or the roles of someone changed."""
        return self._on("member", f)

    def on_group[H: Handler](self, f: H) -> H:
        """`f(event)`: the bot is in a new group, or a group changed."""
        return self._on("group", f)

    def on_left[H: Handler](self, f: H) -> H:
        """`f(event)`: the bot is no longer in a group."""
        return self._on("left", f)

    # ------------------------------------------------------- what it asks

    def person(self, who: Person) -> Place:
        """The conversation with someone who has the bot as a contact."""
        return Place(self, f"person:{who.id}")

    def _ask(self, what: Json) -> asyncio.Future[Any]:
        self._tag += 1
        future: asyncio.Future[Any] = asyncio.get_running_loop().create_future()
        if self._stopped:
            # it is still read, but nothing answers
            future.cancel()
        self._waits[self._tag] = future, what
        self._write(json.dumps({**what, "tag": self._tag}, ensure_ascii=False))
        return future

    def _done(self, what: Json) -> Asked[None]:
        return Asked(self._ask(what))

    def _sent(self, what: Json) -> Asked[Sent]:
        return Asked(self._ask(what))

    def _saved(self, message: str, path: str) -> Asked[None]:
        saved: asyncio.Future[None] = asyncio.get_running_loop().create_future()
        self._saving.setdefault(message, []).append(saved)

        def failed(asked: asyncio.Future[Any]) -> None:
            if not asked.cancelled() and (why := asked.exception()) and not saved.done():
                saved.set_exception(why)
                self._saving[message].remove(saved)

        asked = self._ask({"do": "save_file", "message": message, "path": path})
        asked.add_done_callback(failed)
        return Asked(saved)

    # ----------------------------------------------------- what it is told

    def _place(self, address: str) -> Place:
        group = self._group(address)
        channels = group.channels if group else ()
        return next((c for c in channels if c.address == address), Place(self, address))

    def _group(self, address: str) -> Group | None:
        return self.groups.get(address.split("/")[0])

    def _set_group(self, g: Json) -> Group:
        channels = tuple(Channel(self, c["in"], c["name"]) for c in g["channels"])
        members = (member(m) for m in g["members"])
        group = Group(
            self,
            g["in"],
            name=g["name"],
            channels=channels,
            members={m.id: m for m in members},
            roles=tuple(g["roles"]),
            gives=tuple(g["gives"]),
            moderates=g["moderates"],
            reads_all=g["reads_all"],
        )
        self.groups[group.address] = group
        return group

    def _message(self, e: Json) -> Message:
        return Message(
            self,
            e["message"],
            place=self._place(e["in"]),
            author=self._person(e["from"], e["in"]),
            text=e["text"],
            group=self._group(e["in"]),
            mine=e["mine"],
            mentioned=e["mentioned"],
            reply_to=Sent(self, e["reply_to"]) if e["reply_to"] else None,
            file=File(e["file"]["name"], e["file"]["mime"], e["file"]["size"])
            if e["file"]
            else None,
            reactions=tuple(
                Reaction(r["emoji"], tuple(self._person(p, e["in"]) for p in r["by"]))
                for r in e["reactions"]
            ),
            time=e["time"] / 1000,
            args=(e["command"] or {}).get("args", ""),
        )

    def _person(self, p: Json, address: str) -> Person:
        """As a member, if they are one there."""
        group = self._group(address)
        known = group.members.get(p["id"]) if group else None
        return known or Person(p["id"], p["name"])

    def _tell(self, line: str) -> None:
        """One line of `clos-bot`."""
        e: Json = json.loads(line)
        match e["event"]:
            case "done":
                self._answered(e, e.get("message"))
            case "failed":
                self._answered(e, None, Failed(e["why"]))
            case "ready":
                self.me = Person(e["bot"]["id"], e["bot"]["name"])
                self.groups.clear()
                for g in e["groups"]:
                    self._set_group(g)
                if self._commands:
                    commands = [made for made, _ in self._commands.values()]
                    self._forget(self._ask({"do": "commands", "commands": commands}))
                self._hear("ready")
            case "message":
                self._heard_message(e)
            case "changed":
                self._hear("changed", self._message(e))
            case "deleted":
                self._hear("deleted", Sent(self, e["message"]))
            case "act":
                self._heard_act(e)
            case "saved":
                for saved in self._saving.pop(e["message"], []):
                    if not saved.done():
                        saved.set_result(None)
            case "group":
                self._hear("group", Event(self._set_group(e)))
            case "left":
                if group := self.groups.pop(e["group"], None):
                    self._hear("left", Event(group))
            case "joined" | "member" | "gone" as what:
                self._heard_member(what, e)
            # others can come

    def _heard_member(self, what: str, e: Json) -> None:
        group = self._group(e["group"])
        if group is None:
            return
        if what == "gone":
            who = group.members.pop(e["who"]["id"], None) or Person(
                e["who"]["id"], e["who"]["name"]
            )
        else:
            who = member(e["member"])
            group.members[who.id] = who
        self._hear(what, Event(group, who))

    def _heard_message(self, e: Json) -> None:
        message, command = self._message(e), e["command"]
        known = self._commands.get(command["name"]) if command else None
        if known is None:
            self._hear("message", message)
        elif command["wrong"]:
            self._start(lambda: message.reply(command["wrong"]))
        else:
            given = {
                k: self._person(v, e["in"]) if isinstance(v, dict) else v
                for k, v in command["options"].items()
            }
            self._start(lambda: known[1](message, **given))

    def _heard_act(self, e: Json) -> None:
        kind = "menu" if "values" in e else "form" if "answers" in e else "button"
        name, _, data = e["name"].partition(":")
        handler = self._acts.get((kind, e["name"])) or self._acts.get((kind, name))
        if handler is None:
            log.warning("no %s is called %r", kind, name)
            return
        press = Press(
            self,
            e["act"],
            message=Sent(self, e["message"]),
            place=self._place(e["in"]),
            group=self._group(e["in"]),
            author=self._person(e["from"], e["in"]),
            name=name,
            data=data,
            values=tuple(e.get("values", ())),
            answers=e.get("answers", {}),
        )
        self._start(lambda: handler(press))

    def _answered(self, e: Json, message: str | None, why: Failed | None = None) -> None:
        future, what = self._waits.pop(e.get("tag") or 0, (None, {}))
        if future is None:
            log.warning("%s", e.get("why", "an answer to nothing"))
        elif future.done():
            pass
        elif why is None:
            future.set_result(Sent(self, message) if message else None)
        else:
            why.args = (f"{what['do']}: {why}",)
            future.set_exception(why)

    def _forget(self, future: asyncio.Future[Any]) -> None:
        def note(f: asyncio.Future[Any]) -> None:
            if not f.cancelled() and (why := f.exception()):
                log.warning("%s", why)

        future.add_done_callback(note)

    # -------------------------------------------------------------- running

    def _hear(self, event: str, *what: object) -> None:
        for f in self._heard.get(event, ()):
            self._start(lambda f=f: f(*what))  # type: ignore[misc]

    def _start(self, call: Callable[[], Any]) -> None:
        async def run() -> None:
            try:
                made = call()
                if isinstance(made, Awaitable) and not isinstance(made, Asked):
                    await made
            except Failed as why:
                log.warning("%s", why)
            except Exception:
                log.exception("a handler failed")

        task = asyncio.get_running_loop().create_task(run())
        self._tasks.add(task)
        task.add_done_callback(self._tasks.discard)

    def run(self) -> None:
        """Talk with `clos-bot` until it stops. What the program prints goes
        to the log: the standard output is taken."""
        logging.basicConfig(level=logging.INFO, format="%(levelname)s %(message)s")
        out = sys.stdout.buffer

        def write(line: str) -> None:
            with contextlib.suppress(BrokenPipeError):
                out.write(line.encode() + b"\n")
                out.flush()

        self._write = write
        with contextlib.redirect_stdout(sys.stderr), contextlib.suppress(KeyboardInterrupt):
            asyncio.run(self._run())

    async def _run(self) -> None:
        loop = asyncio.get_running_loop()
        # why something failed that nobody waited for
        loop.set_exception_handler(unheard)
        lines: asyncio.Queue[bytes] = asyncio.Queue()

        def read() -> None:
            with contextlib.suppress(RuntimeError):  # it stopped
                for line in sys.stdin.buffer:
                    loop.call_soon_threadsafe(lines.put_nowait, line)
                loop.call_soon_threadsafe(lines.put_nowait, b"")

        # a thread: Windows has no other way to wait for a pipe
        threading.Thread(target=read, daemon=True).start()
        while line := await lines.get():
            try:
                self._tell(line.decode())
            except Exception:
                log.exception("not understood")
        # nothing answers any more
        self._stopped = True
        waiting = [future for future, _ in self._waits.values()]
        waiting += (saved for all in self._saving.values() for saved in all)
        for future in waiting:
            future.cancel()
        if self._tasks:
            await asyncio.wait(self._tasks, timeout=TO_END)


def unheard(loop: asyncio.AbstractEventLoop, context: dict[str, Any]) -> None:
    why = context.get("exception")
    if isinstance(why, Failed):
        log.warning("%s", why)
    else:
        loop.default_exception_handler(context)


def member(m: Json) -> Member:
    return Member(m["id"], m["name"], admin=m["admin"], roles=tuple(m.get("roles", ())))
