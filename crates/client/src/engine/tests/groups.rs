//! Tests of groups: what their members may change, and who leaves.

use super::*;
use crate::delta::GroupDelta;
use crate::group::GroupEdit;

#[tokio::test]
async fn a_group_state_that_makes_no_sense_is_refused_or_repaired() {
    let mut b = Bench::new("state");
    let mut state = group(&b);
    let refused: [fn(&mut GroupState); 5] = [
        |s| s.admins[0].changes = now_millis() + 25 * 3600 * 1000,
        |s| s.channels = vec![" ".into()],
        |s| s.members.retain(|m| *m != *PEER),
        |s| s.admins[0].active = false,
        |s| s.admins.push(s.admins[0].clone()),
    ];
    for change in refused {
        let mut state = state.clone();
        change(&mut state);
        b.e.direct(*PEER, 0, DirectContent::GroupState(state.clone()));
        assert!(b.e.st.groups.is_empty(), "{state:?}");
    }
    state.admins[0].changes = now_millis();
    state.picture = Some(Arc::new(vec![0; 9]));
    state.members.extend([*OTHER, *PEER]);
    b.e.direct(*PEER, 0, DirectContent::GroupState(state));
    assert_eq!(members(&b), [*PEER, *OTHER, b.e.me()], "each once");
    assert_eq!(b.state().picture, None, "not a picture");
}

#[tokio::test]
async fn an_administrator_who_leaves_another_names_nobody() {
    let mut b = Bench::new("other-admin");
    let group = b.join_group(true);
    let (member, admin) = (*OTHER, true);
    b.e.command(Command::SetGroupAdmin {
        group,
        member,
        admin,
    });
    b.waiting(*PEER);
    b.e.command(Command::LeaveGroup(group));
    // gives the role up, and says so before anything else
    let told = b.waiting(*PEER);
    let [
        DirectContent::GroupChanged(delta),
        DirectContent::GroupLeave { .. },
    ] = &told[..]
    else {
        panic!("{told:?}");
    };
    let active = delta.admins.iter().filter(|a| a.active);
    assert_eq!(active.map(|a| a.id).collect::<Vec<_>>(), [*OTHER]);
}

#[tokio::test]
async fn the_last_administrator_who_leaves_names_another() {
    let mut b = Bench::new("last-admin");
    let me = b.e.me();
    let group = b.join_group(true);
    let before = b.state().clone();
    b.e.command(Command::LeaveGroup(group));
    let told = b.waiting(*PEER);
    let [
        DirectContent::GroupChanged(delta),
        DirectContent::GroupLeave { .. },
    ] = &told[..]
    else {
        panic!("{told:?}");
    };
    let s = delta.clone().apply(&before).unwrap();
    assert_eq!(s.active().collect::<Vec<_>>(), [&*PEER]);
    assert!(s.members.contains(&me), "the others take us off");
    assert!(b.e.st.groups.is_empty());
    b.waiting(*OTHER);
}

#[tokio::test]
async fn who_gives_the_role_up_and_leaves_is_taken_off() {
    let mut b = Bench::new("admin-leaves");
    let me = b.e.me();
    let mut state = group_of(&b, *PEER);
    state.set_admin(me, true);
    for steps_down in [false, true] {
        let gr = Group::new(state.clone(), *PEER, true);
        b.e.st.groups.insert(*GROUP, gr);
        if steps_down {
            let mut theirs = Group::new(state.clone(), *PEER, true);
            let (member, on) = (*PEER, false);
            assert!(theirs.edit(&PEER, GroupEdit::Admin { member, on }));
            let delta = GroupDelta::between(&state, &theirs.state).unwrap();
            b.e.direct(*PEER, 0, DirectContent::GroupChanged(delta));
        }
        b.waiting(*OTHER);
        let group = *GROUP;
        b.e.direct(*PEER, 0, DirectContent::GroupLeave { group });
        // nobody says for an administrator that they left
        assert_eq!(members(&b).contains(&PEER), !steps_down);
        assert_eq!(b.state().rank(&PEER).is_some(), !steps_down);
        assert_eq!(b.state().secret != *SECRET, steps_down, "ours to renew");
        assert_eq!(b.waiting(*OTHER).len(), usize::from(steps_down));
    }
}

