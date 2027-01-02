//! Tests of calls: who is in one, its keys, and what ends it.

use super::*;

#[tokio::test]
async fn who_leaves_a_group_leaves_its_voice_channel() {
    let mut b = Bench::new("ghost");
    let (group_id, me) = (*GROUP, b.e.me());
    let leave = DirectContent::GroupLeave { group: group_id };
    // removed by the admin, by us as the admin, or gone on their own
    for how in 0..3 {
        b.e.st.groups.clear();
        let mut state = group(&b);
        b.e.direct(*PEER, 0, DirectContent::GroupState(state.clone()));
        b.e.direct(
            *OTHER,
            0,
            DirectContent::VoicePresence {
                group: group_id,
                room: Some("general".into()),
            },
        );
        assert!(b.e.st.in_voice[&group_id].contains_key(&*OTHER));
        state.admins[0].changes = 2;
        match how {
            0 => {
                state.members.remove(1);
                b.e.direct(*PEER, 0, DirectContent::GroupState(state));
            }
            1 => {
                state.set_admin(me, true);
                b.e.direct(*PEER, 0, DirectContent::GroupState(state));
                b.e.command(Command::RemoveGroupMember {
                    group: group_id,
                    member: *OTHER,
                });
            }
            _ => b.e.direct(*OTHER, 0, leave.clone()),
        }
        assert_eq!(members(&b), [*PEER, me]);
        assert!(b.e.st.in_voice[&group_id].is_empty(), "case {how}");
    }
}

#[tokio::test]
async fn a_call_nobody_answers_ends() {
    let mut b = Bench::new("no-answer");
    let long_ago = Instant::now().checked_sub(RING_TIMEOUT).unwrap();
    let call = [1; 32];
    b.e.ensure_contact(*PEER, true);
    b.e.direct(*PEER, now_millis(), DirectContent::CallInvite { call });
    b.e.command(Command::StartCall(*PEER));
    b.told();
    b.e.maintenance(now_millis());
    assert!(b.told().is_empty(), "they still ring");
    b.e.ringing.get_mut(&call).unwrap().1 = long_ago;
    b.e.call.as_mut().unwrap().started = long_ago;
    b.e.maintenance(now_millis());
    let told = b.told();
    assert!(noticed(
        &told,
        "No answer. They may be away, or not be taking calls."
    ));
    let cancelled = |e: &Event| matches!(e, Event::IncomingCallCancelled { call: c } if *c == call);
    assert!(told.iter().any(cancelled));
    assert!(b.e.call.is_none() && b.e.ringing.is_empty());

    b.e.command(Command::StartCall(*PEER));
    b.e.call.as_mut().unwrap().started = long_ago;
    b.in_room(&[*PEER]);
    b.e.maintenance(now_millis());
    assert!(b.e.call.is_some(), "answered");
}

#[tokio::test]
async fn a_full_voice_channel_ends_the_call() {
    let mut b = Bench::new("full");
    b.e.command(Command::StartCall(*PEER));
    b.told();
    let code = ErrorCode::BadRequest;
    b.e.server_msg(ServerMsg::Error { req: 0, code });
    assert!(b.e.call.is_some() && b.told().is_empty());
    let code = ErrorCode::RoomFull;
    b.e.server_msg(ServerMsg::Error { req: 0, code });
    assert!(b.e.call.is_none() && failed(&b.told()));
}

#[tokio::test]
async fn a_voice_channel_is_joined_once_and_left_aloud() {
    let mut b = Bench::new("channel");
    let me = b.e.me();
    let g = b.join_group(false);
    let presence = |b: &mut Bench| -> Vec<bool> {
        b.waiting(*PEER)
            .iter()
            .filter_map(|c| match c {
                DirectContent::VoicePresence { room, .. } => Some(room.is_some()),
                _ => None,
            })
            .collect()
    };
    b.e.command(Command::JoinVoice(g));
    assert_eq!(b.e.call.as_ref().unwrap().allowed, [*PEER, *OTHER].into());
    assert!(b.e.st.in_voice[&g].contains_key(&me));
    assert_eq!(presence(&mut b), [true]);
    b.e.command(Command::JoinVoice(g));
    assert_eq!(presence(&mut b), [false; 0], "already there");
    b.in_room(&[*PEER]);
    b.in_room(&[]);
    assert!(b.e.call.is_some(), "alone, but still there");
    b.waiting(*PEER);
    b.e.command(Command::LeaveCall);
    assert_eq!(presence(&mut b), [false]);
    assert!(!b.e.st.in_voice[&g].contains_key(&me));
    b.e.st.groups.get_mut(&g).unwrap().state.secret = random();
    b.e.command(Command::StartCall(*PEER));
    b.e.command(Command::JoinVoice(g));
    assert_eq!(b.e.call.as_ref().unwrap().conv, ConvId::Group(g));
}

