//! The client's settings file (TS `config.ts`): the same file and keys, so the Rust CLI and
//! the TS client share one `config.json`.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ClientConfig {
    /// Base URL of the server, e.g. http://tower.local:8080
    pub server_url: String,
    pub api_token: String,
    /// Where games are installed; each game gets its own folder inside. Can point at any drive.
    pub install_dir: String,
    /// Optional path to 7z / 7z.exe / 7zz. Found by itself when empty.
    pub seven_zip_path: String,
    /// Keep archives after a successful unpack (default false = delete them).
    pub keep_archives: bool,
}

pub const CONFIG_KEYS: [&str; 5] = ["serverUrl", "apiToken", "installDir", "sevenZipPath", "keepArchives"];

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            server_url: "http://localhost:8080".into(),
            api_token: String::new(),
            install_dir: if cfg!(windows) {
                r"C:\Games".into()
            } else {
                home().join("Games").to_string_lossy().into_owned()
            },
            seven_zip_path: String::new(),
            keep_archives: false,
        }
    }
}

fn home() -> PathBuf {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// LOOTDEN_<name>, or GM_<name> from before the rename.
pub fn env_var(name: &str) -> Option<String> {
    [format!("LOOTDEN_{name}"), format!("GM_{name}")]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
}

/// `%APPDATA%\lootden` (or `game-manager` from before the rename, when it's there).
pub fn config_dir() -> PathBuf {
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home().join("AppData").join("Roaming"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home().join(".config"))
    };
    let legacy = base.join("game-manager");
    if legacy.exists() { legacy } else { base.join("lootden") }
}

pub fn config_path() -> PathBuf {
    env_var("CONFIG")
        .map(PathBuf::from)
        .unwrap_or_else(|| config_dir().join("config.json"))
}

/// Defaults, then the config file, then environment variables.
pub fn load_config() -> Result<ClientConfig> {
    load_from(&config_path(), env_var)
}

fn load_from(path: &Path, env: impl Fn(&str) -> Option<String>) -> Result<ClientConfig> {
    let mut config = match std::fs::read_to_string(path) {
        Ok(text) => {
            let mut v = serde_json::to_value(ClientConfig::default()).unwrap_or(Value::Null);
            let file: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
                .map_err(|e| Error::failed(format!("Could not read {}: {e}", path.display())))?;
            if let (Value::Object(d), Value::Object(f)) = (&mut v, file) {
                d.extend(f);
            }
            serde_json::from_value(v).map_err(|e| Error::failed(format!("Could not read {}: {e}", path.display())))?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => ClientConfig::default(),
        Err(e) => return Err(Error::failed(format!("Could not read {}: {e}", path.display()))),
    };
    if let Some(v) = env("SERVER") {
        config.server_url = v;
    }
    if let Some(v) = env("TOKEN") {
        config.api_token = v;
    }
    if let Some(v) = env("INSTALL_DIR") {
        config.install_dir = v;
    }
    if let Some(v) = env("7Z") {
        config.seven_zip_path = v;
    }
    Ok(config)
}

/// Saves one setting, keeping whatever else the file holds.
pub fn save_config_value(key: &str, value: &str) -> Result<()> {
    save_to(&config_path(), key, value)
}

fn save_to(path: &Path, key: &str, value: &str) -> Result<()> {
    if !CONFIG_KEYS.contains(&key) {
        return Err(Error::failed(format!(
            "Unknown setting \"{key}\". Valid settings: {}",
            CONFIG_KEYS.join(", ")
        )));
    }
    let mut current: Map<String, Value> = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(t.trim_start_matches('\u{feff}')).ok())
        .unwrap_or_default();
    current.insert(
        key.into(),
        if key == "keepArchives" {
            Value::Bool(value == "true")
        } else {
            Value::String(value.into())
        },
    );
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(path, super::pretty_json(&Value::Object(current)))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_then_the_file_then_the_environment() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let none = |_: &str| None;
        assert_eq!(load_from(&path, none).unwrap(), ClientConfig::default());
        save_to(&path, "serverUrl", "http://tower:8080").unwrap();
        save_to(&path, "keepArchives", "true").unwrap();
        assert!(
            save_to(&path, "nope", "x")
                .unwrap_err()
                .to_string()
                .starts_with("Unknown setting \"nope\"")
        );
        let c = load_from(&path, none).unwrap();
        assert_eq!(c.server_url, "http://tower:8080");
        assert!(c.keep_archives);
        let env = |k: &str| (k == "TOKEN").then(|| "gmt_x".to_string());
        assert_eq!(load_from(&path, env).unwrap().api_token, "gmt_x");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"keepArchives\": true"), "{text}");
    }
}
