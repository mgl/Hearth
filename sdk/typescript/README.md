# Bots for Clos, in TypeScript

No dependency, and typed. Node.js 22.18 or later.

```ts
import { Bot, text } from "clos-bot";

const bot = new Bot();

const hello = { about: "Say hello", options: { word: text().optional() } };
bot.command("hello", hello, (message, { word = "Hello" }) =>
  message.reply(`${word} ${message.author.name}!`),
);

await bot.run();
```

`clos-bot` starts the program and connects it to Clos: `clos-bot new my-bot
--lang typescript` makes a folder that is ready to run, with this kit in it.

- [Create a bot](https://mgl.github.io/clos/bots/create/)
- [What a bot can do](https://mgl.github.io/clos/bots/features/)
