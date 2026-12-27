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
    set("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| set("HOME").map(|home| Path::new(&home).join(".local/share")))
        .map(|dir| dir.join("horai"))
}

fn token_file() -> Option<PathBuf> {
    data_dir().map(|dir| dir.join("api-token"))
}

/// The token a server of this user created, for clients on the same machine.
pub fn saved_token() -> Option<String> {
    let token = fs::read_to_string(token_file()?).ok()?;
    Some(token.trim().to_owned()).filter(|token| !token.is_empty())
}

impl Config {
    pub fn from_env() -> io::Result<Self> {
        Self::load(None, None)
    }

    /// The arguments win over the environment.
    pub fn load(address: Option<String>, token: Option<String>) -> io::Result<Self> {
        let address = address.or_else(|| set("HORAI_ADDR"));
        let address = parse_address(&address.unwrap_or(DEFAULT_ADDRESS.into()))?;
        let dir = data_dir();
        let (token, token_note) = if set("HORAI_NO_AUTH").is_some_and(|v| v == "1") {
            (None, "off (HORAI_NO_AUTH=1)".to_owned())
        } else if let Some(token) = token.or_else(|| set("HORAI_API_TOKEN")) {
            (
                Some(token.trim().to_owned()),
                "set by --token or HORAI_API_TOKEN".to_owned(),
            )
        } else {
            match token_file().map(|path| (stored_token(&path), path)) {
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
        Ok(Self {
            address,
            token,
            token_note,
            scenarios: dir.map(|dir| dir.join("scenarios.json")),
        })
    }
}

fn parse_address(text: &str) -> io::Result<SocketAddr> {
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
    // The browser UI is trusted by its headers, which any remote program could send too.
    if !address.ip().is_loopback() {
        return Err(invalid("only loopback addresses are supported"));
    }
    Ok(address)
}

fn new_token() -> io::Result<String> {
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
