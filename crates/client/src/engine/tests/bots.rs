//! Tests of what a bot is given in a group.

use super::club::*;
use super::*;
use crate::commands::BotCommand;

/// The bot of these tests.
const BOT: usize = TOM;

fn roll() -> BotCommand {
    BotCommand {
        name: "roll".into(),
        about: "Rolls dice".into(),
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
