//! What the app keeps on the handheld: the server's address, a sign-in token per server, and the
//! UI's device choices (theme, layout...). One JSON file in the app's private files folder, laid
//! out like the desktop app's `desktop.json` so the two read the same way.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    /// The LootDen server, as `scheme://host[:port]`. Empty until the connect screen checked one.
    #[serde(default)]
    pub server: String,
    /// Server address -> personal API token.
    #[serde(default)]
    pub tokens: BTreeMap<String, String>,
    /// The UI's device choices, by the web app's localStorage keys.
    #[serde(default)]
    pub prefs: BTreeMap<String, String>,
    /// Where games go (`<folder>/<platform>/<game>`); empty means `ROMs` on shared storage.
    #[serde(default)]
    pub install_dir: String,
    /// The emulator picked per platform ("ask" for Android's Open with…); none means the best
    /// one installed.
    #[serde(default)]
    pub emulators: BTreeMap<String, String>,
    /// The save backup last brought onto this handheld for each game, so it's restored once.
    #[serde(default)]
    pub restored_saves: BTreeMap<String, i64>,
    /// PS3 packages already handed to ARMSX3's installer, by file, so later plays start the
    /// installed game instead.
    #[serde(default)]
    pub ps3_packages_sent: BTreeSet<String>,
    /// PS3 licences already handed to ARMSX3's installer, by `ps3::key`, so each goes once.
    #[serde(default)]
    pub ps3_licences_sent: BTreeSet<String>,
}

impl Settings {
    /// The file's settings, or empty ones when it's missing or unreadable (a fresh install).
    pub fn load(file: &Path) -> Self {
        std::fs::read_to_string(file)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    /// Writes the file whole, through a temporary file so a crash mid-way can't leave half of it.
    pub fn save(&self, file: &Path) -> std::io::Result<()> {
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = file.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?)?;
        std::fs::rename(&tmp, file)
    }

    /// This server's token, if the app signed in to it before.
    pub fn token(&self) -> Option<&str> {
        self.tokens.get(&self.server).map(String::as_str)
    }
}

/// `files/lootden.json` in the app's private folder.
pub fn file_in(files_dir: &Path) -> PathBuf {
    files_dir.join("lootden.json")
}

/// Turns what the player typed into the server's base address, as the TS app's connect page
/// does: no scheme means http, and only the scheme, host and port are kept (a pasted
/// `http://nas:8080/library` connects to `http://nas:8080`).
pub fn normalize_address(input: &str) -> Result<String, &'static str> {
    let raw = input.trim();
    if raw.is_empty() {
        return Err("Enter your LootDen server's address");
    }
    let (scheme, rest) = match raw.split_once("://") {
        Some((s, r)) => (s.to_ascii_lowercase(), r),
        None => ("http".to_string(), raw),
    };
    if scheme != "http" && scheme != "https" {
        return Err("Use an http:// or https:// address");
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    // A user:password@ part has no place in the address the app keeps.
    let authority = authority.rsplit('@').next().unwrap_or("");
    let host_ok = !authority.is_empty()
        && !authority.starts_with(':')
        && authority
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']' | '_'));
    if !host_ok {
        return Err("That doesn't look like an address");
    }
    if let Some((_, port)) = authority.rsplit_once(':').filter(|_| !authority.ends_with(']')) {
        // IPv6 without brackets has many colons; only a bracketed one may carry a port.
        if !authority.starts_with('[') && authority.matches(':').count() > 1 {
            return Err("Put an IPv6 address in brackets, like http://[fd00::2]:8080");
        }
        if port.parse::<u16>().map_or(true, |p| p == 0) {
            return Err("The port must be a number from 1 to 65535");
        }
    }
    Ok(format!("{scheme}://{}", authority.to_ascii_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_cut_to_scheme_host_and_port() {
        assert_eq!(
            normalize_address("192.168.1.20:8080").unwrap(),
            "http://192.168.1.20:8080"
        );
        assert_eq!(normalize_address("  NAS.local  ").unwrap(), "http://nas.local");
        assert_eq!(
            normalize_address("https://games.example.com/library?x=1").unwrap(),
            "https://games.example.com"
        );
        assert_eq!(normalize_address("http://me:pw@nas:8080/").unwrap(), "http://nas:8080");
        assert_eq!(
            normalize_address("http://[fd00::2]:8080").unwrap(),
            "http://[fd00::2]:8080"
        );
    }

    #[test]
    fn bad_addresses_say_why() {
        assert!(normalize_address("").is_err());
        assert!(normalize_address("ftp://nas").is_err());
        assert!(normalize_address("http://").is_err());
        assert!(normalize_address("nas:99999").is_err());
        assert!(normalize_address("nas:0").is_err());
        assert!(normalize_address("fd00::2").is_err());
        assert!(normalize_address("my nas").is_err());
    }

    #[test]
    fn settings_round_trip_and_survive_a_missing_file() {
        let dir = std::env::temp_dir().join(format!("lootden-android-settings-{}", std::process::id()));
        let file = file_in(&dir);
        assert_eq!(Settings::load(&file), Settings::default());
        let mut s = Settings {
            server: "http://nas:8080".into(),
            ..Default::default()
        };
        s.tokens.insert("http://nas:8080".into(), "tok".into());
        s.prefs.insert("lootden.theme".into(), "wavelength".into());
        s.save(&file).unwrap();
        let back = Settings::load(&file);
        assert_eq!(back, s);
        assert_eq!(back.token(), Some("tok"));
        std::fs::write(&file, "not json").unwrap();
        assert_eq!(Settings::load(&file), Settings::default());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
