"""What a bot is told of, and what it makes."""

from __future__ import annotations

import os
from collections.abc import Awaitable, Generator, Sequence
from dataclasses import dataclass, field
from typing import TYPE_CHECKING, Any, Generic, Literal, TypeAlias, TypeVar, Union

if TYPE_CHECKING:
    import asyncio

    from ._bot import Bot

Json: TypeAlias = dict[str, Any]
Color: TypeAlias = Literal["red", "orange", "yellow", "green", "teal", "blue", "purple", "pink"]
Look: TypeAlias = Literal["plain", "primary", "danger"]
Path: TypeAlias = Union[str, "os.PathLike[str]"]
T = TypeVar("T")


class Failed(Exception):
    """Something the bot asked could not be done; its text says why."""


class Asked(Awaitable[T], Generic[T]):
    """Something asked, on its way already.

    `await` it to know that it is done, or to get `Failed`. Without that, a
    failure goes to the log.
    """

    def __init__(self, future: asyncio.Future[T]) -> None:
        self._future = future

    def __await__(self) -> Generator[Any, None, T]:
        return self._future.__await__()


# ---------------------------------------------------------- what is written


@dataclass
class Field:
    """A line of a card. Short ones stand side by side."""

    name: str
    value: str
    short: bool = False


@dataclass
class Card:
    """What frames the text of a message."""

    title: str = ""
    color: Color | None = None
    fields: Sequence[Field] = ()


@dataclass
class Button:
    """`@bot.button(name)` hears of it. What follows a `:` in `name` is for
    the bot: `Press.data`."""

    label: str
    name: str
    look: Look = "plain"
    off: bool = False


@dataclass
class Link:
    """A button that opens a page (https)."""

    label: str
    url: str


@dataclass
class Option:
    """One of a menu. Its label is its value, without another."""

    value: str
    label: str | None = None
    about: str = ""


@dataclass
class Menu:
    """`@bot.menu(name)` hears of what is chosen: `Press.values`."""

    name: str
    options: Sequence[Option | str]
    hint: str = ""
    least: int = 1
    most: int = 1
    off: bool = False


Row: TypeAlias = Sequence[Button | Link] | Menu


@dataclass
class Question:
    """`value` is what is written there at first; `long` makes it a paragraph."""

    name: str
    label: str
    hint: str = ""
    value: str = ""
    required: bool = True
    long: bool = False


@dataclass
class Form:
    """`@bot.form(name)` hears of what is filled in: `Press.answers`."""

    name: str
    title: str
    questions: Sequence[Question]


def plain(what: Any, **besides: Any) -> Json:
    """The fields of `what` that say something, and `besides`."""
    kept = {}
    for name, made in type(what).__dataclass_fields__.items():
        value = getattr(what, name)
        if value != made.default or name in ("name", "label", "value", "title"):
            kept[name] = value
    kept |= besides
    return {k: v for k, v in kept.items() if v is not None and v != "" and v != () and v != []}


def option(o: Option | str) -> Json:
    return plain(Option(o) if isinstance(o, str) else o)


def row(r: Row) -> Any:
    if isinstance(r, Menu):
        return plain(r, options=[option(o) for o in r.options])
    return [{"label": b.label, "link": b.url} if isinstance(b, Link) else plain(b) for b in r]


def body(text: str, card: Card | None, rows: Sequence[Row]) -> Json:
    made: Json = {"text": text}
    if card is not None:
        made["card"] = plain(card, fields=[plain(f) for f in card.fields])
    if rows:
        made["rows"] = [row(r) for r in rows]
    return made


# --------------------------------------------------------- what there is


@dataclass(frozen=True)
class Person:
    """Names are chosen by people, and two may have the same: `id` tells who
    it is."""

    id: str
    name: str = field(compare=False)


@dataclass(frozen=True)
class Member(Person):
    admin: bool = field(default=False, compare=False)
    roles: tuple[str, ...] = field(default=(), compare=False)


@dataclass(frozen=True)
class Place:
    """Where one can write: a channel, or a conversation with one person."""

    bot: Bot = field(repr=False, compare=False)
    address: str

    def send(
        self, text: str = "", *, card: Card | None = None, rows: Sequence[Row] = ()
    ) -> Asked[Sent]:
        return self.bot._sent({"do": "send", "in": self.address, **body(text, card, rows)})

    def send_file(self, path: Path, text: str = "") -> Asked[Sent]:
        ask = {"do": "send_file", "in": self.address, "path": os.fspath(path), "text": text}
        return self.bot._sent(ask)


@dataclass(frozen=True)
class Channel(Place):
    name: str = field(compare=False)


