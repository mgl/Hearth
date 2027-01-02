//! What the user hears of the limits.

use super::super::bench::DIRECT;
use super::super::send::PENDING_ENVELOPES_MAX;
use super::*;

impl Bench {
    /// The notices and errors since the last call.
    fn warned(&mut self) -> Vec<String> {
        let told = self.told().into_iter();
        let told = told.filter_map(|e| match e {
            Event::Notice(s) | Event::Error(s) => Some(s.to_string()),
            _ => None,
        });
        told.collect()
    }

    /// The only one, which says `what`.
    #[track_caller]
    fn warned_of(&mut self, what: &str) {
        let warned = self.warned();
        assert!(warned.len() == 1 && warned[0].contains(what), "{warned:?}");
    }

    /// A message to send, waiting for the relay's answer.
    fn sends(&mut self, req: u32, to: &[IdentityKey], msg: Option<(ConvId, MsgId)>) {
        self.e.st.outbox.push_back(OutboxItem {
            req,
            to: to.iter().map(|d| (*d, [0; 16])).collect(),
            payload: vec![],
            msg,
            created: 0,
            ephemeral: false,
            handshake: None,
            sent: true,
            rings: false,
        });
    }

    fn refuses(&mut self, req: u32, code: ErrorCode) {
        self.e.server_msg(ServerMsg::Error { req, code });
    }

    /// The id of what we said last there.
    fn said_last(&self, conv: ConvId) -> MsgId {
        self.e.st.history[&conv].iter().last().unwrap().id
    }
}

#[tokio::test]
async fn requests_turned_away_are_told_once_until_there_is_room() {
    let mut b = Bench::new("away");
    let people: Vec<IdentityKey> = (0..REQUESTS_MAX).map(|_| random()).collect();
    for p in &people {
        b.receive_text(*p);
    }
    assert!(b.warned().is_empty());
    b.receive_text(random());
    b.warned_of("100 requests are waiting");
    b.receive_text(random());
    // someone already there writes again: still no room
    b.receive_text(people[0]);
    b.receive_text(random());
    assert!(b.warned().is_empty(), "once");

    // whom we block is not worth a word
    b.e.command(Command::RemoveContact(people[0]));
    b.receive_text(random());
    assert!(b.warned().is_empty(), "there was room");
    b.receive_text(random());
    b.warned_of("turned away");
    let mut b = Bench::new("away-blocked");
    b.e.st.blocked.insert(*PEER, String::new());
    b.receive_text(*PEER);
    assert!(b.warned().is_empty());
}

#[tokio::test]
async fn messages_that_were_never_read_are_told_once() {
    let mut b = Bench::new("unread");
    let mut key = OwnSenderKey::generate();
    let mut early = |b: &mut Bench| {
        b.e.group_message(b.sealed_by(&mut key, *GROUP, *PEER, &[]), 0);
    };
    for _ in 0..PENDING_GROUP_MAX {
        early(&mut b);
    }
    assert!(b.warned().is_empty());
    early(&mut b);
    b.warned_of("could not be read");
    early(&mut b);
    assert!(b.warned().is_empty());

    // those of groups we do not know
    let mut b = Bench::new("unknown");
    let sealed = SharedSeal::group(&random()).seal(b"hello");
    for _ in 0..PENDING_SEALED_MAX {
        b.e.deliver(0, [0; 16], sealed.clone());
    }
    assert_eq!(b.e.st.pending_sealed.len(), PENDING_SEALED_MAX);
    assert!(b.warned().is_empty());
    b.e.deliver(0, [0; 16], sealed);
    b.warned_of("could not be read");
}

