//! Tests of what a bot is given in a group.

use super::club::*;
use super::*;
use crate::commands::BotCommand;
use crate::parts::{Act, ActOn, Answer, Button, Does, Form, Look, Parts, Question, Row};

/// The bot of these tests.
const BOT: usize = TOM;

fn roll() -> BotCommand {
    BotCommand {
        name: "roll".into(),
        about: "Rolls dice".into(),
        options: Vec::new(),
    }
}

fn say(conv: ConvId, body: &str, reply: Option<MsgId>) -> Command {
    Command::SendText {
        conv,
        channel: Some("general".into()),
        body: body.into(),
        reply: reply.map(Into::into),
    }
}

/// The club, where Ann added a bot called Dice.
async fn with_bot(what: &str) -> Club {
    let mut c = Club::new(what).await;
    c.does(BOT, Command::SetDisplayName("Dice".into())).await;
    c.does(BOT, Command::ActAsBot(vec![roll()])).await;
    assert!(!c.all[BOT].e.st.link_previews);
    let (group, members) = (c.g, vec![c.id(BOT)]);
    c.says(EVE, "general", "/roll before").await;
    c.does(ANN, Command::AddGroupMembers { group, members })
        .await;
    c
}

fn reads_all(c: &Club, reads_all: bool) -> Command {
    Command::SetBotAccess {
        group: c.g,
        bot: c.id(BOT),
        reads_all,
    }
}

/// Whether the bot has the key of what `who` says to all.
fn has_key_of(c: &Club, who: usize) -> bool {
    let keys = &c.all[BOT].e.st.group_keys;
    keys.has(&c.g, &c.all[who].device())
}

#[tokio::test]
async fn a_bot_gets_what_is_addressed_to_it_alone() {
    let mut c = with_bot("bot-limited").await;
    let conv = c.conv();
    for who in [ANN, BOB, BOBS_PHONE, EVE, BOT] {
        let v = c.view(who);
        let bot = v.bot(&c.id(BOT)).expect("marked");
        assert!(!bot.reads_all && v.bots.len() == 1, "{who}");
        assert_eq!(bot.commands.len(), usize::from(who != BOT), "{who}");
    }
    let own = c.says(BOT, "general", "I roll dice").await.unwrap();
    for body in [
        "between us",
        "/roll 2d6",
        "/other",
        "/roll@Cards",
        "/ROLL@dice",
        "hey @Dice!",
        "@everyone",
    ] {
        for who in [EVE, BOBS_PHONE] {
            assert!(c.says(who, "general", body).await.is_some());
        }
    }
    let heard = ["/roll 2d6", "/ROLL@dice", "hey @Dice!"];
    let heard = heard.iter().flat_map(|b| [*b, *b]);
    let mut all = vec!["I roll dice"];
    all.extend(heard);
    assert_eq!(c.texts(BOT), all);
    for who in [ANN, BOB, BOBS_PHONE, EVE] {
        assert_eq!(c.texts(who).len(), 16, "all the others read all");
        assert!(!has_key_of(&c, who));
    }

    // answers to it, and what is done to what it has
    c.does(EVE, say(conv, "thank you", Some(own))).await;
    assert_eq!(c.texts(BOT).last(), Some(&"thank you"));
    let id = c.says(EVE, "general", "nothing for bots").await.unwrap();
    c.does(EVE, say(conv, "nor this", Some(id))).await;
    assert_eq!(c.texts(BOT).last(), Some(&"thank you"));
    for id in [own, id] {
        let (emoji, on) = ("🎲".into(), true);
        c.does(
            ANN,
            Command::React {
                conv,
                id,
                emoji,
                on,
            },
        )
        .await;
    }
    assert_eq!(c.message(BOT, &own).unwrap().reactions.len(), 1);
    let id = c.says(EVE, "general", "/roll 1").await.unwrap();
    let body = "never mind".into();
    c.does(EVE, Command::EditMessage { conv, id, body }).await;
    assert_eq!(c.message(BOT, &id).unwrap().body, "never mind");
    // forwarded, it was addressed to another
    let had = c.texts(BOT).len();
    let (to, channel) = (conv, Some("general".into()));
    let forward = Command::Forward {
        conv,
        id: own,
        to,
        channel: channel.clone(),
    };
    c.does(EVE, forward).await;
    let order = c.says(EVE, "general", "/roll 3").await.unwrap();
    let forward = Command::Forward {
        conv,
        id: order,
        to,
        channel,
    };
    c.does(EVE, forward).await;
    assert_eq!(c.texts(BOT).len(), had + 1);
    let id = c.says(EVE, "general", "/roll 2").await.unwrap();
    c.does(EVE, Command::DeleteMessage { conv, id }).await;
    assert!(c.message(BOT, &id).is_none());
    // a moderator deletes what it said, and what was said to it
    let id = c.says(EVE, "general", "/roll 3").await.unwrap();
    for id in [own, id] {
        c.does(BOB, Command::RemoveMessage { group: c.g, id }).await;
        assert!(c.message(BOT, &id).unwrap().removed.is_some());
    }
}

