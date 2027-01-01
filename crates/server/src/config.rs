//! The relay's configuration: the defaults of `relay.toml`, then the
//! operator's file, the environment and the command line, each over the
//! one before.

use crate::store::{MAX_QUEUE_BYTES, MAX_QUEUE_MSGS};
use anyhow::{Context, Result, bail, ensure};
use hearth_proto::rate::{MAX_VIDEO, MIN_VIDEO};
use hearth_proto::{MAX_RELAY_NAME, MAX_ROOM_SIZE};
use serde::{Deserialize, Deserializer, de::Error as _};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;
use toml::{Table, Value};

/// Every setting, its default and its documentation.
pub const DEFAULTS: &str = include_str!("../relay.toml");

/// The settings; `relay.toml` documents them.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Config {
    /// Told to the apps; empty: none.
    pub name: String,
    /// Only for those whom an operator let in (`members.rs`).
    pub private: bool,
    pub listen: SocketAddr,
    /// `None`: in memory only.
    #[serde(deserialize_with = "path")]
    pub data: Option<PathBuf>,
    pub connections: Connections,
    pub messages: Messages,
    pub calls: Calls,
    pub files: Files,
    pub bucket: Bucket,
    pub browsers: Browsers,
    pub wake: Wake,
    pub cluster: Cluster,
    pub alerts: Alerts,
    pub log: Log,
}