#[tokio::test]
async fn a_message_nobody_gets_is_marked_so() {
    let mut b = Bench::new("refused");
    b.e.ensure_contact(*PEER, true);
    b.e.st.contacts.get_mut(&*PEER).unwrap().name = "Bob".into();
    let [phone, laptop] = [random(), random()];
    b.has_devices(*PEER, 1, &[phone, laptop]);
    let say = |b: &mut Bench, first: u32| {
        b.send_text(*DIRECT, "hello");
        // in our own hands from here
        b.e.st.pending_plain.clear();
        let msg = Some((*DIRECT, b.said_last(*DIRECT)));
        b.sends(first, &[phone], msg);
        b.sends(first + 1, &[laptop], msg);
        b.told();
    };
    let status = |b: &Bench| *b.statuses(*DIRECT).last().unwrap();
    use ErrorCode::*;
    use MessageStatus::*;

    say(&mut b, 1001);
    b.refuses(1001, QueueFull);
    b.warned_of("Bob misses messages");
    assert_eq!(status(&b), Pending, "the other one may take it");
    b.refuses(1002, QueueFull);
    assert_eq!(status(&b), Failed);
    assert!(b.warned().is_empty(), "once");

    // one of them has it
    say(&mut b, 1003);
    b.refuses(1003, QueueFull);
    b.e.server_msg(ServerMsg::Sent {
        req: 1004,
        full: vec![],
    });
    assert_eq!(status(&b), Sent);
    assert!(b.warned().is_empty());
    say(&mut b, 1005);
    b.e.server_msg(ServerMsg::Sent {
        req: 1005,
        full: vec![],
    });
    b.refuses(1006, QueueFull);
    assert_eq!(status(&b), Sent);
    b.warned_of("Bob misses messages");

    say(&mut b, 1007);
    b.refuses(1007, TooLarge);
    b.warned_of("TooLarge");
    b.e.st.outbox.clear();
    say(&mut b, 1009);
    b.refuses(1009, TooLarge);
    b.refuses(1010, TooLarge);
    assert_eq!(status(&b), Failed);

    // while it waits for keys, it may still leave
    say(&mut b, 1011);
    let msg = Some((*DIRECT, b.said_last(*DIRECT)));
    b.e.st.outbox.pop_back();
    let content = DirectContent::Status(None);
    let waits = PendingPlain {
        content,
        created: 0,
        msg,
    };
    b.e.st
        .pending_plain
        .entry(laptop)
        .or_default()
        .push_back(waits);
    b.refuses(1011, QueueFull);
    assert_eq!(status(&b), Pending);
}

#[tokio::test]
async fn a_member_whose_mailbox_is_full_does_not_undo_a_message() {
    let mut b = Bench::new("refused-group");
    let g = b.join_group(true);
    let conv = ConvId::Group(g);
    b.send_text(conv, "hello");
    b.e.st.outbox.clear();
    let msg = Some((conv, b.said_last(conv)));
    b.told();
    b.sends(1001, &[*PEER, *OTHER], msg);
    b.refuses(1001, ErrorCode::QueueFull);
    assert_eq!(b.statuses(conv), [MessageStatus::Sent]);
    let name = b.e.st.groups[&g].state.name.clone();
    b.warned_of(&format!("Someone in “{name}” misses messages"));

    // one of our own devices, which does not come any more
    let me = b.e.me();
    b.sends(1002, &[me], None);
    b.refuses(1002, ErrorCode::QueueFull);
    b.warned_of("One of your devices misses messages");
}

#[tokio::test]
async fn what_waits_for_someone_never_seen_is_not_lost_without_a_word() {
    let mut b = Bench::new("unseen");
    let g = b.join_group(true);
    let conv = ConvId::Group(g);
    for _ in 0..PENDING_ENVELOPES_MAX {
        b.e.group_send(
            g,
            "general",
            GroupContent::Change {
                id: [1; 16],
                change: Change::Delete,
            },
            None,
        );
    }
    assert!(b.warned().is_empty());
    b.send_text(conv, "one more");
    b.warned_of("misses messages");
}

#[tokio::test]
async fn a_text_too_long_is_not_cut() {
    let mut b = Bench::new("long");
    b.e.ensure_contact(*PEER, true);
    let fits = "é".repeat(MAX_MESSAGE);
    b.send_text(*DIRECT, &format!(" {fits} "));
    assert!(b.warned().is_empty());
    let id = b.said_last(*DIRECT);
    let long = format!("{fits}é");
    b.send_text(*DIRECT, &long);
    b.warned_of("at most 8000 characters");
    let (conv, body) = (*DIRECT, long.clone());
    b.e.command(Command::EditMessage { conv, id, body });
    b.warned_of("at most 8000 characters");
    b.e.command(Command::SendFile {
        conv,
        channel: None,
        name: "a.txt".into(),
        data: vec![1],
        caption: long,
        reply: None,
        original: false,
    });
    b.warned_of("at most 8000 characters");
    let shown = &b.e.st.history[&conv];
    assert_eq!(shown.len(), 1);
    assert_eq!(shown.iter().last().unwrap().body, fits);
}

