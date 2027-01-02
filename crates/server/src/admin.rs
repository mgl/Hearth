//! How the commands of the operator (`clos-server status`, ...) speak to the
//! relay that runs: over the machine's own network, with a secret that the
//! relay writes in its data folder at each start. Who can read that folder has
//! the keys of the relay anyway. Nothing is open to other machines.
//!
//! A connection carries one request and its answer, a line of JSON each.

use crate::config::Config;
use crate::health::{self, Status};
use crate::store::{replace, write_private};
use crate::{Shared, alerts, members};
use anyhow::{Context, Result, bail};
use clos_crypto::prims::random;
use clos_proto::{Decision, Maintenance, MemberInfo, hex, short_code, typed_code};
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

const DOOR: &str = "admin.json";
/// The longest request.
const MAX_ASK: u64 = 64 << 10;
/// How long one may take, its answer included.
const TIMEOUT: Duration = Duration::from_secs(30);

/// What the commands find in the data folder.
#[derive(Serialize, Deserialize)]
struct Door {
    port: u16,
    secret: String,
}

#[derive(Serialize, Deserialize)]
struct Request {
    secret: String,
    ask: Ask,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Ask {
    Status,
    /// Announce it to everyone; `None`: it is over, or will not be.
    Maintenance(Option<Maintenance>),
    /// Send an alert, to see that it comes.
    TryAlert,
    /// Who may use the relay, who asks to, and who was refused.
    Members,
    /// About the one of these whose code is `who`.
    Decide {
        who: String,
        what: Decision,
    },
    /// Refuse all those who wait.
    RefuseAll,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Told {
    Done,
    /// Why not.
    Refused(String),
    Status(Box<Status>),
    Members {
        /// Whether that counts.
        private: bool,
        all: Vec<MemberInfo>,
    },
    /// So many.
    AllRefused(usize),
    /// What the one concerned is called.
    Decided(String),
}

async fn answer(shared: &Arc<Shared>, ask: Ask) -> Result<Told> {
    Ok(match ask {
        Ask::Status => Told::Status(Box::new(health::status(shared))),
        Ask::Maintenance(planned) => {
            health::announce(shared, planned)?;
            Told::Done
        }
        Ask::TryAlert => {
            let Config { alerts, name, .. } = shared.config.read().clone();
            if alerts.url.is_empty() {
                bail!("alerts.url is empty");
            }
            let text = alerts::signed(&name, "this is how alerts will look");
            alerts::send(&alerts, &text).await?;
            Told::Done
        }
        Ask::Members => Told::Members {
            private: shared.members.private(),
            all: shared.members.everyone(),
        },
        Ask::RefuseAll => {
            let refused = members::refuse_all(shared).await;
            Told::AllRefused(refused.map_err(|e| anyhow::anyhow!("not done: {e:?}"))?)
        }
        Ask::Decide { who, what } => {
            let all = shared.members.everyone();
            let m = find(&all, &who)?;
            let decided = members::decide(shared, None, m.id, what).await;
            decided.map_err(|e| anyhow::anyhow!("not done: {e:?}"))?;
            Told::Decided(m.name.clone())
        }
    })
}

/// The one of `all` whose code is `code`, as people type it.
fn find<'a>(all: &'a [MemberInfo], code: &str) -> Result<&'a MemberInfo> {
    let code = typed_code(code);
    let mut found = all
        .iter()
        .filter(|m| typed_code(&short_code(&m.id)) == code);
    match (found.next(), found.next()) {
        (Some(m), None) => Ok(m),
        (None, _) => bail!("nobody has this code: `clos-server members` shows them"),
        _ => bail!("two people have this code: answer in the app"),
    }
}

/// Where the commands come, for the relay whose data is in `dir`.
pub(crate) struct Commands {
    listener: TcpListener,
    secret: Arc<str>,
}

pub(crate) async fn open(dir: &Path) -> Result<Commands> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let door = Door {
        port: listener.local_addr()?.port(),
        secret: hex(&random::<32>()),
    };
    replace(dir, DOOR, &serde_json::to_vec(&door)?)?;
    Ok(Commands {
        listener,
        secret: door.secret.into(),
    })
}

/// Answer them, as long as the relay runs.
pub(crate) async fn serve(shared: Arc<Shared>, commands: Commands) {
    let Commands { listener, secret } = commands;
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            // out of descriptors: do not spin
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        let (shared, secret) = (shared.clone(), secret.clone());
        tokio::spawn(tokio::time::timeout(TIMEOUT, async move {
            let _ = receive(&shared, &secret, stream).await;
        }));
    }
}