/// Where the operator hears of problems (`alerts.rs`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Alerts {
    /// Empty: only in the log.
    pub url: String,
    pub format: AlertFormat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AlertFormat {
    Text,
    Slack,
    Discord,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Connections {
    pub max: usize,
    pub per_ip: usize,
    pub new_per_ip: usize,
    /// Hold clients to what our apps do (`conduct.rs`).
    pub check_clients: bool,
    /// Those who may wait for an answer at a private relay.
    pub requests: usize,
    pub requests_per_ip: usize,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Messages {
    #[serde(deserialize_with = "bytes")]
    pub storage: u64,
    #[serde(deserialize_with = "duration")]
    pub keep: Duration,
    pub max_per_device: usize,
    #[serde(deserialize_with = "bytes")]
    pub storage_per_device: u64,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Calls {
    pub max_people: usize,
    /// Bytes per second.
    #[serde(deserialize_with = "bytes")]
    pub video_rate: u64,
}

impl Calls {
    /// [`Self::video_rate`] in bits per second, at most `MAX_VIDEO`.
    pub fn video_bps(&self) -> u32 {
        u32::try_from(self.video_rate * 8).unwrap_or(MAX_VIDEO)
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Files {
    #[serde(deserialize_with = "bytes")]
    pub max_size: u64,
    #[serde(deserialize_with = "bytes")]
    pub storage: u64,
    #[serde(deserialize_with = "duration")]
    pub keep: Duration,
    #[serde(deserialize_with = "duration")]
    pub keep_at_least: Duration,
    #[serde(deserialize_with = "bytes")]
    pub daily_upload: u64,
    #[serde(deserialize_with = "bytes")]
    pub daily_upload_per_ip: u64,
    #[serde(deserialize_with = "bytes")]
    pub rate: u64,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct Bucket {
    pub endpoint: String,
    pub name: String,
    pub region: String,
    pub key: String,
    /// `None`: files are kept in the data folder.
    #[serde(deserialize_with = "path")]
    pub secret: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct Browsers {
    /// `None`: short-lived self-signed certificates, pinned by hash.
    #[serde(deserialize_with = "path")]
    pub certificate: Option<PathBuf>,
    #[serde(deserialize_with = "path")]
    pub key: Option<PathBuf>,
    /// Bound into the browsers' authentication.
    pub hosts: Vec<String>,
}

/// Waking the devices that are away (`wake.rs`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Wake {
    pub enabled: bool,
    pub services: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Cluster {
    /// Empty: this relay is alone.
    pub nodes: Vec<String>,
    pub node: String,
    #[serde(deserialize_with = "path")]
    pub secret: Option<PathBuf>,
    #[serde(deserialize_with = "duration")]
    pub copy_files_after: Duration,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Log {
    pub level: String,
    pub format: LogFormat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogFormat {
    Text,
    Json,
}

impl Default for Config {
    /// The defaults of `relay.toml`, in memory only.
    fn default() -> Self {
        Self {
            data: None,
            ..Self::check(defaults()).expect("relay.toml is valid")
        }
    }
}

impl Config {
    fn check(settings: Table) -> Result<Self> {
        let mut c: Self = settings.try_into()?;
        c.name = c.name.trim().into();
        ensure!(
            c.name.chars().count() <= MAX_RELAY_NAME && !c.name.contains(char::is_control),
            "name is over 48 characters, or on several lines"
        );
        let m = &c.messages;
        ensure!(
            m.keep >= Duration::from_secs(3600),
            "messages.keep is below an hour"
        );
        ensure!(
            (100..=MAX_QUEUE_MSGS).contains(&m.max_per_device),
            "messages.max_per_device is not from 100 to 50,000"
        );
        ensure!(
            (1 << 20..=MAX_QUEUE_BYTES as u64).contains(&m.storage_per_device),
            "messages.storage_per_device is not from 1 to 256 MiB"
        );
        ensure!(
            (2..=MAX_ROOM_SIZE).contains(&c.calls.max_people),
            "calls.max_people is not from 2 to 32"
        );
        let video = u64::from(MIN_VIDEO / 8)..=u64::from(MAX_VIDEO / 8);
        ensure!(
            video.contains(&c.calls.video_rate),
            "calls.video_rate is not from 12.5 kB to 500 kB"
        );
        ensure!(
            c.files.max_size <= hearth_proto::MAX_FILE,
            "files.max_size is above 64 GiB, the most the apps accept"
        );
        ensure!(
            c.files.rate >= hearth_proto::BLOB_CHUNK as u64,
            "files.rate is below 64 KiB, one piece of a file per second"
        );
        let b = &c.browsers;
        ensure!(
            b.certificate.is_some() == b.key.is_some(),
            "browsers.certificate and browsers.key go together"
        );
        ensure!(
            b.certificate.is_none() || !b.hosts.is_empty(),
            "browsers.certificate needs the names of browsers.hosts"
        );
        c.cluster.check()?;
        let b = &c.bucket;
        ensure!(
            b.secret.is_some() == !b.name.is_empty()
                && b.secret.is_some() == !b.endpoint.is_empty()
                && b.secret.is_some() == !b.key.is_empty(),
            "bucket.endpoint, bucket.name, bucket.key and bucket.secret go together"
        );
        let to = &c.alerts.url;
        ensure!(
            to.is_empty() || to.starts_with("https://") || to.starts_with("http://"),
            "alerts.url is not the address of a web page"
        );
        c.log
            .filter()
            .with_context(|| format!("log.level = {:?}", c.log.level))?;
        Ok(c)
    }
}

/// Every relay has a link to each of the others.
const MAX_NODES: usize = 32;

impl Cluster {
    fn check(&self) -> Result<()> {
        if self.nodes.is_empty() {
            return Ok(());
        }
        let n = self.nodes.len();
        ensure!(n <= MAX_NODES, "cluster.nodes names {n}, above {MAX_NODES}");
        let distinct: std::collections::HashSet<_> = self.nodes.iter().collect();
        ensure!(distinct.len() == n, "cluster.nodes names a relay twice");
        ensure!(
            self.nodes.contains(&self.node),
            "cluster.node = {:?} is not one of cluster.nodes",
            self.node
        );
        ensure!(self.secret.is_some(), "cluster.nodes needs cluster.secret");
        Ok(())
    }
}

impl Files {
    /// The largest blob: a file of `max_size`, sealed, or a part of it.
    pub(crate) fn max_blob(&self) -> u64 {
        hearth_crypto::file::sealed_size(self.max_size).min(hearth_proto::MAX_BLOB)
    }
}

/// The storage engine logs each file it writes, and the export says twice that
/// it failed. `log.level` may ask for it.
const QUIET: &str = "fjall=warn,lsm_tree=warn,opentelemetry-otlp=error";
/// The socket names the address that a packet could not be sent to, as a
/// warning: an address is only shown when `log.level` asks for `debug`.
const NO_ADDRESS: &str = "quinn_udp=error";

impl Log {
    pub fn filter(&self) -> Result<tracing_subscriber::EnvFilter> {
        use tracing_subscriber::{EnvFilter, layer::Filter};
        let asked = EnvFilter::builder().parse(&self.level)?;
        let hint = Filter::<tracing_subscriber::Registry>::max_level_hint(&asked);
        let quiet = match hint {
            Some(most) if most >= tracing::Level::DEBUG => QUIET.to_owned(),
            _ => format!("{QUIET},{NO_ADDRESS}"),
        };
        let level = format!("{quiet},{}", self.level);
        Ok(EnvFilter::builder().parse(level)?)
    }
}

/// Where the settings come from.
#[derive(Debug, Clone, Default)]
pub struct Sources {
    pub file: Option<PathBuf>,
    /// `(key, value)`, as in `("files.max_size", "20 MiB")`.
    pub set: Vec<(String, String)>,
}

impl Sources {
    /// Read the settings: as a table, to show them, and checked.
    /// `env` looks a variable up.
    pub fn read(&self, env: impl Fn(&str) -> Option<String>) -> Result<(Table, Config)> {
        let mut settings = defaults();
        if let Some(file) = &self.file {
            let of = || format!("configuration {}", file.display());
            let text = std::fs::read_to_string(file).with_context(of)?;
            let table: Table = text.parse().with_context(of)?;
            overlay(&mut settings, table, "").with_context(of)?;
        }
        from_env(&mut settings, "HEARTH", &env)?;
        for (key, value) in &self.set {
            set(&mut settings, key, value).with_context(|| format!("--set {key}"))?;
        }
        let config = Config::check(settings.clone())?;
        Ok((settings, config))
    }
}

fn defaults() -> Table {
    DEFAULTS.parse().expect("relay.toml is valid")
}

/// Put the settings of `over` in `base`, which has them all.
fn overlay(base: &mut Table, over: Table, section: &str) -> Result<()> {
    for (key, value) in over {
        match (known(base, &key, section)?, value) {
            (Value::Table(b), Value::Table(o)) => overlay(b, o, &format!("{section}{key}."))?,
            (Value::Table(_), _) => bail!("`{section}{key}` is a section: [{section}{key}]"),
            (b, value) => *b = value,
        }
    }
    Ok(())
}

fn known<'a>(table: &'a mut Table, key: &str, section: &str) -> Result<&'a mut Value> {
    if !table.contains_key(key) {
        let keys: Vec<&str> = table.keys().map(String::as_str).collect();
        bail!(
            "unknown setting `{section}{key}`, not one of: {}",
            keys.join(", ")
        );
    }
    Ok(&mut table[key])
}

/// Every setting has a variable; others that start alike are ignored
/// (Kubernetes makes some for a service named `hearth`).
fn from_env(table: &mut Table, prefix: &str, env: &impl Fn(&str) -> Option<String>) -> Result<()> {
    for (key, value) in table.iter_mut() {
        let name = format!("{prefix}_{}", key.to_uppercase());
        match value {
            Value::Table(t) => from_env(t, &name, env)?,
            v => {
                if let Some(text) = env(&name) {
                    *v = parse_like(v, &text).with_context(|| name)?;
                }
            }
        }
    }
    Ok(())
}

fn set(settings: &mut Table, key: &str, text: &str) -> Result<()> {
    let (section, value) = match key.split_once('.') {
        Some((section, key)) => match known(settings, section, "")? {
            Value::Table(t) => (Some(section), known(t, key, &format!("{section}."))?),
            _ => bail!("`{section}` is not a section"),
        },
        None => (None, known(settings, key, "")?),
    };
    ensure!(
        section.is_some() || !value.is_table(),
        "`{key}` is a section, name one of its settings"
    );
    *value = parse_like(value, text)?;
    Ok(())
}

/// A value given as plain text, of the type of the one it replaces.
fn parse_like(old: &Value, text: &str) -> Result<Value> {
    Ok(match old {
        Value::Integer(_) => Value::Integer(text.parse().context("not a whole number")?),
        Value::Boolean(_) => Value::Boolean(text.parse().context("not true or false")?),
        Value::Array(_) => text
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .into(),
        _ => text.into(),
    })
}

fn path<'de, D: Deserializer<'de>>(d: D) -> Result<Option<PathBuf>, D::Error> {
    let p = PathBuf::deserialize(d)?;
    Ok((p != Path::new("")).then_some(p))
}

fn bytes<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    let text = String::deserialize(d)?;
    text.parse::<bytesize::ByteSize>()
        .map(|b| b.as_u64())
        .map_err(|_| D::Error::custom(format!("{text:?} is not a size, like \"20 MiB\"")))
}

fn duration<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
    parse_duration(&String::deserialize(d)?).map_err(D::Error::custom)
}

/// Read "2 hours" and the like.
pub fn parse_duration(text: &str) -> Result<Duration, String> {
    let seconds = text.split_once(' ').and_then(|(n, unit)| {
        let unit = match unit.trim_end_matches('s') {
            "day" => 86_400,
            "hour" => 3600,
            "minute" => 60,
            _ => return None,
        };
        n.parse::<u64>().ok()?.checked_mul(unit)
    });
    seconds.map(Duration::from_secs).ok_or_else(|| {
        format!("{text:?} is not a duration, like \"30 days\", \"12 hours\" or \"5 minutes\"")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sources(file: &str, set: &[(&str, &str)]) -> Sources {
        let path = std::env::temp_dir().join(format!(
            "hearth-config-{}-{}.toml",
            std::process::id(),
            hearth_crypto::identity_to_string(&hearth_crypto::prims::random())
        ));
        std::fs::write(&path, file).unwrap();
        Sources {
            file: Some(path),
            set: set
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        }
    }

    fn read(file: &str, env: &[(&str, &str)], set: &[(&str, &str)]) -> Result<Config> {
        let s = sources(file, set);
        let r = s.read(|k| Some(env.iter().find(|(n, _)| *n == k)?.1.to_string()));
        std::fs::remove_file(s.file.unwrap()).unwrap();
        Ok(r?.1)
    }

    fn error(file: &str, env: &[(&str, &str)], set: &[(&str, &str)]) -> String {
        format!("{:#}", read(file, env, set).unwrap_err())
    }

    #[test]
    fn what_is_on_can_be_turned_off_from_anywhere() {
        let on = |env: &[_], set: &[_]| read("", env, set).map(|c| c.connections.check_clients);
        assert!(on(&[], &[]).unwrap());
        assert!(!on(&[("HEARTH_CONNECTIONS_CHECK_CLIENTS", "false")], &[]).unwrap());
        assert!(!on(&[], &[("connections.check_clients", "false")]).unwrap());
        let e = error("", &[], &[("connections.check_clients", "no")]);
        assert!(e.contains("not true or false"), "{e}");
    }

    #[test]
    fn the_defaults_are_the_documented_ones() {
        let (settings, c) = Sources::default().read(|_| None).unwrap();
        assert_eq!(settings, DEFAULTS.parse().unwrap());
        assert_eq!(
            c,
            Config {
                name: String::new(),
                private: false,
                listen: "0.0.0.0:7443".parse().unwrap(),
                data: Some("hearth-server-data".into()),
                connections: Connections {
                    max: 50_000,
                    per_ip: 32,
                    new_per_ip: 100,
                    check_clients: true,
                    requests: 500,
                    requests_per_ip: 10,
                },
                messages: Messages {
                    storage: 4 << 30,
                    keep: Duration::from_hours(720),
                    max_per_device: 10_000,
                    storage_per_device: 64 << 20,
                },
                calls: Calls {
                    max_people: 32,
                    video_rate: 500_000,
                },
                files: Files {
                    max_size: 5_000_000_000,
                    storage: 50 << 30,
                    keep: Duration::from_hours(720),
                    keep_at_least: Duration::from_hours(72),
                    daily_upload: 10 << 30,
                    daily_upload_per_ip: 30 << 30,
                    rate: 32 << 20,
                },
                bucket: Bucket {
                    region: "us-east-1".into(),
                    ..Default::default()
                },
                browsers: Browsers::default(),
                wake: Wake {
                    enabled: true,
                    services: [
                        "fcm.googleapis.com",
                        "push.services.mozilla.com",
                        "push.apple.com",
                        "notify.windows.com",
                    ]
                    .map(Into::into)
                    .into(),
                },
                cluster: Cluster {
                    nodes: vec![],
                    node: String::new(),
                    secret: None,
                    copy_files_after: Duration::from_secs(300),
                },
                alerts: Alerts {
                    url: String::new(),
                    format: AlertFormat::Text,
                },
                log: Log {
                    level: "info".into(),
                    format: LogFormat::Text
                },
            }
        );
        assert_eq!(Config::default(), Config { data: None, ..c });
        assert!(Config::default().files.max_blob() <= hearth_proto::MAX_BLOB);
        assert_eq!(Config::default().calls.video_bps(), MAX_VIDEO);
    }

    #[test]
    fn limits_have_bounds() {
        for (key, bounds, beyond) in [
            ("messages.keep", ["1 hour", "9999 days"], ["59 minutes"; 2]),
            ("messages.max_per_device", ["100", "50000"], ["99", "50001"]),
            (
                "messages.storage_per_device",
                ["1 MiB", "256 MiB"],
                ["1023 KiB", "257 MiB"],
            ),
            ("calls.max_people", ["2", "32"], ["1", "33"]),
            (
                "calls.video_rate",
                ["12500 B", "500 kB"],
                ["12499 B", "500001 B"],
            ),
        ] {
            for value in bounds {
                read("", &[], &[(key, value)]).unwrap();
            }
            for value in beyond {
                let e = error("", &[], &[(key, value)]);
                assert!(e.starts_with(key), "{key} = {value} says {e:?}");
            }
        }
        let c = read("", &[], &[("calls.video_rate", "12500 B")]).unwrap();
        assert_eq!(c.calls.video_bps(), MIN_VIDEO);
    }

    #[test]
    fn a_relay_has_a_name_of_at_most_48_characters() {
        let name = |n: usize| read("", &[("HEARTH_NAME", &"é".repeat(n))], &[]);
        assert_eq!(name(48).unwrap().name.chars().count(), 48);
        assert!(name(49).is_err());
        let c = read("name = \" Chez Zoé \"", &[], &[]).unwrap();
        assert_eq!(c.name, "Chez Zoé");
    }

    #[test]
    fn libraries_are_quiet_unless_asked() {
        let filter = |level: &str| {
            let format = LogFormat::Text;
            let level = level.into();
            Log { level, format }.filter().unwrap().to_string()
        };
        let usual = filter("info");
        assert!(usual.contains("fjall=warn") && usual.contains("lsm_tree=warn"));
        assert!(usual.contains("info"));
        let asked = filter("info,fjall=debug");
        assert!(asked.contains("fjall=debug") && !asked.contains("fjall=warn"));
        // what names an address waits for `debug`
        assert!(usual.contains("quinn_udp=error"));
        assert!(filter("warn").contains("quinn_udp=error"));
        for level in ["debug", "trace", "info,hearth_server=debug"] {
            assert!(!filter(level).contains("quinn_udp"), "{level}");
        }
        let asked = filter("info,quinn_udp=warn");
        assert!(asked.contains("quinn_udp=warn") && !asked.contains("quinn_udp=error"));
    }

    #[test]
    fn each_source_wins_over_the_one_before() {
        let file = "data = \"\"\n[connections]\nmax = 1\nper_ip = 1\n[files]\nkeep = \"1 day\"";
        let env = [
            ("HEARTH_CONNECTIONS_MAX", "2"),
            ("HEARTH_CONNECTIONS_PER_IP", "2"),
            ("HEARTH_BROWSERS_HOSTS", "a.example, b.example"),
            ("HEARTH_PORT", "tcp://10.0.0.1:7443"),
        ];
        let set = [("connections.per_ip", "3"), ("listen", "[::1]:1")];
        let c = read(file, &env, &set).unwrap();
        assert_eq!(c.data, None);
        assert_eq!(c.files.keep, Duration::from_hours(24));
        assert_eq!(c.files.storage, 50 << 30, "left out: the default");
        assert_eq!((c.connections.max, c.connections.per_ip), (2, 3));
        assert_eq!(c.browsers.hosts, ["a.example", "b.example"]);
        assert_eq!(c.listen, "[::1]:1".parse().unwrap());
    }

    #[test]
    fn durations_have_a_unit() {
        for (text, seconds) in [("2 days", 172_800), ("1 hour", 3600), ("5 minutes", 300)] {
            let c = read("", &[], &[("files.keep", text)]).unwrap();
            assert_eq!(c.files.keep, Duration::from_secs(seconds), "{text}");
        }
        for text in ["30", "days", "x days", "3 weeks", "999999999999999999 days"] {
            let e = error("", &[], &[("files.keep", text)]);
            assert!(e.contains("is not a duration"), "{e}");
        }
    }

    #[test]
    fn a_cluster_has_at_most_32_relays() {
        let nodes = |n: usize| (0..n).map(|i| format!("r{i}:1,")).collect::<String>();
        let set = |n| {
            let nodes = nodes(n);
            let set = [
                ("cluster.nodes", nodes.as_str()),
                ("cluster.node", "r3:1"),
                ("cluster.secret", "/s"),
            ];
            read("", &[], &set)
        };
        let c = set(32).unwrap().cluster;
        assert_eq!((c.nodes.len(), c.node.as_str()), (32, "r3:1"));
        assert!(format!("{:#}", set(33).unwrap_err()).contains("names 33"));
    }

    #[test]
    fn mistakes_are_named() {
        for (file, says) in [
            (
                "[files]\nmax = 1",
                "unknown setting `files.max`, not one of: ",
            ),
            ("name = \"a\\nb\"", "name is over 48"),
            ("file = 1", "unknown setting `file`"),
            ("files = 1", "`files` is a section"),
            ("listen", "TOML parse error at line 1"),
            ("listen = 7443", "listen"),
            ("[files]\nstorage = \"10 GX\"", "\"10 GX\" is not a size"),
            ("[files]\nkeep = \"30\"", "\"30\" is not a duration"),
            ("[files]\nmax_size = \"65 GiB\"", "above 64 GiB"),
            ("[files]\nrate = \"63 KiB\"", "below 64 KiB"),
            ("[alerts]\nurl = \"ntfy.sh/x\"", "alerts.url is not"),
            ("[log]\nlevel = \"a=b=c\"", "log.level = \"a=b=c\""),
            ("[log]\nformat = \"xml\"", "unknown variant `xml`"),
            ("[browsers]\nkey = \"k\"", "go together"),
            ("[bucket]\nname = \"files\"", "bucket.secret go together"),
            ("[bucket]\nkey = \"k\"", "bucket.secret go together"),
            (
                "[bucket]\nendpoint = \"http://s\"",
                "bucket.secret go together",
            ),
            ("[bucket]\nsecret = \"s\"", "bucket.secret go together"),
            (
                "[browsers]\nkey = \"k\"\ncertificate = \"c\"",
                "browsers.hosts",
            ),
            (
                "[cluster]\nnodes = [\"a:1\", \"b:1\"]\nnode = \"c:1\"\nsecret = \"s\"",
                "\"c:1\" is not one of",
            ),
            (
                "[cluster]\nnodes = [\"a:1\", \"a:1\"]\nnode = \"a:1\"\nsecret = \"s\"",
                "names a relay twice",
            ),
            (
                "[cluster]\nnodes = [\"a:1\"]\nnode = \"a:1\"",
                "needs cluster.secret",
            ),
        ] {
            let e = error(file, &[], &[]);
            assert!(e.contains(says), "{file:?} says {e:?}");
        }
        let e = error("", &[("HEARTH_CONNECTIONS_MAX", "many")], &[]);
        assert_eq!(
            e,
            "HEARTH_CONNECTIONS_MAX: not a whole number: invalid digit found in string"
        );
        for (key, says) in [
            ("nothing", "--set nothing: unknown setting `nothing`"),
            ("files", "`files` is a section, name one"),
            ("files.x", "unknown setting `files.x`"),
            ("listen.x", "`listen` is not a section"),
        ] {
            let e = error("", &[], &[(key, "1")]);
            assert!(e.contains(says), "{key} says {e:?}");
        }
        let missing = Sources {
            file: Some("/nonexistent/relay.toml".into()),
            set: vec![],
        };
        let e = format!("{:#}", missing.read(|_| None).unwrap_err());
        assert!(e.contains("/nonexistent/relay.toml"), "{e}");
    }
}
