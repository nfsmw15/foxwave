use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;

use clap::Parser;
use tracing_subscriber::EnvFilter;
use foxwave_server::config_file::FileConfig;
use foxwave_server::{ChannelFilesConfig, Config, Limits, Server};

/// Settings come from, in order of precedence: command line, environment,
/// the configuration file (`server.toml`), built-in defaults. Name,
/// description, password and limits are only used when a server starts for
/// the first time; afterwards admins change them in the client.
#[derive(Parser)]
#[command(about = "Voice chat server", version)]
struct Args {
    /// Configuration file (default: $CREDENTIALS_DIRECTORY/server.toml,
    /// /etc/foxwave/server.toml or ./server.toml, whichever exists first).
    #[arg(long, env = "FOXWAVE_CONFIG")]
    config: Option<PathBuf>,
    /// Address and UDP port to listen on ([::] also accepts IPv4).
    #[arg(long, env = "FOXWAVE_BIND")]
    bind: Option<SocketAddr>,
    /// Directory for certificate and server data (default: `data` in the
    /// current directory, on Windows next to the program).
    #[arg(long, env = "FOXWAVE_DATA_DIR")]
    data_dir: Option<PathBuf>,
    #[arg(long, env = "FOXWAVE_NAME")]
    name: Option<String>,
    /// Initial server description; admins change it from the client.
    #[arg(long, env = "FOXWAVE_DESCRIPTION")]
    description: Option<String>,
    /// Server password. Prefer the configuration file or the environment
    /// variable: a command-line argument is visible in the process list.
    #[arg(long, env = "FOXWAVE_SERVER_PASSWORD", hide_env_values = true)]
    password: Option<String>,
    #[arg(long, env = "FOXWAVE_MAX_CLIENTS")]
    max_clients: Option<usize>,
    #[arg(long, env = "FOXWAVE_MAX_CONNECTIONS_PER_IP")]
    max_connections_per_ip: Option<usize>,
    #[arg(long, env = "FOXWAVE_MAX_CHANNELS")]
    max_channels: Option<usize>,
    /// Overwrite the stored server settings (name, description, password,
    /// limits) with the values given here. For recovery, e.g. a forgotten
    /// server password; run once, then start normally again.
    #[arg(long)]
    reset_settings: bool,
    /// Minimum identity security level (proof of work bits).
    #[arg(long, env = "FOXWAVE_MIN_SECURITY_LEVEL")]
    min_security_level: Option<u8>,
}

const DEFAULT_PORT: u16 = 7744;

fn gb(value: f64) -> u64 {
    (value.max(0.0) * 1024.0 * 1024.0 * 1024.0) as u64
}

/// Settings from before the renaming (`VOICECHAT_…`) still count, unless the
/// new variable is set too.
fn adopt_old_variables() {
    for (name, value) in std::env::vars_os() {
        let Some(rest) = name.to_str().and_then(|n| n.strip_prefix("VOICECHAT_")) else {
            continue;
        };
        let new = format!("FOXWAVE_{rest}");
        if std::env::var_os(&new).is_none() {
            std::env::set_var(new, value);
        }
    }
}

fn main() -> anyhow::Result<()> {
    // Before any other thread starts.
    adopt_old_variables();
    run()
}

#[tokio::main]
async fn run() -> anyhow::Result<()> {
    let args = Args::parse();
    let explicit = args.config.clone().or_else(|| {
        // systemd hands the file over with LoadCredential (the service's own
        // user can't read /etc/foxwave).
        let p = PathBuf::from(std::env::var_os("CREDENTIALS_DIRECTORY")?).join("server.toml");
        p.is_file().then_some(p)
    });
    let (file, file_path) = FileConfig::load(explicit.as_deref())?;
    let level = file.log.level.clone().unwrap_or_else(|| "info".into());
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(level)))
        .init();
    match &file_path {
        Some(p) => tracing::info!("configuration: {}", p.display()),
        None => tracing::info!("no configuration file, using defaults"),
    }

    let new = file.new_server;
    let defaults = Limits::default();
    let limits = Limits {
        max_clients: args.max_clients.or(new.max_clients).unwrap_or(defaults.max_clients),
        max_connections_per_ip: args
            .max_connections_per_ip
            .or(new.max_connections_per_ip)
            .unwrap_or(defaults.max_connections_per_ip),
        max_channels: args.max_channels.or(new.max_channels).unwrap_or(defaults.max_channels),
        min_security_level: args
            .min_security_level
            .or(new.min_security_level)
            .unwrap_or(defaults.min_security_level),
    };
    let bind = args.bind.unwrap_or_else(|| {
        SocketAddr::new(
            file.network.ip.unwrap_or(IpAddr::V6(Ipv6Addr::UNSPECIFIED)),
            file.network.port.unwrap_or(DEFAULT_PORT),
        )
    });
    let server = Server::bind(Config {
        bind,
        data_dir: args.data_dir.or(file.storage.data_dir).unwrap_or_else(foxwave_server::data_dir::default_dir),
        server_name: args.name.or(new.name).unwrap_or_else(|| "Mein Voice-Server".into()),
        description: args
            .description
            .or(new.description)
            .unwrap_or_else(|| "Willkommen auf dem Server!".into()),
        server_password: args.password.or(new.password),
        limits,
        reset_settings: args.reset_settings,
        keep_ip_days: file.privacy.keep_ip_days,
        keep_deleted_days: file.storage.keep_deleted_days.unwrap_or(30),
        channel_files: ChannelFilesConfig {
            enabled: file.channel_files.enabled.unwrap_or(true),
            dir: file.channel_files.dir,
            max_total_bytes: file.channel_files.max_total_gb.map(gb),
            max_file_bytes: file.channel_files.max_file_gb.map(gb),
        },
    })?;
    tracing::info!("listening on {}", server.local_addr()?);
    tracing::info!("certificate fingerprint: {}", server.fingerprint);
    if server.has_password() {
        tracing::info!("server password: set (private server)");
    } else {
        tracing::warn!("no server password: public server, anyone who knows the address can join");
    }
    if let Some(key) = &server.instance_key {
        tracing::warn!("no instance admin yet, claim instance admin rights with instance key: {key}");
    }
    if let Some(key) = &server.admin_key {
        tracing::warn!("no admin on the default server yet, privilege key: {key}");
    }
    let flush = server.flush_all();
    let farewell = server.farewell();
    let result = tokio::select! {
        r = server.run() => r,
        _ = shutdown_signal() => {
            tracing::info!("shutting down");
            Ok(())
        }
    };
    // Data first: saving must not depend on how long the goodbye takes.
    flush();
    farewell.say().await;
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
