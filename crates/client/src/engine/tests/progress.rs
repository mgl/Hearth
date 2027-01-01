//! Tests of what the user is told of a group while its members are written to
//! one by one, and of what goes out before the rest.

use super::club::*;
use super::crowd::crowd;
use super::*;
use crate::delta::GroupDelta;
use crate::engine::progress::Turn;
use crate::engine::relay::BYTES_AT_ONCE;

const SECOND: Duration = Duration::from_secs(1);
const LOOKS_EVERY: Duration = Duration::from_millis(250);

/// The requests asked of the relay since the last time.
fn asked(b: &mut Bench) -> Vec<u32> {
    b.saved();
    let sent = std::iter::from_fn(|| b.anon_out.try_recv().ok());
    let req = |m| match m {
        ClientMsg::Send { req, .. } => Some(req),
        _ => None,
    };
    sent.filter_map(req).collect()
}

fn takes(b: &mut Bench, req: u32) {
    b.e.server_msg(ServerMsg::Sent { req, full: vec![] });
}

/// What is told of the groups at `now`.
fn progress(b: &mut Bench, now: Instant) -> Vec<Option<(GroupStep, usize, usize)>> {
    while b.events.try_recv().is_ok() {}
    b.e.rounds_go_on(now);
    told(b)
}

fn told(b: &mut Bench) -> Vec<Option<(GroupStep, usize, usize)>> {
    let events = std::iter::from_fn(|| b.events.try_recv().ok());
    let of = |e| match e {
        Event::GroupProgress(_, p) => Some(p.map(|p: GroupProgress| (p.step, p.done, p.total))),
        _ => None,
    };
    events.filter_map(of).collect()
}

/// The outbox items for `who`.
fn items(b: &Bench, who: &[IdentityKey]) -> Vec<u32> {
    let all = b.e.st.outbox.iter();
    all.filter(|o| who.contains(&o.to[0].0))
        .map(|o| o.req)
        .collect()
}

#[tokio::test]
async fn what_a_crowd_is_told_lets_the_rest_go_first() {
    let mut b = Bench::new("turns");
    b.e.anon_event(offline());
    for (n, turn) in [
        (1, Turn::Names),
        (2, Turn::Crowd),
        (3, Turn::First),
        (4, Turn::Crowd),
        (5, Turn::First),
    ] {
        let from = b.e.st.outbox.len();
        b.e.enqueue(vec![*PEER], vec![n], None, false);
        b.e.takes_turn(from, turn);
    }
    let reqs: Vec<_> = b.e.st.outbox.iter().map(|o| o.req).collect();
    b.e.anon_event(connected());
    assert_eq!(asked(&mut b), [2, 4, 1, 3, 0].map(|i| reqs[i]));
    // what left the outbox is forgotten, however it did
    takes(&mut b, reqs[0]);
    assert_eq!(b.e.rounds.turn(reqs[0]), Turn::First);
    let old = b.e.st.outbox.iter_mut().find(|o| o.req == reqs[1]).unwrap();
    (old.ephemeral, old.created) = (true, 0);
    b.e.maintenance(now_millis());
    assert_eq!(b.e.rounds.turn(reqs[1]), Turn::First);
    assert_eq!(b.e.rounds.turn(reqs[3]), Turn::Crowd);
    let (req, code) = (reqs[3], ErrorCode::QueueFull);
    b.e.server_msg(ServerMsg::Error { req, code });
    assert_eq!(b.e.rounds.turn(reqs[3]), Turn::First);
}

