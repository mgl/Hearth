//! Tests of what administrators and moderators do about others in a group.

use super::club::*;
use super::*;

fn remove(c: &Club, id: MsgId) -> Command {
    Command::RemoveMessage { group: c.g, id }
}

fn ban(c: &Club, who: usize, messages: bool) -> Command {
    Command::BanGroupMember {
        group: c.g,
        member: c.id(who),
        messages,
    }
}

fn expel(c: &Club, who: usize) -> Command {
    Command::RemoveGroupMember {
        group: c.g,
        member: c.id(who),
    }
}

#[tokio::test]
async fn a_moderator_deletes_the_messages_of_members_for_all() {
    let mut c = Club::new("wipe").await;
    let conv = c.conv();
    let spam = c.says(EVE, "general", "spm").await.unwrap();
    let body = "spam".into();
    let edit = Command::EditMessage {
        conv,
        id: spam,
        body,
    };
    c.does(EVE, edit).await;
    let rules = c.says(ANN, "general", "rules").await.unwrap();
    let (emoji, on) = ("👍".to_string(), true);
    let react = Command::React {
        conv,
        id: spam,
        emoji,
        on,
    };
    c.does(ANN, react).await;
    c.does(ANN, Command::PinMessage { conv, id: spam, on })
        .await;
    c.all[ANN].e.message(&conv, &spam).unwrap().forwarded = true;
    assert!(c.view(BOB).may_delete(&c.id(EVE)) && !c.view(BOB).may_delete(&c.id(ANN)));
    assert!(!c.view(EVE).may_delete(&c.id(BOB)) && !c.view(EVE).may_delete(&c.id(TOM)));
    assert!(c.view(BOB).may_delete(&c.id(TOM)), "who is gone");
    let refused = remove(&c, rules);
    assert!(c.does(BOB, refused.clone()).await, "an administrator's");
    assert!(c.does(EVE, refused).await, "she is no moderator");
    let wanted = remove(&c, spam);
    let unread = c.view(ANN).unread;
    assert!(!c.does(BOB, wanted).await);
    assert_eq!(c.view(ANN).unread, unread - 1, "nothing to read");
    let edit = Command::EditMessage {
        conv,
        id: spam,
        body: "again".into(),
    };
    c.does(EVE, edit).await;
    for who in [ANN, BOB, EVE, BOBS_PHONE] {
        assert_eq!(c.texts(who), ["-", "rules"], "{who}");
        let m = c.message(who, &spam).unwrap();
        assert_eq!((m.removed, m.edited), (Some(c.id(BOB)), false));
        assert!(!m.forwarded);
    }
    // who wrote it takes away only their own trace of it
    c.does(EVE, Command::DeleteMessage { conv, id: spam }).await;
    assert_eq!(c.texts(EVE), ["rules"]);
    assert_eq!(c.texts(ANN), ["-", "rules"]);
}

#[tokio::test]
async fn a_message_deleted_before_it_comes_is_not_shown() {
    let mut c = Club::new("early-wipe").await;
    let (g, eve, bob) = (c.g, c.id(EVE), c.id(BOB));
    let say = |c: &mut Club, from: IdentityKey, content| {
        c.all[ANN]
            .e
            .group_content(g, from, now_millis(), content, &g);
    };
    for (by, id, shown) in [(eve, 1, true), (bob, 2, false)] {
        let ids = vec![[id; 16]];
        say(&mut c, by, GroupContent::Remove { ids });
        let message = Message::text([id; 16], 1, "late".into());
        let channel = "general".into();
        say(&mut c, eve, GroupContent::Message { channel, message });
        assert_eq!(c.message(ANN, &[id; 16]).is_some(), shown);
    }
}

#[tokio::test]
async fn a_moderator_removes_members_and_an_administrator_seals_it() {
    let mut c = Club::new("expel").await;
    c.says(EVE, "general", "hi").await;
    c.says(BOB, "general", "hello").await;
    for (by, whom) in [(EVE, BOB), (BOB, ANN), (EVE, ANN)] {
        let refused = expel(&c, whom);
        assert!(c.does(by, refused).await, "{by} {whom}");
    }
    let secret = c.state(ANN).unwrap().secret;
    c.told(EVE);
    let wanted = expel(&c, EVE);
    assert!(!c.does(BOB, wanted).await);
    for who in [ANN, BOB, BOBS_PHONE] {
        assert_eq!(c.members(who), [ANN, BOB], "{who}");
        assert_eq!(c.state(who), c.state(ANN));
    }
    assert_ne!(c.state(ANN).unwrap().secret, secret);
    assert!(c.state(EVE).is_none());
    let gone = |e: &Event| matches!(e, Event::Notice(n) if n.to_string().contains("removed from"));
    assert_eq!(c.told(EVE).iter().filter(|e| gone(e)).count(), 1);
    c.says(BOB, "general", "without her").await;
    assert_eq!(c.texts(ANN), ["hi", "hello", "without her"]);
    assert!(c.texts(EVE).is_empty());
    // she may come back
    let (group, members) = (c.g, vec![c.id(EVE)]);
    c.does(ANN, Command::AddGroupMembers { group, members })
        .await;
    assert_eq!(c.members(BOB), [ANN, BOB, EVE]);
}

