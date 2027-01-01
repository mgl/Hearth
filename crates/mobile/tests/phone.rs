//! A phone joins the identity of a computer, over a real relay.

use hearth_client::{
    ClientConfig, ClientHandle, Command, ConvId, DeviceLink, Event, IdentityKey, LinkStep,
};
use hearth_mobile::*;
use std::sync::Arc;
use std::time::Duration;

async fn soon<T>(what: &str, f: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(20), f)
        .await
        .unwrap_or_else(|_| panic!("timeout waiting for {what}"))
}

async fn event<T>(h: &ClientHandle, what: &str, mut f: impl FnMut(Event) -> Option<T>) -> T {
    soon(what, async {
        loop {
            if let Some(t) = f(h.events.recv().await.unwrap()) {
                return t;
            }
        }
    })
    .await
}

/// Until the phone shows what `f` looks for.
async fn shows<T>(c: &Client, what: &str, f: impl Fn(&Client) -> Option<T>) -> T {
    soon(what, async {
        loop {
            if let Some(t) = f(c) {
                return t;
            }
            match c.next().await.expect("the client stopped") {
                Change::Error { text } => panic!("waiting for {what}: {text}"),
                Change::Joined => panic!("waiting for {what}: joined"),
                _ => {}
            }
        }
    })
    .await
}

async fn joined(c: &Client) {
    soon("the profile", async {
        while c.next().await.expect("the client stopped") != Change::Joined {}
    })
    .await
}

fn is(c: &Client, account: Account) -> Option<Home> {
    Some(c.home()).filter(|h| h.account == account)
}

