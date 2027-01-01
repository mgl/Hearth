import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";
import { Bot, Failed, person, text } from "../src/index.ts";
import { Trial } from "../src/testing.ts";
import { bot as tour } from "./tour.ts";

const lines = (name: string) => {
  const all = readFileSync(join(import.meta.dirname, "../../protocol", name), "utf8");
  return all.trimEnd().split("\n");
};
const parsed = (name: string) => lines(name).map((l) => JSON.parse(l));

/** What a program writes when it is told this, in JSON, and its log. */
function runs(args: string[], told: string[]) {
  const input = told.map((l) => `${l}\n`).join("");
  const p = spawnSync(process.execPath, args, { input, encoding: "utf8", timeout: 20_000 });
  assert.equal(p.status, 0, p.stderr);
  const asked = p.stdout.split("\n").filter(Boolean);
  return { asked: asked.map((l) => JSON.parse(l)), log: p.stderr };
}

/** What `run` logs. */
async function logged(run: () => Promise<unknown>): Promise<string> {
  const { error } = console;
  const all: unknown[] = [];
  console.error = (...what) => void all.push(...what);
  try {
    await run();
  } finally {
    console.error = error;
  }
  return all.join("\n");
}

test("the tour asks what every kit asks", async () => {
  const trial = await Trial.of(tour);
  const did = [];
  for (const event of parsed("told.jsonl")) did.push(...(await trial.tell(event)));
  // key by key, whatever their order
  assert.deepEqual(
    did.map((d) => d.what),
    parsed("asked.jsonl"),
  );
  assert.equal(tour.groups.size, 0);
  assert.equal(tour.me.name, "Dice");
});

test("it talks over its standard input and output", () => {
  const told = lines("told.jsonl");
  const said = [told[0]!, "not json", '{"event": "new one"}', told[2]!];
  const { asked, log } = runs([join(import.meta.dirname, "tour.ts")], said);
  // nothing says that the answer is sent: it does not go on
  assert.deepEqual(
    asked.map((a) => a.do),
    ["commands", "reply"],
  );
  assert.equal(new Set(asked.map((a) => a.tag)).size, 2);
  assert.match(log, /not understood/);
});

test("what it logs is no line for hearth-bot", () => {
  const kit = join(import.meta.dirname, "../src/index.ts");
  const script = `import { Bot } from ${JSON.stringify(kit)};
    const bot = new Bot();
    bot.on("message", (m) => { console.log("note"); m.reply("é"); });
    await bot.run();`;
  const told = lines("told.jsonl");
  const { asked, log } = runs(["--input-type=module", "-e", script], [told[0]!, told[5]!]);
  assert.deepEqual(
    asked.map((a) => a.text),
    ["é"],
  );
  assert.equal(log.trim(), "note");
});

test("what fails is thrown or logged", async () => {
  const seen: string[] = [];
  const bot = new Bot()
    .command("waits", {}, async (m) => {
      await m.reply("a").catch((why) => {
        assert(why instanceof Failed);
        seen.push(why.message);
      });
      await m.react("b");
    })
    .command("leaves", {}, (m) => {
      m.reply("a");
    })
    .command("breaks", {}, () => {
      throw new Error("oops");
    });
  const trial = await Trial.of(bot, { refuses: ["reply"] });
  const did = await trial.command("waits");
  assert.deepEqual(
    did.map((d) => d.do),
    ["reply", "react"],
  );
  assert.deepEqual(seen, ["reply: refused"]);
  assert.equal(await logged(() => trial.command("leaves")), "reply: refused");
  assert.match(await logged(() => trial.command("breaks")), /oops/);
});

test("a trial plays people", async () => {
  const bot: Bot = new Bot()
    .command("poll", { options: { about: text(), who: person() } }, async (m, { about, who }) => {
      const sent = await m.send({ text: `${about} ${who.name}?`, rows: [[{ label: "Yes", name: "yes" }]] });
      await sent.edit("changed");
    })
    .button("yes", (press) => press.aside(press.author.name + press.data))
    .button("where", (press) => press.aside(press.message.address))
    .on("join", ({ who }) => bot.person(who).send("hi"));
  const trial = await Trial.of(bot);
  assert.equal(trial.started[0]?.do, "commands");
  const [sent, edited] = await trial.command("poll", { about: "Pizza", who: trial.bob });
  assert.deepEqual([sent?.text, sent?.buttons, edited?.text], ["Pizza Bob?", ["yes"], "changed"]);
  assert.equal((await trial.press("yes:1", trial.bob))[0]?.text, "Bob1");
  const first = trial.on;
  await trial.command("poll", { about: "Pasta", who: trial.ann }, { private: true });
  assert.notEqual(trial.on, first);
  for (const on of [trial.on, first]) {
    trial.on = on;
    assert.equal((await trial.press("where"))[0]?.text, on);
  }
  const eve = { id: "eve", name: "Eve" };
  assert.equal((await trial.joins(eve))[0]?.what.in, "person:eve");
  assert.deepEqual([...(await trial.leaves(eve)), ...(await trial.says("hello"))], []);
});