#[tokio::test]
async fn who_comes_or_goes_in_a_call_changes_our_media_key() {
    let mut b = Bench::new("media-keys");
    let me = b.e.me();
    b.e.command(Command::StartCall(*PEER));
    b.waiting(*PEER);
    let keys = |b: &mut Bench| -> Vec<u32> {
        b.waiting(*PEER)
            .iter()
            .filter_map(|c| match c {
                DirectContent::CallKey { epoch, .. } => Some(*epoch),
                _ => None,
            })
            .collect()
    };
    let names = b.names(&[*PEER]);
    b.e.room_peers([0; 16], names);
    let room = b.e.call.as_ref().unwrap().room;
    b.e.room_peers(room, vec![*PEER]);
    b.in_room(&[me, *OTHER]);
    assert_eq!(b.e.call.as_ref().unwrap().phase, CallPhase::Outgoing);
    assert!(b.waiting(*OTHER).is_empty(), "added by the relay");
    b.in_room(&[me, *PEER]);
    assert_eq!(keys(&mut b), [2]);
    assert_eq!(b.e.call.as_ref().unwrap().phase, CallPhase::Active);
    b.in_room(&[*PEER, *PEER]);
    assert_eq!(keys(&mut b), [0; 0], "nobody new");
    b.told();
    b.in_room(&[]);
    assert!(noticed(&b.told(), "Call ended."));
    assert!(b.e.call.is_none());
    assert!(b.waiting(*PEER).is_empty(), "nothing to cancel");
}

#[tokio::test]
#[cfg(native_audio)]
async fn who_joins_or_leaves_a_voice_room_is_heard() {
    let mut b = Bench::new("sound-room");
    let g = b.join_group(true);
    b.e.command(Command::JoinVoice(g));
    let audio = AudioEngine::without_devices(b.e.events.clone(), b.e.internal_tx.clone());
    b.e.call.as_mut().unwrap().audio = Some(audio);
    b.in_room(&[*PEER, *OTHER]);
    assert_eq!(b.e.notes.sound, Some(Sound::Joined));
    b.in_room(&[*PEER]);
    assert_eq!(b.e.notes.sound, Some(Sound::Left));
}

#[tokio::test]
async fn each_participant_gets_a_proof_of_its_own() {
    let mut b = Bench::new("proofs");
    let g = b.join_group(true);
    b.e.command(Command::JoinVoice(g));
    for id in [*PEER, *OTHER] {
        b.waiting(id);
    }
    let keys = |b: &mut Bench, ids: &[IdentityKey]| -> Vec<_> {
        b.in_room(ids);
        let sent = ids.iter().flat_map(|id| b.waiting(*id));
        sent.filter_map(|c| match c {
            DirectContent::CallKey { key, .. } => Some(key),
            _ => None,
        })
        .collect()
    };
    let alone = keys(&mut b, &[*PEER]);
    assert!(alone[0].proof.is_none(), "a single other");
    let both = keys(&mut b, &[*PEER, *OTHER]);
    assert_eq!(both[0].secret, both[1].secret);
    assert_ne!(both[0].secret, alone[0].secret);
    let [a, c] = [0, 1].map(|i| both[i].proof.clone().unwrap());
    assert_eq!((a.of, c.of, a.place + c.place), (2, 2, 1));
    assert_ne!(a.key, c.key);
}

#[tokio::test]
async fn a_call_holds_no_more_than_a_room() {
    let mut b = Bench::new("crowd");
    b.e.command(Command::StartCall(*PEER));
    let crowd: Vec<IdentityKey> = (0..=MAX_PROOFS).map(|_| random()).collect();
    b.e.call.as_mut().unwrap().allowed = crowd.iter().copied().collect();
    b.in_room(&crowd);
    let c = b.e.call.as_ref().unwrap();
    assert_eq!(c.in_room.len(), MAX_PROOFS);
}

