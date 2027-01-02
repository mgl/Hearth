//! Tests of large groups, where nobody writes to each of the others.

use super::club::*;
use super::*;
use crate::delta::GroupDelta;
use crate::engine::crowd::{CARDS_AT_ONCE, in_parts};

const TOMS: &str = "Tom";

/// The club with so many more that it is large.
pub(super) async fn crowd(what: &str) -> Club {
    let mut c = Club::new(what).await;
    let names = ["Ann", "Bob", "Eve", TOMS];
    for (who, name) in names.into_iter().enumerate() {
        c.does(who, Command::SetDisplayName(name.into())).await;
    }
    let (group, members) = (c.g, (0..LARGE_GROUP).map(|_| random()).collect());
    c.does(ANN, Command::AddGroupMembers { group, members })
        .await;
    assert!(c.state(EVE).unwrap().is_large());
    c
}

impl Club {
    /// Tom comes in by the link of the group.
    async fn tom_joins(&mut self) {
        let group = self.g;
        self.does(ANN, Command::SetGroupLink { group, on: true })
            .await;
        let invite = GroupInvite {
            group,
            link: self.state(ANN).unwrap().link.unwrap(),
            name: "Club".into(),
            admins: vec![self.id(ANN)],
            relay: None,
        };
        self.does(TOM, Command::JoinGroup(invite)).await;
        assert!(self.state(TOM).is_some());
        self.newcomers_are_named().await;
    }

    async fn newcomers_are_named(&mut self) {
        self.all[ANN].e.name_newcomers(None);
        self.carry().await;
    }

    /// Who `id` is to `who`.
    fn person(&self, who: usize, id: usize) -> Option<&Person> {
        self.all[who].e.st.groups[&self.g].people.get(&self.id(id))
    }

    fn name(&self, who: usize, id: usize) -> &str {
        self.person(who, id).map_or("", |p| &p.name)
    }

    /// How many people `who` waits to write to alone.
    fn writes_to(&self, who: usize) -> usize {
        self.all[who].e.st.pending_plain.len()
    }

    /// All those in the club have the same state of it.
    fn agrees(&self) {
        for who in [BOB, EVE, BOBS_PHONE] {
            assert_eq!(self.state(who), self.state(ANN), "{who}");
        }
    }

    fn own_key(&self, who: usize) -> &OwnGroupKey {
        &self.all[who].e.st.own_keys[&self.g]
    }
}

#[tokio::test]
async fn who_joins_a_crowd_tells_only_who_let_them_in() {
    let mut c = crowd("joins").await;
    c.tom_joins().await;
    assert_eq!(c.writes_to(TOM), 0, "the others are not written to");
    // the administrator says who came, and who is there
    for who in [ANN, BOB, EVE, BOBS_PHONE] {
        assert_eq!(c.name(who, TOM), TOMS, "{who}");
    }
    assert_eq!((c.name(TOM, ANN), c.name(TOM, BOB)), ("Ann", "Bob"));
    c.agrees();
    assert_eq!(c.state(TOM), c.state(ANN));

    // with a picture, once they write
    let mine = crate::picture::tests::picture(9);
    c.does(TOM, Command::SetPicture(Some(mine.clone()))).await;
    assert_eq!(c.person(ANN, TOM).unwrap().picture.as_deref(), Some(&mine));
    assert_eq!(c.person(EVE, TOM).unwrap().picture, None);
    c.says(TOM, "general", "hi").await.unwrap();
    assert_eq!(c.texts(EVE), ["hi"]);
    assert_eq!(c.person(EVE, TOM).unwrap().picture.as_deref(), Some(&mine));
    // our own devices know who we are
    c.says(BOB, "general", "hello").await.unwrap();
    assert!(c.person(BOBS_PHONE, BOB).is_none());
    // then what they change is told to all
    c.does(TOM, Command::SetDisplayName("Thomas".into())).await;
    let status = Some(Status {
        text: "away".into(),
        until: None,
    });
    c.does(TOM, Command::SetStatus(status.clone())).await;
    let tom = c.person(EVE, TOM).unwrap();
    assert_eq!((&tom.name[..], &tom.status), ("Thomas", &status));
}

