/** The bot that every kit writes: it answers `sdk/protocol/told.jsonl` with
 * `sdk/protocol/asked.jsonl`. */

import assert from "node:assert/strict";
import { Bot, choice, number, person, text } from "../src/index.ts";

export const bot = new Bot();

const roll = {
  dice: text("Like 2d6"),
  times: number("How many times").optional(),
  who: person("For whom").optional(),
};
bot.command("roll", { about: "Roll dice", options: roll }, async (m, { dice, times, who }) => {
  if (!who) {
    await m.reply(`${m.author.name} rolls ${dice}`);
    await m.react("🎲");
    return;
  }
  await m.reply({
    text: `${m.author.name} rolls ${dice} ${times} times for ${who.name}`,
    card: {
      title: "Dice",
      color: "blue",
      fields: [
        { name: "Dice", value: dice, short: true },
        { name: "Note", value: "Good luck" },
      ],
    },
    rows: [
      [
        { label: "Again", name: `again:${dice}`, look: "primary" },
        { label: "Why?", name: "why" },
        { label: "Rules", link: "https://example.org/rules" },
        { label: "Stop", name: "stop", look: "danger", off: true },
      ],
      {
        name: "color",
        hint: "Colors",
        options: [{ value: "red", label: "Red", about: "Warm" }, "blue"],
        least: 0,
        most: 2,
      },
    ],
  });
});

const paint = { color: choice(["red", "blue"]) };
bot.command("paint", { about: "Choose a color", options: paint }, (m, { color }) => {
  // the type is that of the choices
  const chosen: "red" | "blue" = color;
  return m.reply(chosen);
});

bot.on("message", async (m) => {
  if (m.mentioned && m.file && m.replyTo) {
    // not waited for: nothing has to be
    m.saveFile(m.file.name);
    m.delete();
  } else if (!m.group) {
    await m.send(`hello ${m.author.name}`);
    await m.place.sendFile("rules.txt", "The rules");
  }
});

bot.button("again", async (press) => {
  await press.message.edit(`${press.author.name} rolls ${press.data} again`);
  await press.aside("Done");
});

bot.button("why", (press) =>
  press.ask({
    name: "because",
    title: "Why?",
    questions: [
      { name: "reason", label: "Your reason", hint: "In a few words", long: true },
      { name: "more", label: "Anything else?", value: "No", required: false },
    ],
  }),
);

bot.menu("color", async (press) => {
  await press.group!.giveRole(press.author, press.group!.gives[0]!);
  await press.aside(press.values.join(", "));
});

bot.form("because", (press) => press.aside(`Because ${press.answers.reason}`));

bot.on("change", async (m) => {
  const [first] = m.reactions;
  if (m.mine && first?.by[0]?.name === "Bob") await m.unreact(first.emoji);
});

bot.on("join", async ({ group, who }) => {
  assert(group.members.has(who.id));
  await group.send(`Welcome ${who.name}!`);
});

bot.on("member", ({ group, who }) => group.takeRole(who, group.members.get(who.id)!.roles[0]!));

bot.on("leave", async ({ group, who }) => {
  assert(!group.members.has(who.id));
  await group.channel("dice")!.send(`${who.name} left`);
  await group.ban(who);
});

if (import.meta.main ?? process.argv[1] === import.meta.filename) await bot.run();
