# Kits for bots

What bots for Hearth are written with, in [Python](python), [TypeScript](typescript),
[Go](go) and [Rust](rust). To write a bot, start from
[Create a bot](https://mgl.github.io/Hearth/bots/create/).

- `protocol/` has the lines that every kit must understand and write. The tour of each
  kit (`tour.*`) answers them, and shows all that a bot can do.
- `*/template/` is the bot that `hearth-bot new` writes, with a copy of the kit.
- `assistant.md`, with that of each language and its tour, becomes the `AGENTS.md` of a new
  bot: what an AI that writes it has to know.
- `discord/` has bots written for Discord, which `hearth-bot discord` runs.
- `scripts/kits.sh` tests them, or one of them: `scripts/kits.sh python`.
- `scripts/package-kits.sh` makes the packages for PyPI, npm and crates.io, and tries
  them.