#[tokio::test]
async fn a_new_name_reaches_a_crowd_through_who_runs_it() {
    let mut c = crowd("renamed").await;
    c.tom_joins().await;
    c.does(TOM, Command::SetDisplayName("Thomas".into())).await;
    // told together with those of the next two seconds
    let now = Instant::now();
    c.all[ANN].e.name_newcomers(Some(now));
    c.carry().await;
    assert_eq!((c.name(ANN, TOM), c.name(EVE, TOM)), ("Thomas", "Tom"));
    assert!(c.all[ANN].e.is_busy(), "or nothing would wake us");
    let soon = now + Duration::from_secs(2);
    c.all[ANN].e.name_newcomers(Some(soon));
    c.told(EVE);
    c.carry().await;
    let shown = |e: &Event| matches!(e, Event::Group(_));
    assert!(c.told(EVE).iter().any(shown));
    assert_eq!(c.name(EVE, TOM), "Thomas");
    assert!(c.all[ANN].e.newcomers.is_empty());
    assert!(!c.all[TOM].e.st.own_keys.contains_key(&c.g));
    // of whom we heard, their own word counts
    let card = |id, name: &str| Card {
        id,
        name: name.into(),
        commands: None,
    };
    let (ann, bob, eve, tom) = (c.id(ANN), c.id(BOB), c.id(EVE), c.id(TOM));
    let g = c.g;
    let mut tell = |from, card| {
        let e = &mut c.all[EVE].e;
        e.cards(from, g, vec![card]);
        let gr = &e.st.groups[&g];
        let name = |p| gr.people.get(&p).map(|p: &Person| p.name.clone());
        (name(tom), name(bob), gr.people.len())
    };
    let before = tell(bob, card(tom, "Fool"));
    let (toms, bobs, _) = before.clone();
    assert_eq!(
        (toms.as_deref(), bobs.as_deref()),
        (Some("Thomas"), Some("Bob"))
    );
    for (from, card) in [
        (bob, card(tom, "Fool")),
        (ann, card(bob, "Fool")),
        (ann, card(tom, " ")),
        (ann, card(eve, "Us")),
        (ann, card(random(), "Nobody")),
    ] {
        assert_eq!(tell(from, card), before);
    }
    assert_eq!(tell(ann, card(tom, "Tom")).0.as_deref(), Some("Tom"));
}

#[tokio::test]
async fn a_bot_that_joins_a_crowd_is_called_by_all() {
    let mut c = crowd("bot").await;
    let roll = |name: &str| crate::commands::BotCommand::new(name, "a throw");
    c.does(TOM, Command::ActAsBot(vec![roll("roll")])).await;
    c.tom_joins().await;
    let tom = c.id(TOM);
    assert_eq!(c.all[EVE].e.st.bots.get(&tom), Some(&vec![roll("roll")]));
    assert!(
        c.state(EVE)
            .unwrap()
            .bot(&tom)
            .is_some_and(|b| !b.reads_all)
    );
    c.says(EVE, "general", "/roll 6").await.unwrap();
    c.says(EVE, "general", "not for you").await.unwrap();
    assert_eq!(c.texts(TOM), ["/roll 6"]);
    // it follows what becomes of the group, and tells of its new commands
    c.does(
        ANN,
        Command::RenameGroup {
            group: c.g,
            name: "Crew".into(),
        },
    )
    .await;
    assert_eq!(c.state(TOM), c.state(ANN));
    let (key, device) = (c.own_key(ANN), c.all[TOM].device());
    assert!(!key.sent_to.contains(&device), "but it has nobody's key");
    c.does(TOM, Command::ActAsBot(vec![roll("flip")])).await;
    assert_eq!(c.all[EVE].e.st.bots.get(&tom), Some(&vec![roll("flip")]));
}