#[tokio::test]
async fn members_check_that_who_removes_someone_may() {
    let mut c = Club::new("forged").await;
    let (group, eve, bob) = (c.g, c.id(EVE), c.id(BOB));
    let forged = |member| DirectContent::Expel {
        group,
        member,
        ban: true,
    };
    for who in [ANN, BOB] {
        c.all[who].e.direct(eve, 0, forged(bob));
        c.all[who].e.direct(random(), 0, forged(eve));
        assert_eq!(c.members(who), [ANN, BOB, EVE]);
    }
    // only a ban says something of who is gone
    let member = c.id(TOM);
    for ban in [false, true] {
        let expel = DirectContent::Expel { group, member, ban };
        c.all[ANN].e.direct(bob, 0, expel);
        assert_eq!(!c.state(ANN).unwrap().banned.is_empty(), ban);
    }
    // a member alone takes them off until an administrator says so for good
    let before = c.state(EVE).unwrap().secret;
    let tom = c.id(TOM);
    let gr = c.all[EVE].e.st.groups.get_mut(&group).unwrap();
    gr.state.members.push(tom);
    c.all[EVE].e.direct(bob, 0, forged(tom));
    assert_eq!(c.members(EVE), [ANN, BOB, EVE]);
    assert_eq!(c.state(EVE).unwrap().secret, before);
    // someone who left meanwhile is banned all the same
    c.all[ANN].e.direct(bob, 0, forged(tom));
    assert_eq!(c.state(ANN).unwrap().banned, [tom]);
}

#[tokio::test]
async fn who_is_banned_stays_out_until_an_administrator_forgives() {
    let mut c = Club::new("ban").await;
    let group = c.g;
    for text in ["spam", "more spam"] {
        c.says(EVE, "general", text).await;
    }
    c.says(BOB, "general", "stop").await;
    let refused = ban(&c, ANN, true);
    assert!(c.does(BOB, refused).await);
    let refused = ban(&c, BOB, false);
    assert!(c.does(EVE, refused).await);
    let wanted = ban(&c, EVE, true);
    assert!(!c.does(BOB, wanted).await);
    assert_eq!(c.texts(ANN), ["-", "-", "stop"]);
    assert_eq!(c.state(BOB).unwrap().banned, [c.id(EVE)]);
    assert!(c.state(EVE).is_none());

    let on = true;
    c.does(ANN, Command::SetGroupLink { group, on }).await;
    let invite = GroupInvite {
        group,
        link: c.view(ANN).link.unwrap(),
        name: "Club".into(),
        admins: vec![c.id(ANN)],
        relay: None,
    };
    let members = vec![c.id(EVE)];
    let add = Command::AddGroupMembers { group, members };
    assert!(c.does(ANN, add.clone()).await);
    c.does(EVE, Command::JoinGroup(invite.clone())).await;
    assert_eq!(c.members(ANN), [ANN, BOB]);
    let failed = c.told(EVE).iter().any(|e| matches!(e, Event::Error(_)));
    assert!(failed, "she is told");

    let member = c.id(EVE);
    let forgive = Command::UnbanGroupMember { group, member };
    assert!(c.does(BOB, forgive.clone()).await, "not for a moderator");
    assert!(!c.does(ANN, forgive).await);
    c.does(EVE, Command::JoinGroup(invite)).await;
    assert_eq!(c.members(BOB), [ANN, BOB, EVE]);

    // by an administrator, with nobody else to hear of it first
    let wanted = ban(&c, EVE, false);
    assert!(!c.does(ANN, wanted).await);
    assert!(c.state(EVE).is_none());
    assert_eq!(c.texts(ANN), ["-", "-", "stop"]);
}

#[tokio::test]
async fn our_other_device_does_not_put_us_out_of_a_group() {
    let mut c = Club::new("own-expelled").await;
    let (group, member) = (c.g, c.id(BOB));
    let (phone, before) = (c.id(BOBS_PHONE), c.state(BOB).unwrap().clone());
    let gone = Own::Expelled { group, member };
    c.all[BOB].e.own(phone, now_millis(), gone);
    assert_eq!(*c.state(BOB).unwrap(), before);
    let member = c.id(EVE);
    let gone = Own::Expelled { group, member };
    c.all[BOB].e.own(phone, now_millis(), gone);
    assert_eq!(c.members(BOB), [ANN, BOB], "another is gone");
}