#[tokio::test]
async fn an_administrator_lets_a_bot_read_everything_and_all_are_told() {
    let mut c = with_bot("bot-all").await;
    let told = |c: &mut Club, who| {
        let all = c.told(who).into_iter();
        let says = |e: &Event| matches!(e, Event::Notice(t) if t.to_string().contains("Dice"));
        all.filter(says).count()
    };
    assert_eq!(told(&mut c, EVE), 0, "it came to read little");
    c.says(EVE, "general", "secret").await;
    assert!(c.does(BOB, reads_all(&c, true)).await, "a moderator cannot");
    told(&mut c, EVE);
    c.does(ANN, reads_all(&c, true)).await;
    assert_eq!(told(&mut c, EVE), 1);
    c.says(EVE, "general", "hello all").await;
    c.says(EVE, "general", "/roll").await;
    assert_eq!(c.texts(BOT), ["hello all", "/roll"], "once each");
    assert!(has_key_of(&c, EVE));

    c.does(ANN, reads_all(&c, false)).await;
    assert_eq!(told(&mut c, EVE), 0);
    c.says(EVE, "general", "just us again").await;
    c.says(EVE, "general", "/roll again").await;
    assert_eq!(c.texts(BOT), ["hello all", "/roll", "/roll again"]);
    // what it could have opened with the keys it had
    let bot = c.id(BOT);
    let own = &c.all[EVE].e.st.own_keys[&c.g];
    let devices = c.all[BOT].e.st.own_devices.keys();
    assert!(!own.sent_to.contains(&bot) && !devices.into_iter().any(|d| own.sent_to.contains(&d)));
}

#[tokio::test]
async fn a_bot_is_no_administrator_and_enters_no_voice_room() {
    let mut c = with_bot("bot-rights").await;
    let (group, member) = (c.g, c.id(BOT));
    let admin = true;
    c.does(
        ANN,
        Command::SetGroupAdmin {
            group,
            member,
            admin,
        },
    )
    .await;
    assert_eq!(c.view(ANN).admins, [c.id(ANN)]);
    c.told(BOT);
    c.does(ANN, Command::JoinVoice(group)).await;
    assert!(c.view(BOT).rooms.is_empty());
    assert!(!c.all[BOT].e.st.in_voice.contains_key(&group));
    let call = c.all[ANN].e.call.as_ref().unwrap();
    assert_eq!(call.allowed, [c.id(BOB), c.id(EVE)].into());
    // people come first when the last administrator goes
    c.does(ANN, Command::LeaveGroup(group)).await;
    assert_eq!(c.view(EVE).admins, [c.id(BOB)]);
    c.does(BOB, Command::RemoveGroupMember { group, member })
        .await;
    assert!(c.view(EVE).bots.is_empty() && c.state(BOT).is_none());
    // who is nothing to us any more is forgotten with the next bot
    let bot = member;
    c.all[EVE].e.st.contacts.remove(&bot);
    assert!(c.all[EVE].e.st.bots.contains_key(&bot));
    c.does(BOB, Command::ActAsBot(vec![])).await;
    let known: Vec<_> = c.all[EVE].e.st.bots.keys().copied().collect();
    assert_eq!(known, [c.id(BOB)]);
}

