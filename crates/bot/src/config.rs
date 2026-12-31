//! `bot.toml`: who the bot is, whom it obeys, what it runs.

use anyhow::{Context, Result, bail, ensure};
use hearth_client::commands::is_command;
use hearth_client::{IdentityKey, Invite, Relay};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

/// The example, which documents every setting.
pub const SAMPLE: &str = include_str!("../bot.toml");
/// Whoever guesses a secret speaks for the bot.
const MIN_SECRET: usize = 16;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    name: String,
    picture: Option<PathBuf>,
    #[serde(default)]
    owners: Vec<String>,
    #[serde(default)]
    open: bool,
    relay: Option<String>,
    data: PathBuf,
    #[serde(default)]
    run: Vec<String>,
    #[serde(default)]
    commands: BTreeMap<String, String>,
    webhooks: Option<Webhooks>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Webhooks {
    pub listen: SocketAddr,
    pub to: Vec<Webhook>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Webhook {
    pub secret: String,
    /// By its name, as the bot sees it.
    pub group: String,
    /// The first one of the group, without it.
    pub channel: Option<String>,
}

#[derive(Debug)]
pub struct Config {
    pub name: String,
    pub picture: Option<PathBuf>,
    pub owners: Vec<IdentityKey>,
    pub open: bool,
    pub relay: Relay,
    pub data: PathBuf,
    pub run: Vec<String>,
    /// Where the program starts: the folder of the file.
    pub folder: PathBuf,
    pub commands: BTreeMap<String, String>,
    pub webhooks: Option<Webhooks>,
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("cannot read {}", path.display()))?;
        let folder = path.parent().filter(|p| !p.as_os_str().is_empty());
        let folder = folder.unwrap_or(Path::new("."));
        Self::parse(&text, folder).with_context(|| format!("in {}", path.display()))
    }

    pub fn parse(text: &str, folder: &Path) -> Result<Self> {
        let f: File = toml::from_str(text)?;
        ensure!(!f.name.trim().is_empty(), "name: the bot needs one");
        let owners = (f.owners.iter())
            .map(|o| Invite::parse(o).with_context(|| format!("owners: {o:?} is no link nor ID")))
            .collect::<Result<Vec<_>>>()?;
        ensure!(
            f.open || !owners.is_empty(),
            "owners: name at least one, or let anyone use the bot with open = true"
        );
        let relay = match &f.relay {
            Some(r) => Relay::parse(r).with_context(|| format!("relay: {r:?} is not host:port"))?,
            None => (owners.iter().find_map(|o| o.relay.clone()))
                .context("relay: no owner's link names one, so this must")?,
        };
        for name in f.commands.keys() {
            ensure!(
                is_command(name),
                "commands: {name:?} is not made of letters, digits, - and _ (32 at most)"
            );
        }
        if let Some(w) = &f.webhooks {
            for (i, to) in w.to.iter().enumerate() {
                ensure!(
                    to.secret.len() >= MIN_SECRET && to.secret.bytes().all(is_plain),
                    "webhooks: a secret has at least {MIN_SECRET} characters, letters, digits, - and _"
                );
                if w.to[..i].iter().any(|other| other.secret == to.secret) {
                    bail!("webhooks: two have the same secret");
                }
            }
        }
        ensure!(
            !f.run.is_empty() || f.webhooks.is_some(),
            "nothing to do: the bot needs a program (run) or webhooks"
        );
        Ok(Self {
            name: f.name,
            picture: f.picture.map(|p| folder.join(p)),
            owners: owners.into_iter().map(|o| o.id).collect(),
            open: f.open,
            relay,
            data: folder.join(f.data),
            run: f.run,
            folder: folder.to_path_buf(),
            commands: f.commands,
            webhooks: f.webhooks,
        })
    }
}

/// What goes in an address as it is.
fn is_plain(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id() -> String {
        hearth_client::identity_to_string(&[7; 32])
    }

    fn parse(text: &str) -> Result<Config, String> {
        let text = text.replace("ID", &id());
        Config::parse(&text, Path::new("/bots")).map_err(|e| format!("{e:#}"))
    }

    const LEAST: &str = "name = 'Dice'\ndata = 'd'\nrun = ['x']\n";

    #[test]
    fn the_example_is_right_once_filled_in() {
        let link = format!("hearth://add/{}?relay=relay.example.org:7443", id());
        let text = SAMPLE.replace("hearth://add/...", &link);
        let c = parse(&text).unwrap();
        assert_eq!(c.owners, [[7; 32]]);
        assert_eq!(c.relay.addr, "relay.example.org:7443");
        assert!(!c.open && c.webhooks.is_none() && c.picture.is_none());
        assert_eq!(c.data, Path::new("/bots/bot-data"));
        assert_eq!(c.folder, Path::new("/bots"));
        assert!(c.commands.contains_key("roll"));
        // the lines that are only comments too
        let all = text
            .replace("# picture", "picture")
            .replace("# relay = ", "relay = ")
            .replace("# [webhooks]", "[webhooks]")
            .replace("# listen", "listen")
            .replace("# [[webhooks.to]]", "[[webhooks.to]]")
            .replace("# secret", "secret")
            .replace("# group", "group")
            .replace("# channel", "channel")
            .replace(
                "at least 16 characters, from openssl rand -hex 16",
                &"a".repeat(16),
            );
        let c = parse(&all).unwrap();
        assert_eq!(c.picture.unwrap(), Path::new("/bots/dice.png"));
        let hooks = c.webhooks.unwrap();
        assert_eq!(hooks.to[0].group, "Our team");
        assert_eq!(hooks.to[0].channel.as_deref(), Some("builds"));
    }

    #[test]
    fn what_is_missing_or_wrong_is_said() {
        let open = format!("open = true\nrelay = 'r:1'\n{LEAST}");
        assert!(parse(&open).unwrap().owners.is_empty());
        let hook = |secret: &str| format!("[[webhooks.to]]\nsecret = '{secret}'\ngroup = 'g'\n");
        let hooks = |all: &str| format!("{open}[webhooks]\nlisten = '127.0.0.1:0'\n{all}");
        let good = hook("0123456789abcd-_");
        assert!(parse(&hooks(&good)).is_ok());
        for (text, says) in [
            (LEAST.to_string(), "owners"),
            (format!("owners = ['ID']\n{LEAST}"), "relay"),
            (format!("owners = ['x']\n{LEAST}"), "no link nor ID"),
            (open.replace("r:1", "r 1"), "host:port"),
            (open.replace("Dice", " "), "name"),
            (open.replace("run = ['x']", ""), "nothing to do"),
            (format!("{open}nonsense = 1"), "nonsense"),
            (format!("{open}[commands]\n'a b' = ''"), "a b"),
            (hooks(&hook("0123456789abcde")), "16 characters"),
            (hooks(&hook("0123456789abcdef/")), "letters"),
            (hooks(&format!("{good}{good}")), "same secret"),
        ] {
            let e = parse(&text).unwrap_err();
            assert!(e.contains(says), "{says}: {e}");
        }
    }

    #[test]
    fn a_file_is_read_from_its_folder() {
        let dir = std::env::temp_dir().join(format!("hearth-bot-config-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bot.toml");
        std::fs::write(&path, format!("open = true\nrelay = 'r:1'\n{LEAST}")).unwrap();
        assert_eq!(Config::load(&path).unwrap().data, dir.join("d"));
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(format!("{:#}", Config::load(&path).unwrap_err()).contains("cannot read"));
        let e = Config::load(Path::new("bot-that-is-not.toml")).unwrap_err();
        assert!(e.to_string().contains("bot-that-is-not"));
    }
}
