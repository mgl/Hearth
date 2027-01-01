# Bots for Hearth, in Python

No dependency, and typed. Python 3.10 or later.

```python
from hearth_bot import Bot, Message

bot = Bot()


@bot.command()
async def hello(message: Message, word: str = "Hello") -> None:
    """Say hello"""
    await message.reply(f"{word} {message.author.name}!")


bot.run()
```

`hearth-bot` starts the program and connects it to Hearth: `hearth-bot new my-bot
--lang python` makes a folder that is ready to run, with this kit in it.

- [Create a bot](https://mgl.github.io/Hearth/bots/create/)
- [What a bot can do](https://mgl.github.io/Hearth/bots/features/)
