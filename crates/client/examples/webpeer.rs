//! Headless test peer for the browser build:
//! `cargo run -p hearth-client --example webpeer -- <server> <data-dir>`.
//! Prints its identity, then answers every direct message with an echo (and
//! accepts whoever writes to it), so a browser client can be checked end to end.

use hearth_client::*;

#[tokio::main(flavor = "multi_thread")]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let c = start_in_runtime(ClientConfig {
        server: args[1].clone(),
        data_dir: args[2].clone().into(),
        passphrase: None,
        audio: false,
    })?;
    c.send(Command::SetDisplayName("Bob".into()));
    println!("webpeer id {}", identity_to_string(&c.me));
    loop {
        match c.events.recv().await? {
            Event::Connection(ConnState::Connected { .. }) => println!("webpeer connected"),
            Event::Message(m) if !m.outgoing => {
                println!("webpeer got: {}", m.body);
                if let ConvId::Direct(from) = m.conv {
                    c.send(Command::AddContact {
                        id: from,
                        name: "Web".into(),
                    });
                    c.send(Command::SendText {
                        conv: m.conv,
                        channel: None,
                        body: format!("écho : {}", m.body),
                    });
                }
            }
            _ => {}
        }
    }
}
