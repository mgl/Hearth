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
    #[arg(long, default_value_t = 50_000)]
    max_connections: usize,
    #[arg(long, default_value_t = 32)]
    max_connections_per_ip: usize,
    /// PEM certificate chain for browsers (WebTransport), e.g. from Let's Encrypt.
    /// Without it, browsers pin rotating short-lived certificates by hash.
    #[arg(long, requires_all = ["web_key", "web_name"], env = "HEARTH_WEB_CERT")]
    web_cert: Option<PathBuf>,
    /// PEM private key for --web-cert.
    #[arg(long, requires = "web_cert", env = "HEARTH_WEB_KEY")]
    web_key: Option<PathBuf>,
    /// Host name(s) browsers use to reach this relay (with --web-cert).
    #[arg(long, requires = "web_cert")]
    web_name: Vec<String>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let a = Args::parse();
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
    tokio::signal::ctrl_c().await?;
    tracing::info!("shutting down");
    server.shutdown().await;
    Ok(())
}