#[tokio::test]
async fn what_someone_named_before_did_is_taken_from_them_alone() {
    let mut b = Bench::new("earlier");
    let me = b.e.me();
    let mut state = group_of(&b, *PEER);
    state.set_admin(*OTHER, true);
    b.e.st
        .groups
        .insert(*GROUP, Group::new(state.clone(), *PEER, true));
    let asked = |b: &mut Bench, whom| {
        let told = b.waiting(whom);
        told.iter()
            .filter(|c| matches!(c, DirectContent::WhichGroup { .. }))
            .count()
    };
    // the other one tells that the first left the role, and changed the
    // group: nothing of it is taken
    let mut theirs = state.clone();
    theirs.admins[0].changes += 5;
    theirs.admins[0].active = false;
    theirs.admins[1].changes += 1;
    theirs.name = "theirs".into();
    b.e.direct(*OTHER, 0, DirectContent::GroupState(theirs.clone()));
    assert_eq!(*b.state(), state);
    assert_eq!((asked(&mut b, *PEER), asked(&mut b, *OTHER)), (1, 0));
    // nor once more, and the first is not asked again so soon
    theirs.admins[1].changes += 1;
    b.e.direct(*OTHER, 0, DirectContent::GroupState(theirs));
    assert_eq!(*b.state(), state);
    assert_eq!(asked(&mut b, *PEER), 0);

    // the first takes the role from the other, who changed the group
    // meanwhile, and says that the first did too: the first is heard
    let mut first = Group::new(state.clone(), *PEER, true);
    let (member, on) = (*OTHER, false);
    assert!(first.edit(&PEER, GroupEdit::Admin { member, on }));
    let mut other = state.clone();
    other.admins[0] = first.state.admins[0].clone();
    other.admins[1].changes += 9;
    other.name = "other".into();
    b.e.direct(*OTHER, 0, DirectContent::GroupState(other));
    assert_eq!(*b.state(), state);
    b.e.direct(*PEER, 0, DirectContent::GroupState(first.state.clone()));
    assert_eq!(*b.state(), first.state);
    assert!(members(&b).contains(&me) && b.state().rank(&OTHER).is_none());

    // a change made from one of the first, which comes before it, is taken
    // once the first told theirs
    let gr = Group::new(state.clone(), *PEER, true);
    b.e.st.groups.insert(*GROUP, gr);
    let mut first = Group::new(state.clone(), *PEER, true);
    assert!(first.edit(&PEER, GroupEdit::Rename("first".into())));
    let mut other = first.clone();
    assert!(other.edit(&OTHER, GroupEdit::Rename("then".into())));
    b.e.direct(*OTHER, 0, DirectContent::GroupState(other.state.clone()));
    assert_eq!(b.state().name, "team");
    b.e.direct(*PEER, 0, DirectContent::GroupState(first.state));
    assert_eq!(*b.state(), other.state);
}

#[tokio::test]
async fn a_group_holds_each_member_once_and_no_more_than_it_may() {
    let mut b = Bench::new("create");
    let me = b.e.me();
    let crowd = || (0..MAX_MEMBERS).map(|_| random()).collect::<Vec<_>>();
    let create = |b: &mut Bench, members| {
        b.e.st.groups.clear();
        let name = String::new();
        b.e.command(Command::CreateGroup { name, members });
        let gr = b.e.st.groups.values().next().unwrap();
        (gr.state.id, gr.state.members.clone())
    };
    let (_, members) = create(&mut b, crowd());
    assert_eq!(members.len(), MAX_MEMBERS);
    let (group, members) = create(&mut b, vec![me, *PEER, *PEER]);
    assert_eq!(members, [me, *PEER]);
    let add = |members| Command::AddGroupMembers { group, members };
    b.e.command(add(vec![*PEER, *OTHER, *OTHER]));
    let state = &b.e.st.groups[&group].state;
    assert_eq!(state.members, [me, *PEER, *OTHER]);
    assert_eq!(state.changes_of(&me), 2);
    b.e.command(add(crowd()));
    let state = &b.e.st.groups[&group].state;
    assert_eq!(state.members.len(), MAX_MEMBERS);
}