#[tokio::test]
async fn a_bot_hears_of_the_channels_it_is_let_in() {
    let mut c = with_bot("bot-channels").await;
    c.channel("staff", only(&[HELPER]), Access::Everyone).await;
    c.says(BOB, "staff", "/roll here").await;
    assert!(c.texts(BOT).is_empty());
    c.give(HELPER, BOT, true).await;
    c.says(BOB, "staff", "/roll there").await;
    assert_eq!(c.texts(BOT), ["/roll there"]);
    assert!(c.says(BOT, "staff", "6").await.is_some());
    assert_eq!(c.texts(BOB).last(), Some(&"6"));
    assert!(!c.texts(EVE).contains(&"6"));
}

#[tokio::test]
async fn who_turns_out_to_be_a_bot_reads_no_more() {
    let mut c = Club::new("bot-late").await;
    let (group, members) = (c.g, vec![c.id(BOT)]);
    c.does(ANN, Command::AddGroupMembers { group, members })
        .await;
    c.says(EVE, "general", "one").await;
    assert_eq!(c.texts(BOT), ["one"]);
    let bot = c.id(BOT);
    c.does(BOT, Command::SetDisplayName("Dice".into())).await;
    c.told(EVE);
    c.does(BOT, Command::ActAsBot(vec![])).await;
    let marked: Vec<_> = c.view(EVE).bots.iter().map(|b| b.id).collect();
    assert_eq!(marked, [bot]);
    let failed = |e: &Event| matches!(e, Event::Error(_));
    assert!(!c.told(EVE).iter().any(failed), "administrators see to it");
    c.says(EVE, "general", "two").await;
    c.says(EVE, "general", "/any").await;
    assert_eq!(c.texts(BOT), ["one", "/any"], "it tells of no command");
    // before it says its name, any command may be for it
    c.all[EVE].e.st.contacts.remove(&bot);
    let club = c.all[EVE].e.st.groups.get_mut(&group).unwrap();
    club.people.clear();
    c.says(EVE, "general", "three").await;
    c.says(EVE, "general", "/roll@Dice").await;
    assert_eq!(c.texts(BOT), ["one", "/any", "/roll@Dice"]);
}

#[tokio::test]
async fn bots_do_not_answer_each_other() {
    let mut c = with_bot("bot-pair").await;
    c.does(EVE, Command::SetDisplayName("Cards".into())).await;
    c.does(EVE, Command::ActAsBot(vec![])).await;
    c.says(EVE, "general", "/roll").await;
    c.says(BOT, "general", "/deal @Cards").await;
    assert!(!c.texts(BOT).contains(&"/roll"));
    assert!(!c.texts(EVE).contains(&"/deal @Cards"));
    assert!(c.texts(ANN).contains(&"/deal @Cards"));
}

#[tokio::test]
async fn a_message_to_a_bot_alone_is_sent_once_the_relay_has_it() {
    let mut c = Club::new("bot-alone").await;
    c.does(BOT, Command::SetDisplayName("Dice".into())).await;
    c.does(BOT, Command::ActAsBot(vec![roll()])).await;
    let (name, members) = ("Two".into(), vec![c.id(BOT)]);
    c.does(ANN, Command::CreateGroup { name, members }).await;
    let two = |g: &&GroupId| **g != c.g;
    let g = *c.all[ANN].e.st.groups.keys().find(two).unwrap();
    assert!(c.all[ANN].e.group_view(&g).unwrap().bots.len() == 1);
    let conv = ConvId::Group(g);
    let status = |c: &Club| {
        let h = &c.all[ANN].e.st.history[&conv];
        h.iter().last().unwrap().status
    };
    c.all[ANN].e.command(say(conv, "to myself", None));
    assert_eq!(status(&c), MessageStatus::Sent);
    c.all[ANN].e.command(say(conv, "/roll", None));
    assert_eq!(status(&c), MessageStatus::Pending);
    c.carry().await;
    assert_eq!(c.all[BOT].e.st.history[&conv].iter().count(), 1);
}

