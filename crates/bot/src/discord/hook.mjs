// Has discord.js talk to hearth-bot, on this machine.
import { createRequire } from "node:module";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const near = (from, name) => {
  try {
    return [createRequire(from).resolve(name)];
  } catch {
    return [];
  }
};
const from = [join(process.cwd(), "bot.js"), resolve(process.argv[1] ?? "bot.js")];
const discord = from.flatMap((f) => near(f, "discord.js"));
const rest = [...from, ...discord].flatMap((f) => near(f, "@discordjs/rest"));
for (const path of new Set(rest)) {
  // the library has two copies of itself: for require, and for import
  const other = pathToFileURL(path.replace(/\.js$/, ".mjs"));
  const copies = [createRequire(path)(path), await import(other).catch(() => null)];
  for (const copy of copies) {
    if (copy) copy.DefaultRestOptions.api = process.env.DISCORD_API;
  }
}

// hearth-bot holds our input open for as long as it is there
process.stdin.on("end", () => process.exit()).resume();
process.stdin.unref?.();
