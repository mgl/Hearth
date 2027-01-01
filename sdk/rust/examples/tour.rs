//! The bot that every kit writes: it answers `sdk/protocol/told.jsonl` with
//! `sdk/protocol/asked.jsonl`.

use hearth_bot_sdk::{
    Bot, Button, Card, Color, Command, Content, Form, Menu, Message, Person, Question, Result,
};
use serde::Deserialize;

#[derive(Deserialize)]
struct Roll {
    dice: String,
    times: Option<i64>,
    who: Option<Person>,
}

#[derive(Deserialize)]
struct Paint {
    color: String,
}

async fn roll(m: Message, o: Roll) -> Result {
    let (name, dice) = (&m.author.name, &o.dice);
    let Some(who) = &o.who else {
        m.reply(format!("{name} rolls {dice}")).await?;
        m.sent.react("🎲").await?;
        return Ok(());
    };
    let times = o.times.unwrap_or(1);
    let text = format!("{name} rolls {dice} {times} times for {}", who.name);
    let card = Card::new("Dice").color(Color::Blue);
    let colors = Menu::new("color", "Colors")
        .labeled("red", "Red", "Warm")
        .option("blue")
        .between(0, 2);
    let content = Content::new(text)
        .card(card.short_field("Dice", dice).field("Note", "Good luck"))
        .buttons([
            Button::new("Again", format!("again:{dice}")).primary(),
            Button::new("Why?", "why"),
            Button::link("Rules", "https://example.org/rules"),
            Button::new("Stop", "stop").danger().off(),
        ])
        .menu(colors);
    m.reply(content).await?;
    Ok(())
}

pub fn bot() -> Bot {
    let mut bot = Bot::new();
    let command = Command::new("roll", "Roll dice")
        .text("dice", "Like 2d6")
        .number("times", "How many times")
        .optional()
        .person("who", "For whom")
        .optional();
    bot.command(command, roll);
    let paint = Command::new("paint", "Choose a color").choice("color", "", &["red", "blue"]);
    bot.command(paint, |m: Message, o: Paint| async move {
        m.reply(o.color).await?;
        Ok(())
    });
    bot.on_message(|m| async move {
        match (&m.file, &m.reply_to, &m.group) {
            (Some(file), Some(_), _) if m.mentioned => {
                m.save_file(&file.name).await?;
                m.sent.delete().await?;
            }
            (_, _, None) => {
                m.send(format!("hello {}", m.author.name)).await?;
                m.place.send_file("rules.txt", "The rules").await?;
            }
            _ => {}
        }
        Ok(())
    });
    bot.button("again", |p| async move {
        let text = format!("{} rolls {} again", p.author.name, p.data);
        p.message.edit(text).await?;
        p.aside("Done").await?;
        Ok(())
    });
    bot.button("why", |p| async move {
        let reason = Question::new("reason", "Your reason").hint("In a few words");
        let more = Question::new("more", "Anything else?").value("No");
        let form = Form::new("because", "Why?")
            .question(reason.long())
            .question(more.optional());
        p.ask(form).await?;
        Ok(())
    });
    bot.menu("color", |p| async move {
        let group = p.group.as_ref().ok_or("not in a group")?;
        group.give_role(&p.author, &group.gives[0]).await?;
        p.aside(p.values.join(", ")).await?;
        Ok(())
    });
    bot.form("because", |p| async move {
        p.aside(format!("Because {}", p.answers["reason"])).await?;
        Ok(())
    });
    bot.on_change(|m| async move {
        let first = &m.reactions[0];
        if m.mine && first.by[0].name == "Bob" {
            m.sent.unreact(&first.emoji).await?;
        }
        Ok(())
    });
    bot.on_join(|(group, who)| async move {
        group.member(&who.who.id).ok_or("not a member")?;
        group.send(format!("Welcome {}!", who.who.name)).await?;
        Ok(())
    });
    bot.on_member(|(group, who)| async move {
        group.take_role(&who.who, &who.roles[0]).await?;
        Ok(())
    });
    bot.on_leave(|(group, who)| async move {
        let dice = group.channel("dice").ok_or("no such channel")?;
        dice.place.send(format!("{} left", who.who.name)).await?;
        group.ban(&who.who).await?;
        Ok(())
    });
    bot
}

#[tokio::main]
async fn main() -> Result {
    bot().run().await
}