#[tokio::test]
async fn a_change_that_cannot_be_followed_is_asked_for_whole() {
    let mut c = crowd("gap").await;
    let group = c.g;
    let rename = |name: &str| Command::RenameGroup {
        group,
        name: name.into(),
    };
    c.does(ANN, rename("One")).await;
    c.agrees();
    // Eve comes back from long ago
    let state = c.state(EVE).unwrap().clone();
    let mut old = GroupState {
        name: "Old".into(),
        ..state.clone()
    };
    old.admins[0].changes = 1;
    let gr = Group::new(old, c.id(ANN), true);
    c.all[EVE].e.st.groups.insert(group, gr);
    c.does(ANN, rename("Two")).await;
    c.agrees();
    assert!(c.all[EVE].e.asked.contains_key(&(group, c.id(ANN))));
    // once a minute, and only those who are there
    let (ann, bob, tom) = (c.id(ANN), c.id(BOB), c.id(TOM));
    let mut unknown = GroupDelta::between(&state, c.state(ANN).unwrap()).unwrap();
    (unknown.from, unknown.to) = ([9; 32], [8; 32]);
    let e = &mut c.all[EVE].e;
    let mut asks = |from, before: Option<u64>| {
        if let Some(s) = before {
            let at = Instant::now().checked_sub(Duration::from_secs(s)).unwrap();
            e.asked.insert((group, from), at);
        }
        e.st.outbox.clear();
        e.group_delta(from, unknown.clone());
        !e.st.outbox.is_empty()
    };
    assert!(!asks(tom, None) && !asks(ann, None));
    assert!(!asks(ann, Some(50)) && asks(ann, Some(61)));
    assert!(asks(bob, None) && !asks(bob, None));

    // whoever is not there, or runs nothing, is told nothing
    let (eve, tom) = (c.id(EVE), c.id(TOM));
    let ask = DirectContent::WhichGroup { group };
    c.all[ANN].e.direct(tom, 0, ask.clone());
    c.all[BOB].e.direct(eve, 0, ask.clone());
    assert!(c.all[ANN].envelopes().await.is_empty());
    assert!(c.all[BOB].envelopes().await.is_empty());
    // nor is anyone who asks without end
    let mut answers = 0;
    for _ in 0..100 {
        c.all[ANN].e.direct(eve, 0, ask.clone());
        answers += c.all[ANN].envelopes().await.len();
    }
    assert!((1..40).contains(&answers), "{answers}");
}

#[tokio::test]
async fn who_leaves_or_is_removed_reads_nothing_more_with_our_old_key() {
    let mut c = crowd("out").await;
    c.says(BOB, "general", "one").await.unwrap();
    let (group, member) = (c.g, c.id(EVE));
    c.does(ANN, Command::RemoveGroupMember { group, member })
        .await;
    assert!(c.state(EVE).is_none());
    c.says(BOB, "general", "two").await.unwrap();
    // the group has another secret, so nobody needs another key of ours
    assert!(!c.own_key(BOB).sent_to.contains(&member));
    assert_eq!(c.writes_to(BOB), LARGE_GROUP, "for our first key");
    // but once they are back, they have the secret again: another one than
    // that of what was said meanwhile, which their old keys would read
    let secret = c.state(BOB).unwrap().secret;
    let members = vec![member];
    c.does(ANN, Command::AddGroupMembers { group, members })
        .await;
    assert_ne!(c.state(EVE).unwrap().secret, secret);
    c.agrees();
    c.says(BOB, "general", "three").await.unwrap();
    assert_eq!(c.texts(EVE).last(), Some(&"three"));

    // when too many are gone to be told apart, all take new keys
    let gr = c.all[ANN].e.st.groups.get_mut(&group).unwrap();
    let parted = |gr: &mut Group| gr.state.gone = vec![[9; 4]; crate::content::MAX_GONE];
    parted(gr);
    let state = gr.state.clone();
    for who in [BOB, EVE, BOBS_PHONE] {
        c.all[who].e.st.groups.get_mut(&group).unwrap().state = state.clone();
    }
    let gone = c.state(ANN).unwrap().members[LARGE_GROUP];
    let remove = |member| Command::RemoveGroupMember { group, member };
    c.does(ANN, remove(gone)).await;
    assert_eq!(
        (c.state(BOB).unwrap().era, c.state(BOB).unwrap().gone.len()),
        (1, 0)
    );
    assert!(!c.all[BOB].e.st.own_keys.contains_key(&group));

    // who leaves tells who runs the group, who tells the others
    c.does(EVE, Command::LeaveGroup(group)).await;
    assert_eq!(c.members(BOB), [ANN, BOB]);
    assert_eq!(c.writes_to(EVE), 0);
    for who in [BOB, BOBS_PHONE] {
        assert_eq!(c.state(who), c.state(ANN));
    }
}