#[tokio::test]
async fn one_reaction_too_many_is_told() {
    let mut b = Bench::new("reactions");
    b.receive_text(*PEER);
    b.e.command(Command::Accept(*DIRECT));
    let (conv, id) = (*DIRECT, b.said_last(*DIRECT));
    let react = |i: usize, on| Command::React {
        conv,
        id,
        emoji: char::from_u32(0x1F600 + i as u32).unwrap().into(),
        on,
    };
    for i in 0..MAX_REACTIONS {
        b.e.command(react(i, true));
    }
    assert!(b.warned().is_empty());
    b.e.command(react(MAX_REACTIONS, true));
    b.warned_of("at most 20 different reactions");
    // the same as another, or one less
    b.e.command(react(0, true));
    b.e.command(react(0, false));
    b.e.command(react(MAX_REACTIONS, true));
    assert!(b.warned().is_empty());
    let shown = &b.e.st.history[&conv];
    assert_eq!(shown.iter().last().unwrap().reactions.len(), MAX_REACTIONS);
}

#[tokio::test]
async fn a_full_group_says_so() {
    let mut b = Bench::new("full");
    let crowd = |n: usize| (0..n).map(|_| random()).collect::<Vec<IdentityKey>>();
    let create = |members| Command::CreateGroup {
        name: "Team".into(),
        members,
    };
    b.e.command(create(crowd(MAX_MEMBERS - 1)));
    assert!(b.warned().is_empty());
    let group = *b.e.st.groups.keys().next().unwrap();
    let there = b.e.st.groups[&group].state.members[1];
    let add = |members| Command::AddGroupMembers { group, members };
    b.e.command(add(vec![there]));
    assert!(b.warned().is_empty());
    b.e.command(add(crowd(2)));
    b.warned_of("at most 1000 members: 2 left out");

    b.e.command(Command::SetGroupLink { group, on: true });
    let link = b.e.st.groups[&group].state.link.unwrap();
    b.told();
    b.e.asked_to_join(*PEER, group, [0; 16]);
    assert!(b.warned().is_empty(), "no link, no word");
    b.e.asked_to_join(*PEER, group, link);
    b.warned_of("could not join “Team”");

    for i in 1..MAX_CHANNELS {
        let name = format!("channel-{i}");
        b.e.command(Command::AddChannel { group, name });
    }
    assert!(b.warned().is_empty());
    let name = "more".to_string();
    b.e.command(Command::AddChannel { group, name });
    b.warned_of("at most 100 channels");

    b.e.st.groups.clear();
    b.e.command(create(crowd(MAX_MEMBERS)));
    b.warned_of("1 left out");
}

const HOUR: u64 = 3600 * 1000;

fn away(events: &[Event]) -> Vec<(u64, u64)> {
    let away = events.iter().filter_map(|e| match e {
        Event::Away { from, to } => Some((*from, *to)),
        _ => None,
    });
    away.collect()
}

