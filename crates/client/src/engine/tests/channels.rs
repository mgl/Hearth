//! Tests of who reads and writes in a channel, and who enters a voice room.

use super::club::*;
use super::*;

fn names(v: &GroupView) -> Vec<&str> {
    v.channels.iter().map(|c| &c.name[..]).collect()
}

#[tokio::test]
async fn a_channel_is_read_by_those_it_is_for() {
    let mut c = Club::new("restricted").await;
    c.channel("staff", only(&[HELPER]), Access::Everyone).await;
    c.says(ANN, "general", "all").await;
    let plan = c.says(BOB, "staff", "plan").await.unwrap();
    c.says(ANN, "staff", "fine").await;
    for (who, channels, texts) in [
        (ANN, &["general", "staff"][..], &["all", "plan", "fine"][..]),
        (BOB, &["general", "staff"], &["all", "plan", "fine"]),
        (BOBS_PHONE, &["general", "staff"], &["all", "plan", "fine"]),
        (EVE, &["general"], &["all"]),
    ] {
        assert_eq!(names(&c.view(who)), channels);
        assert_eq!(c.texts(who), texts, "{who}");
    }
    let elsewhere = c.says(EVE, "staff", "me too").await;
    assert!(elsewhere.is_none() && !c.texts(BOB).contains(&"me too"));
    // nor does she have the keys, wherever she would find what they seal
    let state = c.state(ANN).unwrap();
    let key = state.key_of(state.channel("staff").unwrap());
    for who in [ANN, BOB] {
        for d in c.all[who].e.st.own_devices.keys() {
            assert!(!c.all[EVE].e.st.group_keys.has(&key, &d));
            assert_eq!(c.all[EVE].e.st.group_keys.has(&c.g, &d), who == ANN);
        }
    }
    // what is done to a message stays between its readers
    let (conv, on) = (c.conv(), true);
    let pin = Command::PinMessage { conv, id: plan, on };
    assert!(!c.does(ANN, pin).await);
    assert!(c.message(BOB, &plan).unwrap().pinned());
    assert!(c.message(EVE, &plan).is_none());

    // whoever comes in reads what follows; whoever goes out, nothing more
    c.give(HELPER, EVE, true).await;
    c.says(BOB, "staff", "welcome").await;
    c.give(HELPER, BOB, false).await;
    c.says(ANN, "staff", "without him").await;
    c.says(EVE, "staff", "me neither").await;
    assert_eq!(names(&c.view(BOB)), ["general"]);
    let last = |who| c.texts(who).last().copied();
    assert_eq!(last(EVE), Some("me neither"));
    assert_eq!(last(BOB), Some("welcome"));
    let hers = c.all[ANN].device();
    let old = &c.all[BOB].e.st.group_keys;
    assert!(old.has(&key, &hers), "the old key, of no use now");
    let v = c.view(BOB);
    assert_eq!((v.unread, v.unread_in), (1, vec![("general".into(), 1)]));
    c.told(BOB);
    c.all[BOB].e.command(Command::Search("plan".into()));
    let found = c.told(BOB);
    assert!(matches!(&found[..], [Event::Found { messages, .. }] if messages.is_empty()));
}

#[tokio::test]
async fn who_no_longer_reads_a_channel_does_not_get_its_next_key() {
    let mut c = Club::new("next-key").await;
    c.channel("staff", only(&[HELPER]), Access::Everyone).await;
    c.give(HELPER, EVE, true).await;
    let state = c.state(ANN).unwrap();
    let key = state.key_of(state.channel("staff").unwrap());
    // those of Bob and of Eve who have the key that seals what Ann says
    let given = |c: &Club| {
        let own = c.all[ANN].e.st.own_keys.get(&key);
        let has = |who: &usize| own.is_some_and(|k| k.sent_to.contains(&c.all[*who].device()));
        [BOB, EVE].into_iter().filter(has).collect::<Vec<_>>()
    };
    c.says(ANN, "staff", "to both").await;
    assert_eq!(given(&c), [BOB, EVE]);
    c.give(GUEST, BOB, true).await;
    assert_eq!(given(&c), [BOB, EVE], "nobody left it: the same key");
    c.give(HELPER, EVE, false).await;
    assert!(given(&c).is_empty(), "she has it: of no use any more");
    c.says(ANN, "staff", "to him").await;
    assert_eq!(given(&c), [BOB]);
    let (group, member) = (c.g, c.id(BOB));
    c.does(ANN, Command::RemoveGroupMember { group, member })
        .await;
    assert!(given(&c).is_empty(), "nor who left the group");
    // for everyone, it has those of the group
    c.says(ANN, "staff", "to nobody").await;
    let has = |c: &Club| c.all[ANN].e.st.own_keys.contains_key(&key);
    assert!(has(&c));
    let open = Command::SetChannelAccess {
        group,
        name: "staff".into(),
        read: Access::Everyone,
        write: Access::Everyone,
    };
    c.does(ANN, open).await;
    assert!(!has(&c));
}