#[tokio::test]
async fn who_runs_a_crowd_and_leaves_tells_all_of_it() {
    let mut c = crowd("crowd-leave").await;
    let (group, member) = (c.g, c.id(BOB));
    let admin = true;
    let name = Command::SetGroupAdmin {
        group,
        member,
        admin,
    };
    c.does(ANN, name).await;
    c.does(ANN, Command::LeaveGroup(group)).await;
    // those who do not run it hear from her that she gave the role up, and
    // take from the other that she is gone
    for who in [BOB, EVE] {
        assert_eq!(c.members(who), [BOB, EVE]);
        assert_eq!(c.state(who).unwrap().active().count(), 1);
    }
    assert_eq!(c.state(EVE), c.state(BOB));
}

#[tokio::test]
async fn a_crowd_hears_who_is_in_its_voice_rooms() {
    let mut c = crowd("voice").await;
    let g = c.g;
    let there = |c: &Club, who: usize| c.view(who).rooms[0].people.clone();
    c.does(BOB, Command::JoinVoice(g)).await;
    assert_eq!(there(&c, EVE), [c.id(BOB)]);
    c.does(BOB, Command::LeaveCall).await;
    assert!(there(&c, EVE).is_empty());
    // a room that is not for all: the others do not hear of it
    let (name, enter) = ("general".to_string(), only(&[HELPER]));
    let access = Command::SetRoomAccess {
        group: g,
        name,
        enter,
    };
    c.does(ANN, access).await;
    c.does(BOB, Command::JoinVoice(g)).await;
    let in_voice = |who: usize| {
        c.all[who]
            .e
            .st
            .in_voice
            .get(&g)
            .cloned()
            .unwrap_or_default()
    };
    assert!(in_voice(ANN).contains_key(&c.id(BOB)));
    assert!(in_voice(EVE).is_empty());
}

#[tokio::test]
async fn what_an_administrator_we_block_changes_counts() {
    let mut c = crowd("blocked").await;
    let (ann, group) = (c.id(ANN), c.g);
    c.does(EVE, Command::Block(ann)).await;
    c.does(
        ANN,
        Command::RenameGroup {
            group,
            name: "Crew".into(),
        },
    )
    .await;
    c.says(ANN, "general", "hello").await.unwrap();
    assert_eq!(c.state(EVE).unwrap().name, "Crew");
    assert!(c.texts(EVE).is_empty());
}

#[tokio::test]
async fn a_crowd_does_not_see_who_is_online() {
    let mut c = crowd("online").await;
    c.tom_joins().await;
    let people = |c: &Club| c.all[EVE].e.close_people();
    c.all[EVE].e.st.contacts.clear();
    assert!(people(&c).is_empty());
    assert_eq!(c.all[EVE].e.known_people().len(), LARGE_GROUP + 4);
    let gr = c.all[EVE].e.st.groups.get_mut(&c.g).unwrap();
    gr.state.members.truncate(3);
    assert_eq!(people(&c).len(), 3);
}

