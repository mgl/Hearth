//! What the operator of a relay asks it, and what it tells by itself.

mod common;

use clos_crypto::identity::Identity;
use clos_proto::{ClientMsg, Health, Maintenance, ServerMsg, now_millis, short_code};
use clos_server::admin::{self, Ask, Told};
use clos_server::config::AlertFormat;
use clos_server::{Config, health::Status};
use common::Peer;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

const TEN: Duration = Duration::from_secs(10);

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let name = format!("clos-operator-{name}-{}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        Self(dir)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn config(dir: &Path) -> Config {
    Config {
        name: "Chess".into(),
        listen: "127.0.0.1:0".parse().unwrap(),
        data: Some(dir.into()),
        ..Default::default()
    }
}

async fn status(config: &Config) -> Status {
    match admin::ask(config, Ask::Status).await.unwrap() {
        Told::Status(s) => *s,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn the_commands_reach_the_relay_that_runs() {
    let dir = Folder::new("commands");
    let config = config(&dir.0);
    let none = admin::ask(&config, Ask::Status).await.unwrap_err();
    assert!(none.to_string().contains("no relay runs"), "{none:#}");
    let server = clos_server::start(config.clone()).await.unwrap();
    let mut here = Peer::new(server.addr).await;
    let start = Instant::now();
    let s = loop {
        // from its first look on
        let s = status(&config).await;
        if s.disk.is_some() || cfg!(not(unix)) {
            break s;
        }
        assert!(start.elapsed() < TEN, "it never looks");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!((s.name.as_str(), s.connections.used), ("Chess", 1));
    assert_eq!(s.connections.max, config.connections.max as u64);
    assert_eq!(s.files.max, config.files.storage);
    assert_eq!(s.messages.max, config.messages.storage);
    assert_eq!((s.relays.used, s.relays.max), (1, 1));
    assert_eq!(s.maintenance, None);

    // announced to those who are there and to those who come
    let now = now_millis();
    let planned = Maintenance {
        start: now + 60_000,
        end: now + 120_000,
        note: "a new disk".into(),
    };
    let ask = Ask::Maintenance(Some(planned.clone()));
    assert_eq!(admin::ask(&config, ask).await.unwrap(), Told::Done);
    let maintenance = Some(planned.clone());
    let told = ServerMsg::Health(Health {
        trouble: None,
        maintenance: maintenance.clone(),
    });
    assert_eq!(here.next().await, told);
    assert_eq!(status(&config).await.maintenance, maintenance);
    assert_eq!(Peer::new(server.addr).await.next().await, told);
    // who is anonymous is told nothing
    assert_eq!(Peer::anonymous(server.addr).await.sync().await, []);

    // and it holds over a restart
    server.shutdown().await;
    assert!(!dir.0.join("admin.json").exists());
    let stopped = admin::ask(&config, Ask::Status).await.unwrap_err();
    assert!(stopped.to_string().contains("no relay runs"), "{stopped:#}");
    let server = clos_server::start(config.clone()).await.unwrap();
    let mut back = Peer::new(server.addr).await;
    assert_eq!(back.next().await, told);
    admin::ask(&config, Ask::Maintenance(None)).await.unwrap();
    assert_eq!(back.next().await, ServerMsg::Health(Health::default()));
    admin::ask(&config, Ask::Maintenance(None)).await.unwrap();
    assert_eq!(back.sync().await, [], "nothing changed");

    // what the disk refuses is told
    std::fs::create_dir(dir.0.join("maintenance.json")).unwrap();
    assert!(admin::ask(&config, Ask::Maintenance(None)).await.is_err());
    server.shutdown().await;
}

/// Runs the program as an operator does: how it ends and what it says.
async fn run(config: &Config, args: &[&str]) -> (i32, String) {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_clos-server"));
    command.args(args);
    command.arg("--data").arg(config.data.as_ref().unwrap());
    let run = tokio::task::spawn_blocking(move || command.output());
    let out = run.await.unwrap().unwrap();
    let text = [out.stdout, out.stderr].concat();
    (out.status.code().unwrap(), String::from_utf8(text).unwrap())
}

#[tokio::test]
async fn the_program_says_how_the_relay_does() {
    let dir = Folder::new("program");
    let mut config = config(&dir.0);
    let (code, says) = run(&config, &["status"]).await;
    assert!(code == 2 && says.contains("no relay runs"), "{code} {says}");
    let server = clos_server::start(config.clone()).await.unwrap();
    let (code, says) = run(&config, &["status"]).await;
    assert!(code == 0 && says.contains("All is well."), "{code} {says}");
    let (code, says) = run(&config, &["status", "--json"]).await;
    let json: serde_json::Value = serde_json::from_str(&says).unwrap();
    assert_eq!((code, &json["name"]), (0, &"Chess".into()));

    let args = ["maintenance", "--lasts", "1 hour", "--note", "a new disk"];
    let (code, says) = run(&config, &args).await;
    assert!(code == 0 && says.contains("over in 1 hour"), "{says}");
    assert_eq!(
        status(&config).await.maintenance.unwrap().note,
        "a new disk"
    );
    assert_eq!(run(&config, &["maintenance", "--over"]).await.0, 0);
    assert_eq!(status(&config).await.maintenance, None);
    server.shutdown().await;

    config.connections.max = 1;
    let server = clos_server::start(config.clone()).await.unwrap();
    let _here = Peer::new(server.addr).await;
    let start = Instant::now();
    while status(&config).await.problems.is_empty() {
        assert!(start.elapsed() < 2 * TEN, "nothing wrong is seen");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let (code, says) = run(&config, &["status"]).await;
    assert!(
        code == 1 && says.contains("connections.max"),
        "{code} {says}"
    );
    server.shutdown().await;
}

#[tokio::test]
async fn the_program_answers_those_who_ask_to_join() {
    let dir = Folder::new("join");
    let mut config = config(&dir.0);
    let server = clos_server::start(config.clone()).await.unwrap();
    let (code, says) = run(&config, &["members"]).await;
    assert!(code == 0 && says.contains("open to all"), "{says}");
    server.shutdown().await;
    config.private = true;
    let server = clos_server::start(config.clone()).await.unwrap();
    let mut asks = Vec::new();
    for name in ["Ann", "Bob", "Eve"] {
        let mut p = Peer::knock(server.addr, Identity::generate()).await;
        let (name, note) = (name.into(), String::new());
        p.send(&ClientMsg::AskToJoin { name, note }).await;
        assert!(matches!(p.next().await, ServerMsg::Outside { .. }));
        asks.push(short_code(&p.id.public));
    }
    let (code, says) = run(&config, &["requests"]).await;
    assert!(code == 0 && !says.contains("open to all"), "{says}");
    assert!(asks.iter().all(|a| says.contains(a)), "{says}");
    let (code, says) = run(&config, &["accept", &asks[0], "--operator"]).await;
    assert!(code == 0 && says.contains("Ann"), "{says}");
    let (code, says) = run(&config, &["refuse", &asks[1]]).await;
    assert!(code == 0 && says.contains("Bob"), "{says}");
    let (code, says) = run(&config, &["refuse", "--all"]).await;
    assert!(code == 0 && says.contains("refused: 1"), "{says}");
    let (_, says) = run(&config, &["members"]).await;
    assert!(says.contains("Ann") && says.contains(&asks[0]), "{says}");
    assert_ne!(run(&config, &["accept", "0000-0000-0000-0000"]).await.0, 0);
    server.shutdown().await;
}

#[tokio::test]
async fn who_has_not_the_secret_is_not_answered() {
    let dir = Folder::new("secret");
    let config = config(&dir.0);
    let server = clos_server::start(config.clone()).await.unwrap();
    status(&config).await;
    let door = dir.0.join("admin.json");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&door).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let mut known: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&door).unwrap()).unwrap();
    known["secret"] = "0".repeat(64).into();
    std::fs::write(&door, known.to_string()).unwrap();
    assert!(admin::ask(&config, Ask::Status).await.is_err());
    server.shutdown().await;
}

/// Takes one request: its content type and its body. The relay looks at itself
/// every 15 seconds: what it finds may wait for the next look.
async fn posted(listener: &tokio::net::TcpListener, status: &str) -> (String, String) {
    let asked = tokio::time::timeout(2 * TEN, listener.accept()).await;
    let (mut stream, _) = asked.expect("no request").unwrap();
    let (read, mut write) = stream.split();
    let mut read = BufReader::new(read);
    let (mut kind, mut length) = (String::new(), 0);
    loop {
        let mut line = String::new();
        read.read_line(&mut line).await.unwrap();
        let line = line.trim().to_lowercase();
        if line.is_empty() {
            break;
        }
        if let Some(k) = line.strip_prefix("content-type: ") {
            kind = k.into();
        }
        if let Some(n) = line.strip_prefix("content-length: ") {
            length = n.parse().unwrap();
        }
    }
    let mut body = vec![0; length];
    read.read_exact(&mut body).await.unwrap();
    let answer = format!("HTTP/1.1 {status}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
    write.write_all(answer.as_bytes()).await.unwrap();
    (kind, String::from_utf8(body).unwrap())
}

#[tokio::test]
async fn alerts_go_where_the_operator_asked() {
    let dir = Folder::new("alerts");
    let mut config = config(&dir.0);
    let server = clos_server::start(config.clone()).await.unwrap();
    status(&config).await;
    let none = admin::ask(&config, Ask::TryAlert).await.unwrap_err();
    assert!(none.to_string().contains("alerts.url is empty"), "{none:#}");

    let there = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    config.alerts.url = format!("http://{}/secret", there.local_addr().unwrap());
    let text = "Chess: this is how alerts will look";
    for (format, kind, body) in [
        (AlertFormat::Text, "", text.to_string()),
        (
            AlertFormat::Slack,
            "application/json",
            format!(r#"{{"text":"{text}"}}"#),
        ),
        (
            AlertFormat::Discord,
            "application/json",
            format!(r#"{{"content":"{text}"}}"#),
        ),
    ] {
        config.alerts.format = format;
        server.reload(&config).unwrap();
        let (told, got) =
            tokio::join!(admin::ask(&config, Ask::TryAlert), posted(&there, "200 OK"));
        assert_eq!(told.unwrap(), Told::Done);
        assert_eq!(got, (kind.into(), body));
    }
    let (told, _) = tokio::join!(
        admin::ask(&config, Ask::TryAlert),
        posted(&there, "404 Not Found")
    );
    let why = format!("{:#}", told.unwrap_err());
    assert!(why.contains("404") && !why.contains("secret"), "{why}");
    server.shutdown().await;

    // what the relay finds by itself: as many connections as allowed
    config.connections.max = 1;
    let server = clos_server::start(config.clone()).await.unwrap();
    let _here = Peer::new(server.addr).await;
    let (_, body) = posted(&there, "200 OK").await;
    assert!(body.contains("Chess: nearly at the limit"), "{body}");
    let problems = status(&config).await.problems;
    assert!(problems.iter().any(|p| body.contains(p)), "{problems:?}");
    server.shutdown().await;
}

#[tokio::test]
async fn a_copy_of_the_keys_makes_the_same_relay() {
    let (dir, copy) = (Folder::new("keys"), Folder::new("copy"));
    let first = config(&dir.0);
    assert!(admin::back_up(&first, &copy.0).is_err(), "no relay yet");
    let server = clos_server::start(first.clone()).await.unwrap();
    let known = (server.cert_der.clone(), server.web_hashes());
    // while it runs
    assert!(admin::back_up(&first, &copy.0).unwrap() > 2);
    server.shutdown().await;
    let server = clos_server::start(config(&copy.0)).await.unwrap();
    assert_eq!((server.cert_der.clone(), server.web_hashes()), known);
    server.shutdown().await;

    let mut other = first.clone();
    other.data = None;
    assert!(admin::back_up(&other, &copy.0).is_err());
    let mut other = first;
    other.cluster.nodes = vec!["a:1".into()];
    let why = admin::back_up(&other, &copy.0).unwrap_err().to_string();
    assert!(why.contains("cluster.secret"), "{why}");
}