#[tokio::test]
async fn a_call_stays_in_its_room_across_connections() {
    let mut b = Bench::new("rejoin");
    let me = b.e.me();
    b.e.anon_event(connected());
    assert!(b.sent().await.is_empty(), "no call");
    b.e.command(Command::StartCall(*PEER));
    let c = b.e.call.as_ref().unwrap();
    let (id, room, seat) = (c.id, c.room, c.seat);
    for _ in 0..2 {
        let joined: Vec<_> = b.sent().await;
        let joined = joined.iter().find_map(|m| match m {
            ClientMsg::JoinRoom { room, member, seat } => Some((*room, *member, *seat)),
            _ => None,
        });
        let (r, member, s) = joined.expect("not joined");
        assert_eq!((r, s), (room, seat));
        assert!(calls::is_member(&id, &member, &me));
        assert_ne!(room[..], id[..16], "the relay must not learn the id");
        b.e.anon_event(offline());
        b.e.anon_event(connected());
    }
    while b.out.try_recv().is_ok_and(|m| {
        let of_a_call = matches!(m, ClientMsg::JoinRoom { .. } | ClientMsg::LeaveRoom);
        assert!(!of_a_call, "signed in");
        true
    }) {}
}

#[tokio::test]
async fn each_group_has_its_calls_which_change_with_its_secret() {
    let g = group(&Bench::new("group-call"));
    let call = group_call(&g, "general");
    assert_eq!(call, group_call(&g, "general"));
    assert_ne!(call, group_call(&g, "games"));
    let (id, secret) = (random(), random());
    assert_ne!(call, group_call(&GroupState { id, ..g.clone() }, "general"));
    assert_ne!(call, group_call(&GroupState { secret, ..g }, "general"));
}

#[tokio::test]
async fn push_to_talk_opens_the_microphone_while_the_key_is_held() {
    let mut b = Bench::new("talk");
    let muted = |b: &Bench| b.e.media.muted.load(Ordering::Relaxed);
    let mut key = PushToTalk {
        on: true,
        ..PushToTalk::default()
    };
    b.e.command(Command::SetPushToTalk(key.clone()));
    assert_eq!(b.e.snapshot().push_to_talk, key);
    assert!(!muted(&b), "a voice message is still recorded");
    b.e.command(Command::StartCall(*PEER));
    assert!(muted(&b));
    b.e.command(Command::Talk(false));
    assert!(muted(&b), "it was not held");
    b.e.command(Command::Talk(true));
    assert!(!muted(&b));
    b.e.command(Command::SetMuted(true));
    assert!(muted(&b), "muted all the same");
    b.e.command(Command::SetMuted(false));
    b.e.command(Command::Talk(false));
    assert!(matches!(b.e.talk, Talk::Released(_)));
    b.e.talk_ends();
    assert!(!muted(&b), "the end of the word");
    b.e.talk = Talk::Released(Instant::now().checked_sub(TALK_TAIL).unwrap());
    b.e.talk_ends();
    assert!(muted(&b));
    key.on = false;
    b.e.command(Command::SetPushToTalk(key));
    assert!(!muted(&b));
    b.e.command(Command::SetMuted(true));
    b.e.command(Command::LeaveCall);
    assert!(!muted(&b));
}

#[tokio::test]
async fn a_call_given_up_stops_ringing_there() {
    let mut b = Bench::new("give-up");
    b.e.command(Command::StartCall(*PEER));
    b.e.command(Command::LeaveCall);
    let sent = b.waiting(*PEER);
    use DirectContent::{CallCancel, CallInvite};
    assert!(matches!(
        sent[..],
        [CallInvite { call: a }, CallCancel { call: b }] if a == b
    ));
}

/// The key someone gives us for a call, and what they send with it.
fn given(who: &IdentityKey, call: CallId, epoch: u32) -> (DirectContent, Vec<u8>) {
    let (own, mut packet) = (OwnKey::new(1), Vec::new());
    MediaSender::new(who, epoch, &own).seal(b"voice", &mut packet);
    let key = own.given_to(0);
    (DirectContent::CallKey { call, epoch, key }, packet)
}

/// The last thing told of the call.
fn call_told(b: &mut Bench) -> Option<CallView> {
    let mut calls = b.told().into_iter().filter_map(|e| match e {
        Event::Call(c) => Some(c),
        _ => None,
    });
    calls.next_back().flatten()
}

#[tokio::test]
async fn a_media_key_counts_only_from_who_we_call() {
    let mut b = Bench::new("call-key");
    b.e.command(Command::StartCall(*PEER));
    b.in_room(&[*PEER]);
    let call = b.e.call.as_ref().unwrap().id;
    let c = call_told(&mut b).unwrap();
    assert_eq!((c.participants, c.connecting), (vec![*PEER], vec![*PEER]));
    b.e.direct(*OTHER, 0, given(&OTHER, call, 1).0);
    b.e.direct(*PEER, 0, given(&PEER, [0; 32], 1).0);
    assert!(b.told().is_empty() && b.e.call.as_ref().unwrap().early.is_empty());
    b.e.direct(*PEER, 0, given(&PEER, call, 1).0);
    let c = call_told(&mut b).unwrap();
    assert!(c.phase == CallPhase::Active && c.connected(&PEER));
    assert_eq!((c.participants, c.connecting), (vec![*PEER], vec![]));
    b.e.direct(*PEER, 0, given(&PEER, call, 2).0);
    assert!(b.told().is_empty(), "they are shown already");
}

