# Bots for Hearth, in Rust

On `tokio` and `serde`.

```rust,no_run
use hearth_bot_sdk::{Bot, Command, Message, Result};

#[derive(serde::Deserialize)]
struct Hello {
    word: Option<String>,
}

#[tokio::main]
async fn main() -> Result {
    let mut bot = Bot::new();
    let hello = Command::new("hello", "Say hello").text("word", "").optional();
    bot.command(hello, |m: Message, o: Hello| async move {
        let word = o.word.unwrap_or("Hello".into());
        m.reply(format!("{word} {}!", m.author.name)).await?;
        Ok(())
    });
    bot.run().await
}
```

`hearth-bot` starts the program and connects it to Hearth: `hearth-bot new my-bot
--lang rust` makes a folder that is ready to run, with this kit in it.

- [Create a bot](https://mgl.github.io/Hearth/bots/create/)
- [What a bot can do](https://mgl.github.io/Hearth/bots/features/)
