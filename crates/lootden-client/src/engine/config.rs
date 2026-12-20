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
    /// More folders games live in besides installDir (games moved to another drive), like the
    /// TS desktop app's libraryDirs. Each drive's "Games" folder is searched without being listed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub library_dirs: Vec<String>,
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
            library_dirs: Vec::new(),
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

impl ClientConfig {
    /// Every folder to look for installed games in: installDir, libraryDirs, then each drive's
    /// "Games" folder that exists (TS desktop `searchDirs`). Duplicates are left out.
    pub fn search_dirs(&self) -> Vec<PathBuf> {
        let guesses = super::drives::list_drives()
            .into_iter()
            .map(|d| Path::new(&d.path).join("Games"))
            .filter(|d| d.is_dir());
        let mut out: Vec<PathBuf> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let listed =
            std::iter::once(PathBuf::from(&self.install_dir)).chain(self.library_dirs.iter().map(PathBuf::from));
        for d in listed.chain(guesses) {
            let k = std::path::absolute(&d)
                .unwrap_or(d.clone())
                .to_string_lossy()
                .to_lowercase();
            if seen.insert(k) {
                out.push(d);
            }
        }
        out
    }
}

/// Remembers another folder games live in (after moving one there), keeping the rest of the file.
pub fn add_library_dir(dir: &Path) -> Result<()> {
    add_library_dir_to(&config_path(), dir)
}

fn add_library_dir_to(path: &Path, dir: &Path) -> Result<()> {
    let mut current: Map<String, Value> = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(t.trim_start_matches('\u{feff}')).ok())
        .unwrap_or_default();
    let dir = dir.to_string_lossy().into_owned();
    let list = current.entry("libraryDirs").or_insert_with(|| Value::Array(vec![]));
    if !list.is_array() {
        *list = Value::Array(vec![]);
    }
    let items = list.as_array_mut().expect("an array");
    if items
        .iter()
        .any(|v| v.as_str().is_some_and(|s| s.eq_ignore_ascii_case(&dir)))
    {
        return Ok(());
    }
    items.push(Value::String(dir));
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(path, super::pretty_json(&Value::Object(current)))?;
    Ok(())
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

    #[test]
    fn remembers_folders_games_were_moved_to_once_each() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        save_to(&path, "installDir", "/games").unwrap();
        add_library_dir_to(&path, Path::new("/mnt/d/Games")).unwrap();
        add_library_dir_to(&path, Path::new("/mnt/d/Games")).unwrap();
        let c = load_from(&path, |_| None).unwrap();
        assert_eq!(c.install_dir, "/games");
        assert_eq!(c.library_dirs, ["/mnt/d/Games"]);
        let dirs = c.search_dirs();
        assert_eq!(dirs[..2], [PathBuf::from("/games"), PathBuf::from("/mnt/d/Games")]);
    }
}