#[tokio::test]
async fn the_keys_of_a_channel_seal_nothing_else() {
    let mut c = Club::new("mixed-keys").await;
    c.channel("staff", only(&[HELPER]), Access::Everyone).await;
    c.channel("other", only(&[HELPER]), Access::Everyone).await;
    let state = c.state(ANN).unwrap().clone();
    let key = |name: &str| state.key_of(state.channel(name).unwrap());
    let (g, bob) = (c.g, c.id(BOB));
    for (n, (channel, key, shown)) in [
        ("staff", key("staff"), true),
        ("staff", key("other"), false),
        ("general", key("staff"), false),
        // he had not heard that it is no longer for all
        ("staff", g, true),
        ("general", g, true),
        // one we have not heard of
        ("new", g, true),
        ("new", key("staff"), false),
    ]
    .into_iter()
    .enumerate()
    {
        let id = [n as u8 + 1; 16];
        let (channel, message) = (channel.into(), Message::text(id, 1, "hi".into()));
        let content = GroupContent::Message { channel, message };
        c.all[ANN]
            .e
            .group_content(g, bob, now_millis(), content, &key);
        assert_eq!(c.message(ANN, &id).is_some(), shown, "case {n}");
    }
}

#[tokio::test]
async fn only_some_write_in_a_channel_for_announcements() {
    let mut c = Club::new("read-only").await;
    c.channel("news", Access::Everyone, only(&[HELPER])).await;
    let v = c.view(EVE);
    assert_eq!(names(&v), ["general", "news"]);
    assert!(!v.channel("news").unwrap().writable && v.channel("general").unwrap().writable);
    assert!(c.says(EVE, "news", "me").await.is_none());
    assert!(c.says(BOB, "news", "party").await.is_some());
    let party = c.says(ANN, "news", "tonight").await.unwrap();
    assert_eq!(c.texts(EVE), ["party", "tonight"]);
    let conv = c.conv();
    let pin = |on| Command::PinMessage {
        conv,
        id: party,
        on,
    };
    assert!(c.does(EVE, pin(true)).await);
    let emoji = "🎉".into();
    let react = Command::React {
        conv,
        id: party,
        emoji,
        on: true,
    };
    assert!(!c.does(EVE, react).await, "she may answer so");
    assert_eq!(c.message(ANN, &party).unwrap().reactions.len(), 1);

    // an app that does not hold itself to it
    let (g, eve) = (c.g, c.id(EVE));
    let (channel, message) = ("news".into(), Message::text([1; 16], 1, "me".into()));
    let (on, at) = (true, now_millis());
    let change = Change::Pin { on, at };
    for content in [
        GroupContent::Message { channel, message },
        GroupContent::Change { id: party, change },
    ] {
        c.all[ANN].e.group_content(g, eve, at, content, &g);
    }
    assert_eq!(c.texts(ANN), ["party", "tonight"]);
    assert!(!c.message(ANN, &party).unwrap().pinned());
    assert_eq!(c.view(ANN).left_out, 1, "a word of it");
    assert!(!c.does(BOB, pin(true)).await);
    assert!(c.message(EVE, &party).unwrap().pinned());
}

