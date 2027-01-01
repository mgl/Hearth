//! Roles that a bot gives.

use super::club::*;
use super::*;

const DICE: usize = TOM;
/// The role left to bots.
const PLAYER: RoleId = 3;

fn role(c: &Club, id: RoleId, moderates: bool, by_bots: bool) -> Command {
    Command::SetRole {
        group: c.g,
        id: Some(id),
        name: id.to_string(),
        color: 0,
        moderates,
        by_bots,
    }
}

fn give(c: &Club, id: RoleId, who: usize, on: bool) -> Command {
    Command::GiveRole {
        group: c.g,
        id,
        member: c.id(who),
        on,
    }
}

async fn club(what: &str) -> Club {
    let mut c = Club::new(what).await;
    c.does(DICE, Command::ActAsBot(vec![])).await;
    let (group, members) = (c.g, vec![c.id(DICE)]);
    c.does(ANN, Command::AddGroupMembers { group, members })
        .await;
    let set = role(&c, PLAYER, false, true);
    c.does(ANN, set).await;
    c
}

/// The time of `who` has come.
async fn grants(c: &mut Club, who: usize) {
    let e = &mut c.all[who].e;
    e.wishes.all_due();
    e.grant_wishes(Instant::now());
    assert!(!e.wishes.has_more());
    c.carry().await;
}

fn has(c: &Club, by: usize, id: RoleId, who: usize) -> bool {
    let held = &c.state(by).unwrap().holders;
    held.get(&c.id(who)).is_some_and(|h| h.contains(&id))
}

#[tokio::test]
async fn a_bot_gives_the_roles_left_to_it_alone() {
    let mut c = club("wish").await;
    for (id, who) in [(HELPER, EVE), (GUEST, EVE), (PLAYER, DICE), (PLAYER, 99)] {
        let who = if who == 99 { None } else { Some(who) };
        let member = who.map_or_else(random, |w| c.id(w));
        let (group, on) = (c.g, true);
        let refused = Command::GiveRole {
            group,
            id,
            member,
            on,
        };
        assert!(c.does(DICE, refused).await, "{id}");
        let role = id;
        let forged = DirectContent::Wish {
            group,
            wish: Wish { role, member, on },
        };
        let dice = c.id(DICE);
        c.all[ANN].e.direct(dice, now_millis(), forged);
        assert!(!c.all[ANN].e.wishes.has_more(), "{id}");
    }
    let wanted = give(&c, PLAYER, EVE, true);
    assert!(!c.does(DICE, wanted.clone()).await);
    // no moderator has a say in it
    assert!(!c.all[BOB].e.wishes.has_more());
    let ann = &mut c.all[ANN].e;
    ann.dirty = false;
    // nothing else is under way
    let online = std::mem::take(&mut ann.anon_connected);
    assert!(ann.wishes.has_more() && ann.is_busy());
    ann.anon_connected = online;
    c.all[ANN].e.grant_wishes(Instant::now());
    assert!(!has(&c, ANN, PLAYER, EVE), "more may come");
    grants(&mut c, ANN).await;
    for who in [ANN, BOB, EVE, DICE] {
        assert!(has(&c, who, PLAYER, EVE), "{who}");
    }
    // it has it already
    c.does(DICE, wanted).await;
    assert!(!c.all[ANN].e.wishes.has_more());
    let back = give(&c, PLAYER, EVE, false);
    c.does(DICE, back).await;
    grants(&mut c, ANN).await;
    assert!(!has(&c, EVE, PLAYER, EVE));
    // a member who is no bot asks for nothing
    let wish = Wish {
        role: PLAYER,
        member: c.id(EVE),
        on: true,
    };
    let (group, eve) = (c.g, c.id(EVE));
    let asked = DirectContent::Wish { group, wish };
    c.all[ANN].e.direct(eve, now_millis(), asked);
    assert!(!c.all[ANN].e.wishes.has_more());
    // and one that moderates is never left to bots
    let both = role(&c, PLAYER, true, true);
    c.does(ANN, both).await;
    for who in [ANN, BOB] {
        let roles = &c.state(who).unwrap().roles;
        assert!(roles.iter().any(|r| r.id == PLAYER && !r.by_bots));
    }
}

#[tokio::test]
async fn one_administrator_does_it_for_all_and_once() {
    let mut c = club("wish-turns").await;
    let (group, member, admin) = (c.g, c.id(BOB), true);
    c.does(
        ANN,
        Command::SetGroupAdmin {
            group,
            member,
            admin,
        },
    )
    .await;
    // both ways: the last is what counts, and nothing is left of it
    for on in [true, false] {
        let c1 = give(&c, PLAYER, EVE, on);
        c.does(DICE, c1).await;
    }
    assert!(!c.all[ANN].e.wishes.has_more() && !c.all[BOB].e.wishes.has_more());
    for who in [EVE, BOB] {
        let wanted = give(&c, PLAYER, who, true);
        c.does(DICE, wanted).await;
    }
    assert!(c.all[BOB].e.wishes.has_more());
    // another change leaves them there
    let other = role(&c, 9, false, false);
    c.does(ANN, other).await;
    assert!(c.all[BOB].e.wishes.has_more());
    let made = c.all[ANN].e.st.groups[&group].made;
    grants(&mut c, ANN).await;
    assert_eq!(c.all[ANN].e.st.groups[&group].made, made + 1, "one change");
    assert!(!c.all[BOB].e.wishes.has_more(), "Bob sees it done");
    // nor is it done again once an administrator took it back
    let back = give(&c, PLAYER, EVE, false);
    c.does(ANN, back).await;
    grants(&mut c, BOB).await;
    assert!(!has(&c, ANN, PLAYER, EVE) && has(&c, ANN, PLAYER, BOB));
    // what was asked long ago waits for its own time
    let (bot, eve, bob) = (c.id(DICE), c.id(EVE), c.id(BOB));
    let ann = &mut c.all[ANN].e;
    for (member, on, ts) in [(eve, true, now_millis()), (bob, false, 0)] {
        let role = PLAYER;
        ann.wished(bot, ts, group, Wish { role, member, on });
    }
    ann.grant_wishes(Instant::now() + Duration::from_secs(5));
    assert!(ann.wishes.has_more());
    c.carry().await;
    assert!(has(&c, ANN, PLAYER, EVE) && has(&c, ANN, PLAYER, BOB));
    grants(&mut c, ANN).await;
    assert!(!has(&c, ANN, PLAYER, BOB));
    let back = give(&c, PLAYER, EVE, false);
    c.does(ANN, back).await;
    // it was put out before it was done
    let wanted = give(&c, PLAYER, EVE, true);
    c.does(DICE, wanted).await;
    let member = c.id(DICE);
    c.does(ANN, Command::RemoveGroupMember { group, member })
        .await;
    grants(&mut c, ANN).await;
    grants(&mut c, BOB).await;
    assert!(!has(&c, ANN, PLAYER, EVE));
}
