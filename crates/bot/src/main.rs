use anyhow::Result;
use clap::{Parser, Subcommand};
use hearth_bot::{Bot, Config, Lang, config, discord, new};
use std::path::PathBuf;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// Run a Hearth bot: a program in any language, webhooks, or both.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// What the bot is: see --example.
    #[arg(long, default_value = "bot.toml", env = "HEARTH_BOT_CONFIG")]
    config: PathBuf,
    /// Print an example of the file, which documents every setting.
    #[arg(long)]
    example: bool,
    /// Log format: `text` or `json`.
    #[arg(long, default_value = "text", env = "HEARTH_LOG_FORMAT")]
    log_format: String,
    #[command(subcommand)]
    what: Option<What>,
}

#[derive(Subcommand)]
enum What {
    /// Write a new bot in a folder of its own, ready to run.
    New {
        /// The folder, whose name is that of the bot.
        folder: PathBuf,
        #[arg(long, value_enum, default_value = "python")]
        lang: Lang,
        /// Your own link, from "Copy my link" in the app.
        #[arg(long)]
        owner: Option<String>,
    },
    /// Run a bot written for Discord: what to put in `run`, before its program.
    Discord {
        /// What its commands start with, such as `!`: `/roll` becomes `!roll`.
        #[arg(long)]
        prefix: Option<String>,
        /// Print the numbers that groups, channels, roles and people have, for
        /// a program in which some are written.
        #[arg(long)]
        ids: bool,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
        program: Vec<String>,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    if let Some(What::New {
        folder,
        lang,
        owner,
    }) = &args.what
    {
        print!("{}", new(folder, *lang, owner.as_deref())?);
        return Ok(());
    }
    if args.example {
        print!("{}", config::SAMPLE);
        return Ok(());
    }
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| "warn,hearth=info".into());
    let log = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr);
    match args.log_format == "json" {
        true => log.json().init(),
        false => log.init(),
    }
    if let Some(What::Discord {
        prefix,
        ids,
        program,
    }) = args.what
    {
        let ended = discord::run(&program, prefix, ids).await;
        if let Err(e) = &ended {
            tracing::error!("{e:#}");
        }
        // at once: something may still wait for the standard input
        std::process::exit(i32::from(ended.is_err()));
    }
    let passphrase = std::env::var("HEARTH_BOT_PASSPHRASE").ok();
    let bot = Bot::start(
        Config::load(&args.config)?,
        passphrase.filter(|p| !p.is_empty()),
    )
    .await?;
    println!("Add this bot in Hearth with its link:\n\n  {}\n", bot.link);
    if let Some(addr) = bot.webhooks {
        println!("Webhooks: http://{addr}/<secret>");
    }
    bot.run(asked_to_stop()).await
}

/// Ctrl-C, or SIGTERM (what systemd and containers send).
async fn asked_to_stop() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}
