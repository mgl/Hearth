"""Rolls dice: /roll, /roll 20, /roll 2d6."""

import random
import re
from typing import Annotated

from hearth_bot import Bot, Button, Message, Press

bot = Bot()


def rolled(dice: str) -> str:
    match = re.fullmatch(r"(?:([1-9]\d?)d)?([1-9]\d{0,3})", dice)
    if not match:
        return "Try /roll, /roll 20 or /roll 2d6."
    rolls = [random.randint(1, int(match[2])) for _ in range(int(match[1] or 1))]
    return f"🎲 {dice}: {sum(rolls)}"


@bot.command()
async def roll(message: Message, dice: Annotated[str, "20, or 2d6"] = "6") -> None:
    """Roll dice"""
    await message.reply(rolled(dice), rows=[[Button("Again", f"again:{dice}")]])


@bot.button("again")
async def again(press: Press) -> None:
    await press.message.edit(rolled(press.data), rows=[[Button("Again", f"again:{press.data}")]])
    await press.aside("Rolled again")


if __name__ == "__main__":
    bot.run()