#[tokio::test]
async fn only_an_administrator_changes_a_group() {
    let mut b = Bench::new("rights");
    let me = b.e.me();
    let group = b.join_group(false);
    let before = b.state().clone();
    for command in [
        Command::AddGroupMembers {
            group,
            members: vec![random()],
        },
        Command::RemoveGroupMember {
            group,
            member: *OTHER,
        },
        Command::SetGroupAdmin {
            group,
            member: me,
            admin: true,
        },
        Command::SetGroupLink { group, on: true },
        Command::SetGroupPicture {
            group,
            picture: None,
        },
        Command::AddChannel {
            group,
            name: "new".into(),
        },
        Command::RemoveChannel {
            group,
            name: "general".into(),
        },
        Command::RenameGroup {
            group,
            name: "new".into(),
        },
    ] {
        b.e.command(command);
        assert!(failed(&b.told()));
        assert_eq!(*b.state(), before);
    }
    b.join_group(true);
    b.e.command(Command::RemoveGroupMember { group, member: me });
    assert!(failed(&b.told()), "an admin leaves, and is not removed");
    assert!(b.state().members.contains(&me));
    b.e.command(Command::SetGroupAdmin {
        group,
        member: *PEER,
        admin: true,
    });
    let admins: Vec<_> = b.state().active().copied().collect();
    assert_eq!((admins, b.our_changes()), (vec![me, *PEER], 2));
    assert_eq!(b.e.group_view(&group).unwrap().admins, [me, *PEER]);
}

#[tokio::test]
async fn a_removed_member_is_told_and_the_secret_changes() {
    let mut b = Bench::new("removed");
    let me = b.e.me();
    let group = b.join_group(true);
    let before = b.state().clone();
    b.e.command(Command::RemoveGroupMember {
        group,
        member: *PEER,
    });
    assert_eq!(b.our_changes(), 2);
    assert_ne!(b.state().secret, before.secret);
    let told = b.waiting(*PEER);
    let [DirectContent::GroupState(state)] = &told[..] else {
        panic!("{told:?}");
    };
    assert_eq!((&state.members[..], state.secret), (&[me][..], [0; 32]));
    let told = b.waiting(*OTHER);
    let [DirectContent::GroupChanged(delta)] = &told[..] else {
        panic!("{told:?}");
    };
    assert_eq!(delta.clone().apply(&before).as_ref(), Some(b.state()));
}

#[tokio::test]
async fn who_leaves_our_group_does_not_get_its_new_secret() {
    let mut b = Bench::new("left");
    for ours in [false, true] {
        let group = b.join_group(ours);
        let before = b.state().clone();
        let leaver = *OTHER;
        b.e.direct(random(), 0, DirectContent::GroupLeave { group });
        assert_eq!(*b.state(), before, "not a member");
        b.e.direct(leaver, 0, DirectContent::GroupLeave { group });
        assert!(!b.state().members.contains(&leaver));
        let before_us = before.changes_of(&b.e.me());
        assert_eq!(b.our_changes(), before_us + u64::from(ours));
        assert_eq!(b.state().secret != before.secret, ours);
        assert_eq!(b.waiting(*PEER).len(), usize::from(ours));
        assert!(b.waiting(leaver).is_empty());
    }
}

