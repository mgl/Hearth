//! What a group of many people costs its members and the relay.
//!
//! For the figures of a large one:
//! `N=1000 cargo test --profile ci -p hearth-client --lib scale -- --ignored --nocapture`

use super::*;
use hearth_crypto::identity::Identity;
use hearth_crypto::x3dh::PrekeyStore;

/// What the relay was asked for something.
#[derive(Debug, Default)]
struct Cost {
    messages: usize,
    /// Bytes that we send.
    up: usize,
    /// Bytes that the relay hands to the members.
    down: usize,
}

/// Someone we have a session with.
fn person(b: &mut Bench) -> IdentityKey {
    let (id, keys) = (Identity::generate(), PrekeyStore::new(now_millis()));
    let bundle = PrekeyBundle {
        key: id.key().clone(),
        signed_prekey: keys.signed_prekey(&id),
        one_time: None,
    };
    let p = b.e.st.sessions.start(&b.e.id, &bundle).unwrap();
    b.knows(p);
    p
}

/// What we have to send, each message acknowledged as the relay does.
fn cost(b: &mut Bench) -> Cost {
    let mut cost = Cost::default();
    loop {
        b.saved();
        let asked: Vec<_> = std::iter::from_fn(|| b.anon_out.try_recv().ok()).collect();
        if asked.is_empty() {
            return cost;
        }
        for m in asked {
            cost.messages += 1;
            cost.up += encode(&m).unwrap().len();
            if let ClientMsg::Send { req, to, payload } = m {
                cost.down += to.len() * payload.len();
                b.e.server_msg(ServerMsg::Sent { req, full: vec![] });
            }
        }
    }
}

/// Our group of `n`, and what becomes of it costs.
async fn costs(n: usize) -> Vec<(&'static str, Duration, Cost)> {
    let mut b = Bench::new("scale");
    b.online();
    let all: Vec<_> = (1..n).map(|_| person(&mut b)).collect();
    cost(&mut b);
    let (last, members) = all.split_last().unwrap();
    let mut costs = Vec::new();
    let mut step = |b: &mut Bench, what, f: &dyn Fn(&mut Engine, GroupId)| {
        let g = b.e.st.groups.keys().next().copied().unwrap_or_default();
        let since = Instant::now();
        f(&mut b.e, g);
        let took = since.elapsed();
        costs.push((what, took, cost(b)));
    };
    step(&mut b, "create", &|e, _| {
        e.create_group("many", members.to_vec());
    });
    let write = |e: &mut Engine, g| {
        e.command(Command::SendText {
            conv: ConvId::Group(g),
            channel: None,
            body: "hello".into(),
            reply: None,
        });
    };
    step(&mut b, "first message", &write);
    step(&mut b, "message", &write);
    step(&mut b, "rename", &|e, g| e.rename_group(g, "all of us"));
    step(&mut b, "add someone", &|e, g| e.add_members(g, vec![*last]));
    step(&mut b, "remove someone", &|e, g| {
        e.remove_member(g, members[0])
    });
    step(&mut b, "message after that", &write);
    step(&mut b, "enter a voice room", &|e, g| {
        e.join_voice(g, "general")
    });
    step(&mut b, "leave it", &|e, _| e.leave_call());
    b.flush().await;
    // what a message then costs the disk
    let g = *b.e.st.groups.keys().next().unwrap();
    write(&mut b.e, g);
    let since = Instant::now();
    b.flush().await;
    println!("a save takes {:?}", since.elapsed());
    costs
}

#[tokio::test(flavor = "multi_thread")]
async fn a_large_group_costs_each_member_next_to_nothing() {
    let n = LARGE_GROUP + 20;
    let costs = costs(n).await;
    let of = |what: &str| &costs.iter().find(|(w, ..)| *w == what).unwrap().2;
    for (what, each) in [
        ("message", 256),
        ("rename", 512),
        ("add someone", 1024),
        ("remove someone", 512),
        ("message after that", 256),
        ("enter a voice room", 256),
        ("leave it", 256),
    ] {
        let cost = of(what);
        assert!(cost.down <= n * each, "{what}: {cost:?}");
        // each on their own only for a new secret
        let alone = what == "remove someone";
        assert!(alone || cost.messages < 6, "{what}: {cost:?}");
        assert!(alone || cost.up < n * 100 + 30_000, "{what}: {cost:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measure"]
async fn measure() {
    let n = std::env::var("N").map_or(MAX_MEMBERS, |n| n.parse().unwrap());
    for (what, took, c) in costs(n).await {
        let (up, down) = (c.up / 1000, c.down / 1000);
        println!(
            "{what:20} {took:>9.1?} {:5} messages, {up:6} kB up, {down:6} kB down",
            c.messages
        );
    }
}
