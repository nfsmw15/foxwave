use std::net::SocketAddr;
use std::path::PathBuf;

use clap::Parser;
use tracing_subscriber::EnvFilter;
use voicechat_server::{Config, Limits, Server};

#[derive(Parser)]
#[command(about = "Voice chat server")]
struct Args {
    /// Address and UDP port to listen on ([::] also accepts IPv4).
    #[arg(long, env = "VOICECHAT_BIND", default_value = "[::]:7744")]
    bind: SocketAddr,
    /// Directory for certificate and server data.
    #[arg(long, env = "VOICECHAT_DATA_DIR", default_value = "data")]
    data_dir: PathBuf,
    #[arg(long, env = "VOICECHAT_NAME", default_value = "Mein Voice-Server")]
    name: String,
    #[arg(long, env = "VOICECHAT_WELCOME", default_value = "Willkommen auf dem Server!")]
    welcome: String,
    /// Server password. Prefer the environment variable: a command-line
    /// argument would be visible to every user in the process list.
    #[arg(long, env = "VOICECHAT_SERVER_PASSWORD", hide_env_values = true)]
    password: Option<String>,
    /// Run without a server password on a non-local address (anyone who
    /// finds the server can join). Refused otherwise, to avoid doing it by accident.
    #[arg(long, env = "VOICECHAT_ALLOW_OPEN")]
    allow_open: bool,
    #[arg(long, env = "VOICECHAT_MAX_CLIENTS", default_value_t = Limits::default().max_clients)]
    max_clients: usize,
    #[arg(long, env = "VOICECHAT_MAX_CONNECTIONS_PER_IP", default_value_t = Limits::default().max_connections_per_ip)]
    max_connections_per_ip: usize,
    #[arg(long, env = "VOICECHAT_MAX_CHANNELS", default_value_t = Limits::default().max_channels)]
    max_channels: usize,
    /// Minimum identity security level (proof of work bits).
    #[arg(long, env = "VOICECHAT_MIN_SECURITY_LEVEL", default_value_t = Limits::default().min_security_level)]
    min_security_level: u8,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .init();
    let args = Args::parse();
    let has_password = args.password.as_deref().is_some_and(|p| !p.is_empty());
    if !has_password && !args.allow_open && !args.bind.ip().is_loopback() {
        anyhow::bail!(
            "Kein Server-Passwort gesetzt. Setze VOICECHAT_SERVER_PASSWORD, oder erlaube einen offenen \
             Server ausdrücklich mit VOICECHAT_ALLOW_OPEN=true (bzw. --allow-open)."
        );
    }
    let limits = Limits {
        max_clients: args.max_clients,
        max_connections_per_ip: args.max_connections_per_ip,
        max_channels: args.max_channels,
        min_security_level: args.min_security_level,
        ..Limits::default()
    };
    let server = Server::bind(Config {
        bind: args.bind,
        data_dir: args.data_dir,
        server_name: args.name,
        welcome_message: args.welcome,
        server_password: args.password,
        limits,
    })?;
    tracing::info!("listening on {}", server.local_addr()?);
    tracing::info!("certificate fingerprint: {}", server.fingerprint);
    tracing::info!(
        "server password: {}",
        if server.has_password() { "set" } else { "none (anyone can join)" }
    );
    if let Some(key) = &server.admin_key {
        tracing::warn!("no admin yet, claim admin rights with privilege key: {key}");
    }
    let persister = server.persister();
    let result = tokio::select! {
        r = server.run() => r,
        _ = shutdown_signal() => {
            tracing::info!("shutting down");
            Ok(())
        }
    };
    persister.flush();
    result
}

/// Ctrl+C, or SIGTERM from `systemctl stop`.
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("installing SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}
