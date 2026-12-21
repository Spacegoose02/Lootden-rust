//! How Windows games start on Linux (TS `runners.ts`): a Proton build (Proton-GE from GitHub,
//! kept in the tools folder) with a prefix per game, like Heroic and Lutris, or plain Wine.

use std::path::{Path, PathBuf};

use serde::Deserialize;
use sha2::{Digest, Sha512};

use super::{Error, Result};

const RELEASES: &str = "https://api.github.com/repos/GloriousEggroll/proton-ge-custom/releases?per_page=8";

/// Plain Wine, the choice when none is made.
pub const WINE: &str = "wine";

/// A Proton-GE build on GitHub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunnerRelease {
    pub name: String,
    pub published_at: String,
    pub url: String,
    pub size: u64,
    /// The `.sha512sum` file next to it.
    pub checksum_url: Option<String>,
}

pub fn runners_dir(tools: &Path) -> PathBuf {
    tools.join("runners")
}

/// A game's own Wine/Proton prefix.
pub fn prefix_dir(tools: &Path, game_id: &str) -> PathBuf {
    // TS: gameId.replace(/[^\w.-]+/g, "_").slice(0, 80): each run of other characters is one
    // underscore (\w is ASCII here, as in JavaScript).
    let ok = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-';
    let mut out = String::new();
    let mut in_run = false;
    for c in game_id.chars() {
        if ok(c) {
            out.push(c);
            in_run = false;
        } else if !in_run {
            out.push('_');
            in_run = true;
        }
    }
    tools.join("prefixes").join(out.chars().take(80).collect::<String>())
}
/// Proton builds installed for LootDen (folders holding a `proton` script), newest name first.
pub fn installed_runners(tools: &Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(runners_dir(tools))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().join("proton").is_file())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    out.sort_by(|a, b| natural(b, a));
    out
}

fn natural(a: &str, b: &str) -> std::cmp::Ordering {
    let chunks = |s: &str| {
        let mut v: Vec<(bool, String)> = Vec::new();
        for c in s.chars() {
            let d = c.is_ascii_digit();
            match v.last_mut() {
                Some((x, run)) if *x == d => run.push(c),
                _ => v.push((d, c.to_string())),
            }
        }
        v
    };
    for (x, y) in chunks(a).iter().zip(chunks(b).iter()) {
        let o = match (x, y) {
            ((true, p), (true, q)) => p.parse::<u64>().unwrap_or(0).cmp(&q.parse::<u64>().unwrap_or(0)),
            ((_, p), (_, q)) => p.to_lowercase().cmp(&q.to_lowercase()),
        };
        if o.is_ne() {
            return o;
        }
    }
    a.len().cmp(&b.len())
}

/// A program, its arguments and its environment (what [super::launcher::Runner] answers).
pub type RunnerCommand = (String, Vec<String>, Vec<(String, String)>);

/// The command that starts a Windows .exe: through a Proton build with the game's prefix, or
/// Wine with its own prefix.
pub fn runner_command(
    tools: &Path,
    runner: &str,
    game_id: &str,
    exe: &str,
    steam_dir: Option<&Path>,
) -> Result<RunnerCommand> {
    let prefix = prefix_dir(tools, game_id).to_string_lossy().into_owned();
    if runner.is_empty() || runner == WINE {
        return Ok(("wine".into(), vec![exe.into()], vec![("WINEPREFIX".into(), prefix)]));
    }
    if !runner
        .chars()
        .all(|c| c.is_alphanumeric() || c == '_' || c == '.' || c == '-')
    {
        return Err(Error::failed("That isn't a runner LootDen installed"));
    }
    let cmd = runners_dir(tools)
        .join(runner)
        .join("proton")
        .to_string_lossy()
        .into_owned();
    let client = steam_dir
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| prefix.clone());
    Ok((
        cmd,
        vec!["run".into(), exe.into()],
        vec![
            ("STEAM_COMPAT_DATA_PATH".into(), prefix),
            // Proton wants Steam's folder; any folder works when Steam isn't installed.
            ("STEAM_COMPAT_CLIENT_INSTALL_PATH".into(), client),
            ("SteamGameId".into(), "0".into()),
        ],
    ))
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    published_at: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    size: u64,
}

fn releases_from(list: Vec<GhRelease>) -> Vec<RunnerRelease> {
    list.into_iter()
        .filter(|r| !r.draft && !r.prerelease)
        .filter_map(|r| {
            let tar = r.assets.iter().find(|a| a.name.ends_with(".tar.gz"))?;
            let sum = r.assets.iter().find(|a| a.name.ends_with(".sha512sum"));
            Some(RunnerRelease {
                name: r.tag_name.clone(),
                published_at: r.published_at.clone().unwrap_or_default(),
                url: tar.browser_download_url.clone(),
                size: tar.size,
                checksum_url: sum.map(|s| s.browser_download_url.clone()),
            })
        })
        .collect()
}

