//! Tests of what who joins a group is given of what was said before.

use super::club::*;
use super::*;
use crate::content::Said;

async fn let_in(c: &mut Club, who: usize) {
    let (group, members) = (c.g, vec![c.id(who)]);
    c.does(ANN, Command::AddGroupMembers { group, members })
        .await;
}

#[tokio::test]
async fn who_joins_is_given_the_last_messages() {
    let mut c = Club::new("past").await;
    let (conv, group) = (c.conv(), c.g);
    c.channel("staff", only(&[HELPER]), Access::Everyone).await;
    c.says(BOB, "staff", "secret").await;
    let first = c.says(EVE, "general", "first").await.unwrap();
    let spam = c.says(EVE, "general", "spam").await.unwrap();
    c.says(ANN, "general", "last").await;
    let (emoji, on) = ("👍".to_string(), true);
    let react = Command::React {
        conv,
        id: first,
        emoji,
        on,
    };
    c.does(BOB, react).await;
    c.does(
        BOB,
        Command::PinMessage {
            conv,
            id: first,
            on,
        },
    )
    .await;
    c.does(BOB, Command::RemoveMessage { group, id: spam })
        .await;
    c.told(TOM);
    let_in(&mut c, TOM).await;
    assert_eq!(c.texts(TOM), ["first", "last"]);
    let m = c.message(TOM, &first).unwrap();
    assert_eq!((m.from, m.given), (c.id(EVE), Some(c.id(ANN))));
    assert!(m.pinned() && !m.outgoing);
    assert_eq!(m.reactions, [("👍".to_string(), vec![c.id(BOB)])]);
    assert_eq!(c.view(TOM).unread, 0, "nothing new");
    let told = c.told(TOM);
    assert!(!told.iter().any(|e| matches!(e, Event::Message(_))));
    let all = |e: &Event| matches!(e, Event::History { messages, .. } if messages.len() == 2);
    assert!(told.iter().any(all));
    // its author still has a say
    let edit = Command::EditMessage {
        conv,
        id: first,
        body: "changed".into(),
    };
    c.does(EVE, edit).await;
    assert_eq!(c.texts(TOM), ["changed", "last"]);
}

#[tokio::test]
async fn who_joins_sees_where_links_lead_and_what_was_forwarded() {
    let mut c = Club::new("past-links").await;
    let conv = c.conv();
    let id = c.says(EVE, "general", "see https://a.org").await.unwrap();
    let other = c.says(EVE, "general", "see https://b.org").await.unwrap();
    let preview = Preview {
        url: "https://a.org".into(),
        title: "A".into(),
        text: "about\u{202e} it".into(),
        picture: Some(Arc::new(b"no picture".to_vec())),
    };
    for id in [id, other] {
        let m = c.all[ANN].e.message(&conv, &id).unwrap();
        m.preview = Some(preview.clone());
        m.forwarded = id == other;
    }
    let_in(&mut c, TOM).await;
    let seen = c.message(TOM, &id).unwrap();
    let shown = seen.preview.as_ref().unwrap();
    assert_eq!((&*shown.title, &*shown.text), ("A", "about it"));
    assert!(shown.picture.is_none() && !seen.forwarded);
    let seen = c.message(TOM, &other).unwrap();
    assert!(seen.preview.is_none(), "of another link");
    assert!(seen.forwarded);
}

#[tokio::test]
async fn an_administrator_may_choose_to_give_nothing() {
    let mut c = Club::new("no-past").await;
    let group = c.g;
    c.says(EVE, "general", "between us").await;
    c.does(ANN, Command::GivePast { group, on: false }).await;
    let_in(&mut c, TOM).await;
    assert_eq!(c.members(TOM), [ANN, BOB, EVE, TOM]);
    assert!(c.texts(TOM).is_empty());
    c.says(EVE, "general", "hello").await;
    assert_eq!(c.texts(TOM), ["hello"]);
}

