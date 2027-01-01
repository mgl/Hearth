use anyhow::Context as _;
use clap::Parser;
use hearth_server::config::{Config, DEFAULTS, LogFormat, Sources, parse_duration};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

mod commands;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// How often the configuration and the certificate files are read again.
const RELOAD_EVERY: Duration = Duration::from_secs(5);

/// Hearth relay server (untrusted, account-less, E2E-only).
///
/// Without options it runs with the defaults, which `hearth-server config
/// --default` prints and documents.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Configuration file (TOML), read again when it changes.
    #[arg(long, global = true, env = "HEARTH_CONFIG")]
    config: Option<PathBuf>,
    /// Change a setting, for example `--set files.max_size="20 MiB"`.
    #[arg(long, global = true, value_name = "KEY=VALUE", value_parser = key_value)]
    set: Vec<(String, String)>,
    /// Short for `--set listen=...`
    #[arg(long, global = true)]
    listen: Option<String>,
    /// Short for `--set data=...`
    #[arg(long, global = true)]
    data: Option<String>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(clap::Subcommand)]
enum Command {
    /// Check the configuration and print the settings in use.
    Config {
        /// Print every setting with its default and documentation instead: a
        /// configuration file to start from.
        #[arg(long)]
        default: bool,
    },
    /// Show how the relay that runs here does. Ends with 1 if something is
    /// wrong, and 2 if it does not run.
    Status {
        /// For other programs.
        #[arg(long)]
        json: bool,
    },
    /// Tell everyone in their app that the relay will stop.
    Maintenance {
        /// When, for example "2 hours"; now unless said.
        #[arg(long, value_parser = parse_duration, conflicts_with = "over")]
        starts_in: Option<Duration>,
        /// For how long at most, for example "30 minutes".
        #[arg(long, value_parser = parse_duration, required_unless_present = "over")]
        lasts: Option<Duration>,
        /// A few words for the people who use the relay.
        #[arg(long, default_value = "", hide_default_value = true)]
        note: String,
        /// It is over, or will not be.
        #[arg(long, conflicts_with_all = ["lasts", "note"])]
        over: bool,
    },
    /// Copy the certificate and the keys of the relay, which the apps know it
    /// by, to a folder. Messages and files are not in it.
    Backup { folder: PathBuf },
    /// Send an alert to `alerts.url`, to see that it comes.
    TryAlert,
    /// Show who asks to join a private relay, each with a code.
    Requests,
    /// Show the members of a private relay.
    Members,
    /// Let in the one who has this code.
    Accept {
        code: String,
        /// They may answer requests too, in their app.
        #[arg(long)]
        operator: bool,
    },
    /// Do not let in the one who has this code, or no more.
    #[command(visible_alias = "remove")]
    Refuse {
        #[arg(required_unless_present = "all")]
        code: Option<String>,
        /// All those who ask to join: after a flood of false requests.
        #[arg(long, conflicts_with = "code")]
        all: bool,
    },
}

fn key_value(s: &str) -> Result<(String, String), String> {
    let (k, v) = s.split_once('=').ok_or("expected KEY=VALUE")?;
    Ok((k.trim().into(), v.trim().into()))
}

