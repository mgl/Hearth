use clap::Parser;
use std::path::PathBuf;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// Hearth relay server (untrusted, account-less, E2E-only).
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Address to listen on: UDP for QUIC, and TCP on the same port for
    /// clients whose network blocks UDP.
    #[arg(long, default_value = "0.0.0.0:7443", env = "HEARTH_LISTEN")]
    listen: std::net::SocketAddr,
    /// Directory for the TLS identity and persisted queues.
    #[arg(long, default_value = "hearth-server-data", env = "HEARTH_DATA")]
    data: PathBuf,
    /// Connections open at once, all clients together.
    #[arg(long, default_value_t = 50_000, env = "HEARTH_MAX_CONNECTIONS")]
    max_connections: usize,
    /// Connections open at once from one IP address.
    #[arg(long, default_value_t = 32, env = "HEARTH_MAX_CONNECTIONS_PER_IP")]
    max_connections_per_ip: usize,
    /// PEM certificate chain for browsers (WebTransport), e.g. from Let's Encrypt.
    /// Without it, browsers pin rotating short-lived certificates by hash.
    #[arg(long, requires_all = ["web_key", "web_name"], env = "HEARTH_WEB_CERT")]
    web_cert: Option<PathBuf>,
    /// PEM private key for --web-cert.
    #[arg(long, requires = "web_cert", env = "HEARTH_WEB_KEY")]
    web_key: Option<PathBuf>,
    /// Host name(s) browsers use to reach this relay (with --web-cert).
    #[arg(
        long,
        requires = "web_cert",
        env = "HEARTH_WEB_NAME",
        value_delimiter = ','
    )]
    web_name: Vec<String>,
    /// Largest attachment, MiB (at most 100).
    #[arg(long, default_value_t = 100, env = "HEARTH_BLOB_MAX_MB")]
    blob_max_mb: u64,
    /// Disk space for attachments, all together, GiB.
    #[arg(long, default_value_t = 10, env = "HEARTH_BLOB_STORAGE_GB")]
    blob_storage_gb: u64,
    /// Days an attachment is kept for its recipients.
    #[arg(long, default_value_t = 30, env = "HEARTH_BLOB_TTL_DAYS")]
    blob_ttl_days: u64,
    /// Attachment bytes one identity may upload per day, MiB.
    #[arg(long, default_value_t = 1024, env = "HEARTH_BLOB_DAILY_MB")]
    blob_daily_mb: u64,
    /// Log format: `text`, or `json` (one object per line, for log collectors).
    /// The level comes from RUST_LOG (default `info`).
    #[arg(long, default_value = "text", env = "HEARTH_LOG_FORMAT")]
    log_format: LogFormat,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum LogFormat {
    Text,
    Json,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    use tracing_subscriber::Layer as _;
    use tracing_subscriber::layer::SubscriberExt as _;
    use tracing_subscriber::util::SubscriberInitExt as _;

    let a = Args::parse();
    let filter =
        tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    let fmt = match a.log_format {
        LogFormat::Text => tracing_subscriber::fmt::layer().boxed(),
        LogFormat::Json => tracing_subscriber::fmt::layer().json().boxed(),
    };
    // traces and metrics over OTLP, when an endpoint is configured
    #[cfg(feature = "otel")]
    let otel = hearth_server::otel::Otel::init()?;
    #[cfg(feature = "otel")]
    let otel_layer = otel
        .as_ref()
        .map(|o| tracing_opentelemetry::layer().with_tracer(o.tracer()));
    #[cfg(not(feature = "otel"))]
    let otel_layer = None::<tracing_subscriber::layer::Identity>;
    tracing_subscriber::registry()
        .with(filter)
        .with(fmt)
        .with(otel_layer)
        .init();
    #[cfg(feature = "otel")]
    if otel.is_some() {
        tracing::info!("exporting traces and metrics over OTLP");
    }
    let server = hearth_server::start(hearth_server::Config {
        listen: a.listen,
        data_dir: Some(a.data),
        max_connections: a.max_connections,
        max_connections_per_ip: a.max_connections_per_ip,
        web: a.web_cert.map(|cert_pem| hearth_server::WebPki {
            cert_pem,
            key_pem: a.web_key.expect("clap requires it"),
            names: a.web_name,
        }),
        blobs: hearth_server::BlobLimits {
            // a whole file of that size, sealed
            max_size: (a.blob_max_mb << 20)
                .saturating_add(64 << 10)
                .min(hearth_proto::MAX_BLOB),
            max_total: a.blob_storage_gb << 30,
            ttl: std::time::Duration::from_secs(a.blob_ttl_days * 24 * 3600),
            daily_per_identity: a.blob_daily_mb << 20,
        },
    })
    .await?;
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
    shutdown_signal().await;
    tracing::info!("shutting down");
    server.shutdown().await;
    #[cfg(feature = "otel")]
    if let Some(o) = otel {
        o.shutdown();
    }
    Ok(())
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