#[tokio::test]
async fn who_gets_our_key_is_shown_even_if_they_keep_theirs() {
    let mut b = Bench::new("listener");
    let g = b.join_group(false);
    let me = b.e.me();
    b.e.command(Command::JoinVoice(g));
    b.told();
    // they are in the room, and say nothing of it
    b.in_room(&[*OTHER]);
    let sent = b.waiting(*OTHER);
    let key = |c: &DirectContent| matches!(c, DirectContent::CallKey { .. });
    assert!(sent.iter().any(key), "they can hear us");
    let told = b.told();
    let group = told.iter().rev().find_map(|e| match e {
        Event::Group(g) => Some(g.talking().copied().collect::<BTreeSet<_>>()),
        _ => None,
    });
    assert_eq!(group, Some([me, *OTHER].into()));
    let shown = told.iter().rev().find_map(|e| match e {
        Event::Call(c) => c.clone(),
        _ => None,
    });
    let shown = shown.unwrap();
    assert_eq!(shown.participants, [*OTHER]);
    assert!(!shown.connected(&OTHER) && !shown.connected(&PEER));
    // only the call we are in says so
    b.e.command(Command::StartCall(*PEER));
    b.in_room(&[*PEER]);
    assert!(b.e.group_view(&g).unwrap().rooms[0].people.is_empty());
}

#[tokio::test]
async fn a_key_waits_for_its_owner_to_be_in_the_room() {
    let mut b = Bench::new("early");
    let g = b.join_group(false);
    b.e.command(Command::JoinVoice(g));
    let call = b.e.call.as_ref().unwrap().id;
    b.told();
    let opens = |b: &Bench, p: &[u8]| b.e.media.receiver.lock().open(p).is_ok();
    let (key, packet) = given(&PEER, call, 1);
    b.e.direct(*PEER, 0, key);
    assert!(b.told().is_empty(), "not shown while they are not there");
    assert!(!opens(&b, &packet));
    // the relay may say it later than they do
    b.in_room(&[*PEER]);
    assert!(call_told(&mut b).unwrap().connected(&PEER));
    assert!(opens(&b, &packet));

    // not for ever
    let long_ago = Instant::now().checked_sub(EARLY_KEY_KEPT).unwrap();
    for (since, kept) in [(Instant::now(), true), (long_ago, false)] {
        b.in_room(&[]);
        b.e.direct(*PEER, 0, given(&PEER, call, 1).0);
        let early = &mut b.e.call.as_mut().unwrap().early;
        early.get_mut(&*PEER).unwrap().0 = since;
        b.e.forget_old_keys();
        b.in_room(&[*PEER]);
        assert_eq!(call_told(&mut b).unwrap().connected(&PEER), kept);
    }

    // nor from who is blocked meanwhile
    b.e.direct(*OTHER, 0, given(&OTHER, call, 1).0);
    b.e.block(*OTHER);
    assert!(b.e.call.as_ref().unwrap().early.is_empty());
}

#[tokio::test]
async fn an_old_key_is_soon_forgotten() {
    let mut b = Bench::new("old-key");
    b.e.command(Command::StartCall(*PEER));
    b.in_room(&[*PEER]);
    let call = b.e.call.as_ref().unwrap().id;
    let [(first, late), (second, now)] = [1, 2].map(|epoch| given(&PEER, call, epoch));
    b.e.direct(*PEER, 0, first);
    b.e.direct(*PEER, 0, second);
    let aged = |b: &mut Bench, age: Duration| {
        let current = &mut b.e.call.as_mut().unwrap().current;
        current.get_mut(&*PEER).unwrap().0 = Instant::now().checked_sub(age).unwrap();
        b.e.forget_old_keys();
    };
    let why = |b: &Bench, p: &[u8]| b.e.media.receiver.lock().open(p).err();
    aged(&mut b, OLD_KEY_KEPT / 2);
    // what was still on its way is heard, here a copy of it
    let mut bad = late.clone();
    *bad.last_mut().unwrap() ^= 1;
    assert!(!matches!(why(&b, &bad), Some(CryptoError::NoSession)));
    aged(&mut b, OLD_KEY_KEPT);
    assert!(matches!(why(&b, &late), Some(CryptoError::NoSession)));
    assert!(why(&b, &now).is_none());
    assert!(b.e.call.as_ref().unwrap().current.is_empty());
}

