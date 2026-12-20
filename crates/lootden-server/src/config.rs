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
    /// Full rescan every this many minutes (`LOOTDEN_SCAN_INTERVAL_MINUTES`, 30; 0 = never).
    pub scan_interval_minutes: u64,
    /// Notice new, renamed or removed games within seconds (`LOOTDEN_WATCH`, on).
    pub watch: bool,
    /// Public base URL (`https://games.example.com`): cookies are marked Secure when it is https.
    pub public_url: String,
    /// Optional service token with admin rights (`LOOTDEN_API_TOKEN`): scripts, and a first
    /// client before accounts exist.
    pub api_token: String,
    /// Encrypts secrets kept in the database (`LOOTDEN_SECRET_KEY`); empty means a random key
    /// kept in `<data>/secret.key`, as the TS server does.
    pub secret_key: String,
    /// The first admin, made at start while there are no accounts
    /// (`LOOTDEN_ADMIN_USERNAME`, `LOOTDEN_ADMIN_PASSWORD`).
    pub admin_username: String,
    pub admin_password: String,
    /// OIDC sign-in settings (`LOOTDEN_OIDC_*`). Sign-in itself is not ported yet; these feed
    /// the Settings page and `/api/auth/providers`.
    pub oidc: Oidc,
    /// Metadata service keys from the environment; Settings, Integrations can override them.
    pub keys: ServiceKeys,
    /// How long to wait between checks that a torrent client listed a new torrent
    /// (`LOOTDEN_TORRENT_VERIFY_MS`, 1000; tests make it short).
    pub torrent_verify_ms: u64,
    /// Look up metadata for new games automatically (`LOOTDEN_METADATA_AUTO`, on).
    pub metadata_auto: bool,
    /// Bandit, the AI gaming helper: an Anthropic API key from the environment
    /// (`LOOTDEN_ANTHROPIC_API_KEY`, `GM_ANTHROPIC_API_KEY` or `ANTHROPIC_API_KEY`); the admin can
    /// also paste one in Settings.
    pub anthropic_api_key: String,
    /// Trusted reverse-proxy login (TinyAuth, Authelia, Authentik forward auth).
    pub header_auth: HeaderAuth,
    /// Playing in the browser.
    pub emulation: EmulationConfig,
}

/// Where the in-browser emulators come from.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EmulationConfig {
    /// The built TabStationToo site for PS2 in the browser (`LOOTDEN_PS2_EMULATOR_DIR`), served
    /// at /emulators/ps2/ when it holds an index.html.
    pub ps2_dir: Option<PathBuf>,
    /// EmulatorJS's data folder (`LOOTDEN_EMULATORJS_DATA`): a self-hosted copy instead of the CDN.
    pub emulatorjs_data: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Oidc {
    pub issuer: String,
    pub client_id: String,
    pub client_secret: String,
    /// Button label on the login page.
    pub name: String,
    pub scopes: String,
    /// Create accounts on first OIDC login.
    pub auto_create: bool,
    /// Members of this group (from the "groups" claim) become admins.
    pub admin_group: String,
}

/// Keys for the metadata services, as the TS `ServerConfig` has them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ServiceKeys {
    pub igdb_client_id: String,
    pub igdb_client_secret: String,
    pub rawg_api_key: String,
    pub steamgriddb_api_key: String,
    pub screenscraper_dev_id: String,
    pub screenscraper_dev_password: String,
    pub screenscraper_username: String,
    pub screenscraper_password: String,
    pub thegamesdb_api_key: String,
    /// LaunchBox Games Database: no key, the whole database is downloaded (`LOOTDEN_LAUNCHBOX`).
    pub launchbox: bool,
}

