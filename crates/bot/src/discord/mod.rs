//! Runs a bot written for Discord, as it is: `hearth-bot discord python3 bot.py`
//! is the program of a bot like any other (`talk`), and starts that one with a
//! server beside it that answers as Discord would. Nothing goes to Discord.
//!
//! What both have is done; the rest is refused, and the log says it.

mod api;
mod commands;
mod ids;
mod server;
mod words;
mod world;

use anyhow::{Context, Result, ensure};
use api::{Bridge, Talk};
use hearth_crypto::prims::random;
use hearth_proto::hex;
use ids::Ids;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::process::{Child, Command};
use tokio::sync::mpsc;
use world::World;

/// The numbers of the bot's messages, beside its program.
const IDS: &str = "discord-ids.txt";

/// Until there is nothing more to tell the program, or it stops.
pub async fn run(run: &[String], prefix: Option<String>, list: bool) -> Result<()> {
    let folder = Folder::new()?;
    talk(
        BufReader::new(tokio::io::stdin()),
        tokio::io::stdout(),
        Ids::open(IDS.into()),
        prefix,
        &folder.0,
        |base, world| {
            if list {
                eprint!("{}", world.list());
            }
            start(run, base, &folder.0)
        },
    )
    .await
}

/// A folder that goes with us.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Result<Self> {
        let path = std::env::temp_dir().join(format!("hearth-bot-{}", hex(&random::<8>())));
        #[cfg_attr(not(unix), expect(unused_mut))]
        let mut made = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut made, 0o700);
        made.create(&path)
            .with_context(|| format!("cannot write in {}", path.display()))?;
        Ok(Self(path))
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The program, whose library is told that Discord is at `base`.
fn start(run: &[String], base: &str, folder: &Path) -> Result<Child> {
    std::fs::write(folder.join("sitecustomize.py"), include_str!("hook.py"))?;
    let node = folder.join("hook.mjs");
    std::fs::write(&node, include_str!("hook.mjs"))?;
    let before = |name, sep: &str, new: String| match std::env::var(name) {
        Ok(old) if !old.is_empty() => format!("{new}{sep}{old}"),
        _ => new,
    };
    let sep = if cfg!(windows) { ";" } else { ":" };
    let node = node.display().to_string().replace('\\', "/");
    let node = format!(
        "--import=file://{}{node}",
        if node.starts_with('/') { "" } else { "/" }
    );
    let mut c = Command::new(&run[0]);
    c.args(&run[1..])
        .env("DISCORD_API", format!("http://{base}/api"))
        .env("DISCORD_GATEWAY", format!("ws://{base}/gateway"))
        .env(
            "PYTHONPATH",
            before("PYTHONPATH", sep, folder.display().to_string()),
        )
        .env("NODE_OPTIONS", before("NODE_OPTIONS", " ", node))
        // it ends with us, even if we are killed
        .stdin(Stdio::piped())
        // what it prints goes to the log: our output is taken
        .stdout(Stdio::from(std::io::stderr()))
        .kill_on_drop(true);
    if std::env::var_os("DISCORD_TOKEN").is_none() {
        // libraries want one
        c.env("DISCORD_TOKEN", "hearth");
    }
    c.spawn()
        .with_context(|| format!("cannot start {}", run[0]))
}

async fn talk(
    input: impl AsyncBufRead + Unpin,
    mut output: impl AsyncWrite + Unpin + Send + 'static,
    ids: Ids,
    prefix: Option<String>,
    folder: &Path,
    start: impl FnOnce(&str, &World) -> Result<Child>,
) -> Result<()> {
    let mut lines = input.lines();
    let Some(ready) = lines.next_line().await? else {
        return Ok(());
    };
    let ready: Value = serde_json::from_str(&ready).context("run it from bot.toml")?;
    ensure!(ready["event"] == "ready", "run it from bot.toml");
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let secret = hex(&random::<16>());
    let base = format!("{}/{secret}", listener.local_addr()?);

    let (out, mut asked) = mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        while let Some(line) = asked.recv().await {
            let line = format!("{line}\n");
            if output.write_all(line.as_bytes()).await.is_err() || output.flush().await.is_err() {
                return;
            }
        }
    });
    let mut world = World::new(ids, prefix, &ready);
    world.commands.files = format!("http://{base}/files");
    let gateway = format!("ws://{base}/gateway");
    let bridge = Arc::new(Bridge::new(world, Talk::new(out), folder.into(), gateway));
    let serving = tokio::spawn(server::serve(listener, secret, bridge.clone()));
    let mut program = start(&base, &bridge.world())?;
    let _held = program.stdin.take();
    let ended = loop {
        tokio::select! {
            line = lines.next_line() => match line? {
                Some(line) => bridge.told(&serde_json::from_str(&line)?),
                None => break Ok(()),
            },
            status = program.wait() => break Err(anyhow::anyhow!("the program stopped: {}", status?)),
        }
    };
    let _ = program.start_kill();
    serving.abort();
    ended
}
