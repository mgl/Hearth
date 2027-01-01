In TypeScript:

- Node.js 22.18 or later runs the files as they are: there is nothing to build or to
  install. Use only types that can be erased: no `enum`, no `namespace`, no parameter
  properties. Import files with their `.ts`.
- `console.log` is safe: the kit sends it to the standard error.
- `bot.on("ready", …)` is where to start what runs on its own.
- `Trial` is asynchronous: `await Trial.of(bot, { refuses: ["edit"] })`,
  `trial.command("roll", { dice: "2d6" }, { author: trial.bob })`,
  `trial.press("again:2d6", trial.bob)`, `trial.choose("color", ["red"])`,
  `trial.fill("because", { reason: "fun" })`, `trial.says("hi")`,
  `trial.joins({ id: "eve", name: "Eve" })`. Each gives an array of `Did`: `did.do`,
  `did.text`, `did.buttons`, and all of it in `did.what`.
