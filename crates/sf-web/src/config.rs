//! Settings from the environment.

use std::{
    env, fs,
    io::{self, ErrorKind, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
};

const DEFAULT_ADDRESS: &str = "127.0.0.1:3210";

pub struct Config {
    pub address: SocketAddr,
    /// Bearer token for callers without a browser; `None` when switched off.
    pub token: Option<String>,
    /// What to tell the operator about the token. Never contains one the operator chose.
    pub token_note: String,
    /// Where scenarios are kept; in memory when there is no place for them.
    pub scenarios: Option<PathBuf>,
    /// Where the connection mode & environment profile is kept.
    pub environment: Option<PathBuf>,
    /// Allows binding non-loopback addresses (e.g. `0.0.0.0:3210` in Docker / Kubernetes).
    pub allow_remote: bool,
    /// Additional `Host` header values accepted (or `["*"]` when remote container access is enabled).
    pub allowed_hosts: Vec<String>,
}

fn set(name: &str) -> Option<String> {
    env::var(name).ok().filter(|value| !value.trim().is_empty())
}

fn data_dir() -> Option<PathBuf> {
    if let Some(dir) = set("HORAI_DATA_DIR") {
        return Some(dir.into());
    }
    if cfg!(windows) {
        return set("LOCALAPPDATA").map(|dir| Path::new(&dir).join("HORAI"));
    }
    if cfg!(target_os = "macos") {
        return set("XDG_DATA_HOME")
            .map(|dir| Path::new(&dir).join("horai"))
            .or_else(|| {
                set("HOME").map(|home| Path::new(&home).join("Library/Application Support/HORAI"))
            });
    }
    set("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| set("HOME").map(|home| Path::new(&home).join(".local/share")))
        .map(|dir| dir.join("horai"))
}

fn env_allows_remote() -> bool {
    if set("HORAI_ALLOW_REMOTE").is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    }) {
        return true;
    }
    set("HORAI_ENV").is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "docker" | "container" | "kubernetes" | "k8s"
        )
    })
}

fn env_allowed_hosts(allow_remote: bool) -> Vec<String> {
    if let Some(raw) = set("HORAI_ALLOWED_HOSTS") {
        return raw
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
    }
    if allow_remote {
        vec!["*".to_owned()]
    } else {
        Vec::new()
    }
}

fn token_file() -> Option<PathBuf> {
    data_dir().map(|dir| dir.join("api-token"))
}

/// The token a server of this user created, for clients on the same machine.
pub fn saved_token() -> Option<String> {
    let token = fs::read_to_string(token_file()?).ok()?;
    Some(token.trim().to_owned()).filter(|token| !token.is_empty())
}

/// Explicit CLI overrides for [`Config::load_with_options`].
#[derive(Debug, Default, Clone)]
pub struct ServeOptions {
    pub address: Option<String>,
    pub token: Option<String>,
    pub allow_remote: bool,
    pub allowed_hosts: Option<Vec<String>>,
    pub data_dir: Option<PathBuf>,
    pub no_auth: bool,
}

impl Config {
    pub fn from_env() -> io::Result<Self> {
        Self::load(None, None)
    }

    /// The arguments win over the environment.
    pub fn load(address: Option<String>, token: Option<String>) -> io::Result<Self> {
        Self::load_with_options(ServeOptions {
            address,
            token,
            ..Default::default()
        })
    }

    /// Loads server configuration with CLI options taking precedence over `HORAI_*` env vars.
    pub fn load_with_options(opts: ServeOptions) -> io::Result<Self> {
        let allow_remote = opts.allow_remote || env_allows_remote();
        let allowed_hosts = match opts.allowed_hosts {
            Some(list) if !list.is_empty() => list,
            _ => env_allowed_hosts(allow_remote),
        };
        let address = opts.address.or_else(|| set("HORAI_ADDR"));
        let default_addr = if allow_remote {
            "0.0.0.0:3210"
        } else {
            DEFAULT_ADDRESS
        };
        let address = parse_address_with(
            &address.unwrap_or_else(|| default_addr.into()),
            allow_remote,
        )?;
        let dir = opts.data_dir.or_else(data_dir);
        let token_path = dir.as_ref().map(|d| d.join("api-token"));
        let (token, token_note) = if opts.no_auth || set("HORAI_NO_AUTH").is_some_and(|v| v == "1")
        {
            (None, "off (--no-auth or HORAI_NO_AUTH=1)".to_owned())
        } else if let Some(token) = opts
            .token
            .filter(|token| !token.trim().is_empty())
            .or_else(|| set("HORAI_API_TOKEN"))
        {
            (
                Some(token.trim().to_owned()),
                "set by --token or HORAI_API_TOKEN".to_owned(),
            )
        } else {
            match token_path.map(|path| (stored_token(&path), path)) {
                Some((Ok(token), path)) => (Some(token), path.display().to_string()),
                // Still usable, so the operator has to see this one.
                Some((Err(e), path)) => {
                    let token = new_token()?;
                    let note = format!("{token} (cannot store it in {}: {e})", path.display());
                    (Some(token), note)
                }
                None => {
                    let token = new_token()?;
                    (Some(token.clone()), format!("{token} (no data directory)"))
                }
            }
        };
        if token.is_none() && (!address.ip().is_loopback() || !allowed_hosts.is_empty()) {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "a server that others can reach needs the token: remove --no-auth or HORAI_NO_AUTH, or listen on loopback without allowed hosts",
            ));
        }
        Ok(Self {
            address,
            token,
            token_note,
            scenarios: dir.as_ref().map(|dir| dir.join("scenarios.json")),
            environment: dir.map(|dir| dir.join("runtime-profile.json")),
            allow_remote,
            allowed_hosts,
        })
    }
}

