//! Keeping the installed app up to date from the server's app downloads (`/api/clients`), as
//! the TS app's updater.ts does: find a newer build of this kind, download it beside the
//! program, and on "Restart to update" swap it in and start it.
//!
//! The Rust app's builds are named `LootDen-native-<version>-windows-x64-setup.exe` and
//! `LootDen-native-<version>-linux-x86_64`, apart from the TS app's `LootDen-Setup-<version>.exe`,
//! so neither app ever "updates" to the other.

use std::path::{Path, PathBuf};

use lootden_client::Client;
use serde::Deserialize;

#[derive(Debug, Deserialize)]
struct ClientFile {
    name: String,
    size: u64,
}

/// A newer build on the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Available {
    pub version: String,
    pub file: String,
    pub size: u64,
}

/// This platform's build name for a version.
#[cfg(test)]
fn build_name(version: &str) -> String {
    if cfg!(windows) {
        format!("LootDen-native-{version}-windows-x64-setup.exe")
    } else {
        format!("LootDen-native-{version}-linux-x86_64")
    }
}

/// The AppImage this copy runs from (Linux), which updates by replacing that one file.
pub fn appimage() -> Option<PathBuf> {
    std::env::var_os("APPIMAGE").map(PathBuf::from).filter(|p| p.is_file())
}

/// The version in a build name of this platform's kind.
fn version_of(name: &str) -> Option<&str> {
    let prefix = "LootDen-native-";
    let suffix = if cfg!(windows) {
        "-windows-x64-setup.exe"
    } else if appimage().is_some() {
        "-linux-x86_64.AppImage"
    } else {
        "-linux-x86_64"
    };
    let v = name.strip_prefix(prefix)?.strip_suffix(suffix)?;
    let ok = !v.is_empty()
        && v.split('.').count() <= 4
        && v.split('.')
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()));
    ok.then_some(v)
}

/// -1, 0 or 1 for dotted versions ("0.10.0" > "0.9.3"), as updater.ts `compareVersions`.
fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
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
    std::cmp::Ordering::Equal
}

/// The newest build newer than `current`.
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

fn http(client: &Client, path: &str) -> reqwest::RequestBuilder {
    let req = reqwest::Client::new().get(client.url(path));
    match client.token() {
        Some(t) => req.bearer_auth(t),
        None => req,
    }
}

/// Asks the server for a newer build than this one.
pub async fn check(client: &Client) -> Result<Option<Available>, String> {
    let res = http(client, "/api/clients").send().await.map_err(|e| e.to_string())?;
    if !res.status().is_success() {
        return Err(format!("The server answered {}", res.status()));
    }
    let files: Vec<ClientFile> = res.json().await.map_err(|e| e.to_string())?;
    Ok(pick(&files, env!("CARGO_PKG_VERSION")))
}

/// Where a downloaded build waits beside the installed program.
pub fn pending_path(exe: &Path) -> PathBuf {
    exe.with_extension("new")
}

/// Downloads `a` beside the installed program. Answers the downloaded file.
pub async fn download(client: &Client, a: &Available, exe: &Path) -> Result<PathBuf, String> {
    let to = pending_path(exe);
    let part = to.with_extension("part");
    let path = format!("/api/clients/{}", lootden_client::encode_component(&a.file));
    let mut res = http(client, &path).send().await.map_err(|e| e.to_string())?;
    if !res.status().is_success() {
        return Err(format!("The server answered {}", res.status()));
    }
    let mut out = tokio::fs::File::create(&part).await.map_err(|e| e.to_string())?;
    let mut got = 0u64;
    while let Some(chunk) = res.chunk().await.map_err(|e| e.to_string())? {
        tokio::io::AsyncWriteExt::write_all(&mut out, &chunk)
            .await
            .map_err(|e| e.to_string())?;
        got += chunk.len() as u64;
    }
    drop(out);
    if a.size > 0 && got != a.size {
        let _ = tokio::fs::remove_file(&part).await;
        return Err(format!("The download stopped at {got} of {} bytes", a.size));
    }
    tokio::fs::rename(&part, &to).await.map_err(|e| e.to_string())?;
    Ok(to)
}

/// Puts the downloaded build in place of the running program and starts it. The running
/// program is moved aside (Windows lets a running .exe be renamed, not replaced) and deleted by
/// the next start.
pub fn swap_and_restart(exe: &Path, args: &[String]) -> std::io::Result<()> {
    let new = pending_path(exe);
    if !new.exists() {
        return Err(std::io::Error::other("No update is downloaded"));
    }
    let old = exe.with_extension("old");
    let _ = std::fs::remove_file(&old);
    std::fs::rename(exe, &old)?;
    if let Err(e) = std::fs::rename(&new, exe) {
        let _ = std::fs::rename(&old, exe);
        return Err(e);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(exe, std::fs::Permissions::from_mode(0o755));
    }
    std::process::Command::new(exe).args(args).spawn()?;
    Ok(())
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
    fn picks_the_newest_build_of_this_kind() {
        let files = [
            f(&build_name("0.1.0")),
            f(&build_name("0.10.2")),
            f(&build_name("0.9.9")),
            f("LootDen-Setup-0.99.0.exe"),
            f("LootDen-native-0.20.0-android.apk"),
            f(&build_name("1.0.0").replace("1.0.0", "1.0.x")),
        ];
        let a = pick(&files, "0.1.0").unwrap();
        assert_eq!(a.version, "0.10.2");
        assert_eq!(a.file, build_name("0.10.2"));
        assert_eq!(pick(&files, "0.10.2"), None);
        assert_eq!(pick(&files, "1.0.0"), None);
    }

    #[test]
    fn compares_versions_by_number() {
        use std::cmp::Ordering::*;
        assert_eq!(compare_versions("0.10.0", "0.9.3"), Greater);
        assert_eq!(compare_versions("1.2", "1.2.0"), Equal);
        assert_eq!(compare_versions("1.2.0", "1.2.1"), Less);
    }

    #[test]
    fn swaps_in_the_new_build() {
        let dir = std::env::temp_dir().join(format!("lootden-swap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join(if cfg!(windows) { "app.exe" } else { "app" });
        std::fs::write(&exe, b"old").unwrap();
        assert!(swap_and_restart(&exe, &[]).is_err(), "nothing downloaded yet");
        assert_eq!(std::fs::read(&exe).unwrap(), b"old");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