#[tokio::test]
async fn who_was_not_in_the_group_is_not_told_of_their_ban() {
    let mut b = Bench::new("ban-stranger");
    let group = b.join_group(true);
    for (member, told) in [(random(), false), (*PEER, true)] {
        b.e.command(Command::BanGroupMember {
            group,
            member,
            messages: false,
        });
        assert!(b.e.st.groups[&group].state.banned.contains(&member));
        assert_eq!(!b.waiting(member).is_empty(), told);
    }
}

#[tokio::test]
async fn only_messages_wake_the_devices_of_a_group() {
    let mut c = Club::new("wake").await;
    let conv = c.conv();
    let id = c.says(EVE, "general", "spam").await.unwrap();
    c.channel("staff", only(&[HELPER]), Access::Everyone).await;
    let text = Command::SendText {
        conv,
        channel: Some("staff".into()),
        body: "hi".into(),
        reply: None,
    };
    let (wipe, out) = (remove(&c, id), ban(&c, EVE, true));
    for (what, wakes) in [(text, true), (wipe, false), (out, false)] {
        c.all[BOB].e.st.outbox.clear();
        c.all[BOB].e.command(what.clone());
        let sent = &c.all[BOB].e.st.outbox;
        assert!(!sent.is_empty(), "{what:?}");
        assert_eq!(sent.iter().any(|o| o.wakes()), wakes, "{what:?}");
        c.carry().await;
    }
}

/// A chain holds 2^32 - 1 messages: the one who writes takes another key
/// then, which everyone is given as they were the first.
#[tokio::test]
async fn a_key_that_served_for_all_its_messages_makes_way_for_another() {
    let mut c = Club::new("ended").await;
    c.says(BOB, "general", "one").await.unwrap();
    let group = c.g;
    let own = c.all[BOB].e.st.own_keys.get_mut(&group).unwrap();
    // the same key, as it is after all the messages of its chain
    type Saved = (u32, u32, [u8; 32], [u8; 32]);
    let (chain, _, key, readers): Saved = postcard::from_bytes(&encode(&own.key).unwrap()).unwrap();
    let ended = encode(&(chain, u32::MAX, key, readers)).unwrap();
    own.key = postcard::from_bytes(&ended).unwrap();
    assert!(own.key.ended());
    c.says(BOB, "general", "two").await.unwrap();
    let own = &c.all[BOB].e.st.own_keys[&group];
    assert!(!own.key.ended());
    let (_, sent, _, other): Saved = postcard::from_bytes(&encode(&own.key).unwrap()).unwrap();
    assert_eq!(sent, 1);
    assert_ne!(other, readers, "another key");
    assert!(own.sent_to.contains(&c.all[ANN].device()));
    assert_eq!(c.texts(ANN), ["one", "two"]);
}

#[tokio::test]
async fn who_was_expelled_reads_nothing_more_before_the_group_has_another_secret() {
    let mut c = Club::new("expelled").await;
    c.says(BOB, "general", "one").await.unwrap();
    let (group, member) = (c.g, c.id(EVE));
    let given = |c: &Club, who: usize| {
        c.all[BOB].e.st.own_keys[&group]
            .sent_to
            .contains(&c.all[who].device())
    };
    assert!(given(&c, EVE) && given(&c, ANN));
    let bob = &mut c.all[BOB].e;
    bob.command(Command::RemoveGroupMember { group, member });
    let secret = bob.st.groups[&group].state.secret;
    assert_eq!(bob.st.groups[&group].leaked, Some(secret));
    let key = |e: &Engine| encode(&e.st.own_keys[&group].key).unwrap();
    let first = key(bob);
    let conv = ConvId::Group(group);
    let mut says = |body: &str| {
        let (channel, body) = (Some("general".into()), body.into());
        let reply = None;
        bob.command(Command::SendText {
            conv,
            channel,
            body,
            reply,
        });
        key(bob)
    };
    let second = says("two");
    let third = says("three");
    // what stays the same as a key moves on: what the readers' come from
    let same = |a: &[u8], b: &[u8]| a.windows(32).any(|w| b.windows(32).any(|x| x == w));
    assert!(!same(&first, &second) && same(&second, &third));
    assert!(!given(&c, EVE));
    c.carry().await;
    assert_ne!(c.state(BOB).unwrap().secret, secret);
    assert_eq!(c.texts(ANN), ["one", "two", "three"]);
}