#[tokio::test]
async fn a_message_without_a_channel_goes_where_its_author_may_write() {
    let mut c = Club::new("first").await;
    let group = c.g;
    c.channel("talk", Access::Everyone, Access::Everyone).await;
    let general = |write| Command::SetChannelAccess {
        group,
        name: "general".into(),
        read: Access::Everyone,
        write,
    };
    c.does(ANN, general(only(&[]))).await;
    for (who, channel) in [(ANN, "general"), (EVE, "talk")] {
        let id = c.says(who, "nowhere", "hi").await.unwrap();
        let there = c.message(who, &id).unwrap().channel.as_deref();
        assert_eq!(there, Some(channel));
    }
    let name = "talk".into();
    c.does(ANN, Command::RemoveChannel { group, name }).await;
    assert!(c.says(EVE, "nowhere", "anyone?").await.is_none());
    // someone reads one always
    let hidden = Command::SetChannelAccess {
        group,
        name: "general".into(),
        read: only(&[]),
        write: only(&[]),
    };
    assert!(c.does(ANN, hidden).await);
}

fn enter(c: &Club, room: &str) -> Command {
    Command::JoinRoom {
        group: c.g,
        room: room.into(),
    }
}

/// Who is in each voice room, as `who` sees it.
fn rooms(c: &Club, who: usize) -> Vec<(String, Vec<usize>)> {
    let place = |p: &IdentityKey| (ANN..=TOM).find(|i| c.id(*i) == *p).unwrap();
    let rooms = c.view(who).rooms.into_iter();
    rooms
        .map(|r| {
            let mut there: Vec<_> = r.people.iter().map(place).collect();
            there.sort_unstable();
            (r.name, there)
        })
        .collect()
}

#[tokio::test]
async fn a_group_has_several_voice_rooms_some_not_for_all() {
    let mut c = Club::new("rooms").await;
    let group = c.g;
    let there = |name: &str, who: &[usize]| (name.to_string(), who.to_vec());
    for name in ["Games", "Games", " ", "Staff"] {
        let name = name.into();
        c.does(ANN, Command::AddRoom { group, name }).await;
    }
    let staff = |enter| Command::SetRoomAccess {
        group,
        name: "Staff".into(),
        enter,
    };
    c.does(ANN, staff(only(&[HELPER]))).await;
    for (who, room) in [(ANN, "Games"), (BOB, "Staff"), (EVE, "Staff")] {
        let c_ = enter(&c, room);
        c.does(who, c_).await;
    }
    assert!(c.all[EVE].e.call.is_none(), "not for her");
    let call = |c: &Club, who: usize| c.all[who].e.call.as_ref().map(|k| k.id);
    assert!(call(&c, ANN).is_some() && call(&c, ANN) != call(&c, BOB));
    assert_eq!(
        rooms(&c, ANN),
        [
            there("general", &[]),
            there("Games", &[ANN]),
            there("Staff", &[BOB])
        ]
    );
    let v = c.view(ANN);
    let has = |who| v.roles_of(&c.id(who)).map(|r| r.id).collect::<Vec<_>>();
    assert_eq!((has(BOB), has(EVE)), (vec![HELPER], vec![]));
    assert_eq!(v.first_channel().as_deref(), Some("general"));
    let busiest = |v: &GroupView| v.busiest_room().map(|r| r.name.clone());
    assert_eq!(busiest(&v).as_deref(), Some("Games"), "the first of equals");
    let talking: Vec<_> = v.talking().copied().collect();
    assert_eq!(talking, [c.id(ANN), c.id(BOB)]);
    assert_eq!(
        rooms(&c, EVE),
        [there("general", &[]), there("Games", &[ANN])]
    );
    // someone is in one at a time
    let games = enter(&c, "Games");
    c.does(BOB, games).await;
    assert_eq!(call(&c, ANN), call(&c, BOB));
    assert_eq!(rooms(&c, EVE)[1], there("Games", &[ANN, BOB]));
    let back = enter(&c, "Staff");
    c.does(BOB, back).await;
    let any = Command::JoinVoice(group);
    c.does(EVE, any).await;
    assert_eq!(rooms(&c, ANN)[0], there("general", &[EVE]));

    // who may enter now learns who is there
    c.give(HELPER, EVE, true).await;
    assert_eq!(rooms(&c, EVE)[2], there("Staff", &[BOB]));
    // the new secret of the group makes another call of each room
    let before = call(&c, BOB);
    let member = c.id(EVE);
    c.does(ANN, Command::RemoveGroupMember { group, member })
        .await;
    assert!(c.all[EVE].e.call.is_none());
    assert_ne!(call(&c, BOB), before);
    let room = |c: &Club| c.all[BOB].e.call.as_ref().and_then(|k| k.name.clone());
    assert_eq!(room(&c).as_deref(), Some("Staff"));
    // he has to leave it with the right to be there
    c.give(HELPER, BOB, false).await;
    assert!(c.all[BOB].e.call.is_none());
    assert_eq!(rooms(&c, ANN)[2], there("Staff", &[]));
    c.does(ANN, enter_name(group, "Games")).await;
    let name = "Games".into();
    c.does(ANN, Command::RemoveRoom { group, name }).await;
    assert!(c.all[ANN].e.call.is_none(), "it is gone");
}

