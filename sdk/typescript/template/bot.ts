/** Rolls dice: /roll, /roll 20, /roll 2d6. */

import { Bot, type Content, text } from "#hearth-bot";

export const bot = new Bot();

function rolled(dice: string): Content {
  const match = /^(?:([1-9]\d?)d)?([1-9]\d{0,3})$/.exec(dice);
  if (!match) return "Try /roll, /roll 20 or /roll 2d6.";
  let sum = 0;
  for (let n = Number(match[1] ?? 1); n > 0; n--) {
    sum += 1 + Math.floor(Math.random() * Number(match[2]));
  }
  return {
    text: `🎲 ${dice}: ${sum}`,
    rows: [[{ label: "Again", name: `again:${dice}` }]],
  };
}

const roll = { about: "Roll dice", options: { dice: text("20, or 2d6").optional() } };
bot.command("roll", roll, (message, { dice = "6" }) => message.reply(rolled(dice)));

bot.button("again", async (press) => {
  await press.message.edit(rolled(press.data));
  await press.aside("Rolled again");
});

if (process.argv[1] === import.meta.filename) await bot.run();