#[tokio::test]
async fn who_joins_is_given_so_many_messages_and_those_pinned() {
    let mut c = Club::new("much-past").await;
    let (g, eve, now) = (c.g, c.id(EVE), now_millis());
    let long = "x".repeat(2000);
    let id = |n: usize| {
        let mut id = [0; 16];
        id[..8].copy_from_slice(&(n as u64 + 1).to_le_bytes());
        id
    };
    for n in 0..PAST_MESSAGES + 10 {
        let message = Message {
            lifetime: Some(7200),
            ..Message::text(id(n), now - 10_000 + n as u64, format!("{n} {long}"))
        };
        let channel = "general".into();
        let content = GroupContent::Message { channel, message };
        c.all[ANN].e.group_content(g, eve, now, content, &g);
    }
    let conv = c.conv();
    for (n, left) in [(3, 90_000), (4, 60_000)] {
        let m = c.all[ANN].e.message(&conv, &id(n)).unwrap();
        m.expires = Some(now + left);
        m.pin = Some(Pin {
            on: n == 3,
            by: eve,
            at: 1,
        });
    }
    let last = c.all[ANN].e.message(&conv, &id(PAST_MESSAGES)).unwrap();
    last.expires = Some(1);
    let_in(&mut c, TOM).await;
    let h = &c.all[TOM].e.st.history[&conv];
    let numbers: Vec<usize> = h
        .iter()
        .map(|m| m.body.split(' ').next().unwrap().parse().unwrap())
        .collect();
    let mut wanted: Vec<_> = (10..PAST_MESSAGES + 10).collect();
    wanted.retain(|n| *n != PAST_MESSAGES);
    wanted.insert(0, 3);
    assert_eq!(numbers, wanted);
    let expires = h[0].expires.unwrap();
    assert!(expires <= now + 95_000, "no longer than for the others");
    assert!(expires >= now + 80_000);
}

#[tokio::test]
async fn only_who_let_us_in_tells_the_past_and_not_too_much() {
    let mut c = Club::new("false-past").await;
    c.says(EVE, "general", "now").await;
    let (group, ann, bob, eve) = (c.g, c.id(ANN), c.id(BOB), c.id(EVE));
    let said = |id: usize, from, channel: &str| {
        let mut long = [0; 16];
        long[..8].copy_from_slice(&(id as u64 + 1).to_le_bytes());
        Said {
            from,
            channel: channel.into(),
            message: Message::text(long, id as u64, id.to_string()),
            edited: false,
            reactions: vec![
                ("👍".into(), vec![ann, ann]),
                ("👍".into(), vec![bob]),
                ("text".into(), vec![bob]),
                ("🔥".into(), vec![]),
            ],
            pin: Some(Pin {
                on: true,
                by: ann,
                at: u64::MAX,
            }),
            preview: None,
            forwarded: false,
        }
    };
    let past = |messages| DirectContent::Past { group, messages };
    // one who did not, and one who did but is no administrator any more
    for by in [ann, bob] {
        let e = &mut c.all[EVE].e;
        e.st.groups.get_mut(&group).unwrap().by = by;
        e.direct(bob, 0, past(vec![said(0, ann, "general")]));
        assert_eq!(c.texts(EVE), ["now"]);
    }
    let e = &mut c.all[EVE].e;
    e.st.groups.get_mut(&group).unwrap().by = ann;
    e.st.blocked.insert(bob, String::new());
    let some = vec![
        said(1, eve, "general"),
        said(1, eve, "general"),
        said(2, ann, "none"),
        said(3, bob, "general"),
    ];
    c.all[EVE].e.direct(ann, 0, past(some));
    assert_eq!(c.texts(EVE), ["1", "now"], "in its place");
    let m = &c.all[EVE].e.st.history[&c.conv()][0];
    assert!(m.outgoing && m.status == MessageStatus::Sent && m.pin.is_none());
    assert_eq!(m.reactions, [("👍".to_string(), vec![ann])]);
    let many = (10..400).map(|n| said(n, ann, "general")).collect();
    c.all[EVE].e.direct(ann, 0, past(many));
    c.all[EVE]
        .e
        .direct(ann, 0, past(vec![said(500, ann, "general")]));
    assert_eq!(c.texts(EVE).len(), PAST_MESSAGES + MAX_PINS + 1);
}

#[tokio::test]
async fn what_is_not_for_who_joins_is_not_sent_to_them() {
    let mut c = Club::new("past-sent").await;
    c.channel("staff", only(&[HELPER]), Access::Everyone).await;
    c.says(BOB, "staff", "secret").await;
    let kept = c.says(ANN, "general", "kept").await.unwrap();
    let failed = c.says(ANN, "general", "failed").await.unwrap();
    let (conv, g, new) = (c.conv(), c.g, random());
    let ann = &mut c.all[ANN];
    ann.e.message(&conv, &failed).unwrap().status = MessageStatus::Failed;
    let state = &mut ann.e.st.groups.get_mut(&g).unwrap().state;
    state.members.push(new);
    ann.e.give_past(&g, new);
    let sent = ann.waiting(new);
    let [DirectContent::Past { messages, .. }] = &sent[..] else {
        panic!("{sent:?}");
    };
    let ids: Vec<_> = messages.iter().map(|s| s.message.id).collect();
    assert_eq!(ids, [kept]);
}
