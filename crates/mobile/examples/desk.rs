//! What a phone needs around it, for trying the app by hand and in its tests:
//! a relay, a computer to join and a friend who answers.
//!
//!   cargo run -p hearth-mobile --example desk -- [address the phone reaches]
//!
//! It prints the text of the QR code, then accepts the phone that reads it.
//! With `10.0.2.2:7443`, an emulator reaches this computer. The relay and the
//! profiles last as long as the program.

use anyhow::{Context, Result};
use hearth_client::*;

fn say(h: &ClientHandle, conv: ConvId, channel: Option<String>, body: String) {
    h.send(Command::SendText {
        conv,
        channel,
        body,
        reply: None,
    });
}

#[tokio::main]
async fn main() -> Result<()> {
    let seen = std::env::args().nth(1);
    let port = seen.as_ref().and_then(|a| a.rsplit(':').next());
    let relay = hearth_server::start(hearth_server::Config {
        listen: format!("0.0.0.0:{}", port.unwrap_or("0")).parse()?,
        ..Default::default()
    })
    .await?;
    let here = format!("127.0.0.1:{}", relay.addr.port());
    let dirs = std::env::temp_dir().join(format!("hearth-desk-{}", std::process::id()));
    let open = |who: &str| {
        let h = start(ClientConfig {
            server: Some(here.clone()),
            data_dir: dirs.join(who),
            passphrase: None,
            audio: false,
        });
        h.inspect(|h| h.send(Command::SetDisplayName(who.into())))
    };
    let (alex, sam) = (open("Alex")?, open("Sam")?);
    for (h, id, name) in [(&alex, sam.me, "Sam"), (&sam, alex.me, "Alex")] {
        let name = name.into();
        h.send(Command::AddContact { id, name });
    }
    alex.send(Command::CreateGroup {
        name: "Hiking".into(),
        members: vec![sam.me],
    });
    let mut hiking = None;
    let hello = "Are you coming on Sunday?".to_string();
    say(&sam, ConvId::Direct(alex.me), None, hello);

    // Sam answers everything, calls too, and calls back once each time
    let back = alex.me;
    tokio::spawn(async move {
        let mut called = 0;
        while let Ok(e) = sam.events.recv().await {
            match e {
                // not what tells of a call
                Event::Message(m) if !m.outgoing && m.call.is_none() => {
                    let answer = format!("You said: {}", m.body);
                    say(&sam, m.conv, m.channel, answer);
                }
                Event::IncomingCall { call, .. } => {
                    called += 1;
                    sam.send(Command::AcceptCall(call));
                }
                Event::Call(None) if called % 2 == 1 => {
                    called += 1;
                    sam.send(Command::StartCall(back));
                }
                _ => {}
            }
        }
    });

    let mut asked = false;
    let mut pinned = None;
    loop {
        match alex.events.recv().await.context("the computer stopped")? {
            Event::Relay(r) => pinned = Some(r),
            // what the phone is to copy has arrived
            Event::Message(_) if !asked => {
                asked = true;
                alex.send(Command::LinkDevice);
            }
            // several voice rooms, one with someone in it
            Event::Group(g) if hiking.is_none() => {
                hiking = Some(g.id);
                let (group, name) = (g.id, "Planning".into());
                alex.send(Command::AddRoom { group, name });
            }
            Event::Linking(LinkStep::Code(code)) => {
                let mut relay = pinned.clone().context("no relay yet")?;
                relay.addr = seen.clone().unwrap_or(relay.addr);
                println!("{}", DeviceLink { code, relay }.link());
            }
            Event::Linking(LinkStep::Confirm { check, .. }) => {
                println!("The phone must show {check}");
                alex.send(Command::ConfirmDevice);
            }
            Event::Error(e) => eprintln!("{e}"),
            _ => {}
        }
    }
}