fn enter_name(group: GroupId, room: &str) -> Command {
    let room = room.into();
    Command::JoinRoom { group, room }
}

#[tokio::test]
async fn who_may_no_longer_be_in_a_room_hears_nothing_more() {
    let mut b = Bench::new("put-out");
    let g = b.join_group(true);
    b.e.command(Command::SetRole {
        group: g,
        id: Some(HELPER),
        name: "helpers".into(),
        color: 0,
        moderates: false,
        by_bots: false,
    });
    let give = |member, on| Command::GiveRole {
        group: g,
        id: HELPER,
        member,
        on,
    };
    b.e.command(give(*PEER, true));
    b.e.command(give(*OTHER, true));
    b.e.command(Command::SetRoomAccess {
        group: g,
        name: "general".into(),
        enter: only(&[HELPER]),
    });
    b.e.command(Command::JoinVoice(g));
    b.in_room(&[*PEER, *OTHER]);
    let keys = |b: &mut Bench, who| {
        let sent = b.waiting(who).into_iter();
        let key = |c: &DirectContent| matches!(c, DirectContent::CallKey { .. });
        sent.filter(key).count()
    };
    assert_eq!((keys(&mut b, *PEER), keys(&mut b, *OTHER)), (1, 1));
    let epoch = b.e.call.as_ref().unwrap().epoch;
    b.e.command(give(*PEER, false));
    let call = b.e.call.as_ref().unwrap();
    assert_eq!((&call.in_room, call.epoch), (&[*OTHER].into(), epoch + 1));
    assert_eq!((keys(&mut b, *PEER), keys(&mut b, *OTHER)), (0, 1));
    b.in_room(&[*PEER, *OTHER]);
    assert_eq!(b.e.call.as_ref().unwrap().in_room, [*OTHER].into());
    b.e.command(give(*PEER, true));
    b.in_room(&[*PEER, *OTHER]);
    assert_eq!(keys(&mut b, *PEER), 1);
}

#[tokio::test]
async fn a_message_is_forwarded_only_where_one_may_write() {
    let mut c = Club::new("forwarded").await;
    c.channel("staff", only(&[HELPER]), Access::Everyone).await;
    c.channel("news", Access::Everyone, only(&[HELPER])).await;
    let conv = c.conv();
    let id = c.says(EVE, "general", "look").await.unwrap();
    let to = |channel: &str| Command::Forward {
        conv,
        id,
        to: conv,
        channel: Some(channel.into()),
    };
    assert!(c.does(EVE, to("news")).await);
    assert_eq!(c.texts(EVE), ["look"]);
    for channel in ["staff", "news"] {
        assert!(!c.does(BOB, to(channel)).await);
    }
    let staff = |m: &&MessageView| m.channel.as_deref() == Some("staff");
    for (who, count) in [(ANN, 3), (BOB, 3), (BOBS_PHONE, 3), (EVE, 2)] {
        assert_eq!(c.texts(who), vec!["look"; count], "{who}");
        let h = &c.all[who].e.st.history[&conv];
        assert!(h.iter().skip(1).all(|m| m.forwarded && m.from == c.id(BOB)));
        assert_eq!(h.iter().filter(staff).count(), count - 2);
    }

    // one that comes all the same
    let (g, eve) = (c.g, c.id(EVE));
    let message = Message::text([9; 16], 1, "forged".into());
    let channel = "news".into();
    let forged = GroupContent::Forwarded { channel, message };
    c.all[ANN].e.group_content(g, eve, now_millis(), forged, &g);
    assert!(c.message(ANN, &[9; 16]).is_none());
}