@dataclass(frozen=True)
class Group(Place):
    """A group that the bot is in, as it is now. `send` writes to its first
    channel."""

    name: str = field(compare=False)
    channels: tuple[Channel, ...] = field(compare=False, repr=False)
    members: dict[str, Member] = field(compare=False, repr=False)
    """By id."""
    roles: tuple[str, ...] = field(compare=False)
    gives: tuple[str, ...] = field(compare=False)
    """The roles that administrators leave to bots."""
    moderates: bool = field(compare=False)
    """Whether the bot may delete the messages of others, and put them out."""
    reads_all: bool = field(compare=False)
    """Whether the bot is told all that is written there."""

    def channel(self, name: str) -> Channel | None:
        return next((c for c in self.channels if c.name == name), None)

    def give_role(self, who: Person, role: str) -> Asked[None]:
        """One of `gives`. An administrator has to be online for it to be done."""
        ask = {"do": "give_role", "group": self.address, "who": who.id, "role": role}
        return self.bot._done(ask)

    def take_role(self, who: Person, role: str) -> Asked[None]:
        ask = {"do": "give_role", "group": self.address, "who": who.id, "role": role, "on": False}
        return self.bot._done(ask)

    def remove(self, who: Person) -> Asked[None]:
        return self.bot._done({"do": "remove", "group": self.address, "who": who.id})

    def ban(self, who: Person) -> Asked[None]:
        """Remove someone for good."""
        return self.bot._done({"do": "remove", "group": self.address, "who": who.id, "ban": True})


@dataclass(frozen=True)
class Sent:
    """A message, by its address: enough to change it, even much later."""

    bot: Bot = field(repr=False, compare=False)
    address: str

    def edit(
        self, text: str = "", *, card: Card | None = None, rows: Sequence[Row] = ()
    ) -> Asked[None]:
        """Replace all of one of the bot's own: a card or buttons not given
        again are gone."""
        return self.bot._done({"do": "edit", "message": self.address, **body(text, card, rows)})

    def delete(self) -> Asked[None]:
        """One of the bot's own, or another's where the bot moderates."""
        return self.bot._done({"do": "delete", "message": self.address})

    def react(self, emoji: str) -> Asked[None]:
        return self.bot._done({"do": "react", "message": self.address, "emoji": emoji})

    def unreact(self, emoji: str) -> Asked[None]:
        ask = {"do": "react", "message": self.address, "emoji": emoji, "on": False}
        return self.bot._done(ask)


@dataclass(frozen=True)
class File:
    name: str
    mime: str
    size: int


@dataclass(frozen=True)
class Reaction:
    emoji: str
    by: tuple[Person, ...]


@dataclass(frozen=True)
class Message(Sent):
    place: Place = field(compare=False)
    author: Person = field(compare=False)
    text: str = field(compare=False)
    group: Group | None = field(compare=False)
    """None in a conversation with one person."""
    mine: bool = field(compare=False)
    """Whether the bot wrote it."""
    mentioned: bool = field(compare=False)
    """Whether it names the bot."""
    reply_to: Sent | None = field(compare=False)
    file: File | None = field(compare=False)
    reactions: tuple[Reaction, ...] = field(compare=False)
    time: float = field(compare=False)
    """In seconds since 1970."""
    args: str = field(compare=False)
    """What follows the name of a command, as it was written."""

    def reply(
        self, text: str = "", *, card: Card | None = None, rows: Sequence[Row] = ()
    ) -> Asked[Sent]:
        return self.bot._sent({"do": "reply", "to": self.address, **body(text, card, rows)})

    def send(
        self, text: str = "", *, card: Card | None = None, rows: Sequence[Row] = ()
    ) -> Asked[Sent]:
        """In the same place, without answering it."""
        return self.place.send(text, card=card, rows=rows)

    def save_file(self, path: Path) -> Asked[None]:
        """Done once the file is there."""
        return self.bot._saved(self.address, os.fspath(path))


@dataclass(frozen=True)
class Press:
    """Someone used a button, a menu or a form of the bot. Only they see what
    `aside` and `ask` show."""

    bot: Bot = field(repr=False, compare=False)
    address: str
    message: Sent
    """The one that holds it."""
    place: Place
    group: Group | None
    author: Person
    name: str
    data: str
    """What follows the `:` in its name."""
    values: tuple[str, ...]
    answers: dict[str, str]

    def aside(self, text: str) -> Asked[None]:
        return self.bot._done({"do": "aside", "to": self.address, "text": text})

    def ask(self, form: Form) -> Asked[None]:
        """Open a form for them."""
        questions = [plain(q) for q in form.questions]
        return self.bot._done(
            {
                "do": "form",
                "to": self.address,
                "name": form.name,
                "title": form.title,
                "questions": questions,
            }
        )


@dataclass(frozen=True)
class Event:
    """What happened in a group. `who` is None when the group itself changed."""

    group: Group
    who: Person | None = None