#[tokio::test]
async fn recipients_are_named_once_for_a_connection() {
    let mut b = Bench::new("named-once");
    let other: IdentityKey = [9; 32];
    // as the relay gets them: (request, list or none, tags)
    let sent = |b: &mut Bench| {
        b.saved();
        let sent = std::iter::from_fn(|| b.anon_out.sent.try_recv().ok());
        let of = |m| match m {
            ClientMsg::Send { req, to, .. } => {
                Some((req, None, to.iter().map(|r| r.tag[0]).collect()))
            }
            ClientMsg::SendAgain {
                req, list, tags, ..
            } => Some((
                req,
                Some(list),
                tags.iter().map(|t| t[0]).collect::<Vec<_>>(),
            )),
            _ => None,
        };
        sent.filter_map(of).collect::<Vec<_>>()
    };
    let write = |b: &mut Bench, to: &[IdentityKey], n: u8| {
        let to = to.iter().map(|d| (*d, [n; 16])).collect();
        b.e.enqueue_with(to, vec![n], None, false, None, false);
        b.e.send_outbox();
        b.e.st.outbox.back().unwrap().req
    };
    let first = write(&mut b, &[*PEER, other], 1);
    assert_eq!(sent(&mut b), [(first, None, vec![1, 1])]);
    let second = write(&mut b, &[*PEER, other], 2);
    assert_eq!(sent(&mut b), [(second, Some(first), vec![2, 2])]);
    // others, or the same in another order, are another list
    let alone = write(&mut b, &[*PEER], 3);
    let turned = write(&mut b, &[other, *PEER], 4);
    assert_eq!(
        sent(&mut b),
        [(alone, None, vec![3]), (turned, None, vec![4, 4])]
    );
    // each list serves under the name of the message that brought it
    let third = write(&mut b, &[*PEER, other], 5);
    let fourth = write(&mut b, &[*PEER], 6);
    assert_eq!(
        sent(&mut b),
        [
            (third, Some(first), vec![5, 5]),
            (fourth, Some(alone), vec![6])
        ]
    );
    // a relay that no longer has a list is told all of them from then on,
    // and loses no message for it
    let refused = |req| ServerMsg::Error {
        req,
        code: ErrorCode::NotFound,
    };
    b.e.server_msg(refused(third));
    assert_eq!(sent(&mut b), [(third, None, vec![5, 5])]);
    b.e.server_msg(refused(fourth));
    assert_eq!(sent(&mut b), [(fourth, None, vec![6])]);
    let fifth = write(&mut b, &[*PEER], 7);
    assert_eq!(sent(&mut b), [(fifth, None, vec![7])]);
    // a message that named its recipients and is refused so is dropped
    let waiting = b.e.st.outbox.len();
    b.e.server_msg(refused(fifth));
    assert_eq!((b.e.st.outbox.len(), sent(&mut b)), (waiting - 1, vec![]));
    // the next connection knows none of them, and keeps them again
    b.e.anon_event(offline());
    b.e.anon_event(connected());
    let again: Vec<_> = sent(&mut b);
    assert_eq!(again.len(), waiting - 1);
    assert_eq!(again[0], (first, None, vec![1, 1]));
    assert_eq!(again[1], (second, Some(first), vec![2, 2]));
    assert_eq!(again[2], (alone, None, vec![3]));
}

#[tokio::test]
async fn only_what_is_about_a_large_group_comes_after() {
    let mut large = crowd("about").await;
    let mut small = Club::new("about-few").await;
    for (c, turn) in [(&mut large, Turn::Crowd), (&mut small, Turn::First)] {
        c.channel("staff", only(&[HELPER]), only(&[HELPER])).await;
        let (group, state) = (c.g, c.state(ANN).unwrap().clone());
        let names = state.keys();
        assert_eq!(names.len(), 2, "that of the channel, and of the group");
        let renamed = GroupState {
            name: "Other".into(),
            ..state.clone()
        };
        let key = |name: &GroupId| {
            let key = OwnSenderKey::generate();
            DirectContent::SenderKey(key.distribution(*name, &PEER))
        };
        let e = &c.all[ANN].e;
        for name in &names {
            assert_eq!(e.turn_of(&key(name)), turn);
        }
        assert_eq!(e.turn_of(&key(&random())), Turn::First);
        let change = GroupDelta::between(&state, &renamed).unwrap();
        for content in [
            DirectContent::GroupState(state),
            DirectContent::GroupChanged(change),
            DirectContent::GroupLeave { group },
        ] {
            assert_eq!(e.turn_of(&content), turn);
        }
        let hi = Message::text(random(), 1, "hi".into());
        assert_eq!(e.turn_of(&DirectContent::Message(hi)), Turn::First);
        let cards = Vec::new();
        assert_eq!(
            e.turn_of(&DirectContent::Cards { group, cards }),
            Turn::Names
        );
    }
}