impl Args {
    fn sources(self) -> Sources {
        let short = [("listen", self.listen), ("data", self.data)];
        let short = short
            .into_iter()
            .filter_map(|(k, v)| Some((k.to_string(), v?)));
        Sources {
            file: self.config,
            set: self.set.into_iter().chain(short).collect(),
        }
    }
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

#[tokio::main]
async fn main() -> anyhow::Result<ExitCode> {
    use tracing_subscriber::Layer as _;
    use tracing_subscriber::layer::SubscriberExt as _;
    use tracing_subscriber::util::SubscriberInitExt as _;

    let mut args = Args::parse();
    if let Some(Command::Config { default: true }) = args.command {
        print!("{DEFAULTS}");
        return Ok(ExitCode::SUCCESS);
    }
    let command = args.command.take();
    let sources = args.sources();
    let (settings, config) = sources.read(env)?;
    match command {
        None => {}
        Some(Command::Config { .. }) => {
            print!("{settings}");
            return Ok(ExitCode::SUCCESS);
        }
        Some(command) => return commands::run(command, &config).await,
    }
    // like the rest of the log: in its format, and counted
    std::panic::set_hook(Box::new(|info| tracing::error!("{info}")));
    let (filter, log_level) = tracing_subscriber::reload::Layer::new(config.log.filter()?);
    let format = config.log.format;
    let fmt = match config.log.format {
        LogFormat::Text => tracing_subscriber::fmt::layer().boxed(),
        LogFormat::Json => tracing_subscriber::fmt::layer().json().boxed(),
    };
    // traces and metrics over OTLP, when an endpoint is configured
    #[cfg(feature = "otel")]
    let otel = hearth_server::otel::Otel::init(|k| std::env::var(k).ok())?;
    #[cfg(feature = "otel")]
    let otel_layer = otel
        .as_ref()
        .map(|o| tracing_opentelemetry::layer().with_tracer(o.tracer()))
        // what the libraries say may name addresses, and the export has its own
        .with_filter(tracing_subscriber::filter::filter_fn(|m| {
            m.target().starts_with("hearth")
        }));
    #[cfg(not(feature = "otel"))]
    let otel_layer = None::<tracing_subscriber::layer::Identity>;
    tracing_subscriber::registry()
        .with(filter)
        .with(fmt)
        .with(hearth_server::CountProblems)
        .with(otel_layer)
        .init();
    #[cfg(feature = "otel")]
    if otel.is_some() {
        tracing::info!("exporting traces and metrics over OTLP");
    }
    let server = hearth_server::start(config.clone()).await?;
    if format == LogFormat::Text {
        introduce(&server);
    }
    tokio::select! {
        () = shutdown_signal() => {}
        () = follow(&sources, config, &server, |c| Ok(log_level.reload(c.log.filter()?)?)) => {}
    }
    tracing::info!("shutting down");
    server.shutdown().await;
    #[cfg(feature = "otel")]
    if let Some(o) = otel {
        o.shutdown();
    }
    Ok(ExitCode::SUCCESS)
}

/// What clients need, whatever the level of the log. Not among lines of JSON,
/// which hold it too.
fn introduce(server: &hearth_server::ServerHandle) {
    println!("hearth-server listening on {}", server.addr);
    println!(
        "certificate fingerprint (SHA-256): {}",
        hearth_server::cert_fingerprint(&server.cert_der)
    );
    let web = server.web_hashes();
    if !web.is_empty() {
        let list: Vec<String> = web.iter().map(|h| hearth_server::hex(h)).collect();
        println!("browser certificate hashes: {}", list.join(","));
    }
}

/// Apply the configuration again whenever it, or a certificate file, changes.
/// While it is wrong, the relay keeps the previous one.
async fn follow(
    sources: &Sources,
    mut config: Config,
    server: &hearth_server::ServerHandle,
    set_log_level: impl Fn(&Config) -> anyhow::Result<()>,
) {
    let mut problem = String::new();
    loop {
        tokio::time::sleep(RELOAD_EVERY).await;
        let applied = sources.read(env).and_then(|(_, new)| {
            let changed = server.reload(&new)?;
            if new.log != config.log {
                set_log_level(&new).context("log level")?;
                if new.log.format != config.log.format {
                    tracing::warn!("`log.format` only changes when the relay restarts");
                }
            }
            config = new;
            Ok(changed)
        });
        // each problem is logged once, not every time it is seen
        let now = applied
            .as_ref()
            .map_or_else(|e| format!("{e:#}"), |_| String::new());
        if now != problem && !now.is_empty() {
            tracing::error!("configuration not applied, the previous one stays: {now}");
        }
        problem = now;
        if let Ok(true) = applied {
            tracing::info!("new configuration applied");
        }
    }
}

/// Ctrl-C, or SIGTERM (what container runtimes send before killing).
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
