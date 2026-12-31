//! Tests of contacts, strangers and those we block, and of the settings.

use super::*;

#[tokio::test]
async fn only_who_we_write_to_gets_our_name_and_once() {
    let mut b = Bench::new("profile");
    b.send_text(ConvId::Direct(*PEER), "hello");
    assert_eq!(profiles(&b.waiting(*PEER)), 0, "we have no name");
    b.e.command(Command::SetDisplayName("me".into()));
    assert_eq!(profiles(&b.waiting(*PEER)), 1);
    b.send_text(ConvId::Direct(*PEER), "hello");
    assert_eq!(profiles(&b.waiting(*PEER)), 0, "they have it");
    b.receive_text(*OTHER);
    assert!(!b.contact(*OTHER).accepted);
    b.e.command(Command::SetDisplayName("still me".into()));
    assert!(b.waiting(*OTHER).is_empty(), "a stranger");
    assert_eq!(profiles(&b.waiting(*PEER)), 1, "the new name");
    b.send_text(ConvId::Direct(*OTHER), "hello");
    assert_eq!(profiles(&b.waiting(*OTHER)), 1);
    b.receive_text(*OTHER);
    assert!(b.contact(*OTHER).accepted, "for good");
}

#[tokio::test]
async fn a_stranger_is_shown_under_the_name_they_give_with_a_doubt() {
    let mut b = Bench::new("names");
    let id = identity_to_string(&PEER);
    let profile = |name: &str| DirectContent::Profile {
        name: name.into(),
        picture: None,
        status: None,
    };
    b.e.direct(*PEER, 0, profile(""));
    assert_eq!(b.contact(*PEER).name, id[..8]);
    assert_eq!(b.contact(*PEER).announced, None);
    b.e.direct(*PEER, 0, profile("Ann"));
    assert_eq!(b.contact(*PEER).name, "Ann (?)");
    assert_eq!(b.contact(*PEER).announced.as_deref(), Some("Ann"));
    b.e.direct(*PEER, 0, profile("Bob"));
    assert_eq!(b.contact(*PEER).name, "Ann (?)", "no second chance");
    // the same for who we added by their ID alone
    b.e.ensure_contact(*OTHER, true);
    assert_eq!(b.contact(*OTHER).name, short(&OTHER));
    b.e.direct(*OTHER, 0, profile("Eve"));
    assert_eq!(b.contact(*OTHER).name, "Eve (?)");
    // the user makes sure of who it is
    let verify = |b: &mut Bench, id, on| b.e.command(Command::SetVerified { id, on });
    verify(&mut b, *PEER, true);
    assert_eq!(b.contact(*PEER).name, "Ann (?)", "a stranger still");
    assert!(!b.contact(*PEER).verified);
    verify(&mut b, *OTHER, false);
    assert_eq!(b.contact(*OTHER).name, "Eve (?)");
    verify(&mut b, *OTHER, true);
    assert_eq!(b.contact(*OTHER).name, "Eve");
    assert!(b.contact(*OTHER).verified);
    verify(&mut b, *OTHER, false);
    assert!(!b.contact(*OTHER).verified);
    let third = [77; 32];
    b.e.ensure_contact(third, true);
    verify(&mut b, third, true);
    b.e.direct(third, 0, profile("Zoe"));
    assert_eq!(b.contact(third).name, "Zoe");
    // a contact keeps the name we gave them
    let name = "Sister".into();
    b.e.command(Command::RenameContact { id: *OTHER, name });
    b.e.direct(*OTHER, 0, profile("Ann"));
    assert_eq!(b.contact(*OTHER).name, "Sister");
}

#[tokio::test]
async fn an_invite_gives_a_first_relay_and_warns_of_another() {
    let mut b = Bench::new("invite");
    let relay = |addr: &str| {
        let (addr, pins) = (addr.into(), vec![]);
        Some(Relay { addr, pins })
    };
    let accept = |b: &mut Bench, relay| {
        let (id, name) = (*PEER, "Ann".into());
        b.e.command(Command::AcceptInvite(Invite { id, name, relay }));
        failed(&b.told())
    };
    assert!(!accept(&mut b, None) && b.e.st.relay.is_none());
    assert!(!accept(&mut b, relay("one:1")));
    assert!(!accept(&mut b, relay("one:1")), "ours");
    assert!(accept(&mut b, relay("two:2")));
    assert_eq!(b.e.st.relay, relay("one:1"));
    assert_eq!(b.contact(*PEER).name, "Ann");
}

