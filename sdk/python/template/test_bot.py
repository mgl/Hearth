"""python3 -m unittest"""

import unittest

from bot import bot
from hearth_bot.testing import Trial


class Rolls(unittest.TestCase):
    def test_roll_and_again(self) -> None:
        trial = Trial(bot)
        [answer] = trial.command("roll", dice="2d6")
        self.assertIn("2d6", answer.text)
        edited, _ = trial.press(answer.buttons[0], trial.bob)
        self.assertEqual((edited.do, edited.buttons), ("edit", answer.buttons))
