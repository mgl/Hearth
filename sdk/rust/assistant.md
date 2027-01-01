In Rust:

- Run `cargo fmt` and `cargo clippy`. Handlers are `async`, on Tokio: do not block in
  them.
- Each event has its own task: share state in an `Arc<Mutex<…>>`, cloned into each
  handler. Start what runs on its own with `tokio::spawn` in `bot.on_ready`.
- An optional option is an `Option` in the struct that gets them.
- A `Message` holds its address in `message.sent`: `message.sent.react("👍")`. A
  `Member` holds the person in `member.who`.
- `Trial` is asynchronous, and mutable: `trial.command("roll", json!({"dice": "2d6"}))`,
  `trial.press("again:2d6")`, `trial.choose("color", &["red"])`,
  `trial.fill("because", json!({"reason": "fun"}))`, `trial.says("hi")`. Set
  `trial.author = trial.bob.clone()` for what Bob does, and `trial.refuses`. Each gives a
  `Vec<Did>`: `did.what()`, `did.text()`, `did.buttons()`, and all of it in `did.0`.