#[tokio::test]
async fn a_person_is_told_nothing_apart_from_the_group() {
    let mut c = with_bot("bot-person").await;
    let (g, eve, bot) = (c.g, c.id(EVE), c.id(BOT));
    let content = |n: u8| DirectContent::ToBot {
        group: g,
        content: GroupContent::Message {
            channel: "general".into(),
            message: Message::text([n; 16], 0, "psst".into()),
        },
    };
    c.all[ANN].e.direct(eve, 0, content(1));
    assert!(!c.texts(ANN).contains(&"psst"));
    c.all[BOT].e.direct(random(), 0, content(2));
    assert!(!c.texts(BOT).contains(&"psst"), "not a member");
    c.all[BOT].e.direct(eve, 0, content(3));
    assert!(c.texts(BOT).contains(&"psst"));
    // a stranger who says to be a bot is nothing to us
    c.all[ANN].e.direct([7; 32], 0, DirectContent::Bot(vec![]));
    assert_eq!(c.all[ANN].e.st.bots.keys().collect::<Vec<_>>(), [&bot]);
}

fn press(key: &str) -> Parts {
    let button = Button {
        label: "Ok".into(),
        look: Look::Plain,
        does: Does::Tell(key.into()),
        off: false,
    };
    Parts {
        card: None,
        rows: vec![Row::Buttons(vec![button])],
    }
}

fn with_parts(c: &Club, body: &str, parts: Parts) -> Command {
    Command::SendParts {
        conv: c.conv(),
        channel: Some("general".into()),
        body: body.into(),
        reply: None,
        parts,
    }
}

fn on(message: MsgId, act: u8) -> ActOn {
    ActOn {
        message,
        act: [act; 16],
    }
}

/// The last message that `who` has.
fn last(c: &Club, who: usize) -> &MessageView {
    c.all[who].e.st.history[&c.conv()].iter().last().unwrap()
}

/// What `who`, a bot, was told that people did.
fn acted(c: &mut Club, who: usize) -> Vec<(IdentityKey, Act)> {
    let acted = |e| match e {
        Event::Acted { from, act, .. } => Some((from, act)),
        _ => None,
    };
    c.told(who).into_iter().filter_map(acted).collect()
}

fn answered(c: &mut Club, who: usize) -> Vec<Option<Answer>> {
    let answered = |e| match e {
        Event::Answered { answer, .. } => Some(answer),
        _ => None,
    };
    c.told(who).into_iter().filter_map(answered).collect()
}

#[tokio::test]
async fn a_button_of_a_bot_tells_it_alone_and_it_answers_who_pressed() {
    let mut c = with_bot("bot-press").await;
    c.does(BOT, with_parts(&c, "Ready?", press("yes"))).await;
    let m = last(&c, EVE);
    assert!(m.parts.is_some());
    let (id, conv, on) = (m.id, c.conv(), on(m.id, 1));
    let act = Act::Press("yes".into());
    c.told(BOT);
    let press = |on, act| Command::Act { conv, on, act };
    c.does(EVE, press(on, act.clone())).await;
    assert_eq!(acted(&mut c, BOT), [(c.id(EVE), act.clone())]);
    assert_eq!(answered(&mut c, EVE), [None], "it got it");

    let to = c.id(EVE);
    let aside = |text: &str| Answer::Aside(text.into());
    let answer = |answer| Command::Answer { to, on, answer };
    for (n, who) in [(5, EVE), (0, BOB)] {
        for _ in 0..6 {
            c.does(BOT, answer(aside("only you"))).await;
        }
        assert_eq!(answered(&mut c, who).len(), n, "not without end");
    }
    let nobody = Command::Answer {
        to: c.id(BOB),
        on,
        answer: aside("hey"),
    };
    assert!(c.does(BOT, nobody).await, "he did nothing");
    assert!(c.does(BOT, answer(aside(" "))).await);

    // nor long after
    let again = super::bots::on(id, 3);
    c.does(EVE, press(again, act.clone())).await;
    assert_eq!(answered(&mut c, EVE), [None]);
    c.all[EVE].e.acts.did.back_mut().unwrap().until = Instant::now();
    let on = again;
    let answer = aside("late");
    c.does(BOT, Command::Answer { to, on, answer }).await;
    assert_eq!(answered(&mut c, EVE), []);
    acted(&mut c, BOT);

    // the bot takes the button away
    let set = Command::SetParts {
        conv,
        id,
        body: "Done".into(),
        parts: None,
    };
    c.does(BOT, set).await;
    let m = last(&c, EVE);
    assert!(m.body == "Done" && m.edited && m.parts.is_none());
    c.does(EVE, press(super::bots::on(id, 2), act.clone()))
        .await;
    assert_eq!(acted(&mut c, BOT), []);
}

