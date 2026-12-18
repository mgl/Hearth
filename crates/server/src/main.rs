use clap::Parser;
use std::path::PathBuf;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// Hearth relay server (untrusted, account-less, E2E-only).
#[derive(Parser)]
#[command(version)]
struct Args {
    /// UDP address to listen on (QUIC).
    #[arg(long, default_value = "0.0.0.0:7443", env = "HEARTH_LISTEN")]
    listen: std::net::SocketAddr,
    /// Directory for the TLS identity and persisted queues.
    #[arg(long, default_value = "hearth-server-data", env = "HEARTH_DATA")]
    data: PathBuf,
    #[arg(long, default_value_t = 50_000)]
    max_connections: usize,
    #[arg(long, default_value_t = 32)]
    max_connections_per_ip: usize,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    let a = Args::parse();
    let server = hearth_server::start(hearth_server::Config {
        listen: a.listen,
        data_dir: Some(a.data),
        max_connections: a.max_connections,
        max_connections_per_ip: a.max_connections_per_ip,
    })
    .await?;
    println!("hearth-server listening on {}", server.addr);
    println!("certificate fingerprint (SHA-256): {}", hearth_server::cert_fingerprint(&server.cert_der));
    tokio::signal::ctrl_c().await?;
    tracing::info!("shutting down");
    server.shutdown().await;
    Ok(())
}
