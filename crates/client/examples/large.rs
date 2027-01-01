//! How long a large group takes on a real relay:
//! `cargo run --release -p hearth-client --no-default-features --example large -- <server> <scratch-dir> [members]`.
//!
//! One creates the group, then writes, renames it, removes someone and writes
//! again. Each time, prints when half of the members and all of them had it.

use hearth_client::*;
use std::time::{Duration, Instant};
use tokio::task::JoinSet;

/// Waits until each of `all` had an event that `is` it.
async fn each(what: &str, from: Instant, all: &[ClientHandle], is: fn(&Event) -> bool) {
    let mut waits = JoinSet::new();
    for c in all {
        let events = c.events.clone();
        waits.spawn(async move {
            while !is(&events.recv().await.expect("an engine that runs")) {}
            from.elapsed()
        });
    }
    let mut times = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(60), async {
        while let Some(t) = waits.join_next().await {
            times.extend(t);
        }
    })
    .await;
    let (n, half) = (times.len(), times.get(all.len() / 2));
    println!(
        "{what}: {n} of {}, half {half:?}, all {:?}",
        all.len(),
        times.last()
    );
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let [_, server, scratch, ..] = &args[..] else {
        anyhow::bail!("usage: large <server> <scratch-dir> [members]");
    };
    let members = args.get(3).and_then(|a| a.parse().ok()).unwrap_or(1000);
    let mut all = Vec::new();
    for i in 0..members {
        let c = start_in_runtime(ClientConfig {
            server: Some(server.into()),
            data_dir: std::path::Path::new(scratch).join(i.to_string()),
            passphrase: None,
            audio: false,
        })?;
        all.push(c);
    }
    let start = Instant::now();
    each("connected", start, &all, |e| {
        matches!(e, Event::Connection(ConnState::Connected { .. }))
    })
    .await;
    let (me, others) = all.split_first().expect("members");
    let start = Instant::now();
    me.send(Command::CreateGroup {
        name: "Everybody".into(),
        members: others.iter().map(|c| c.me).collect(),
    });
    each("group created", start, others, |e| {
        matches!(e, Event::Group(_))
    })
    .await;
    let group = loop {
        if let Event::Group(g) = me.events.recv().await? {
            break g.id;
        }
    };
    let conv = ConvId::Group(group);
    for c in others {
        c.send(Command::Accept(conv));
    }
    tokio::time::sleep(Duration::from_secs(5)).await;
    let say = |body: &str| Command::SendText {
        conv,
        channel: None,
        body: body.into(),
        reply: None,
    };
    let message = |e: &Event| matches!(e, Event::Message(_));
    for what in ["first message", "second message"] {
        let start = Instant::now();
        me.send(say(what));
        each(what, start, others, message).await;
    }
    let start = Instant::now();
    others[0].send(say("someone else's"));
    each("first message of another", start, &others[1..], message).await;
    let start = Instant::now();
    me.send(Command::RenameGroup {
        group,
        name: "Renamed".into(),
    });
    each(
        "renamed",
        start,
        others,
        |e| matches!(e, Event::Group(g) if g.name == "Renamed"),
    )
    .await;
    let start = Instant::now();
    let (last, rest) = others.split_last().expect("others");
    me.send(Command::RemoveGroupMember {
        group,
        member: last.me,
    });
    me.send(say("after the removal"));
    each("removed someone, then wrote", start, rest, message).await;
    Ok(())
}