#[tokio::test]
async fn a_contact_is_named_and_renamed_but_never_left_without_a_name() {
    let mut b = Bench::new("rename");
    let me = b.e.me();
    let add = |id, name: &str| Command::AddContact {
        id,
        name: name.into(),
    };
    let rename = |name: &str| Command::RenameContact {
        id: *PEER,
        name: name.into(),
    };
    b.e.command(add(me, "me"));
    assert!(failed(&b.told()) && b.e.st.contacts.is_empty());
    for (command, name) in [
        (add(*PEER, ""), short(&PEER)),
        (add(*PEER, "Ann"), "Ann".into()),
        (add(*PEER, " "), "Ann".into()),
        (rename("Bob"), "Bob".into()),
        (rename(" "), "Bob".into()),
    ] {
        b.e.command(command);
        assert!(!failed(&b.told()));
        assert_eq!(b.contact(*PEER).name, name);
    }
}

#[tokio::test]
async fn a_strangers_requests_wait_for_an_answer() {
    let mut b = Bench::new("requests");
    let state = group(&b);
    let g = state.id;
    b.e.direct(*PEER, 0, DirectContent::GroupState(state.clone()));
    assert!(!b.e.st.groups[&g].accepted);
    assert!(b.e.st.contacts.is_empty(), "one request, not two");
    b.receive_text(*PEER);
    assert!(!b.contact(*PEER).accepted);
    assert_eq!(b.e.st.requests(), 2);

    b.e.command(Command::Accept(ConvId::Group(g)));
    b.e.command(Command::Accept(ConvId::Direct(*PEER)));
    b.e.command(Command::Accept(ConvId::Direct(*OTHER)));
    assert!(b.e.st.groups[&g].accepted && b.contact(*PEER).accepted);
    assert_eq!(b.e.st.requests(), 0);
    assert!(!b.e.st.contacts.contains_key(&*OTHER), "who never asked");

    // a contact's invitation needs no answer
    let id = [9; 16];
    b.e.direct(
        *PEER,
        0,
        DirectContent::GroupState(GroupState { id, ..state }),
    );
    assert!(b.e.st.groups[&id].accepted);
}

#[tokio::test]
async fn requests_are_kept_up_to_a_limit() {
    let mut b = Bench::new("flood");
    let g = b.join_group(false);
    b.e.ensure_contact(*PEER, true);
    for _ in 0..=REQUESTS_MAX {
        b.receive_text(random());
    }
    assert_eq!(b.e.st.requests(), REQUESTS_MAX);
    let invitation = |b: &Bench, admin| {
        let members = vec![admin, b.e.me()];
        DirectContent::GroupState(GroupState::new("team".into(), admin, members))
    };
    let c = invitation(&b, *OTHER);
    b.e.direct(*OTHER, 0, c);
    assert_eq!(b.e.st.requests(), REQUESTS_MAX, "nor an invitation");

    // those already there still get through
    let c = invitation(&b, *PEER);
    b.e.direct(*PEER, 0, c);
    b.receive_text(*PEER);
    assert_eq!((b.e.st.groups.len(), b.contact(*PEER).unread), (2, 1));
    let asking = *b.e.st.contacts.iter().find(|(_, c)| !c.accepted).unwrap().0;
    b.receive_text(asking);
    assert_eq!(b.contact(asking).unread, 2);
    let joined = DirectContent::VoicePresence {
        group: g,
        room: Some("general".into()),
    };
    b.e.direct(*OTHER, 0, joined);
    assert!(
        b.e.st.in_voice[&g].contains_key(&*OTHER),
        "a member who is no contact"
    );
}

