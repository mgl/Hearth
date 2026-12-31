"""Write bots for Hearth.

    from hearth_bot import Bot, Message

    bot = Bot()

    @bot.command()
    def hello(message: Message) -> None:
        "Say hello"
        message.reply(f"Hello {message.author.name}!")

    bot.run()

`hearth-bot` starts this program and speaks for it.
"""

from ._bot import Bot
from ._model import (
    Button,
    Card,
    Channel,
    Color,
    Event,
    Failed,
    Field,
    File,
    Form,
    Group,
    Link,
    Look,
    Member,
    Menu,
    Message,
    Option,
    Person,
    Place,
    Press,
    Question,
    Reaction,
    Row,
    Sent,
)

__all__ = [
    "Bot",
    "Button",
    "Card",
    "Channel",
    "Color",
    "Event",
    "Failed",
    "Field",
    "File",
    "Form",
    "Group",
    "Link",
    "Look",
    "Member",
    "Menu",
    "Message",
    "Option",
    "Person",
    "Place",
    "Press",
    "Question",
    "Reaction",
    "Row",
    "Sent",
]