#[tokio::test]
async fn who_is_back_in_the_room_gives_their_key_again() {
    let mut b = Bench::new("back");
    let g = b.join_group(false);
    b.e.command(Command::JoinVoice(g));
    b.in_room(&[*PEER]);
    let keys = |b: &mut Bench| {
        let key = |c: &DirectContent| matches!(c, DirectContent::CallKey { .. });
        b.waiting(*PEER).iter().filter(|c| key(c)).count()
    };
    assert_eq!(keys(&mut b), 1);
    b.e.anon_event(offline());
    b.e.anon_event(connected());
    // they saw us leave, and forgot our key
    b.in_room(&[*PEER]);
    assert_eq!(keys(&mut b), 1);
    b.in_room(&[*PEER]);
    assert_eq!(keys(&mut b), 0, "once");
}

#[tokio::test]
async fn who_restarts_before_the_relay_sees_them_leave_gets_our_key_again() {
    let mut b = Bench::new("restarted");
    let g = b.join_group(false);
    b.e.command(Command::JoinVoice(g));
    b.in_room(&[*PEER, *OTHER]);
    let call = b.e.call.as_ref().unwrap().id;
    let keys = |b: &mut Bench, who: IdentityKey| -> Vec<u32> {
        let key = |c: &DirectContent| match c {
            DirectContent::CallKey { epoch, .. } => Some(*epoch),
            _ => None,
        };
        b.waiting(who).iter().filter_map(key).collect()
    };
    let opens = |b: &Bench, p: &[u8]| b.e.media.receiver.lock().open(p).is_ok();
    b.e.direct(*PEER, 0, given(&PEER, call, 2).0);
    let (key, before) = given(&PEER, call, 3);
    b.e.direct(*PEER, 0, key);
    let first = [keys(&mut b, *PEER), keys(&mut b, *OTHER)];
    assert_eq!(first, [[2], [2]], "their keys went up");
    // the room is the same for the relay
    let (key, after) = given(&PEER, call, 2);
    b.e.direct(*PEER, 0, key);
    b.in_room(&[*PEER, *OTHER]);
    assert_eq!([keys(&mut b, *PEER), keys(&mut b, *OTHER)], [[3], [3]]);
    assert!(opens(&b, &after) && !opens(&b, &before));
    assert!(call_told(&mut b).unwrap().connected(&PEER));
    b.e.direct(*PEER, 0, given(&PEER, call, 3).0);
    assert!(keys(&mut b, *PEER).is_empty(), "once");
}

#[tokio::test]
async fn who_restarts_again_and_again_gets_our_key_once_in_a_while() {
    let mut b = Bench::new("restarting");
    let g = b.join_group(false);
    b.e.command(Command::JoinVoice(g));
    b.in_room(&[*PEER, *OTHER]);
    let call = b.e.call.as_ref().unwrap().id;
    let keys = |b: &mut Bench| -> usize {
        let key = |c: &DirectContent| matches!(c, DirectContent::CallKey { .. });
        b.waiting(*OTHER).iter().filter(|c| key(c)).count()
    };
    let aged = |b: &mut Bench, age: Duration| {
        let came_back = &mut b.e.call.as_mut().unwrap().came_back;
        came_back.get_mut(&*PEER).unwrap().0 = Instant::now().checked_sub(age).unwrap();
        b.e.forget_old_keys();
    };
    let opens = |b: &Bench, p: &[u8]| b.e.media.receiver.lock().open(p).is_ok();
    b.e.direct(*PEER, 0, given(&PEER, call, 5).0);
    keys(&mut b);
    b.e.direct(*PEER, 0, given(&PEER, call, 1).0);
    assert_eq!(keys(&mut b), 1, "at once");
    aged(&mut b, BACK_EVERY - Duration::from_secs(1));
    let (key, packet) = given(&PEER, call, 1);
    b.e.direct(*PEER, 0, key);
    let (key, last) = given(&PEER, call, 1);
    b.e.direct(*PEER, 0, key);
    assert_eq!(keys(&mut b), 0, "not so soon");
    assert!(opens(&b, &last) && !opens(&b, &packet), "we hear them");
    aged(&mut b, BACK_EVERY - Duration::from_secs(1));
    assert_eq!(keys(&mut b), 0);
    aged(&mut b, BACK_EVERY);
    assert_eq!(keys(&mut b), 1, "what waited");
    assert!(b.e.call.as_ref().unwrap().came_back.is_empty());
    // who came back once waits for nothing
    b.e.direct(*PEER, 0, given(&PEER, call, 1).0);
    assert_eq!(keys(&mut b), 1);
    aged(&mut b, BACK_EVERY);
    assert_eq!(keys(&mut b), 0);
    assert!(b.e.call.as_ref().unwrap().came_back.is_empty());
}