#[test]
fn names_are_told_as_many_at_once_as_fit() {
    let card = |n: usize| Card {
        id: [n as u8; 32],
        name: "a".repeat(48),
        commands: None,
    };
    let all: Vec<_> = (0..1500).map(card).collect();
    let parts = in_parts(all.clone());
    let sizes: Vec<_> = parts.iter().map(|p| encode(p).unwrap().len()).collect();
    assert_eq!(sizes.len(), 3, "{sizes:?}");
    assert!(sizes.iter().all(|s| *s <= CARDS_AT_ONCE + 8), "{sizes:?}");
    let names = |p: &[Card]| p.iter().map(|c| c.id).collect::<Vec<_>>();
    assert_eq!(names(&parts.concat()), names(&all));
    assert!(in_parts(vec![]).is_empty());
}

#[tokio::test]
async fn whoever_gets_a_key_learns_who_writes_with_it() {
    let picture = |seed| Some(crate::picture::tests::picture(seed));
    let shown = |c: &Club, who: usize, id: usize| {
        let p = c.person(who, id);
        p.and_then(|p| p.picture.as_deref().cloned())
    };
    let mut c = crowd("shown").await;
    c.does(BOB, Command::SetPicture(picture(1))).await;
    c.says(BOB, "general", "one").await.unwrap();
    // who joins later too
    c.tom_joins().await;
    assert_eq!(shown(&c, TOM, BOB), None);
    c.says(BOB, "general", "two").await.unwrap();
    assert_eq!(shown(&c, TOM, BOB), picture(1));
    // in a channel first
    c.give(HELPER, EVE, true).await;
    c.channel("staff", only(&[HELPER]), Access::Everyone).await;
    c.does(EVE, Command::SetPicture(picture(2))).await;
    c.says(EVE, "staff", "hi").await.unwrap();
    assert_eq!(shown(&c, BOB, EVE), picture(2));
    assert_eq!(shown(&c, TOM, EVE), None);
}

#[tokio::test]
async fn what_a_crowd_is_told_goes_once() {
    let mut c = crowd("once").await;
    let conv = c.conv();
    let status = |text: &str| {
        Command::SetStatus(Some(Status {
            text: text.into(),
            until: None,
        }))
    };
    c.all[ANN].e.st.own_keys.clear();
    // how many group messages a command takes
    let mut takes = |who: usize, what: Command| {
        let e = &mut c.all[who].e;
        e.st.outbox.clear();
        e.command(what);
        e.st.outbox.iter().filter(|o| o.to.len() > 1).count()
    };
    let says = |body: &str| Command::SendText {
        conv,
        channel: Some("general".into()),
        body: body.into(),
        reply: None,
    };
    assert_eq!(takes(EVE, status("not heard yet")), 0);
    assert_eq!(takes(ANN, Command::SetDisplayName("Anna".into())), 1);
    assert_eq!(takes(EVE, says("who I am, then this")), 2);
    assert_eq!(takes(EVE, says("this")), 1);
    assert_eq!(takes(EVE, status("away")), 1);

    // the members of a small group are told one by one
    let mut c = Club::new("few").await;
    c.says(EVE, "general", "hi").await.unwrap();
    let e = &mut c.all[EVE].e;
    e.st.outbox.clear();
    e.command(status("away"));
    assert!(!e.st.outbox.is_empty());
    assert!(e.st.outbox.iter().all(|o| o.to.len() == 1));
}