#[tokio::test]
async fn a_group_has_at_most_so_many_channels_each_once() {
    let mut b = Bench::new("channels");
    let group = b.join_group(true);
    let add = |b: &mut Bench, name: &str| {
        let name = name.into();
        b.e.command(Command::AddChannel { group, name });
        b.state().channels.len()
    };
    assert_eq!(add(&mut b, "New Room"), 2);
    assert_eq!(b.state().channels[1], "new-room".into());
    assert_eq!(b.our_changes(), 2);
    assert_eq!(add(&mut b, "new room"), 2);
    assert_eq!(add(&mut b, " "), 2);
    for n in 3..=MAX_CHANNELS {
        assert_eq!(add(&mut b, &n.to_string()), n);
    }
    assert_eq!(add(&mut b, "one more"), MAX_CHANNELS);
}

#[tokio::test]
async fn changing_nothing_in_a_group_is_told_to_nobody() {
    let mut b = Bench::new("nothing");
    let group = b.join_group(true);
    let (before, me) = (b.state().clone(), b.e.me());
    let name = |s: &str| s.to_string();
    for command in [
        Command::RenameGroup {
            group,
            name: name(" "),
        },
        Command::RenameGroup {
            group,
            name: before.name.clone(),
        },
        Command::AddGroupMembers {
            group,
            members: vec![*PEER, me],
        },
        Command::SetGroupAdmin {
            group,
            member: me,
            admin: false,
        },
        Command::SetGroupAdmin {
            group,
            member: random(),
            admin: true,
        },
        Command::RemoveChannel {
            group,
            name: name("general"),
        },
    ] {
        b.e.command(command);
        assert_eq!(*b.state(), before);
    }
    assert!(b.waiting(*PEER).is_empty());
    let name = name("Crew");
    b.e.command(Command::RenameGroup { group, name });
    assert_eq!((&b.state().name[..], b.our_changes()), ("Crew", 2));
    assert_eq!(b.waiting(*PEER).len(), 1);
}

#[tokio::test]
async fn a_channel_goes_with_its_messages() {
    for ours in [true, false] {
        let mut b = Bench::new("channel-gone");
        let group = b.join_group(ours);
        let conv = ConvId::Group(group);
        let mut state = b.state().clone();
        state.channels.push("side".into());
        b.e.st.groups.get_mut(&group).unwrap().state = state.clone();
        for channel in ["general", "side"] {
            b.e.command(Command::SendText {
                conv,
                channel: Some(channel.into()),
                body: channel.into(),
                reply: None,
            });
        }
        let name = || "side".to_string();
        for gone in ["none", "side"] {
            if ours {
                let name = gone.into();
                b.e.command(Command::RemoveChannel { group, name });
            } else {
                state.admins[0].changes += 1;
                state.channels.retain(|c| c.name != gone);
                b.e.direct(*PEER, 0, DirectContent::GroupState(state.clone()));
            }
            let left = b.e.st.history[&conv].iter().map(|m| m.body.clone());
            let mut there = vec!["general".to_string()];
            there.extend((gone == "none").then(name));
            assert_eq!(left.collect::<Vec<_>>(), there);
            let there: Vec<_> = there.iter().map(|c| Channel::from(&c[..])).collect();
            assert_eq!(b.state().channels, there);
        }
    }
}

#[tokio::test]
async fn a_group_left_is_forgotten_and_the_others_kept() {
    let mut b = Bench::new("forget");
    let group = b.join_group(false);
    let mut key = OwnSenderKey::generate();
    for g in [group, [2; 16]] {
        b.e.group_message(b.sealed_by(&mut key, g, *PEER, &[]), 0);
    }
    b.e.command(Command::StartCall(*PEER));
    b.waiting(*PEER);
    b.e.command(Command::LeaveGroup(group));
    assert!(b.e.call.is_some(), "a call of its own");
    let told = b.waiting(*PEER);
    assert!(matches!(told[..], [DirectContent::GroupLeave { group: g }] if g == group));
    let left: Vec<_> =
        b.e.st
            .pending_group
            .iter()
            .map(|p| p.msg.message.group)
            .collect();
    assert_eq!(left, [[2; 16]]);
    assert!(b.e.st.groups.is_empty());

    b.join_group(false);
    b.e.command(Command::JoinVoice(group));
    b.e.command(Command::LeaveGroup(group));
    assert!(b.e.call.is_none(), "its voice channel");
}