#[tokio::test]
async fn only_a_contact_rings_and_only_they_stop_it() {
    let mut b = Bench::new("ring");
    let call = [1; 32];
    let invite = || DirectContent::CallInvite { call };
    let now = now_millis();
    b.e.direct(*PEER, now, invite());
    b.receive_text(*PEER);
    b.e.direct(*PEER, now, invite());
    assert!(b.e.ringing.is_empty(), "a stranger");
    b.e.ensure_contact(*PEER, true);
    let stale = now - RING_TIMEOUT.as_millis() as u64 - 1;
    b.e.direct(*PEER, stale, invite());
    assert!(b.e.ringing.is_empty(), "too late");
    b.e.direct(*PEER, now, invite());
    assert!(b.e.ringing.contains_key(&call));
    b.e.direct(*OTHER, now, DirectContent::CallCancel { call });
    assert!(b.e.ringing.contains_key(&call));
    b.e.direct(*PEER, now, DirectContent::CallCancel { call });
    assert!(b.e.ringing.is_empty());
    b.e.direct(*PEER, now, invite());
    b.e.command(Command::DeclineCall(call));
    let sent = b.waiting(*PEER);
    assert!(matches!(sent[..], [DirectContent::CallDecline { call: c }] if c == call));
    b.e.direct(*PEER, now, invite());
    b.e.command(Command::AcceptCall(call));
    assert_eq!(b.e.call.as_ref().unwrap().phase, CallPhase::Active);
}

#[tokio::test]
async fn only_who_we_call_declines_that_call() {
    let mut b = Bench::new("decline");
    b.e.command(Command::StartCall(*PEER));
    let call = b.e.call.as_ref().unwrap().id;
    b.e.direct(*OTHER, 0, DirectContent::CallDecline { call });
    b.e.direct(*PEER, 0, DirectContent::CallDecline { call: [0; 32] });
    assert!(b.e.call.is_some());
    b.told();
    b.e.direct(*PEER, 0, DirectContent::CallDecline { call });
    assert!(noticed(&b.told(), "Call declined."));
    assert!(b.e.call.is_none());
}

#[tokio::test]
async fn a_rate_cap_holds_for_the_call_it_names() {
    let mut b = Bench::new("cap");
    b.e.command(Command::StartCall(*PEER));
    let ours = b.e.call.as_ref().unwrap().room;
    for (room, cap) in [([0; 16], None), (ours, Some(20_000))] {
        b.e.server_msg(ServerMsg::RateCap {
            room,
            bps: 20_000,
            loss_pct: 0,
            light: None,
            video_bps: 0,
            light_video_bps: None,
            one_video_bps: 0,
        });
        assert_eq!(b.e.media.rate_cap(), cap);
        // the relay has its own names for those in the call
        let name = [7; 32];
        let names = &mut b.e.call.as_mut().unwrap().names;
        names.insert(name, *PEER);
        for (light, gets) in [(vec![[8; 32]], false), (vec![name], cap.is_some())] {
            b.e.server_msg(ServerMsg::VideoVersion { room, light });
            assert_eq!(b.e.media.video.gets_light(), gets);
        }
        b.e.server_msg(ServerMsg::VideoVersion {
            room: ours,
            light: vec![],
        });
        assert!(!b.e.media.video.gets_light());
    }
}

#[cfg(all(feature = "audio", native_video))]
#[tokio::test]
async fn another_device_is_used_at_once_and_only_then() {
    let mut b = Bench::new("devices-of-a-call");
    b.e.command(Command::StartCall(*PEER));
    b.e.command(Command::ShowCamera(true));
    assert!(b.e.video.on(Source::Camera));
    let device = |id: &str| {
        Some(crate::api::AudioDevice {
            id: id.into(),
            name: id.into(),
        })
    };
    // whether the sound, and the camera, started again
    let choose = |b: &mut Bench, d: &DeviceChoice| {
        let runs = b.e.video.runs();
        b.told();
        b.e.command(Command::SetAudioDevices(d.clone()));
        let sound = b.told().iter().any(|e| matches!(e, Event::Call(_)));
        (sound, b.e.video.runs() > runs)
    };
    let mut d = DeviceChoice::default();
    assert_eq!(choose(&mut b, &d), (false, false), "the same");
    d.camera = device("second camera");
    assert_eq!(choose(&mut b, &d), (false, true));
    d.input = device("headset");
    assert_eq!(choose(&mut b, &d), (true, false));
    b.e.command(Command::ShowCamera(false));
    d.camera = None;
    assert_eq!(choose(&mut b, &d), (false, false), "it is off");
}