#[tokio::test]
async fn our_devices_are_passed_only_what_they_missed() {
    let mut c = Club::new("passed").await;
    let (g, from, device) = (c.g, c.id(EVE), c.all[EVE].device());
    let bob = &mut c.all[BOB].e;
    let now = bob.st.own_devices.version();
    let mut passes = |knows, content| {
        bob.st.heard.insert(device, knows);
        bob.st.outbox.clear();
        bob.pass_on_group(g, &device, from, &content);
        !bob.st.outbox.is_empty()
    };
    let status = GroupContent::Status(None);
    assert!(passes(now - 1, status.clone()));
    assert!(!passes(now, status), "it got it");
    assert!(!passes(now - 1, GroupContent::Voice(None)), "over soon");
}

#[tokio::test]
async fn a_bot_in_a_crowd_does_not_have_its_voice_rooms_told_one_by_one() {
    let mut c = crowd("voice-bot").await;
    let gr = c.all[BOB].e.st.groups.get_mut(&c.g).unwrap();
    let id = *gr.state.members.last().unwrap();
    gr.state.bots.push(crate::rights::BotAccess {
        id,
        reads_all: true,
    });
    let one_by_one = |c: &Club| {
        let mut waiting = c.all[BOB].e.st.pending_plain.values().flatten();
        waiting.any(|p| matches!(p.content, DirectContent::VoicePresence { .. }))
    };
    c.does(BOB, Command::JoinVoice(c.g)).await;
    assert_eq!(c.view(EVE).rooms[0].people, [c.id(BOB)]);
    assert!(!one_by_one(&c));
}

#[tokio::test]
async fn only_who_runs_a_crowd_says_who_is_in_it() {
    let mut c = crowd("cards").await;
    let g = c.g;
    let roll = vec![crate::commands::BotCommand {
        name: "roll".into(),
        about: "a throw".into(),
        options: Vec::new(),
    }];
    c.does(TOM, Command::ActAsBot(roll.clone())).await;
    c.tom_joins().await;
    let (eve, tom) = (c.id(EVE), c.id(TOM));
    // someone new learns who is there, and what the bots do
    let e = &mut c.all[EVE].e.st;
    e.bots.clear();
    e.groups.get_mut(&g).unwrap().people.clear();
    c.all[ANN].e.pass_card(eve, g, true, false);
    c.carry().await;
    assert_eq!(c.name(EVE, TOM), TOMS);
    assert_eq!(c.all[EVE].e.st.bots.get(&tom), Some(&roll));

    // the group hears of a new name, unless they change without end
    let passes = |c: &mut Club, who: usize, changed| {
        let e = &mut c.all[who].e;
        e.newcomers.clear();
        e.pass_card(eve, g, false, changed);
        !e.newcomers.is_empty()
    };
    assert!(passes(&mut c, ANN, true));
    assert!(!passes(&mut c, ANN, false));
    assert!(!passes(&mut c, BOB, true), "who does not run it");
    let passed = (0..100).filter(|_| passes(&mut c, ANN, true)).count();
    assert!(passed < 40, "{passed}");

    // who let us in may run it no more
    let bob = c.id(BOB);
    c.all[EVE].e.st.groups.get_mut(&g).unwrap().by = bob;
    c.does(EVE, Command::SetDisplayName("Evelyn".into())).await;
    assert_eq!(c.name(ANN, EVE), "Evelyn");
}

#[tokio::test]
async fn a_small_group_is_not_told_names_as_a_crowd_is() {
    let mut c = Club::new("small").await;
    let (g, eve) = (c.g, c.id(EVE));
    c.does(EVE, Command::SetDisplayName("Eve".into())).await;
    c.all[ANN].e.pass_card(eve, g, true, true);
    assert!(c.all[ANN].e.newcomers.is_empty());
    let e = &mut c.all[EVE].e;
    e.st.outbox.clear();
    e.command(Command::SendText {
        conv: ConvId::Group(g),
        channel: Some("general".into()),
        body: "hi".into(),
        reply: None,
    });
    assert_eq!(e.st.outbox.iter().filter(|o| o.to.len() > 1).count(), 1);
}