#[tokio::test]
async fn a_bot_believes_no_one_about_what_it_offers() {
    let mut c = with_bot("bot-forged").await;
    c.does(BOT, with_parts(&c, "Ready?", press("yes"))).await;
    let id = last(&c, EVE).id;
    let (g, eve, tom) = (c.g, c.id(EVE), [77; 32]);
    let yes = || Act::Press("yes".into());
    c.told(BOT);
    let bot = &mut c.all[BOT].e;
    bot.peer_acts(eve, Some(g), on(id, 1), Act::Press("no".into()));
    bot.peer_acts(eve, Some(g), on([9; 16], 1), yes());
    bot.peer_acts(eve, None, on(id, 1), yes());
    bot.peer_acts(tom, Some(g), on(id, 1), yes());
    assert_eq!(acted(&mut c, BOT), []);
    let bot = &mut c.all[BOT].e;
    bot.peer_acts(eve, Some(g), on(id, 1), yes());
    bot.peer_acts(eve, Some(g), on(id, 1), yes());
    assert_eq!(acted(&mut c, BOT), [(eve, yes())], "once");
    // nor all that comes at once
    let bot = &mut c.all[BOT].e;
    for n in 0..500_u16 {
        let mut on = on(id, 2);
        on.act[..2].copy_from_slice(&n.to_le_bytes());
        bot.peer_acts(eve, Some(g), on, yes());
    }
    let n = acted(&mut c, BOT).len();
    assert!((250..310).contains(&n), "{n}");
    // nor does someone who is no bot take what is for one
    c.all[ANN].e.peer_acts(eve, Some(g), on(id, 3), yes());
    assert_eq!(acted(&mut c, ANN), []);
}

#[tokio::test]
async fn a_form_is_asked_of_one_person_and_filled_once() {
    let mut c = with_bot("bot-form").await;
    c.does(BOT, with_parts(&c, "Report", press("open"))).await;
    let (conv, on) = (c.conv(), on(last(&c, EVE).id, 1));
    let act = |act| Command::Act { conv, on, act };
    let form = Form {
        key: "report".into(),
        title: "Report".into(),
        questions: vec![Question {
            key: "why".into(),
            label: "Why?".into(),
            hint: String::new(),
            value: String::new(),
            required: true,
            long: true,
        }],
    };
    let filled = form.fill(&[("why".into(), "spam".into())]).unwrap();
    c.told(BOT);
    c.does(EVE, act(filled.clone())).await;
    assert_eq!(acted(&mut c, BOT), [], "it asked nothing yet");
    assert!(c.all[EVE].e.acts.did.is_empty(), "nor is it told");
    c.does(EVE, act(Act::Press("open".into()))).await;
    let to = c.id(EVE);
    let answer = Answer::Ask(form);
    let ask = Command::Answer {
        to,
        on,
        answer: answer.clone(),
    };
    c.does(BOT, ask).await;
    assert_eq!(answered(&mut c, EVE), [None, Some(answer)]);
    acted(&mut c, BOT);
    let lacks = Act::Fill {
        key: "report".into(),
        answers: vec![("why".into(), String::new())],
    };
    c.does(EVE, act(lacks)).await;
    let (other, again) = (self::on(on.message, 9), filled.clone());
    let elsewhere = Command::Act {
        conv,
        on: other,
        act: again,
    };
    c.does(EVE, elsewhere).await;
    let did = &c.all[EVE].e.acts.did;
    assert!(did.len() == 1 && did[0].form.is_some());
    assert_eq!(acted(&mut c, BOT), []);
    c.does(EVE, act(filled.clone())).await;
    c.does(EVE, act(filled.clone())).await;
    assert_eq!(acted(&mut c, BOT), [(to, filled)]);
}

