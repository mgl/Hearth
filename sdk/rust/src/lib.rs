//! Write bots for Hearth.
//!
//! ```no_run
//! use hearth_bot_sdk::{Bot, Command, Message, Result};
//!
//! #[derive(serde::Deserialize)]
//! struct Greeting {
//!     word: Option<String>,
//! }
//!
//! #[tokio::main]
//! async fn main() -> Result {
//!     let mut bot = Bot::new();
//!     let hello = Command::new("hello", "Say hello").text("word", "Another word").optional();
//!     bot.command(hello, |m: Message, o: Greeting| async move {
//!         let word = o.word.unwrap_or("Hello".into());
//!         m.reply(format!("{word} {}!", m.author.name)).await?;
//!         Ok(())
//!     });
//!     bot.run().await
//! }
//! ```
//!
//! `hearth-bot` starts the program and speaks for it. Each event has a task of
//! its own, and what a handler returns goes to the log. The standard output is
//! taken: log to the standard error (`eprintln!`).

mod bot;
mod link;
mod model;
pub mod trial;

pub use bot::{Bot, Command, Result};
pub use link::Error;
pub use model::*;