#[tokio::test]
async fn no_more_is_sent_at_once_than_the_relay_takes() {
    let mut b = Bench::new("bytes");
    b.e.anon_event(offline());
    // to so many at once, it costs that part of what the relay takes
    let part = 1 << 16;
    let all = BYTES_AT_ONCE / part;
    for people in [all / 2, all / 2, all, all + 1, all / 2, 1] {
        let payload = vec![0; part - MESSAGE_COST];
        b.e.enqueue(vec![*PEER; people], payload, None, false);
    }
    let reqs: Vec<_> = b.e.st.outbox.iter().map(|o| o.req).collect();
    assert_eq!(reqs.len(), 6);
    b.e.anon_event(connected());
    assert_eq!(asked(&mut b), reqs[..2]);
    takes(&mut b, reqs[0]);
    assert_eq!(asked(&mut b), reqs[..0]);
    takes(&mut b, reqs[1]);
    assert_eq!(asked(&mut b), reqs[2..3]);
    takes(&mut b, reqs[2]);
    assert_eq!(asked(&mut b), reqs[3..4], "alone");
    takes(&mut b, reqs[3]);
    assert_eq!(asked(&mut b), reqs[4..]);
}

#[tokio::test]
async fn the_user_sees_how_many_were_invited_once_it_lasts() {
    let mut c = Club::new("inviting").await;
    let (bob, eve) = (c.id(BOB), c.id(EVE));
    let bobs = c.all[ANN].e.devices_of(&bob).to_vec();
    assert_eq!(bobs.len(), 2);
    let ann = &mut c.all[ANN];
    ann.e.rounds = Default::default();
    let stranger: IdentityKey = random();
    ann.e.command(Command::CreateGroup {
        name: "Late".into(),
        members: vec![bob, eve, stranger],
    });
    let start = Instant::now();
    ann.saved();
    ann.e.dirty = false;
    assert!(ann.e.is_busy(), "or nothing would wake us");
    let soon = start + SECOND / 2;
    assert_eq!(progress(ann, soon), [], "it may be over at once");
    let later = |n: u32| start + SECOND * (n + 1);
    let inviting = |done| Some((GroupStep::Inviting, done, 3));
    assert_eq!(progress(ann, later(0)), [inviting(0)]);
    assert_eq!(progress(ann, later(1)), [], "once");
    // a window that opens is told again
    while ann.events.try_recv().is_ok() {}
    ann.e.command(Command::Watch(true));
    assert_eq!(told(ann), [inviting(0)]);
    // both devices of Bob
    let to_bob = items(ann, &bobs);
    let (last, first) = to_bob.split_last().unwrap();
    assert!(!first.is_empty());
    first.iter().for_each(|r| takes(ann, *r));
    assert_eq!(progress(ann, later(2)), []);
    takes(ann, *last);
    let soon = later(2) + LOOKS_EVERY / 2;
    assert_eq!(progress(ann, soon), [], "not looked at all the time");
    assert_eq!(progress(ann, later(2) + LOOKS_EVERY), [inviting(1)]);
    // the relay knows nothing of the stranger: they are not waited for
    assert!(ann.e.inflight.remove(&stranger));
    assert_eq!(progress(ann, later(3)), [inviting(2)]);
    // unless there is no relay to ask
    ann.e.anon_connected = false;
    assert_eq!(progress(ann, later(4)), []);
    ann.e.dirty = false;
    assert!(!ann.e.is_busy(), "nothing moves");
    ann.e.anon_connected = true;
    let eves = ann.e.devices_of(&eve).to_vec();
    for r in items(ann, &eves) {
        takes(ann, r);
    }
    assert_eq!(progress(ann, later(5)), [None], "over");
    assert_eq!(progress(ann, later(6)), []);
    assert!(ann.e.rounds.is_empty());
}

