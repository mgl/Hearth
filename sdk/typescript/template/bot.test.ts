/** node --test */

import assert from "node:assert/strict";
import { test } from "node:test";
import { Trial } from "#hearth-bot/testing";
import { bot } from "./bot.ts";

test("roll, and again", async () => {
  const trial = await Trial.of(bot);
  const [answer] = await trial.command("roll", { dice: "2d6" });
  assert.match(answer!.text, /2d6/);
  const [edited] = await trial.press(answer!.buttons[0]!, trial.bob);
  assert.deepEqual([edited!.do, edited!.buttons], ["edit", answer!.buttons]);
});