#[cfg(native_video)]
#[tokio::test]
async fn only_the_end_of_the_current_video_is_told() {
    let mut b = Bench::new("video-ended");
    b.e.command(Command::StartCall(*PEER));
    b.e.command(Command::ShowCamera(true));
    let before = b.e.video.runs();
    b.e.command(Command::ShowCamera(true));
    let run = b.e.video.runs();
    assert!(run > before);
    let source = Source::Camera;
    let ended = |run| {
        let error = Some("unplugged".into());
        Internal::VideoEnded { source, run, error }
    };
    b.told();
    b.e.internal(ended(before));
    assert!(b.told().is_empty() && b.e.video.on(source), "replaced");
    b.e.internal(ended(run));
    let told = b.told();
    assert!(failed(&told) && !b.e.video.on(source));
    let off = |e: &Event| matches!(e, Event::Call(Some(c)) if !c.camera);
    assert!(told.iter().any(off));
}

#[tokio::test]
async fn deafening_reaches_the_sound_and_the_interface() {
    let mut b = Bench::new("deafened");
    b.e.command(Command::StartCall(*PEER));
    for deafened in [true, false] {
        b.told();
        b.e.command(Command::SetDeafened(deafened));
        assert_eq!(b.e.media.deafened.load(Ordering::Relaxed), deafened);
        let shown = |e: &Event| matches!(e, Event::Call(Some(c)) if c.deafened == deafened);
        assert!(b.told().iter().any(shown));
    }
}

#[tokio::test]
async fn who_is_in_a_voice_channel_is_known_after_a_restart() {
    let mut b = Bench::new("still-there");
    let g = b.join_group(false);
    let me = b.e.me();
    let says = |b: &mut Bench, joined: bool| {
        b.changed();
        let room = joined.then(|| "general".to_string());
        b.e.direct(*PEER, 0, DirectContent::VoicePresence { group: g, room });
        assert!(b.changed(), "saved");
    };
    says(&mut b, true);
    b.e.command(Command::JoinVoice(g));
    assert_eq!(b.e.st.entered, Some(g));
    // what an app that crashes there finds when it starts again
    b.waiting(*OTHER);
    let saved: State = decode(&encode(&b.e.st).unwrap()).unwrap();
    b.e.call = None;
    b.e.st = saved;
    b.changed();
    b.e.not_in_voice();
    assert!(b.changed());
    assert_eq!(b.e.group_view(&g).unwrap().rooms[0].people, [*PEER]);
    let said = b.waiting(*OTHER);
    assert!(matches!(
        said[..],
        [DirectContent::VoicePresence { group, room: None }] if group == g
    ));
    b.e.not_in_voice();
    assert!(b.waiting(*OTHER).is_empty() && !b.changed(), "once");
    says(&mut b, false);
    assert!(b.e.group_view(&g).unwrap().rooms[0].people.is_empty());

    // one who leaves has nothing to say later
    b.e.command(Command::JoinVoice(g));
    assert!(b.e.group_view(&g).unwrap().rooms[0].people.contains(&me));
    b.changed();
    b.e.command(Command::LeaveCall);
    assert!(b.changed() && b.e.st.entered.is_none());
}

#[tokio::test]
async fn who_is_new_in_a_group_learns_who_is_in_its_voice_channel() {
    let mut b = Bench::new("newcomer");
    let g = b.join_group(false);
    let told = |b: &mut Bench| {
        b.waiting(*OTHER);
        let hello = DirectContent::Member {
            group: g,
            name: "New".into(),
            picture: None,
            status: None,
            hello: true,
        };
        b.e.direct(*OTHER, 0, hello);
        let here =
            |c: &DirectContent| matches!(c, DirectContent::VoicePresence { room: Some(_), .. });
        b.waiting(*OTHER).iter().filter(|c| here(c)).count()
    };
    assert_eq!(told(&mut b), 0);
    b.e.command(Command::JoinVoice(g));
    assert_eq!(told(&mut b), 1);
    b.e.command(Command::StartCall(*PEER));
    assert_eq!(told(&mut b), 0, "in another call");
}