/// Forward-auth login: off while `user_header` is empty. Header names are lowercase.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HeaderAuth {
    pub user_header: String,
    pub email_header: String,
    pub name_header: String,
    pub groups_header: String,
    /// Only requests from these addresses may use the headers ("10.0.0.5", "172.18.0.0/16").
    pub trusted_proxies: Vec<String>,
    /// Members of this group become admins.
    pub admin_group: String,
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
            scan_interval_minutes: var("SCAN_INTERVAL_MINUTES").and_then(|v| v.parse().ok()).unwrap_or(30),
            watch: var("WATCH").map(|v| bool_var(&v)).unwrap_or(true),
            public_url: var("PUBLIC_URL").unwrap_or_default().trim_end_matches('/').to_string(),
            api_token: var("API_TOKEN").unwrap_or_default(),
            secret_key: var("SECRET_KEY").unwrap_or_default(),
            admin_username: var("ADMIN_USERNAME").unwrap_or_default(),
            admin_password: var("ADMIN_PASSWORD").unwrap_or_default(),
            oidc: Oidc {
                issuer: var("OIDC_ISSUER").unwrap_or_default(),
                client_id: var("OIDC_CLIENT_ID").unwrap_or_default(),
                client_secret: var("OIDC_CLIENT_SECRET").unwrap_or_default(),
                name: var("OIDC_NAME").unwrap_or_else(|| "Single sign-on".into()),
                scopes: var("OIDC_SCOPES").unwrap_or_else(|| "openid profile email groups".into()),
                auto_create: var("OIDC_AUTO_CREATE").map(|v| bool_var(&v)).unwrap_or(true),
                admin_group: var("OIDC_ADMIN_GROUP").unwrap_or_default(),
            },
            keys: ServiceKeys {
                igdb_client_id: var("IGDB_CLIENT_ID").unwrap_or_default(),
                igdb_client_secret: var("IGDB_CLIENT_SECRET").unwrap_or_default(),
                rawg_api_key: var("RAWG_API_KEY").unwrap_or_default(),
                steamgriddb_api_key: var("STEAMGRIDDB_API_KEY").unwrap_or_default(),
                screenscraper_dev_id: var("SCREENSCRAPER_DEV_ID").unwrap_or_default(),
                screenscraper_dev_password: var("SCREENSCRAPER_DEV_PASSWORD").unwrap_or_default(),
                screenscraper_username: var("SCREENSCRAPER_USER").unwrap_or_default(),
                screenscraper_password: var("SCREENSCRAPER_PASSWORD").unwrap_or_default(),
                thegamesdb_api_key: var("THEGAMESDB_API_KEY").unwrap_or_default(),
                launchbox: var("LAUNCHBOX").map(|v| bool_var(&v)).unwrap_or(false),
            },
            torrent_verify_ms: var("TORRENT_VERIFY_MS").and_then(|v| v.parse().ok()).unwrap_or(1000),
            metadata_auto: var("METADATA_AUTO").map(|v| bool_var(&v)).unwrap_or(true),
            anthropic_api_key: var("ANTHROPIC_API_KEY")
                .or_else(|| get("ANTHROPIC_API_KEY").filter(|v| !v.is_empty()))
                .unwrap_or_default(),
            header_auth: HeaderAuth {
                user_header: var("AUTH_HEADER_USER").unwrap_or_default().to_lowercase(),
                email_header: var("AUTH_HEADER_EMAIL")
                    .unwrap_or_else(|| "remote-email".into())
                    .to_lowercase(),
                name_header: var("AUTH_HEADER_NAME")
                    .unwrap_or_else(|| "remote-name".into())
                    .to_lowercase(),
                groups_header: var("AUTH_HEADER_GROUPS")
                    .unwrap_or_else(|| "remote-groups".into())
                    .to_lowercase(),
                trusted_proxies: var("TRUSTED_PROXIES")
                    .unwrap_or_default()
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect(),
                admin_group: var("AUTH_HEADER_ADMIN_GROUP").unwrap_or_default(),
            },
            emulation: EmulationConfig {
                ps2_dir: var("PS2_EMULATOR_DIR").map(PathBuf::from),
                emulatorjs_data: var("EMULATORJS_DATA")
                    .unwrap_or_else(|| "https://cdn.emulatorjs.org/stable/data/".into()),
            },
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

/// A yes/no setting as the TS server reads one: 1, true, yes or on.
fn bool_var(v: &str) -> bool {
    matches!(v.to_lowercase().as_str(), "1" | "true" | "yes" | "on")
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
        assert_eq!(c.scan_interval_minutes, 30);
        assert!(c.watch);
        assert!(!config(&[("GM_WATCH", "false")]).watch);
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
