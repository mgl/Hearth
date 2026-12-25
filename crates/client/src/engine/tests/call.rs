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
                joined: true,
            },
        );
        assert!(b.e.voice[&group_id].contains(&*OTHER));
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
        assert!(b.e.voice[&group_id].is_empty(), "case {how}");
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
    assert!(noticed(&told, "No answer."));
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
                DirectContent::VoicePresence { joined, .. } => Some(*joined),
                _ => None,
            })
            .collect()
    };
    b.e.command(Command::JoinVoice(g));
    assert_eq!(b.e.call.as_ref().unwrap().allowed, [*PEER, *OTHER].into());
    assert!(b.e.voice[&g].contains(&me));
    assert_eq!(presence(&mut b), [true]);
    b.e.command(Command::JoinVoice(g));
    assert_eq!(presence(&mut b), [false; 0], "already there");
    b.in_room(&[*PEER]);
    b.in_room(&[]);
    assert!(b.e.call.is_some(), "alone, but still there");
    b.waiting(*PEER);
    b.e.command(Command::LeaveCall);
    assert_eq!(presence(&mut b), [false]);
    assert!(!b.e.voice[&g].contains(&me));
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
    let call = group_call(&g);
    assert_eq!(call, group_call(&g.clone()));
    let (id, secret) = (random(), random());
    assert_ne!(call, group_call(&GroupState { id, ..g.clone() }));
    assert_ne!(call, group_call(&GroupState { secret, ..g }));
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

#[tokio::test]
async fn a_media_key_counts_only_from_who_we_call() {
    let mut b = Bench::new("call-key");
    b.e.command(Command::StartCall(*PEER));
    let call = b.e.call.as_ref().unwrap().id;
    b.told();
    let key = |call, epoch| DirectContent::CallKey {
        call,
        epoch,
        key: OwnKey::new(1).given_to(0),
    };
    b.e.direct(*OTHER, 0, key(call, 1));
    b.e.direct(*PEER, 0, key([0; 32], 1));
    assert!(b.told().is_empty());
    b.e.direct(*PEER, 0, key(call, 1));
    let told = b.told();
    assert!(matches!(
        &told[..],
        [Event::Call(Some(c))]
            if c.phase == CallPhase::Active && c.participants == [*PEER]
    ));
    b.e.direct(*PEER, 0, key(call, 2));
    assert!(b.told().is_empty(), "they are shown already");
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
            video_bps: 0,
            loss_pct: 0,
        });
        assert_eq!(b.e.media.rate_cap(), cap);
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