/// The sender key that Ann has of this name, if any.
fn chain(c: &Club, key: &GroupId) -> Option<u32> {
    let own = c.all[ANN].e.st.own_keys.get(key);
    own.map(|own| own.key.chain_id)
}

#[tokio::test]
async fn who_leaves_a_group_takes_no_key_of_a_channel_with_them() {
    let mut c = Club::new("gone-key").await;
    c.channel("staff", only(&[HELPER]), Access::Everyone).await;
    let state = c.state(ANN).unwrap();
    let key = state.key_of(state.channel("staff").unwrap());
    c.says(ANN, "staff", "to Bob").await;
    c.says(ANN, "general", "to all").await;
    let (staff, general) = (chain(&c, &key), chain(&c, &c.g));
    assert!(staff.is_some() && general.is_some());
    let (group, member) = (c.g, c.id(BOB));
    c.does(ANN, Command::RemoveGroupMember { group, member })
        .await;
    // Eve has the new secret of the group, and no key of the channel
    assert_eq!(chain(&c, &key), None);
    assert_eq!(chain(&c, &c.g), general, "all who stay read it");
    c.says(ANN, "staff", "to nobody").await;
    assert!(chain(&c, &key).is_some_and(|new| Some(new) != staff));
    // back without the role, he is given none
    let members = vec![member];
    c.does(ANN, Command::AddGroupMembers { group, members })
        .await;
    c.says(ANN, "staff", "still to nobody").await;
    let hers = c.all[ANN].device();
    let own = &c.all[ANN].e.st.own_keys[&key];
    assert!(!own.gone && own.sent_to.is_empty());
    assert!(c.texts(BOB).is_empty());
    assert!(!c.all[BOB].e.st.group_keys.has(&key, &hers));
}

#[tokio::test]
async fn a_key_that_someone_took_away_seals_nothing_once_a_member_does_not_read_it() {
    let mut c = Club::new("gone-later").await;
    c.channel("staff", only(&[HELPER]), Access::Everyone).await;
    c.give(HELPER, EVE, true).await;
    let state = c.state(ANN).unwrap();
    let key = state.key_of(state.channel("staff").unwrap());
    c.says(ANN, "staff", "to both").await;
    let staff = chain(&c, &key);
    let (group, member) = (c.g, c.id(BOB));
    c.does(ANN, Command::RemoveGroupMember { group, member })
        .await;
    assert_eq!(
        chain(&c, &key),
        staff,
        "Eve reads it, and nobody else is there"
    );
    assert!(c.all[ANN].e.st.own_keys[&key].gone);
    c.says(ANN, "staff", "to Eve").await;
    assert_eq!(chain(&c, &key), staff);
    // Tom comes, and has the secret of the group
    let members = vec![c.id(TOM)];
    c.does(ANN, Command::AddGroupMembers { group, members })
        .await;
    assert_eq!(chain(&c, &key), None);
    c.says(ANN, "staff", "to Eve again").await;
    assert!(!c.all[ANN].e.st.own_keys[&key].gone);
    assert_eq!(c.texts(EVE).last(), Some(&"to Eve again"));
}

#[tokio::test]
async fn who_leaves_without_a_key_takes_none() {
    let mut c = Club::new("gone-without").await;
    c.channel("staff", only(&[HELPER]), Access::Everyone).await;
    let state = c.state(ANN).unwrap();
    let key = state.key_of(state.channel("staff").unwrap());
    c.says(ANN, "staff", "to Bob").await;
    let staff = chain(&c, &key);
    // Eve never read it
    let (group, member) = (c.g, c.id(EVE));
    c.does(ANN, Command::RemoveGroupMember { group, member })
        .await;
    assert!(!c.all[ANN].e.st.own_keys[&key].gone);
    // so Tom, who comes and does not read it either, changes nothing
    let members = vec![c.id(TOM)];
    c.does(ANN, Command::AddGroupMembers { group, members })
        .await;
    assert_eq!(chain(&c, &key), staff);
}