#[tokio::test]
async fn the_user_sees_who_has_the_key_of_their_messages() {
    let mut c = Club::new("keys").await;
    let (bob, tom) = (c.id(BOB), c.id(TOM));
    let g = c.g;
    let bobs = c.all[ANN].e.devices_of(&bob).to_vec();
    let ann = &mut c.all[ANN];
    ann.e.rounds = Default::default();
    let says = |body: &str| Command::SendText {
        conv: ConvId::Group(g),
        channel: Some("general".into()),
        body: body.into(),
        reply: None,
    };
    let keys = |done, of| Some((GroupStep::GivingKeys, done, of));
    let start = Instant::now();
    let later = |n: u32| start + SECOND * (n + 2);
    // what the user did not write is not told of
    ann.e.st.own_keys.clear();
    let status = Status {
        text: "away".into(),
        until: None,
    };
    ann.e.command(Command::SetStatus(Some(status)));
    assert_eq!(progress(ann, later(0)), []);
    ann.e.command(says("hi"));
    assert_eq!(progress(ann, later(1)), [keys(0, 2)]);
    for r in items(ann, &bobs) {
        takes(ann, r);
    }
    // the next message changes nothing: they have the key
    ann.e.command(says("again"));
    assert_eq!(progress(ann, later(2)), [keys(1, 2)]);
    // two more are invited: that comes first
    ann.e.command(Command::AddGroupMembers {
        group: g,
        members: vec![tom, random()],
    });
    let inviting = |done, of| Some((GroupStep::Inviting, done, of));
    assert_eq!(progress(ann, later(3)), [inviting(0, 2)]);
    let toms = ann.e.devices_of(&tom).to_vec();
    for r in items(ann, &toms) {
        takes(ann, r);
    }
    assert_eq!(progress(ann, later(4)), [inviting(1, 2)]);
    ann.e.command(Command::AddGroupMembers {
        group: g,
        members: vec![random(), random(), random()],
    });
    assert_eq!(progress(ann, later(5)), [inviting(1, 5)], "with the first");
    // a group that is gone is not spoken of
    ann.e.st.groups.remove(&g);
    assert_eq!(progress(ann, later(6)), [None]);
}

#[tokio::test]
async fn those_who_come_together_are_named_together() {
    let mut c = crowd("together").await;
    let (group, bob, eve) = (c.g, c.id(BOB), c.id(EVE));
    let ann = &mut c.all[ANN];
    ann.e.name_newcomers(None);
    ann.saved();
    ann.e.st.outbox.clear();
    // the first one learns who is there at once, the others soon after, in
    // one message to them all
    ann.e.pass_card(bob, group, true, true);
    let alone = ann.e.st.outbox.len();
    assert!(alone > 0);
    ann.e.pass_card(eve, group, true, true);
    assert_eq!(ann.e.st.outbox.len(), alone, "not one by one");
    let names = |b: &Bench| {
        let turn = |o: &&OutboxItem| b.e.rounds.turn(o.req) == Turn::Names;
        b.e.st.outbox.iter().filter(turn).count()
    };
    assert_eq!(names(ann), alone);
    ann.e.name_newcomers(None);
    let told = ann.e.st.outbox.iter().skip(alone);
    let told: Vec<Vec<_>> = told
        .map(|o| o.to.iter().map(|(d, _)| *d).collect())
        .collect();
    let [there, new] = &told[..] else {
        panic!("{}", told.len());
    };
    let (bobs, eves) = (ann.e.devices_of(&bob), ann.e.devices_of(&eve));
    assert!(eves.iter().all(|d| new.contains(d) && !there.contains(d)));
    assert!(bobs.iter().all(|d| there.contains(d) && !new.contains(d)));
    assert_eq!(names(ann), alone + 2);
    // what the user writes there comes after the keys, before the names
    let from = ann.e.st.outbox.len();
    ann.e.command(Command::SendText {
        conv: ConvId::Group(group),
        channel: Some("general".into()),
        body: "hi".into(),
        reply: None,
    });
    let new: Vec<_> = ann.e.st.outbox.iter().skip(from).collect();
    assert!(!new.is_empty());
    assert!(new.iter().all(|o| ann.e.rounds.turn(o.req) == Turn::Crowd));
}