#[tokio::test]
async fn nothing_more_is_heard_from_who_is_blocked() {
    let mut b = Bench::new("blocked");
    let g = b.join_group(false);
    b.e.ensure_contact(*PEER, true);
    b.receive_text(*PEER);
    let ring = |call| DirectContent::CallInvite { call };
    b.e.direct(*PEER, now_millis(), ring([1; 32]));
    let invitation = GroupState {
        id: [9; 16],
        ..group(&b)
    };
    b.e.st
        .groups
        .insert([9; 16], Group::new(invitation.clone(), *PEER, false));

    b.e.command(Command::Block(b.e.me()));
    assert!(b.e.st.blocked.is_empty(), "not ourselves");
    b.e.command(Command::Block(*PEER));
    assert!(b.e.st.contacts.is_empty() && b.e.st.history.is_empty());
    assert!(b.e.ringing.is_empty());
    let groups: Vec<_> = b.e.st.groups.keys().copied().collect();
    assert_eq!(groups, [g], "their invitation goes, the shared group stays");

    b.receive_text(*PEER);
    b.e.direct(*PEER, now_millis(), ring([2; 32]));
    b.e.direct(*PEER, 0, DirectContent::GroupState(invitation));
    assert!(b.e.st.contacts.is_empty() && b.e.ringing.is_empty());
    assert_eq!(b.e.st.groups.len(), 1);

    // the group they manage goes on, without what they say in it
    let mut state = b.state().clone();
    state.admins[0].changes += 1;
    state.name = "Renamed".into();
    b.e.direct(*PEER, 0, DirectContent::GroupState(state));
    assert_eq!(b.state().name, "Renamed");
    let joined = DirectContent::VoicePresence {
        group: g,
        room: Some("general".into()),
    };
    b.e.direct(*PEER, 0, joined);
    assert!(b.e.st.in_voice[&g].contains_key(&*PEER));
    let mut key = OwnSenderKey::generate();
    b.knows(*PEER);
    b.e.sender_key(*PEER, &key.distribution(g, &b.e.me()));
    let mut say = |b: &mut Bench| {
        let text = GroupContent::Message {
            channel: String::new(),
            message: Message::text(random(), 0, "hello".into()),
        };
        let m = b.sealed_by(&mut key, g, *PEER, &encode(&text).unwrap());
        b.e.group_message(m, 0);
        b.e.st.history.get(&ConvId::Group(g)).map_or(0, |h| h.len())
    };
    assert_eq!(say(&mut b), 0);

    b.e.command(Command::Unblock(*PEER));
    assert_eq!(say(&mut b), 1, "heard again");
    b.receive_text(*PEER);
    assert!(!b.contact(*PEER).accepted, "but a stranger");
}

#[tokio::test]
async fn who_is_blocked_hangs_up_and_adding_them_unblocks_them() {
    let mut b = Bench::new("unblocked");
    let name = "Ann".into();
    b.e.command(Command::AddContact { id: *PEER, name });
    b.e.command(Command::StartCall(*PEER));
    b.e.command(Command::Block(*OTHER));
    assert!(b.e.call.is_some(), "a call with someone else");
    b.told();
    b.e.command(Command::Block(*PEER));
    assert!(b.e.call.is_none());
    let told = b.told();
    assert!(
        told.iter()
            .any(|e| matches!(e, Event::Blocked(ids) if ids.len() == 2))
    );
    let names = [(*PEER, "Ann".into()), (*OTHER, short(&OTHER))];
    assert_eq!(b.e.st.blocked, names.into());
    let name = String::new();
    b.e.command(Command::AddContact { id: *PEER, name });
    assert!(b.contact(*PEER).accepted);
    assert_eq!(b.e.blocked(), [(*OTHER, short(&OTHER))]);
}

#[tokio::test]
async fn the_graphics_card_is_used_unless_turned_off() {
    let mut b = Bench::new("card");
    let used = |b: &Bench| b.e.media.video.card.load(Ordering::Relaxed);
    assert!(b.e.st.graphics_card && used(&b));
    for on in [false, true] {
        b.changed();
        b.e.command(Command::SetGraphicsCard(on));
        assert!(b.changed());
        assert_eq!((b.e.st.graphics_card, used(&b)), (on, on));
        assert_eq!(b.e.snapshot().graphics_card, on);
    }
}

#[tokio::test]
async fn whether_the_app_goes_on_without_its_window_is_kept() {
    let mut b = Bench::new("background");
    assert_eq!(b.e.snapshot().background, None);
    for on in [false, true] {
        b.changed();
        b.e.command(Command::SetBackground(Some(on)));
        assert!(b.changed());
        assert_eq!(b.e.snapshot().background, Some(on));
    }
}

#[tokio::test]
async fn a_screen_is_heard_unless_turned_off() {
    let mut b = Bench::new("sound");
    let wanted = |b: &Bench| b.e.media.video.sound_wanted.load(Ordering::Relaxed);
    assert!(b.e.st.screen_sound);
    for on in [false, true] {
        b.changed();
        b.e.command(Command::SetScreenSound(on));
        assert!(b.changed());
        assert_eq!((b.e.st.screen_sound, wanted(&b)), (on, on));
        assert_eq!(b.e.snapshot().screen_sound, on);
    }
}

#[tokio::test]
async fn a_screen_is_smooth_when_asked_and_only_for_now() {
    let mut b = Bench::new("smooth");
    b.changed();
    for on in [true, false] {
        b.e.command(Command::SetSmoothScreen(on));
        assert_eq!(b.e.media.video.smooth.load(Ordering::Relaxed), on);
        assert!(!b.changed());
    }
}

