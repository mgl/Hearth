//! `hearth-bot`: a member of Hearth whose words come from a program.
//!
//! The bot has an identity of its own and runs on its owner's machine, as an
//! app without a window: the relay sees one more person, and reads nothing.
//! Its program is any executable (`script`), told what happens and heard as
//! lines of JSON ([`talk`]). Webhooks (`webhooks`) have it say what other
//! programs post.

pub mod bot;
pub mod config;
pub mod discord;
mod known;
mod new;
mod script;
pub mod talk;
mod webhooks;

pub use bot::Bot;
pub use config::Config;
pub use new::{Lang, new};
