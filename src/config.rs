use std::net::SocketAddr;
use std::path::PathBuf;

use clap::Parser;

/// Serves the wake PWA and a JSON API to check, wake and sleep the machines in the house.
#[derive(Parser, Debug, Clone)]
#[command(version, about)]
pub struct Config {
    /// Address to listen on. Keep it on loopback behind a reverse proxy or `tailscale serve`.
    #[arg(long, env = "WAKE_WEB_LISTEN", default_value = "127.0.0.1:8787")]
    pub listen: SocketAddr,

    /// Name of the host serving the app (shown in the PWA), e.g. calcifer or no-face.
    /// Defaults to this machine's hostname.
    #[arg(long, env = "WAKE_WEB_INSTANCE")]
    pub instance: Option<String>,

    /// Origins allowed to call this API cross-origin (comma-separated), e.g. the primary
    /// `https://wake.danteb.com` on the fallback host. Same-origin requests are always allowed.
    #[arg(
        long = "allowed-origin",
        env = "WAKE_WEB_ALLOWED_ORIGINS",
        value_delimiter = ','
    )]
    pub allowed_origins: Vec<String>,

    /// Base URL of the fallback backend the PWA uses when this one is unreachable,
    /// e.g. `https://no-face.example.ts.net`.
    #[arg(long, env = "WAKE_WEB_FALLBACK_URL")]
    pub fallback_url: Option<String>,

    /// Reject API requests without the authenticated-user header set by the
    /// proxy (Authelia's `Remote-User`). Use when serving behind Authelia.
    #[arg(long, env = "WAKE_WEB_REQUIRE_REMOTE_USER")]
    pub require_remote_user: bool,

    /// Header carrying the authenticated user from the auth proxy.
    #[arg(long, env = "WAKE_WEB_USER_HEADER", default_value = "Remote-User")]
    pub user_header: String,

    /// ssh client used for uptime and sleep.
    #[arg(long, env = "WAKE_WEB_SSH", default_value = "ssh")]
    pub ssh: String,

    /// SSH private key for uptime and sleep (default: ssh's own choice).
    #[arg(long, env = "WAKE_WEB_SSH_IDENTITY")]
    pub ssh_identity: Option<PathBuf>,

    /// SSH config file to use instead of ~/.ssh/config.
    #[arg(long, env = "WAKE_WEB_SSH_CONFIG")]
    pub ssh_config: Option<PathBuf>,

    /// known_hosts file to trust instead of the host keys pinned in wake.
    #[arg(long, env = "WAKE_WEB_SSH_KNOWN_HOSTS")]
    pub ssh_known_hosts: Option<PathBuf>,

    /// Writable directory for wake's temporary pinned known_hosts file
    /// (default: the system temporary directory).
    #[arg(long, env = "WAKE_WEB_SSH_TEMP_DIR")]
    pub ssh_temp_dir: Option<PathBuf>,

    /// Seconds a wake waits for the machine to answer before reporting failure.
    #[arg(long, env = "WAKE_WEB_WAKE_WAIT", default_value_t = 180)]
    pub wake_wait: u64,

    /// Directory of per-machine pictures: `<id>.{webp,png,jpg,jpeg,gif}` and,
    /// optionally, `<id>-asleep.<ext>`. Machines without one use the built-in icon.
    #[arg(long, env = "WAKE_WEB_ICONS_DIR")]
    pub icons_dir: Option<PathBuf>,

    /// Serve an in-memory demo house instead of the real machines.
    #[arg(long, env = "WAKE_WEB_DEMO")]
    pub demo: bool,
}

impl Config {
    pub fn instance_name(&self) -> String {
        self.instance
            .clone()
            .or_else(|| std::env::var("HOSTNAME").ok())
            .or_else(|| std::env::var("COMPUTERNAME").ok())
            .map(|h| h.split('.').next().unwrap_or_default().to_ascii_lowercase())
            .filter(|h| !h.is_empty())
            .unwrap_or_else(|| "wake-web".into())
    }

    pub fn ssh_config(&self) -> wake::SshConfig {
        let mut ssh = wake::SshConfig::default().with_program(&self.ssh);
        if let Some(p) = &self.ssh_identity {
            ssh = ssh.with_identity_file(p);
        }
        if let Some(p) = &self.ssh_config {
            ssh = ssh.with_config_file(p);
        }
        if let Some(p) = &self.ssh_known_hosts {
            ssh = ssh.with_known_hosts_file(p);
        }
        if let Some(p) = &self.ssh_temp_dir {
            ssh = ssh.with_temp_dir(p);
        }
        ssh
    }

    /// Allowed origins, normalized like browsers send them: lowercase, no trailing slash.
    pub fn normalized_origins(&self) -> Vec<String> {
        self.allowed_origins
            .iter()
            .map(|o| normalize_origin(o))
            .filter(|o| !o.is_empty())
            .collect()
    }
}

pub fn normalize_origin(origin: &str) -> String {
    origin.trim().trim_end_matches('/').to_ascii_lowercase()
}
