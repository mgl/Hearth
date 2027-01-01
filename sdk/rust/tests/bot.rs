use hearth_bot_sdk::trial::{Did, Trial};
use hearth_bot_sdk::*;
use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command as Program, Stdio};
use std::sync::{Arc, Mutex};

#[path = "../examples/tour.rs"]
#[expect(dead_code, reason = "its main")]
mod tour;

fn lines(name: &str) -> Vec<Value> {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../protocol/");
    let all = std::fs::read_to_string(format!("{folder}{name}")).unwrap();
    let all = all.lines().map(|l| serde_json::from_str(l).unwrap());
    all.collect()
}

fn whats(all: &[Did]) -> Vec<&str> {
    all.iter().map(Did::what).collect()
}

#[tokio::test]
async fn the_tour_asks_what_every_kit_asks() {
    let bot = tour::bot();
    let here = bot.here();
    let mut trial = Trial::new(bot).await;
    let mut did = Vec::new();
    for event in lines("told.jsonl") {
        did.extend(trial.tell(event).await.into_iter().map(|d| d.0));
    }
    let asked = lines("asked.jsonl");
    for (did, asked) in did.iter().zip(&asked) {
        assert_eq!(did, asked);
    }
    assert_eq!(did.len(), asked.len());
    assert_eq!(
        (here.groups().len(), here.me().unwrap().name),
        (0, "Dice".into())
    );
}

/// The program that the test below talks with.
#[tokio::test]
#[ignore = "run by another test"]
async fn program() {
    tour::bot().run().await.unwrap();
}

#[test]
fn it_talks_over_its_standard_input_and_output() {
    let mut program = Program::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "program", "--nocapture"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let told = lines("told.jsonl");
    let said = format!(
        "{}\nnot json\n{}\n{}\n",
        told[0],
        json!({"event": "new one"}),
        told[2]
    );
    let mut input = program.stdin.take().unwrap();
    input.write_all(said.as_bytes()).unwrap();
    drop(input);
    let ended = program.wait_with_output().unwrap();
    assert!(ended.status.success());
    let out = String::from_utf8(ended.stdout).unwrap();
    // the test harness writes too
    let asked: Vec<Value> = out
        .split_inclusive('\n')
        .filter_map(|l| serde_json::from_str(&l[l.find('{')?..]).ok())
        .collect();
    let mut whats: Vec<_> = asked.iter().map(|a| a["do"].as_str().unwrap()).collect();
    whats.sort_unstable();
    assert_eq!(whats, ["commands", "reply"]);
    assert_ne!(asked[0]["tag"], asked[1]["tag"]);
    let log = String::from_utf8(ended.stderr).unwrap();
    assert!(
        log.contains("not understood") && log.contains("hearth-bot stopped"),
        "{log}"
    );
}

#[tokio::test]
async fn what_fails_is_returned() {
    let seen = Arc::new(Mutex::new(None));
    let mut bot = Bot::new();
    let see = seen.clone();
    bot.command(
        Command::new("waits", ""),
        move |m: Message, _: serde::de::IgnoredAny| {
            let see = see.clone();
            async move {
                *see.lock().unwrap() = m.reply("a").await.err();
                m.sent.react("b").await?;
                Ok(())
            }
        },
    );
    #[expect(clippy::panic, reason = "what is tested")]
    bot.command(
        Command::new("breaks", ""),
        |_: Message, _: serde::de::IgnoredAny| async { panic!("oops") },
    );
    let mut trial = Trial::new(bot).await;
    trial.refuses = vec!["reply".into()];
    // one that breaks takes nothing with it
    assert_eq!(trial.command("breaks", json!({})).await, []);
    let did = trial.command("waits", json!({})).await;
    assert_eq!(whats(&did), ["reply", "react"]);
    let seen = seen.lock().unwrap().take().unwrap();
    assert_eq!(seen.to_string(), "reply: refused");
}

#[tokio::test]
async fn a_trial_plays_people() {
    #[derive(serde::Deserialize)]
    struct Poll {
        about: String,
        who: Person,
    }
    let mut bot = Bot::new();
    let poll = Command::new("poll", "").text("about", "").person("who", "");
    bot.command(poll, |m: Message, o: Poll| async move {
        let text = Content::new(format!("{} {}?", o.about, o.who.name));
        let sent = m.send(text.buttons([Button::new("Yes", "yes")])).await?;
        sent.edit("changed").await?;
        Ok(())
    });
    bot.button("yes", |p| async move {
        p.aside(p.author.name.clone() + &p.data).await?;
        Ok(())
    });
    bot.button("where", |p| async move {
        p.aside(p.message.address.clone()).await?;
        Ok(())
    });
    let here = bot.here();
    bot.on_join(move |(_, who)| {
        let place = here.person(&who.who);
        async move {
            place.send("hi").await?;
            Ok(())
        }
    });
    let here = bot.here();
    let mut trial = Trial::new(bot).await;
    assert_eq!(whats(&trial.started), ["commands"]);
    let who = trial.bob.clone();
    let options = json!({"about": "Pizza", "who": who});
    let did = trial.command("poll", options.clone()).await;
    assert_eq!((did[0].text(), did[1].text()), ("Pizza Bob?", "changed"));
    assert_eq!(did[0].buttons(), ["yes"]);
    trial.author = who;
    assert_eq!(trial.press("yes:1").await[0].text(), "Bob1");
    let first = trial.on.clone();
    trial.private = true;
    trial.command("poll", options).await;
    assert_ne!(trial.on, first);
    for on in [trial.on.clone(), first] {
        trial.on.clone_from(&on);
        assert_eq!(trial.press("where").await[0].text(), on);
    }
    trial.private = false;
    let eve = Person {
        id: "eve".into(),
        name: "Eve".into(),
    };
    assert_eq!(trial.joins(&eve).await[0].0["in"], "person:eve");
    assert_eq!(here.groups()[0].members().len(), 4);
    assert_eq!(trial.leaves(&eve).await, []);
    trial.private = true;
    assert_eq!(trial.says("hello").await, []);
}