#[tokio::test]
async fn settings_are_saved_when_they_change() {
    let mut b = Bench::new("settings");
    let voice = VoiceSettings {
        auto_gain: false,
        ..b.e.st.voice
    };
    let devices = DeviceChoice {
        input: Some(AudioDevice {
            id: "mic".into(),
            name: "mic".into(),
        }),
        output: None,
        camera: None,
    };
    for changed in [true, false] {
        for command in [
            Command::SetVoiceSettings(voice),
            Command::SetAudioDevices(devices.clone()),
        ] {
            b.changed();
            b.e.command(command);
            assert_eq!(b.changed(), changed);
        }
    }
    assert_eq!((b.e.st.voice, &b.e.st.devices), (voice, &devices));
}

#[tokio::test]
async fn the_theme_and_the_language_are_kept() {
    let mut b = Bench::new("theme");
    assert_eq!(b.e.snapshot().appearance, Appearance::System);
    b.changed();
    b.e.command(Command::SetAppearance(Appearance::Dark));
    assert!(b.changed());
    assert_eq!(b.e.snapshot().appearance, Appearance::Dark);
    assert_eq!(b.e.snapshot().language, None);
    b.changed();
    b.e.command(Command::SetLanguage(Some("fr".into())));
    assert!(b.changed());
    assert_eq!(b.e.snapshot().language.as_deref(), Some("fr"));
}

#[tokio::test]
async fn the_proxy_is_kept_but_not_in_a_backup() {
    let mut b = Bench::new("proxy");
    let proxy = ProxySettings {
        mode: ProxyMode::Manual,
        address: "proxy.corp:3128".into(),
        user: "alice".into(),
        password: "open sesame".into(),
    };
    b.changed();
    b.e.command(Command::SetProxy(proxy.clone()));
    assert!(b.changed());
    b.e.command(Command::SetProxy(proxy.clone()));
    assert!(!b.changed(), "the same");
    let mut wrong = proxy.clone();
    wrong.address = "proxy.corp".into();
    b.e.command(Command::SetProxy(wrong));
    assert_eq!(b.e.snapshot().proxy, proxy);
    assert!(!format!("{proxy:?}").contains("sesame"));

    // another network may have another
    let backup =
        b.e.st
            .backup(&crate::store::BackupKey::new("pass").unwrap(), 0)
            .unwrap();
    let mut c = Bench::new("proxy-restored");
    let inside = c.e.storage.restore(&backup, "pass", &[]).unwrap();
    assert_eq!(inside.proxy, ProxySettings::default());
    let mut d = Bench::new("proxy-there");
    d.e.command(Command::SetProxy(proxy.clone()));
    assert!(d.e.restore(&backup, "pass", &[]));
    assert_eq!(d.e.st.proxy, proxy);
}

#[tokio::test]
async fn what_emojis_are_picked_with_is_kept() {
    let mut b = Bench::new("picker");
    assert_eq!(b.e.snapshot().picker, PickerSettings::default());
    b.changed();
    let picker = PickerSettings {
        recent: vec!["🔥".into()],
        tone: 3,
    };
    b.e.command(Command::SetPicker(picker.clone()));
    assert!(b.changed());
    assert_eq!(b.e.snapshot().picker, picker);
}

#[tokio::test]
async fn what_cannot_wait_passes_before_most_of_what_is_left_to_send() {
    let mut b = Bench::new("outbox");
    let item = |req: u32| OutboxItem {
        req,
        to: vec![(*PEER, [0; 16])],
        payload: vec![1],
        msg: None,
        created: now_millis(),
        ephemeral: false,
        handshake: None,
        sent: false,
        rings: false,
    };
    b.e.st.outbox.extend((1..=200).map(item));
    let carried = |b: &mut Bench| -> Vec<u32> {
        let sent = std::iter::from_fn(|| b.anon_out.try_recv().ok());
        let sent = sent.filter_map(|m| match m {
            ClientMsg::Send { req, .. } => Some(req),
            _ => None,
        });
        sent.collect()
    };
    b.e.send_outbox();
    b.e.send_outbox();
    assert_eq!(carried(&mut b), Vec::from_iter(1..=64), "once each");
    // each answer makes room for the next
    b.e.server_msg(ServerMsg::Sent {
        req: 5,
        full: vec![],
    });
    let (req, code) = (6, ErrorCode::QueueFull);
    b.e.server_msg(ServerMsg::Error { req, code });
    assert_eq!(carried(&mut b), [65, 66]);
    for req in 1..=200 {
        b.e.server_msg(ServerMsg::Sent { req, full: vec![] });
    }
    assert_eq!(carried(&mut b), Vec::from_iter(67..=200), "all in the end");
    assert!(b.e.st.outbox.is_empty());
}
