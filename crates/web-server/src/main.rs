//! `hearth-web`: precompress Hearth's browser build, and serve it.
//!
//!   hearth-web compress web/pkg web     # at build time (scripts/build-web.sh)
//!   hearth-web serve --root web --relay relay.example.org:7443

mod compress;
mod serve;

use anyhow::Result;
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::sync::Arc;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[derive(Parser)]
#[command(version, about = "Precompress and serve Hearth's browser build")]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Write maximum-compression .br and .gz copies next to the files of
    /// each directory (not recursive).
    Compress {
        #[arg(required = true)]
        dirs: Vec<PathBuf>,
    },
    /// Serve the build over HTTP (put TLS in front of it).
    Serve {
        /// The build: web/ after scripts/build-web.sh.
        #[arg(long, default_value = "web", env = "HEARTH_WEB_ROOT")]
        root: PathBuf,
        #[arg(long, default_value = "0.0.0.0:8080", env = "HEARTH_WEB_LISTEN")]
        listen: std::net::SocketAddr,
        /// Relay the app connects to by default (host:port, optionally
        /// `#pins`); the URL's `?relay=` still overrides it. Empty or absent: the
        /// app uses this page's host, port 7443.
        #[arg(long, env = "HEARTH_WEB_RELAY")]
        relay: Option<String>,
        /// Log format: `text` or `json`.
        #[arg(long, default_value = "text", env = "HEARTH_LOG_FORMAT")]
        log_format: String,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    match Args::parse().command {
        Command::Compress { dirs } => {
            let (raw, br) = compress::dirs(&dirs)?;
            println!(
                "precompressed: {:.1} MB -> {:.1} MB brotli",
                raw as f64 / 1e6,
                br as f64 / 1e6
            );
        }
        Command::Serve {
            root,
            listen,
            relay,
            log_format,
        } => {
            let filter = tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into());
            let fmt = tracing_subscriber::fmt().with_env_filter(filter);
            if log_format == "json" {
                fmt.json().init();
            } else {
                fmt.init();
            }
            let site = Arc::new(serve::Site::load(
                &root,
                relay.as_deref().filter(|r| !r.is_empty()),
            )?);
            let listener = tokio::net::TcpListener::bind(listen).await?;
            tracing::info!(
                "serving {} ({} files) on http://{}",
                root.display(),
                site.assets.len(),
                listener.local_addr()?
            );
            serve::run(site, listener, shutdown_signal()).await?;
            tracing::info!("stopped");
        }
    }
    Ok(())
}

/// Ctrl-C, or SIGTERM (what container runtimes send before killing).
async fn shutdown_signal() {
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
