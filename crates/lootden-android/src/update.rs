//! The app keeps itself up to date from the server's app downloads (`/api/clients`), as the TS
//! Android app's `Updater.kt` does. Android won't let a sideloaded app replace itself silently,
//! so this downloads the newer APK and then Android's own installer asks the player.
//!
//! The Rust app's APK is `LootDen-native-<version>-android.apk`, apart from the TS app's
//! `LootDen-<version>.apk` (another app id), so neither app ever "updates" to the other.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};

use lootden_client::Client;
use lootden_client::engine::downloader::{Download, download_file};
use serde::Deserialize;

/// This app's id, which the update installs over.
pub const APP_ID: &str = "app.lootden.next";

#[derive(Debug, Deserialize)]
struct ClientFile {
    name: String,
    #[serde(default)]
    size: u64,
}

/// A newer APK on the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Available {
    pub version: String,
    pub file: String,
    pub size: u64,
}

/// The version in a name of this app's APKs.
fn version_of(name: &str) -> Option<&str> {
    let v = name.strip_prefix("LootDen-native-")?.strip_suffix("-android.apk")?;
    let ok = !v.is_empty()
        && v.split('.')
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()));
    ok.then_some(v)
}

/// Dotted versions, "0.10.0" after "0.9.3" (updater.ts `compareVersions`).
fn compare_versions(a: &str, b: &str) -> Ordering {
    let p = |s: &str| {
        s.split(['.', '-'])
            .map(|n| n.parse::<u64>().unwrap_or(0))
            .collect::<Vec<_>>()
    };
    let (x, y) = (p(a), p(b));
    for i in 0..x.len().max(y.len()) {
        let o = x.get(i).unwrap_or(&0).cmp(y.get(i).unwrap_or(&0));
        if o.is_ne() {
            return o;
        }
    }
    Ordering::Equal
}

/// The newest APK newer than `current`.
fn pick(files: &[ClientFile], current: &str) -> Option<Available> {
    files
        .iter()
        .filter_map(|f| version_of(&f.name).map(|v| (v, f)))
        .filter(|(v, _)| compare_versions(v, current).is_gt())
        .max_by(|(a, _), (b, _)| compare_versions(a, b))
        .map(|(v, f)| Available {
            version: v.to_string(),
            file: f.name.clone(),
            size: f.size,
        })
}

/// Asks the server for a newer APK than `current`.
pub async fn check(client: &Client, current: &str) -> Result<Option<Available>, String> {
    let raw = client.get_json("/api/clients").await.map_err(|e| e.message())?;
    let files: Vec<ClientFile> = serde_json::from_value(raw).map_err(|e| e.to_string())?;
    Ok(pick(&files, current))
}

/// Where the downloaded APK waits, in the app's own files.
pub fn apk_path(files_dir: &Path, version: &str) -> PathBuf {
    files_dir.join(format!("update-{version}.apk"))
}

/// Downloads the APK (again only if it isn't complete). Older downloads are removed.
pub async fn download(client: &Client, a: &Available, files_dir: &Path) -> Result<PathBuf, String> {
    let dest = apk_path(files_dir, &a.version);
    if let Ok(rd) = std::fs::read_dir(files_dir) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            // This version's own file, or its partial download, stays.
            if n.starts_with("update-") && !n.starts_with(&format!("update-{}.apk", a.version)) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    let url = client.url(&format!("/api/clients/{}", lootden_client::encode_component(&a.file)));
    download_file(
        &Download {
            client,
            url,
            dest: &dest,
            expected_size: a.size,
            signal: None,
            limiter: None,
        },
        &mut |_, _| {},
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(name: &str) -> ClientFile {
        ClientFile {
            name: name.into(),
            size: 10,
        }
    }

    #[test]
    fn only_this_apps_apks_count() {
        let files = [
            f("LootDen-0.99.0.apk"),
            f("LootDen-native-0.2.0-windows-x64-setup.exe"),
            f("LootDen-native-0.1.5-android.apk"),
            f("LootDen-native-0.10.0-android.apk"),
            f("LootDen-native-0.9.0-android.apk"),
            f("LootDen-native-x-android.apk"),
        ];
        let a = pick(&files, "0.1.0").unwrap();
        assert_eq!(a.version, "0.10.0");
        assert_eq!(a.file, "LootDen-native-0.10.0-android.apk");
        assert!(pick(&files, "0.10.0").is_none());
    }

    #[test]
    fn versions_compare_by_number() {
        assert!(compare_versions("0.10.0", "0.9.3").is_gt());
        assert!(compare_versions("1.0", "1.0.0").is_eq());
    }
}
