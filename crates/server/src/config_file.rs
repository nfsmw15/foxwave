//! The operator's configuration file (`server.toml`). Everything in it is
//! optional; command-line arguments and environment variables override it.

use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::Deserialize;

/// Looked for when no `--config` is given, in this order.
pub const DEFAULT_PATHS: &[&str] = &["/etc/voicechat/server.toml", "server.toml"];

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FileConfig {
    pub network: Network,
    pub storage: Storage,
    pub log: Log,
    pub privacy: Privacy,
    pub channel_files: ChannelFiles,
    pub new_server: NewServer,
}

/// File storage in channels, for the whole instance.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChannelFiles {
    /// false: no virtual server gets channel files. Default true.
    pub enabled: Option<bool>,
    /// Where the files go (default: `channel-files` in the data directory).
    pub dir: Option<PathBuf>,
    /// Space for all virtual servers together, in GB (default: no limit
    /// besides each server's quota).
    pub max_total_gb: Option<f64>,
    /// Largest single file, in GB (default: as each server's quota allows).
    pub max_file_gb: Option<f64>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Network {
    /// Address to listen on; "::" also accepts IPv4.
    pub ip: Option<std::net::IpAddr>,
    /// UDP port.
    pub port: Option<u16>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Storage {
    pub data_dir: Option<PathBuf>,
    /// Days a deleted virtual server's data is kept (default 30).
    pub keep_deleted_days: Option<u32>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Log {
    /// error, warn, info, debug, trace (RUST_LOG overrides it).
    pub level: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Privacy {
    /// Days the last address stays in the client database; 0 stores none.
    /// Missing: kept until the next visit replaces it.
    pub keep_ip_days: Option<u32>,
}

/// Only used when a server starts for the very first time.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NewServer {
    pub name: Option<String>,
    pub description: Option<String>,
    pub password: Option<String>,
    pub max_clients: Option<usize>,
    pub max_connections_per_ip: Option<usize>,
    pub max_channels: Option<usize>,
    pub min_security_level: Option<u8>,
}

impl FileConfig {
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        Ok(toml::from_str(text)?)
    }

    /// The given file (which must exist), else the first default path that
    /// exists, else an empty configuration.
    pub fn load(explicit: Option<&Path>) -> anyhow::Result<(Self, Option<PathBuf>)> {
        let path = match explicit {
            Some(p) => Some(p.to_path_buf()),
            None => DEFAULT_PATHS.iter().map(PathBuf::from).find(|p| p.is_file()),
        };
        let Some(path) = path else {
            return Ok((Self::default(), None));
        };
        let text = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
        let config = Self::parse(&text).with_context(|| format!("in {}", path.display()))?;
        Ok((config, Some(path)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_file_parses() {
        let text = include_str!("../../../deploy/server.toml.example");
        let c = FileConfig::parse(text).unwrap();
        assert_eq!(c.network.port, Some(7744));
    }

    #[test]
    fn typos_are_errors() {
        assert!(FileConfig::parse("[network]\nprot = 1\n").is_err());
        assert!(FileConfig::parse("[netwrok]\n").is_err());
    }

    #[test]
    fn empty_is_fine() {
        let c = FileConfig::parse("").unwrap();
        assert!(c.network.ip.is_none());
    }
}