/// The sizes that the relay was told since the last time.
fn sizes_said(b: &mut Bench) -> Vec<Vec<(MemberId, u16)>> {
    std::iter::from_fn(|| b.anon_out.try_recv().ok())
        .filter_map(|m| match m {
            ClientMsg::VideoSizes(sizes) => Some(sizes),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn the_relay_learns_how_large_each_video_is_shown() {
    let mut b = Bench::new("video-sizes");
    b.e.command(Command::StartCall(*PEER));
    let (call, room) = {
        let c = b.e.call.as_ref().unwrap();
        (c.id, c.room)
    };
    let small = vec![(*PEER, 96), (*OTHER, 96)];
    b.e.command(Command::ShowSizes(small.clone()));
    assert!(sizes_said(&mut b).is_empty(), "nobody is there yet");
    // the relay names them its own way, and knows nobody else
    let name = crate::calls::member(&call, &PEER);
    b.e.server_msg(ServerMsg::RoomPeers {
        room,
        peers: vec![name, [9; 32]],
    });
    let start = Instant::now();
    b.e.say_sizes(start);
    assert_eq!(sizes_said(&mut b), [[(name, 96)]]);
    // as small still: nothing to say
    b.e.command(Command::ShowSizes(vec![(*PEER, 180)]));
    b.e.say_sizes(start + Duration::from_secs(1));
    assert!(sizes_said(&mut b).is_empty());
    // a window that is resized does not tell all the time
    b.e.call.as_mut().unwrap().sizes_said.1 = Some(start);
    b.e.command(Command::ShowSizes(vec![(*PEER, 300)]));
    b.e.say_sizes(start + Duration::from_millis(499));
    assert!(sizes_said(&mut b).is_empty());
    b.e.say_sizes(start + Duration::from_millis(500));
    assert_eq!(sizes_said(&mut b), [[(name, 300)]]);
    // hidden, then as large as can be, which is what the relay assumes
    b.e.call.as_mut().unwrap().sizes_said.1 = None;
    b.e.command(Command::ShowSizes(vec![(*PEER, 0)]));
    b.e.call.as_mut().unwrap().sizes_said.1 = None;
    b.e.command(Command::ShowSizes(vec![(*PEER, 2_000)]));
    assert_eq!(sizes_said(&mut b), [vec![(name, 0)], vec![]]);
    // they come back under another name: said again for it
    b.e.call.as_mut().unwrap().sizes_said.1 = None;
    b.e.command(Command::ShowSizes(small));
    assert_eq!(sizes_said(&mut b), [[(name, 96)]]);
    let again = crate::calls::member(&call, &PEER);
    b.e.server_msg(ServerMsg::RoomPeers {
        room,
        peers: vec![again],
    });
    b.e.say_sizes(start + Duration::from_secs(9));
    assert_eq!(sizes_said(&mut b), [[(again, 96)]]);
    // and on a new connection, where the relay knows nothing of us
    b.e.join_room();
    b.e.say_sizes(start + Duration::from_secs(10));
    assert_eq!(sizes_said(&mut b), [[(again, 96)]]);
}

#[tokio::test]
async fn a_voice_that_the_relay_does_not_forward_is_told_while_it_lasts() {
    let mut b = Bench::new("unheard");
    b.e.command(Command::StartCall(*PEER));
    let room = b.e.call.as_ref().unwrap().room;
    let unheard = |b: &mut Bench| {
        let told = b.told().into_iter().filter_map(|e| match e {
            Event::Call(Some(c)) => Some(c.unheard),
            _ => None,
        });
        told.collect::<Vec<_>>()
    };
    assert_eq!(unheard(&mut b), [false]);
    b.e.server_msg(ServerMsg::Unheard { room: [0; 16] });
    assert!(unheard(&mut b).is_empty(), "another room");
    b.e.server_msg(ServerMsg::Unheard { room });
    assert_eq!(unheard(&mut b), [true]);
    let since = b.e.call.as_ref().unwrap().unheard.unwrap();
    b.e.server_msg(ServerMsg::Unheard { room });
    assert!(unheard(&mut b).is_empty(), "known");
    let again = b.e.call.as_ref().unwrap().unheard.unwrap();
    b.e.heard_again(again + Duration::from_millis(3_999));
    assert!(unheard(&mut b).is_empty() && again >= since);
    b.e.heard_again(again + Duration::from_secs(4));
    assert_eq!(unheard(&mut b), [false]);
    b.e.heard_again(again + Duration::from_secs(5));
    assert!(unheard(&mut b).is_empty());
}