/// The latest Proton-GE releases on GitHub.
pub async fn list_runner_releases() -> Result<Vec<RunnerRelease>> {
    let res = reqwest::Client::new()
        .get(RELEASES)
        .header("accept", "application/vnd.github+json")
        .header("user-agent", "LootDen")
        .send()
        .await?;
    if !res.status().is_success() {
        return Err(Error::failed(format!(
            "GitHub answered {} for Proton-GE's releases",
            res.status()
        )));
    }
    Ok(releases_from(res.json().await?))
}

/// Downloads a Proton-GE release into the tools folder, checks its published SHA-512 and
/// unpacks it (with `tar`). Answers the runner's name.
pub async fn install_runner(tools: &Path, release: &RunnerRelease) -> Result<String> {
    let dir = runners_dir(tools);
    tokio::fs::create_dir_all(&dir).await?;
    let archive = dir.join(format!("{}.tar.gz", release.name));
    let client = reqwest::Client::new();
    let result = async {
        let bytes = client
            .get(&release.url)
            .header("user-agent", "LootDen")
            .send()
            .await?
            .error_for_status()?
            .bytes()
            .await?;
        if let Some(url) = &release.checksum_url {
            let text = client
                .get(url)
                .header("user-agent", "LootDen")
                .send()
                .await?
                .error_for_status()?
                .text()
                .await?;
            let want = text.split_whitespace().next().unwrap_or_default().to_lowercase();
            let got = hex(&Sha512::digest(&bytes));
            if want.is_empty() || want != got {
                return Err(Error::failed(format!(
                    "{} didn't match its published SHA-512, so it wasn't installed",
                    release.name
                )));
            }
        }
        tokio::fs::write(&archive, &bytes).await?;
        let status = tokio::process::Command::new("tar")
            .arg("-xzf")
            .arg(&archive)
            .arg("-C")
            .arg(&dir)
            .status()
            .await?;
        if !status.success() {
            return Err(Error::failed(format!("Couldn't unpack {}", release.name)));
        }
        Ok(())
    }
    .await;
    let _ = tokio::fs::remove_file(&archive).await;
    result?;
    if !installed_runners(tools).contains(&release.name) {
        return Err(Error::failed(format!(
            "{} unpacked, but has no proton script",
            release.name
        )));
    }
    Ok(release.name.clone())
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_wine_and_proton_commands() {
        let tools = Path::new("/tools");
        let wine = runner_command(tools, WINE, "g1", "/games/a.exe", None).unwrap();
        assert_eq!(wine.0, "wine");
        assert_eq!(wine.1, ["/games/a.exe"]);
        assert_eq!(
            wine.2,
            [(
                "WINEPREFIX".to_string(),
                prefix_dir(tools, "g1").to_string_lossy().into_owned()
            )]
        );
        let proton = runner_command(tools, "GE-Proton9-20", "g1", "/games/a.exe", None).unwrap();
        assert_eq!(
            proton.0,
            runners_dir(tools)
                .join("GE-Proton9-20")
                .join("proton")
                .to_string_lossy()
        );
        assert_eq!(proton.1, ["run", "/games/a.exe"]);
        assert!(proton.2.contains(&(
            "STEAM_COMPAT_DATA_PATH".to_string(),
            prefix_dir(tools, "g1").to_string_lossy().into_owned()
        )));
        assert!(runner_command(tools, "../evil", "g1", "x", None).is_err());
    }

    #[test]
    fn prefixes_are_safe_folder_names() {
        let p = |id: &str| {
            prefix_dir(Path::new("/t"), id)
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        };
        assert_eq!(p("abc-1.2_x"), "abc-1.2_x");
        assert_eq!(p("../a b//c"), ".._a_b_c");
        assert_eq!(p(&"x".repeat(100)).len(), 80);
    }

    #[test]
    fn lists_installed_runners_newest_first() {
        let tools = std::env::temp_dir().join(format!("lootden-runners-{}", std::process::id()));
        for n in ["GE-Proton9-2", "GE-Proton9-20", "GE-Proton10-1", "not-a-runner"] {
            std::fs::create_dir_all(runners_dir(&tools).join(n)).unwrap();
            if n != "not-a-runner" {
                std::fs::write(runners_dir(&tools).join(n).join("proton"), b"#!/bin/sh").unwrap();
            }
        }
        assert_eq!(
            installed_runners(&tools),
            ["GE-Proton10-1", "GE-Proton9-20", "GE-Proton9-2"]
        );
        let _ = std::fs::remove_dir_all(&tools);
    }

    #[test]
    fn keeps_releases_with_a_tarball() {
        let list = vec![
            GhRelease {
                tag_name: "GE-Proton10-1".into(),
                published_at: Some("2026-01-01".into()),
                draft: false,
                prerelease: false,
                assets: vec![
                    GhAsset {
                        name: "GE-Proton10-1.tar.gz".into(),
                        browser_download_url: "u".into(),
                        size: 5,
                    },
                    GhAsset {
                        name: "GE-Proton10-1.sha512sum".into(),
                        browser_download_url: "s".into(),
                        size: 1,
                    },
                ],
            },
            GhRelease {
                tag_name: "beta".into(),
                published_at: None,
                draft: false,
                prerelease: true,
                assets: vec![],
            },
        ];
        let r = releases_from(list);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].checksum_url.as_deref(), Some("s"));
    }
}