/// The relay whose data is in `dir` stops.
pub(crate) fn closed(dir: &Path) {
    let _ = std::fs::remove_file(dir.join(DOOR));
}

async fn receive(shared: &Arc<Shared>, secret: &str, mut stream: TcpStream) -> Result<()> {
    let (read, mut write) = stream.split();
    let mut line = String::new();
    BufReader::new(read.take(MAX_ASK))
        .read_line(&mut line)
        .await?;
    let request: Request = serde_json::from_str(&line)?;
    let same = aws_lc_rs::constant_time::verify_slices_are_equal;
    same(request.secret.as_bytes(), secret.as_bytes())?;
    let told = answer(shared, request.ask).await;
    let told = told.unwrap_or_else(|e| Told::Refused(format!("{e:#}")));
    write.write_all(&serde_json::to_vec(&told)?).await?;
    Ok(write.shutdown().await?)
}

/// Ask the relay that runs with these settings.
pub async fn ask(config: &Config, ask: Ask) -> Result<Told> {
    let Some(dir) = &config.data else {
        bail!("`data` is empty: only a relay that has a data folder can be reached");
    };
    let none = || {
        format!(
            "no relay runs with the data folder {}: give the same settings as to the relay",
            dir.display()
        )
    };
    let door = std::fs::read(dir.join(DOOR)).with_context(none)?;
    let Door { port, secret } = serde_json::from_slice(&door)?;
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .await
        .with_context(none)?;
    let mut line = serde_json::to_vec(&Request { secret, ask })?;
    line.push(b'\n');
    let mut told = Vec::new();
    tokio::time::timeout(TIMEOUT, async {
        stream.write_all(&line).await?;
        stream.read_to_end(&mut told).await
    })
    .await
    .context("the relay does not answer")??;
    let told = serde_json::from_slice(&told).context("the relay is of another version")?;
    match told {
        Told::Refused(why) => bail!("{why}"),
        told => Ok(told),
    }
}

/// Copy what makes the relay itself to the folder `to`: its certificate and
/// keys, which the apps know it by. With them, another machine can take its
/// place. Returns the number of files.
pub fn back_up(config: &Config, to: &Path) -> Result<usize> {
    if !config.cluster.nodes.is_empty() {
        bail!("relays of a cluster are known by the file of cluster.secret: keep a copy of it");
    }
    let Some(dir) = &config.data else {
        bail!("`data` is empty: this relay has another certificate at each start");
    };
    let mut files = vec!["tls.cert.der".into(), "tls.key.der".into()];
    if let Ok(browsers) = std::fs::read_dir(dir.join("webtransport")) {
        for file in browsers {
            files.push(Path::new("webtransport").join(file?.file_name()));
        }
    }
    for file in &files {
        let of = || format!("copy {}", dir.join(file).display());
        let data = std::fs::read(dir.join(file)).with_context(of)?;
        let to = to.join(file);
        std::fs::create_dir_all(to.parent().unwrap_or(&to)).with_context(of)?;
        write_private(&to, &data).with_context(of)?;
    }
    Ok(files.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clos_proto::Standing;

    #[test]
    fn a_code_names_one_person_however_it_is_typed() {
        let of = |id: [u8; 32]| MemberInfo {
            id,
            name: String::new(),
            note: String::new(),
            since: 0,
            standing: Standing::Waiting,
            devices: 0,
        };
        // the same but for what the code does not show
        let mut twin = [0xAB; 32];
        twin[31] = 0;
        // and one with the same first half
        let mut near = [0xAB; 32];
        near[9] = 0;
        let all = [of([0xAB; 32]), of([1; 32]), of(near)];
        let code = "NENT-QAXB-NENT-QAXB";
        assert_eq!(short_code(&[0xAB; 32]), code);
        for typed in [code, "nentqaxbnentqaxb", " nent-qaxb nent-qaxb\n"] {
            assert_eq!(find(&all, typed).unwrap().id, [0xAB; 32]);
        }
        for wrong in ["", "NENT-QAXB", "NENT-QAXB-NENT-QAXC"] {
            let why = find(&all, wrong).unwrap_err().to_string();
            assert!(why.starts_with("nobody"), "{wrong}: {why}");
        }
        let all = [of([0xAB; 32]), of(twin)];
        assert!(find(&all, code).is_err());
    }
}