#[tokio::test]
async fn only_a_bot_has_parts() {
    let mut c = with_bot("bot-parts").await;
    c.does(EVE, with_parts(&c, "Click", press("x"))).await;
    assert!(last(&c, EVE).parts.is_none() && last(&c, BOB).parts.is_none());
    // from an app that does not play by the rules
    let mut m = Message::text([5; 16], 1, "Click me".into());
    m.parts = Some(press("x"));
    let (g, eve) = (c.g, c.id(EVE));
    let channel = "general".into();
    let said = GroupContent::Message {
        channel,
        message: m,
    };
    c.all[BOB].e.group_content(g, eve, now_millis(), said, &g);
    assert_eq!(last(&c, BOB).body, "Click me");
    assert!(last(&c, BOB).parts.is_none());
    let parts = Some(press("x"));
    let change = Change::Parts {
        body: "Click".into(),
        parts,
    };
    let change = GroupContent::Change {
        id: [5; 16],
        change,
    };
    c.all[BOB].e.group_content(g, eve, now_millis(), change, &g);
    assert_eq!(last(&c, BOB).body, "Click me");
}

#[tokio::test]
async fn a_bot_answers_more_than_a_person_would_write() {
    let mut c = with_bot("bot-pace").await;
    let (g, bot, eve) = (c.g, c.id(BOT), c.id(EVE));
    let conv = c.conv();
    let bob = &mut c.all[BOB].e;
    // as of one moment: nothing comes back in between
    let now = now_millis();
    let takes = |e: &mut Engine, who| (0..5000).filter(|_| e.takes(conv, who, 1.0, now)).count();
    // one of them wrote already
    assert_eq!((takes(bob, eve), takes(bob, bot)), (299, 1200));
    let sends = |e: &mut Engine| (0..5000).filter(|_| e.may_send(conv, 1.0)).count();
    assert!((1000..1010).contains(&sends(&mut c.all[BOT].e)));
    let n = sends(&mut c.all[EVE].e);
    assert!((249..260).contains(&n), "{n}");
    // not to a person, whom nobody asked about it
    let alone = ConvId::Direct(bot);
    let bob = &mut c.all[BOB].e;
    let n = (0..5000)
        .filter(|_| bob.takes(alone, bot, 1.0, now))
        .count();
    assert_eq!(n, 300);
    assert!(bob.st.groups.contains_key(&g));
}

#[tokio::test]
async fn a_bot_keeps_little_but_the_buttons_that_people_press() {
    let mut c = with_bot("bot-keeps").await;
    c.does(BOT, with_parts(&c, "Roles", press("red"))).await;
    let conv = c.conv();
    let of = |n: usize| MessageView {
        id: random(),
        body: n.to_string(),
        outgoing: false,
        parts: None,
        ..last(&c, BOT).clone()
    };
    let more: Vec<_> = (0..300).map(of).collect();
    let st = &mut c.all[BOT].e.st;
    let (first, gone) = (more[0].id, more[50].id);
    for m in more {
        st.push_history(m);
    }
    let h = &st.history[&conv];
    assert_eq!(h.len(), 200);
    let kept: Vec<_> = h.iter().map(|m| &m.body[..]).collect();
    assert!(kept.contains(&"Roles") && !kept.contains(&"50") && kept.contains(&"299"));
    assert!(!st.known(&first) && !st.known(&gone));
}

#[tokio::test]
async fn a_bot_that_comes_back_has_no_key_of_what_it_read_before() {
    let mut c = with_bot("bot-back").await;
    c.does(ANN, reads_all(&c, true)).await;
    c.says(EVE, "general", "for all to read").await;
    assert!(has_key_of(&c, EVE));
    let chain = |c: &Club| c.all[EVE].e.st.own_keys.get(&c.g).map(|k| k.key.chain_id);
    let before = chain(&c);
    let (group, member) = (c.g, c.id(BOT));
    c.does(ANN, Command::RemoveGroupMember { group, member })
        .await;
    assert_eq!(chain(&c), before, "all who stay read it");
    let members = vec![member];
    c.does(ANN, Command::AddGroupMembers { group, members })
        .await;
    assert_eq!(chain(&c), None, "it reads little again, and had the key");
    c.says(EVE, "general", "not for it").await;
    assert!(chain(&c).is_some_and(|new| Some(new) != before));
    assert!(c.texts(BOT).is_empty() && !has_key_of(&c, EVE));
}
