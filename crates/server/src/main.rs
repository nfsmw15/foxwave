use std::net::SocketAddr;
use std::path::PathBuf;

use clap::Parser;
use tracing_subscriber::EnvFilter;
use voicechat_server::{Config, Server};

#[derive(Parser)]
#[command(about = "Voice chat server")]
struct Args {
    /// Address and UDP port to listen on.
    #[arg(long, default_value = "0.0.0.0:9987")]
    bind: SocketAddr,
    /// Directory for certificate and server data.
    #[arg(long, default_value = "data")]
    data_dir: PathBuf,
    #[arg(long, default_value = "Mein Voice-Server")]
    name: String,
    #[arg(long, default_value = "Willkommen auf dem Server!")]
    welcome: String,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .init();
    let args = Args::parse();
    let server = Server::bind(Config {
        bind: args.bind,
        data_dir: args.data_dir,
        server_name: args.name,
        welcome_message: args.welcome,
    })?;
    tracing::info!("listening on {}", server.local_addr()?);
    tracing::info!("certificate fingerprint: {}", server.fingerprint);
    if let Some(key) = &server.admin_key {
        tracing::warn!("no admin yet, claim admin rights with privilege key: {key}");
    }
    tokio::select! {
        r = server.run() => r,
        _ = tokio::signal::ctrl_c() => {
            tracing::info!("shutting down");
            Ok(())
        }
    }
}