#[cfg(test)]
fn parse_address(text: &str) -> io::Result<SocketAddr> {
    parse_address_with(text, false)
}

fn parse_address_with(text: &str, allow_remote: bool) -> io::Result<SocketAddr> {
    let invalid = |reason: &str| {
        io::Error::new(
            ErrorKind::InvalidInput,
            format!("HORAI_ADDR '{text}': {reason}"),
        )
    };
    let address: SocketAddr = text
        .trim()
        .parse()
        .map_err(|_| invalid("expected ip:port, such as 127.0.0.1:3210"))?;
    // Others who can reach the server need the token, see `access`. Non-loopback binds require explicit opt-in (e.g. Docker / Kubernetes / HORAI_ALLOW_REMOTE=1).
    if !allow_remote && !address.ip().is_loopback() {
        return Err(invalid(
            "only loopback addresses are supported unless --allow-remote, HORAI_ALLOW_REMOTE=1 or HORAI_ENV=docker|kubernetes",
        ));
    }
    Ok(address)
}

pub(crate) fn new_token() -> io::Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// The token in the file, which is created on first use and shared by all instances.
fn stored_token(path: &Path) -> io::Result<String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    match options.open(path) {
        Ok(mut file) => {
            let token = new_token()?;
            file.write_all(token.as_bytes())?;
            Ok(token)
        }
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            let token = fs::read_to_string(path)?.trim().to_owned();
            if token.is_empty() {
                return Err(io::Error::other(
                    "the file is empty; delete it to get a new one",
                ));
            }
            Ok(token)
        }
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_loopback_addresses_are_accepted() {
        for good in ["127.0.0.1:0", " 127.0.0.2:4000 ", "[::1]:3210"] {
            assert!(parse_address(good).is_ok(), "{good}");
        }
        for bad in [
            "0.0.0.0:3210",
            "192.168.0.1:3210",
            "[::]:1",
            "localhost",
            "3210",
        ] {
            assert!(parse_address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn remote_addresses_are_accepted_when_enabled() {
        for good in ["0.0.0.0:3210", "192.168.0.1:3210", "[::]:3210"] {
            assert!(parse_address_with(good, true).is_ok(), "{good}");
        }
    }

    #[test]
    fn a_remote_server_without_a_token_does_not_start() {
        let load = |address: &str, remote, hosts: &[&str], no_auth| {
            Config::load_with_options(ServeOptions {
                address: Some(address.into()),
                token: Some("t".into()),
                allow_remote: remote,
                allowed_hosts: Some(hosts.iter().map(|h| (*h).to_owned()).collect()),
                no_auth,
                ..Default::default()
            })
        };
        assert!(load("0.0.0.0:0", true, &["*"], false).is_ok());
        assert!(load("0.0.0.0:0", false, &[], false).is_err());
        assert!(load("0.0.0.0:0", true, &["*"], true).is_err());
        assert!(load("127.0.0.1:0", false, &["horai.example"], true).is_err());
    }

    #[test]
    fn the_stored_token_is_reused() {
        let dir = env::temp_dir().join(format!("horai-token-{}", std::process::id()));
        let path = dir.join("api-token");
        let token = stored_token(&path).unwrap();
        assert_eq!(token.len(), 64);
        assert_eq!(stored_token(&path).unwrap(), token);
        fs::write(&path, " \n").unwrap();
        assert!(stored_token(&path).is_err());
        fs::remove_dir_all(dir).unwrap();
        assert_ne!(new_token().unwrap(), token);
    }
}