#[tokio::test]
async fn an_absence_longer_than_the_relay_keeps_messages_is_told() {
    let mut b = Bench::new("away");
    b.e.back_after(3600, 10 * HOUR);
    let first = b.told();
    assert!(matches!(first[..], [Event::KeepsMessages(3600)]));
    assert_eq!(b.e.st.last_there, 10 * HOUR);
    assert_eq!(b.e.backlog_from, 9 * HOUR, "all that the relay keeps");
    b.e.back_after(3600, 11 * HOUR);
    assert_eq!(away(&b.told()), [], "nothing was lost yet");
    assert_eq!(b.e.backlog_from, 10 * HOUR);
    b.e.back_after(3600, 12 * HOUR + 1);
    assert_eq!(away(&b.told()), [(11 * HOUR, 11 * HOUR + 1)]);
    assert_eq!(b.e.backlog_from, 11 * HOUR + 1);
    b.e.back_after(3600, 12 * HOUR + 2);
    assert_eq!(away(&b.told()), [], "once");
    b.e.back_after(u64::MAX, 13 * HOUR);
    assert_eq!(b.e.backlog_from, 12 * HOUR + 2, "since we left");
    // another relay had nothing for us
    let relay = "relay.example:4433".to_string();
    b.e.command(Command::SetRelay(relay));
    assert_eq!(b.e.st.last_there, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_time_of_the_last_connection_is_noted() {
    let mut b = Bench::new("last-there");
    let now = now_millis();
    b.e.note_presence(now);
    assert_eq!(b.e.st.last_there, 0, "not connected");
    b.e.net_event(connected());
    assert!(b.e.st.last_there >= now);
    let since = b.e.st.last_there;
    b.e.dirty = false;
    b.e.note_presence(since + HOUR - 1);
    assert_eq!((b.e.st.last_there, b.e.dirty), (since, false));
    b.e.note_presence(since + HOUR);
    assert_eq!((b.e.st.last_there, b.e.dirty), (since + HOUR, true));
    b.e.st.last_there = 1;
    b.e.net_event(offline());
    assert!(b.e.st.last_there >= now);
    // tries that fail are no presence
    b.e.st.last_there = 1;
    b.e.net_event(offline());
    assert_eq!(b.e.st.last_there, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_relay_has_the_name_it_says_unless_the_user_gave_it_another() {
    let mut b = Bench::new("relay-name");
    let names = |events: Vec<Event>| {
        let names = events.into_iter().filter_map(|e| match e {
            Event::RelayNames(n) => Some(n.shown().map(String::from)),
            _ => None,
        });
        names.collect::<Vec<_>>()
    };
    let says = |b: &mut Bench, says: &str| {
        let NetEvent::Connected {
            one_time_remaining,
            signed_prekey,
            pass,
            max_file,
            keep_messages,
            keep_files: 2_592_000,
            waking: _,
            tcp,
            ..
        } = connected()
        else {
            unreachable!()
        };
        b.e.net_event(NetEvent::Connected {
            one_time_remaining,
            signed_prekey,
            pass,
            max_file,
            keep_messages,
            keep_files: 2_592_000,
            waking: Default::default(),
            tcp,
            standing: None,
            name: says.into(),
        });
        names(b.told())
    };
    assert_eq!(says(&mut b, ""), []);
    // what it says is cleaned: at most a line of 48 characters
    let long = format!(" Chez\n\u{202e}Zoé {}", "x".repeat(99));
    let shown = says(&mut b, &long)[0].clone().unwrap();
    assert!(shown.starts_with("ChezZoé x") && shown.chars().count() <= 48);
    assert_eq!(says(&mut b, "Chess"), [Some("Chess".into())]);
    assert_eq!(says(&mut b, "Chess"), [], "told once");
    b.e.command(Command::RenameRelay(" My club ".into()));
    assert_eq!(names(b.told()), [Some("My club".into())]);
    assert_eq!(says(&mut b, "Go"), [Some("My club".into())]);
    assert_eq!(b.e.st.relay_names.announced, "Go");
    b.e.command(Command::RenameRelay(String::new()));
    assert_eq!(names(b.told()), [Some("Go".into())]);
    // another relay has nothing of it
    b.e.command(Command::SetRelay("relay.example:4433".into()));
    assert_eq!(names(b.told()), [None]);
    assert_eq!(says(&mut b, "Go"), [Some("Go".into())]);
    b.e.command(Command::SetRelay("relay.example:4433".into()));
    assert_eq!(b.e.st.relay_names.announced, "Go", "the same relay");
    let pinned = format!("relay.example:4433#{}", "ab".repeat(32));
    b.e.command(Command::SetRelay(pinned));
    assert_eq!(b.e.st.relay_names.announced, "Go", "with its certificate");
    b.e.command(Command::SetRelay("other.example:4433".into()));
    assert_eq!(b.e.st.relay_names.announced, "");
}

#[tokio::test]
async fn acknowledgements_leave_in_frames_that_the_relay_takes() {
    let mut b = Bench::new("acks");
    let ids: Vec<u64> = (0..25_000).collect();
    b.e.held.acks = ids.clone();
    b.saved();
    let sent: Vec<Vec<u64>> = std::iter::from_fn(|| b.out.try_recv().ok())
        .map(|m| match m {
            ClientMsg::Ack { ids } => ids,
            m => panic!("{m:?}"),
        })
        .collect();
    assert_eq!(sent.iter().map(Vec::len).max(), Some(10_000));
    assert_eq!(sent.concat(), ids);
}

#[tokio::test]
async fn preferences_apply_at_once_within_their_bounds() {
    let mut b = Bench::new("preferences");
    b.friend();
    let conv = ConvId::Direct(*PEER);
    b.e.direct(
        *PEER,
        0,
        DirectContent::Message(Message::text(random(), 0, "0".into())),
    );
    let first = b.e.st.history[&conv][0].clone();
    for n in 1..1002 {
        let (id, body) = (random(), n.to_string());
        let m = first.clone();
        b.e.st.push_history(MessageView { id, body, ..m });
    }
    b.told();
    b.e.dirty = false;
    let search = ("search".to_string(), "alt-s".to_string());
    let longest = ("deafen".to_string(), "b".repeat(64));
    let long = [
        ("lock".to_string(), "a".repeat(65)),
        ("a".repeat(65), String::new()),
    ];
    let short = [search, longest];
    let many = (0..70).map(|n| (format!("z{n:02}"), String::new()));
    let wanted = Preferences {
        history: 5,
        text_size: 125,
        video: VideoQuality::Low,
        shortcuts: short.iter().cloned().chain(long).chain(many).collect(),
        ..Preferences::default()
    };
    b.e.command(Command::SetPreferences(wanted.clone()));
    // 64 at most, those that were too long among them
    let many = (0..60).map(|n| (format!("z{n:02}"), String::new()));
    let kept = Preferences {
        history: 1000,
        shortcuts: short.into_iter().chain(many).collect(),
        ..wanted
    };
    assert_eq!(b.e.st.preferences, kept);
    assert_eq!(b.e.snapshot().preferences, kept);
    assert!(b.e.dirty);
    assert_eq!(b.e.media.video.most(), 300_000);
    let told = b.told();
    let [Event::History { conv: of, messages }] = &told[..] else {
        panic!("{told:?}");
    };
    assert_eq!((*of, messages.len()), (conv, 1000));
    assert_eq!(messages[0].body, "2", "the oldest went");
    assert_eq!(b.e.st.history[&conv].len(), 1000);
    let more = Preferences {
        history: u32::MAX,
        ..kept
    };
    b.e.command(Command::SetPreferences(more));
    assert_eq!(b.e.st.preferences.history, 50_000);
    assert_eq!(b.told().len(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn how_the_relay_does_is_told_at_each_change() {
    let mut b = Bench::new("relay-health");
    let told = |b: &mut Bench| -> Vec<Health> {
        let told = b.told().into_iter().filter_map(|e| match e {
            Event::RelayHealth(h) => Some(h),
            _ => None,
        });
        told.collect()
    };
    let planned = |note: &str| Health {
        trouble: Some(Trouble::MessagesFull),
        maintenance: Some(Maintenance {
            start: 1,
            end: 2,
            note: note.into(),
        }),
    };
    let long = format!(" a\n\u{202e}b{}", "c".repeat(300));
    let shown = format!("ab{}", "c".repeat(MAX_NOTE - 2));
    b.e.server_msg(ServerMsg::Health(planned(&long)));
    b.e.server_msg(ServerMsg::Health(planned(&long)));
    assert_eq!(told(&mut b), [planned(&shown)], "cleaned, and once");
    b.e.net_event(offline());
    assert_eq!(told(&mut b), [], "the relay stopped, as it said");
    b.e.net_event(connected());
    assert_eq!(told(&mut b), [Health::default()], "until it says more");
    b.e.server_msg(ServerMsg::Health(planned("")));
    assert_eq!(told(&mut b), [planned("")]);
    let relay = "other.example:4433".to_string();
    b.e.command(Command::SetRelay(relay));
    assert_eq!(told(&mut b), [Health::default()], "another relay");
}
