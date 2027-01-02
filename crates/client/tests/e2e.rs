//! End-to-end scenario: real relay server + several headless clients over
//! loopback QUIC. Exercises 1:1 and group messaging, offline delivery across a
//! client restart (persisted ratchets), membership changes, 1:1 calls and group
//! voice media.

use clos_client::*;
use std::path::PathBuf;
use std::time::Duration;

struct Peer {
    h: ClientHandle,
    dir: PathBuf,
}

fn tmp() -> PathBuf {
    let n: u64 = rand_u64();
    std::env::temp_dir().join(format!("clos-e2e-{n:x}"))
}

fn rand_u64() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos() as u64,
    );
    h.finish()
}

fn start(server: &str, dir: PathBuf) -> Peer {
    let h = start_in_runtime(ClientConfig {
        server: Some(server.into()),
        data_dir: dir.clone(),
        passphrase: None,
        audio: false,
    })
    .unwrap();
    Peer { h, dir }
}

/// Shut a client down and wait until it has saved its state and released its
/// data directory, so that it can start again from it.
async fn stop(p: Peer) {
    let stopped = tokio::task::spawn_blocking(move || p.h.stop(Duration::from_secs(10)));
    assert!(stopped.await.unwrap(), "client stopped in time");
}

async fn wait<T>(p: &Peer, what: &str, mut f: impl FnMut(&Event) -> Option<T>) -> T {
    let fut = async {
        loop {
            let e = p.h.events.recv().await.expect("event channel closed");
            if let Some(t) = f(&e) {
                return t;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(15), fut)
        .await
        .unwrap_or_else(|_| panic!("timeout waiting for {what}"))
}

async fn until(f: impl Fn() -> bool) {
    let fut = async {
        while !f() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let limit = Duration::from_secs(10);
    let done = tokio::time::timeout(limit, fut).await;
    done.expect("the relay is not in the state expected");
}

async fn connected(p: &Peer) {
    let tcp = wait(p, "connection", |e| match e {
        Event::Connection(ConnState::Connected { tcp, .. }) => Some(*tcp),
        _ => None,
    })
    .await;
    assert!(!tcp, "UDP works here: QUIC, not the TCP fallback");
}

async fn text(p: &Peer, body: &str) -> MessageView {
    wait(p, body, |e| match e {
        Event::Message(m) if m.body == body && !m.outgoing => Some(m.clone()),
        _ => None,
    })
    .await
}

async fn seen(p: &Peer, who: IdentityKey, shown: Presence) {
    wait(p, "presence", |e| {
        matches!(e, Event::Presence { id, presence } if *id == who && *presence == shown)
            .then_some(())
    })
    .await;
}

fn relay_config(listen: &str) -> clos_server::Config {
    clos_server::Config {
        listen: listen.parse().unwrap(),
        ..Default::default()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn full_scenario() {
    let config = relay_config("127.0.0.1:0");
    scenario(vec![clos_server::start(config).await.unwrap()]).await;
}

/// The same with each client on another relay of a cluster.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn full_scenario_across_relays() {
    let free = || {
        let udp = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        udp.local_addr().unwrap().to_string()
    };
    let nodes = [free(), free(), free()];
    let secret = tmp();
    std::fs::write(&secret, format!("{:032x}", rand_u64())).unwrap();
    let mut relays = Vec::new();
    for node in &nodes {
        let mut config = relay_config(node);
        config.cluster.nodes = nodes.to_vec();
        config.cluster.node = node.clone();
        config.cluster.secret = Some(secret.clone());
        relays.push(clos_server::start(config).await.unwrap());
    }
    scenario(relays).await;
    std::fs::remove_file(secret).unwrap();
}

async fn scenario(relays: Vec<clos_server::ServerHandle>) {
    let _ = tracing_subscriber::fmt()
        .with_env_filter("clos=debug")
        .with_test_writer()
        .try_init();
    let addrs: Vec<_> = relays.iter().map(|r| r.addr.to_string()).collect();
    let addr = |i: usize| addrs[i % addrs.len()].as_str();

    let a = start(addr(0), tmp());
    let b = start(addr(1), tmp());
    let c = start(addr(2), tmp());
    for p in [&a, &b, &c] {
        connected(p).await;
    }

    // ---- 1:1 text, both directions, profile exchange
    a.h.send(Command::SetDisplayName("Alice".into()));
    a.h.send(Command::AddContact {
        id: b.h.me,
        name: "Bob".into(),
    });
    a.h.send(Command::SendText {
        conv: ConvId::Direct(b.h.me),
        channel: None,
        body: "hi bob".into(),
        reply: None,
    });
    let m = text(&b, "hi bob").await;
    assert_eq!(m.from, a.h.me);
    wait(&a, "sent status", |e| {
        matches!(
            e,
            Event::MessageStatus {
                status: MessageStatus::Sent,
                ..
            }
        )
        .then_some(())
    })
    .await;
    b.h.send(Command::AddContact {
        id: a.h.me,
        name: "Alice".into(),
    });
    b.h.send(Command::SendText {
        conv: ConvId::Direct(a.h.me),
        channel: None,
        body: "hi alice".into(),
        reply: None,
    });
    text(&a, "hi alice").await;
    for i in 0..20 {
        a.h.send(Command::SendText {
            conv: ConvId::Direct(b.h.me),
            channel: None,
            body: format!("burst {i}"),
            reply: None,
        });
    }
    text(&b, "burst 19").await;

    // ---- group creation and messaging
    a.h.send(Command::AddContact {
        id: c.h.me,
        name: "Carol".into(),
    });
    a.h.send(Command::CreateGroup {
        name: "Team".into(),
        members: vec![b.h.me, c.h.me],
    });
    let g = wait(&b, "group invite", |e| match e {
        Event::Group(g) if g.name == "Team" => Some(g.id),
        _ => None,
    })
    .await;
    wait(&c, "group invite", |e| {
        matches!(e, Event::Group(gv) if gv.id == g).then_some(())
    })
    .await;
    a.h.send(Command::SendText {
        conv: ConvId::Group(g),
        channel: None,
        body: "welcome".into(),
        reply: None,
    });
    text(&b, "welcome").await;
    text(&c, "welcome").await;
    c.h.send(Command::SendText {
        conv: ConvId::Group(g),
        channel: None,
        body: "thanks from c".into(),
        reply: None,
    });
    let thanks = text(&a, "thanks from c").await;
    text(&b, "thanks from c").await;

    // ---- replies, and what becomes of a message
    let (conv, id) = (ConvId::Group(g), thanks.id);
    a.h.send(Command::SendText {
        conv,
        channel: None,
        body: "any time".into(),
        reply: Some(id.into()),
    });
    assert_eq!(text(&b, "any time").await.reply, Some(id.into()));
    a.h.send(Command::React {
        conv,
        id,
        emoji: "👍".into(),
        on: true,
    });
    c.h.send(Command::EditMessage {
        conv,
        id,
        body: "thanks!".into(),
    });
    wait(&b, "both changes", |e| match e {
        Event::MessageChanged(m) if m.id == id => {
            (m.body == "thanks!" && m.reactions == [("👍".into(), vec![a.h.me])]).then_some(())
        }
        _ => None,
    })
    .await;
    c.h.send(Command::DeleteMessage { conv, id });
    wait(&b, "deletion", |e| {
        matches!(e, Event::MessageDeleted { id: gone, .. } if *gone == id).then_some(())
    })
    .await;

    // ---- who is online, for those who tell, and what people say
    for p in [&b, &a] {
        p.h.send(Command::SetSharing(Sharing {
            with: Audience::Contacts,
            invisible: false,
        }));
    }
    seen(&a, b.h.me, Presence::Online).await;
    seen(&b, a.h.me, Presence::Online).await;
    let status = Status {
        text: "On holiday".into(),
        until: None,
    };
    a.h.send(Command::SetStatus(Some(status.clone())));
    wait(&b, "status", |e| match e {
        Event::Contact(c) if c.id == a.h.me => (c.status.as_ref() == Some(&status)).then_some(()),
        _ => None,
    })
    .await;
    b.h.send(Command::SetSharing(Sharing {
        with: Audience::Contacts,
        invisible: true,
    }));
    seen(&a, b.h.me, Presence::Offline).await;

    // ---- offline delivery + restart with persisted state
    let d_dir = tmp();
    let d = start(addr(1), d_dir.clone());
    connected(&d).await;
    let d_id = d.h.me;
    // each device list is kept by two relays
    let copies = relays.len().min(2);
    let records = || relays.iter().map(|r| r.records()).sum::<usize>();
    until(|| records() == 4 * copies).await;
    stop(d).await;
    a.h.send(Command::SendText {
        conv: ConvId::Direct(d_id),
        channel: None,
        body: "you were offline".into(),
        reply: None,
    });
    wait(&a, "queued on server", |e| matches!(e, Event::MessageStatus { status: MessageStatus::Sent, conv: ConvId::Direct(x), .. } if *x == d_id).then_some(())).await;
    // the message, and the profile a sends to a new contact before it
    // (its queue is under the key of d's device, which only a knows)
    let queued = || relays.iter().map(|r| r.queued_messages()).sum::<usize>();
    until(|| queued() == 2 * copies).await;
    let d = start(addr(2), d_dir.clone());
    assert_eq!(d.h.me, d_id, "identity persisted");
    text(&d, "you were offline").await;
    d.h.send(Command::SendText {
        conv: ConvId::Direct(a.h.me),
        channel: None,
        body: "got it".into(),
        reply: None,
    });
    text(&a, "got it").await;
    // restart again: ratchet state must survive
    stop(d).await;
    let d = start(addr(2), d_dir.clone());
    connected(&d).await;
    a.h.send(Command::SendText {
        conv: ConvId::Direct(d_id),
        channel: None,
        body: "after restart".into(),
        reply: None,
    });
    text(&d, "after restart").await;

    // ---- 1:1 call with E2E media
    a.h.send(Command::StartCall(b.h.me));
    let call = wait(&b, "incoming call", |e| match e {
        Event::IncomingCall { call, from } if *from == a.h.me => Some(*call),
        _ => None,
    })
    .await;
    b.h.send(Command::AcceptCall(call));
    let call = wait(&a, "call active", |e| match e {
        Event::Call(Some(cv)) if cv.connected(&b.h.me) => Some(cv.clone()),
        _ => None,
    })
    .await;
    // these clients have no sound: the call says so
    assert_eq!(call.audio_error.as_deref(), Some("audio disabled"));
    wait(&b, "call active", |e| match e {
        Event::Call(Some(cv)) if cv.connected(&a.h.me) => Some(()),
        _ => None,
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await; // key switch-over delay
    for _ in 0..50 {
        a.h.send_raw_media_frame(&[0xAB; 80]);
        b.h.send_raw_media_frame(&[0xCD; 80]);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (sa, sb) = (a.h.media_stats(), b.h.media_stats());
    assert!(sb.received >= 40, "B received {sb:?}");
    assert!(sa.received >= 40, "A received {sa:?}");
    assert_eq!(sb.rejected, 0);
    // the UI's quality indicator: a report each second during the call
    let q = wait(&b, "call quality", |e| match e {
        Event::CallQuality(q) => Some(*q),
        _ => None,
    })
    .await;
    assert!(q.bitrate >= 12_000 && q.packet_ms >= 20, "{q:?}");
    assert_eq!(q.grade(), QualityGrade::Good, "{q:?}");
    // a new device choice reopens the call's sound devices (none here, audio
    // is off) and reports the call again, just before the choice itself
    let choice = DeviceChoice {
        input: Some(AudioDevice {
            id: "mic-2".into(),
            name: "Second microphone".into(),
        }),
        output: None,
        camera: None,
    };
    b.h.send(Command::SetAudioDevices(choice.clone()));
    let mut last = None;
    wait(&b, "device choice", |e| match e {
        Event::DeviceChoice(d) if *d == choice => Some(()),
        e => {
            last = Some(e.clone());
            None
        }
    })
    .await;
    if cfg!(feature = "audio") {
        assert!(matches!(last, Some(Event::Call(Some(_)))), "{last:?}");
    }
    b.h.send(Command::LeaveCall);
    wait(&a, "call ended", |e| {
        matches!(e, Event::Call(None)).then_some(())
    })
    .await;

    // ---- group voice: 3 participants
    for p in [&a, &b, &c] {
        p.h.send(Command::JoinVoice(g));
    }
    let mut voice_room = None;
    for (p, others) in [
        (&a, [b.h.me, c.h.me]),
        (&b, [a.h.me, c.h.me]),
        (&c, [a.h.me, b.h.me]),
    ] {
        let room = wait(p, "voice keys", |e| match e {
            Event::Call(Some(cv)) if others.iter().all(|o| cv.connected(o)) => Some(cv.id),
            _ => None,
        })
        .await;
        assert_eq!(*voice_room.get_or_insert(room), room, "one room");
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    let before = (b.h.media_stats().received, c.h.media_stats().received);
    for _ in 0..30 {
        a.h.send_raw_media_frame(&[1; 60]);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(b.h.media_stats().received - before.0 >= 25);
    assert!(c.h.media_stats().received - before.1 >= 25);
    c.h.send(Command::LeaveCall);

    // ---- member removal: C must not read new messages, and the voice
    // room, derived from the group secret, moves where C cannot follow
    a.h.send(Command::RemoveGroupMember {
        group: g,
        member: c.h.me,
    });
    let mut new_room = None;
    for (p, other) in [(&a, b.h.me), (&b, a.h.me)] {
        let room = wait(p, "new voice room", |e| match e {
            Event::Call(Some(cv))
                if Some(cv.id) != voice_room
                    && cv.participants == [other]
                    && cv.connected(&other) =>
            {
                Some(cv.id)
            }
            _ => None,
        })
        .await;
        assert_eq!(*new_room.get_or_insert(room), room, "A and B meet again");
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    let before = b.h.media_stats().received;
    for _ in 0..30 {
        a.h.send_raw_media_frame(&[2; 60]);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(b.h.media_stats().received - before >= 25);
    for p in [&a, &b] {
        p.h.send(Command::LeaveCall);
    }
    wait(&c, "removed", |e| {
        matches!(e, Event::GroupRemoved(x) if *x == g).then_some(())
    })
    .await;
    wait(&b, "membership update", |e| {
        matches!(e, Event::Group(gv) if gv.id == g && gv.members.len() == 2).then_some(())
    })
    .await;
    a.h.send(Command::SendText {
        conv: ConvId::Group(g),
        channel: None,
        body: "without carol".into(),
        reply: None,
    });
    text(&b, "without carol").await;
    b.h.send(Command::SendText {
        conv: ConvId::Group(g),
        channel: None,
        body: "still without carol".into(),
        reply: None,
    });
    text(&a, "still without carol").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    while let Ok(e) = c.h.events.try_recv() {
        if let Event::Message(m) = e {
            assert!(
                !m.body.contains("without carol"),
                "removed member decrypted a message"
            );
        }
    }

    // ---- a link: C comes back with it, B lets them in as an administrator
    a.h.send(Command::SetGroupAdmin {
        group: g,
        member: b.h.me,
        admin: true,
    });
    let both = [a.h.me, b.h.me];
    wait(&b, "admin role", |e| {
        matches!(e, Event::Group(gv) if gv.id == g && gv.admins == both).then_some(())
    })
    .await;
    b.h.send(Command::SetGroupLink { group: g, on: true });
    let link = wait(&b, "the link", |e| match e {
        Event::Group(gv) if gv.id == g => gv.link,
        _ => None,
    })
    .await;
    let invite = GroupInvite {
        group: g,
        link,
        name: "back".into(),
        admins: vec![b.h.me],
        relay: None,
    };
    let invite = GroupInvite::parse(&invite.link()).unwrap();
    c.h.send(Command::JoinGroup(invite));
    for p in [&a, &b, &c] {
        wait(p, "three again", |e| {
            matches!(e, Event::Group(gv) if gv.id == g && gv.accepted && gv.members.len() == 3)
                .then_some(())
        })
        .await;
    }
    c.h.send(Command::SendText {
        conv: ConvId::Group(g),
        channel: None,
        body: "back by the link".into(),
        reply: None,
    });
    for p in [&a, &b] {
        text(p, "back by the link").await;
    }

    // ---- both administrators go, one after the other: the group is C's
    a.h.send(Command::LeaveGroup(g));
    wait(&b, "the last to run it", |e| {
        matches!(e, Event::Group(gv) if gv.id == g && gv.admins == [b.h.me] && gv.members.len() == 2)
            .then_some(())
    })
    .await;
    b.h.send(Command::LeaveGroup(g));
    wait(&c, "admin role", |e| {
        matches!(e, Event::Group(gv) if gv.id == g && gv.admins == [c.h.me] && gv.members == [c.h.me])
            .then_some(())
    })
    .await;

    // b, invisible, sees a go
    let a_id = a.h.me;
    a.h.send(Command::Shutdown);
    seen(&b, a_id, Presence::Offline).await;
    for p in [&b, &c, &d] {
        p.h.send(Command::Shutdown);
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    for p in [a, b, c, d] {
        let _ = std::fs::remove_dir_all(&p.dir);
    }
    for r in relays {
        r.shutdown().await;
    }
}
