//! Rolls dice: /roll, /roll 20, /roll 2d6.

use hearth_bot_sdk::{Bot, Button, Command, Content, Message, Result};
use serde::Deserialize;

#[derive(Deserialize)]
struct Roll {
    dice: Option<String>,
}

fn rolled(dice: &str) -> Content {
    let (times, sides) = dice.split_once('d').unwrap_or(("1", dice));
    let (Ok(times @ 1..100), Ok(sides @ 1..10_000)) = (times.parse(), sides.parse()) else {
        return Content::new("Try /roll, /roll 20 or /roll 2d6.");
    };
    let sum: u32 = (0..times).map(|_| rand::random_range(1..=sides)).sum();
    Content::new(format!("🎲 {dice}: {sum}"))
        .buttons([Button::new("Again", format!("again:{dice}"))])
}

fn bot() -> Bot {
    let mut bot = Bot::new();
    let roll = Command::new("roll", "Roll dice").text("dice", "20, or 2d6").optional();
    bot.command(roll, |m: Message, o: Roll| async move {
        m.reply(rolled(&o.dice.unwrap_or("6".into()))).await?;
        Ok(())
    });
    bot.button("again", |press| async move {
        press.message.edit(rolled(&press.data)).await?;
        press.aside("Rolled again").await?;
        Ok(())
    });
    bot
}

#[tokio::main]
async fn main() -> Result {
    bot().run().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use hearth_bot_sdk::trial::Trial;
    use serde_json::json;

    #[tokio::test]
    async fn roll_and_again() {
        let mut trial = Trial::new(bot()).await;
        let did = trial.command("roll", json!({"dice": "2d6"})).await;
        assert!(did[0].text().contains("2d6"));
        trial.author = trial.bob.clone();
        let again = trial.press(did[0].buttons()[0]).await;
        assert_eq!((again[0].what(), again[0].buttons()), ("edit", did[0].buttons()));
    }
}