/// The text of the last message of a conversation, and its status.
fn last(c: &Client, conversation: &str) -> Option<(String, Status)> {
    let m = c.messages(conversation.into(), None).pop()?;
    Some((m.body, m.status))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_joins_a_computer_and_writes() {
    let relay = hearth_server::start(hearth_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    })
    .await
    .unwrap();
    let dirs = std::env::temp_dir().join(format!("hearth-phone-{}", std::process::id()));
    let computer = |who: &str| {
        let config = ClientConfig {
            server: Some(relay.addr.to_string()),
            data_dir: dirs.join(who),
            passphrase: None,
            audio: false,
        };
        hearth_client::start(config).unwrap()
    };
    let phone_dir = dirs.join("phone").to_string_lossy().into_owned();
    let open = |key: &str| Client::open(phone_dir.clone(), key.into());

    let (main, bob) = (computer("main"), computer("bob"));
    for (h, id, name) in [(&main, bob.me, "Bob"), (&bob, main.me, "Alice")] {
        let name = name.into();
        h.send(Command::AddContact { id, name });
    }
    let say = |h: &ClientHandle, to, body: &str| {
        h.send(Command::SendText {
            conv: ConvId::Direct(to),
            channel: None,
            body: body.into(),
            reply: None,
        })
    };
    say(&bob, main.me, "hello");
    // the start of a JPEG of one pixel
    let face = vec![
        0xff, 0xd8, 0xff, 0xc0, 0, 11, 8, 0, 1, 0, 1, 1, 1, 0x11, 0, 0xff, 0xd9,
    ];
    bob.send(Command::SetDisplayName("Bob".into()));
    bob.send(Command::SetPicture(Some(face.clone())));
    let mut pinned = None;
    event(&main, "the message", |e| match e {
        Event::Relay(r) => {
            pinned = Some(r);
            None
        }
        Event::Message(_) => Some(()),
        _ => None,
    })
    .await;

    let phone: Arc<Client> = open("key").unwrap();
    let home = shows(&phone, "a new profile", |c| is(c, Account::New)).await;
    assert!(home.conversations.is_empty());
    assert!(matches!(
        phone.join("hearth://add/x".into(), "Phone".into()),
        Err(JoinError::NotACode)
    ));
    let relay = pinned.expect("the relay's certificate");
    let ask = async || {
        main.send(Command::LinkDevice);
        let code = event(&main, "a code", |e| match e {
            Event::Linking(LinkStep::Code(c)) => Some(c),
            _ => None,
        })
        .await;
        let relay = relay.clone();
        let link = DeviceLink { code, relay }.link();
        phone.join(link, "Phone".into()).unwrap();
        shows(&phone, "the digits", |c| {
            let home = c.home();
            (home.joining == Joining::Compare).then_some(home.check)
        })
        .await
    };
    ask().await;
    phone.cancel_join();
    shows(&phone, "the end of the wait", |c| {
        (c.home().joining == Joining::No).then_some(())
    })
    .await;
    main.send(Command::CancelLinking);
    let digits = ask().await;
    let on_main = event(&main, "the request", |e| match e {
        Event::Linking(LinkStep::Confirm { name, check }) if name == "Phone" => Some(check),
        _ => None,
    })
    .await;
    assert_eq!(digits, on_main);
    main.send(Command::ConfirmDevice);
    phone.confirm_join();
    shows(&phone, "the wait or the copy", |c| {
        (c.home().joining != Joining::Compare).then_some(())
    })
    .await;
    joined(&phone).await;
    phone.stop();
    assert!(phone.next().await.is_none(), "it has stopped");

    assert!(matches!(open("other key"), Err(OpenError::WrongKey)));
    let phone = open("key").unwrap();
    let home = shows(&phone, "the copy", |c| is(c, Account::Joined)).await;
    let [with_bob] = &home.conversations[..] else {
        panic!("{home:?}")
    };
    assert_eq!((&*with_bob.title, &*with_bob.preview), ("Bob", "hello"));
    let id = with_bob.id.clone();
    let m = &phone.messages(id.clone(), None)[0];
    assert_eq!((&*m.author, &*m.body, m.mine), ("Bob", "hello", false));

    shows(&phone, "the picture", |c| {
        (c.picture(id.clone()) == Some(face.clone())).then_some(())
    })
    .await;

    phone.send_text(id.clone(), None, "  ".into(), None);
    phone.send_text(id.clone(), None, "from my phone".into(), Some(m.id.clone()));
    let sent = Some(("from my phone".to_string(), Status::Sent));
    shows(&phone, "the message sent", |c| {
        (last(c, &id) == sent).then_some(())
    })
    .await;
    let quoted = phone.messages(id.clone(), None).pop().unwrap().reply;
    assert_eq!(quoted.unwrap().text, "hello");
    for (h, who) in [(&bob, "Bob"), (&main, "the computer")] {
        event(h, who, |e| {
            matches!(e, Event::Message(m) if m.body == "from my phone").then_some(())
        })
        .await;
    }

    // the names and texts written here follow the language of the phone
    let author = || {
        let mine = phone
            .messages(id.clone(), None)
            .into_iter()
            .rfind(|m| m.mine);
        mine.unwrap().author
    };
    assert_eq!(author(), "Me");
    speak("fr".into());
    assert_eq!(author(), "Moi");
    speak("en".into());

    // the relay says what it signs with, and takes no address of a service
    // that it does not know
    assert_eq!(phone.wake_key().map(|k| k.len()), Some(65));
    let wake_at = |key: usize, auth: usize| {
        let url = "https://example.org/".into();
        phone.wake_at(url, vec![4; key], vec![1; auth])
    };
    assert!(!wake_at(64, 16) && !wake_at(65, 15));
    assert!(wake_at(65, 16));
    soon("the refusal", async {
        while phone.next().await.expect("the client stopped") != Change::NotWoken {}
    })
    .await;

    say(&bob, main.me, "nice");
    let told = soon("the alert", async {
        loop {
            if let Change::Alert { title, body, .. } = phone.next().await.unwrap() {
                return (title, body);
            }
        }
    })
    .await;
    assert_eq!(told, ("Bob".to_string(), "nice".to_string()));
    shows(&phone, "one unread", |c| {
        let news = last(c, &id).is_some_and(|(body, _)| body == "nice");
        (news && c.home().conversations[0].unread > 0).then_some(())
    })
    .await;
    phone.mark_read(id.clone());
    shows(&phone, "none unread", |c| {
        (c.home().conversations[0].unread == 0).then_some(())
    })
    .await;
    call(&bob, main.me, &phone, &id).await;
    enter(&bob, &main, &phone).await;
    phone.stop();
    soon("the end", async { while phone.next().await.is_some() {} }).await;
    let _ = std::fs::remove_dir_all(dirs);
}

