//! Settings from the environment, as the TypeScript server reads them.
//!
//! `LOOTDEN_*` variables win; the `GM_*` names from before the rename still work.

use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub host: String,
    pub port: u16,
    pub games_dir: PathBuf,
    pub data_dir: PathBuf,
    /// A built web UI to serve next to the API (`LOOTDEN_WEB_DIR`), if any.
    pub web_dir: Option<PathBuf>,
}

impl Config {
    pub fn from_env() -> Self {
        Self::from_lookup(|k| std::env::var(k).ok())
    }

    /// Reads settings through `get`, so tests need not touch the process environment.
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Self {
        let var = |name: &str| {
            get(&format!("LOOTDEN_{name}"))
                .or_else(|| get(&format!("GM_{name}")))
                .filter(|v| !v.is_empty())
        };
        Self {
            host: var("HOST").unwrap_or_else(|| "0.0.0.0".into()),
            port: var("PORT").and_then(|p| p.parse().ok()).unwrap_or(8080),
            games_dir: var("GAMES_DIR").unwrap_or_else(|| "/games".into()).into(),
            data_dir: var("DATA_DIR").unwrap_or_else(|| "/data".into()).into(),
            web_dir: var("WEB_DIR").map(PathBuf::from),
        }
    }

    /// The database file: data folders from before the rename keep their game-manager.db.
    pub fn db_file(&self) -> PathBuf {
        let legacy = self.data_dir.join("game-manager.db");
        if legacy.exists() {
            legacy
        } else {
            self.data_dir.join("lootden.db")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn config(vars: &[(&str, &str)]) -> Config {
        let map: HashMap<String, String> = vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        Config::from_lookup(|k| map.get(k).cloned())
    }

    #[test]
    fn defaults_match_the_typescript_server() {
        let c = config(&[]);
        assert_eq!(c.port, 8080);
        assert_eq!(c.data_dir, PathBuf::from("/data"));
        assert_eq!(c.games_dir, PathBuf::from("/games"));
        assert_eq!(c.host, "0.0.0.0");
        assert_eq!(c.web_dir, None);
    }

    #[test]
    fn lootden_names_win_over_legacy_gm_names() {
        let c = config(&[("GM_PORT", "9000"), ("LOOTDEN_PORT", "9100"), ("GM_DATA_DIR", "/old")]);
        assert_eq!(c.port, 9100);
        assert_eq!(c.data_dir, PathBuf::from("/old"));
    }

    #[test]
    fn a_bad_port_falls_back_to_the_default() {
        assert_eq!(config(&[("LOOTDEN_PORT", "eighty")]).port, 8080);
    }
}