/// The phone enters one of the voice rooms of a group.
async fn enter(bob: &ClientHandle, main: &ClientHandle, phone: &Client) {
    main.send(Command::CreateGroup {
        name: "Club".into(),
        members: vec![bob.me],
    });
    let group = event(main, "the group", |e| match e {
        Event::Group(g) => Some(g.id),
        _ => None,
    })
    .await;
    let name = "Quiet".to_string();
    main.send(Command::AddRoom { group, name });
    let club = shows(phone, "two rooms", |c| {
        let mut all = c.home().conversations.into_iter();
        all.find(|c| c.rooms.len() == 2)
    })
    .await;
    phone.enter(club.id.clone(), "Quiet".into());
    event(bob, "the phone in the room", |e| match e {
        Event::Group(g) => {
            let quiet = g.rooms.iter().find(|r| r.name == "Quiet")?;
            (quiet.people == [main.me]).then_some(())
        }
        _ => None,
    })
    .await;
    let call = shows(phone, "the call", |c| c.home().in_call).await;
    assert_eq!(
        (call.title, call.conversation),
        ("Club · Quiet".into(), club.id)
    );
    phone.hang_up();
}

/// Bob calls, twice, and sends back what he hears of the phone.
async fn call(bob: &ClientHandle, me: IdentityKey, phone: &Client, with_bob: &str) {
    let rings = async || {
        bob.send(Command::StartCall(me));
        let ringing = soon("the ringing", async {
            loop {
                if let Change::Rings { ringing } = phone.next().await.unwrap() {
                    return ringing;
                }
            }
        })
        .await;
        assert_eq!(ringing.from, "Bob");
        assert_eq!(phone.home().ringing, std::slice::from_ref(&ringing));
        ringing.call
    };
    phone.decline(rings().await);
    assert!(phone.home().ringing.is_empty());
    event(bob, "the refusal", |e| {
        matches!(e, Event::Call(None)).then_some(())
    })
    .await;

    phone.answer(rings().await);
    assert!(phone.home().ringing.is_empty());
    let in_call = shows(phone, "Bob in the call", |c| {
        let call = c.home().in_call?;
        call.people.iter().any(|p| p.connected).then_some(call)
    })
    .await;
    assert_eq!((&*in_call.title, &*in_call.conversation), ("Bob", with_bob));
    assert_eq!((in_call.trouble, in_call.muted), (None, false));

    // 20 ms of a tone at a time, as a phone gives them
    let mut tone = (0..).map(|i| (f32::sin(i as f32 * 0.03) * 8000.0) as i16);
    let loudest = soon("the voice to come back", async {
        // for a second: the sound of a call that begins is over then
        let mut sent_back = 0;
        loop {
            heard(tone.by_ref().take(960).flat_map(i16::to_le_bytes).collect());
            for (_, _, packet) in bob.take_media_frames() {
                bob.send_raw_media_frame(&packet);
                sent_back += 1;
            }
            let played = play(1920);
            assert_eq!(played.len(), 1920);
            let samples = played.as_chunks().0.iter().map(|s| i16::from_le_bytes(*s));
            let loudest = samples.map(i16::unsigned_abs).max().unwrap();
            if sent_back > 50 && loudest > 1000 {
                return loudest;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(loudest < 20_000, "{loudest}");

    phone.mute(true);
    shows(phone, "a closed microphone", |c| {
        c.home().in_call.filter(|c| c.muted)
    })
    .await;
    phone.hang_up();
    shows(phone, "the end of the call", |c| {
        c.home().in_call.is_none().then_some(())
    })
    .await;
    // silence, at once
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(play(4), [0; 4]);
    phone.call(with_bob.into());
    event(bob, "the phone's call", |e| {
        matches!(e, Event::IncomingCall { .. }).then_some(())
    })
    .await;
    phone.hang_up();
}
