//! Recomps (native PC versions of console games): the parts of `packages/shared/src/recomps.ts`
//! the server needs. `RECOMPS` comes from `data/recomps.json` (see `scripts/export-shared-data.mjs`).

use std::sync::LazyLock;

use fancy_regex::Regex;
use serde_json::{Value, json};
use unicode_normalization::UnicodeNormalization;

/// LootDen's own recomps, as the TS app sends them.
pub static RECOMPS_JSON: LazyLock<Value> =
    LazyLock::new(|| serde_json::from_str(include_str!("../data/recomps.json")).expect("recomps.json"));

fn built_in() -> &'static [Value] {
    RECOMPS_JSON.as_array().map(Vec::as_slice).unwrap_or(&[])
}

fn id_of(r: &Value) -> &str {
    r["id"].as_str().unwrap_or("")
}

/// A recomp by id: LootDen's own, or one an admin added (TS `recompInfo`).
pub fn recomp_info(id: &str, added: &[Value]) -> Option<Value> {
    built_in().iter().chain(added).find(|r| id_of(r) == id).cloned()
}

/// Lowercase letters and digits only (TS `squash`).
pub fn squash(s: &str) -> String {
    s.nfkd()
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .flat_map(char::to_lowercase)
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .collect()
}

/// Text values from a string or a list, at most `max` (TS `strings`).
fn strings(v: &Value, max: usize) -> Vec<String> {
    let list: Vec<&Value> = match v {
        Value::Array(a) => a.iter().collect(),
        Value::String(_) => vec![v],
        _ => vec![],
    };
    list.into_iter()
        .filter_map(|x| x.as_str())
        .filter(|x| !x.is_empty() && x.encode_utf16().count() < 500)
        .take(max)
        .map(String::from)
        .collect()
}

fn trimmed(v: &Value, max: usize) -> Option<String> {
    let t: String = v.as_str()?.trim().chars().take(max).collect();
    (!t.is_empty()).then_some(t)
}

static LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:https?://(?:www\.)?github\.com/)?([A-Za-z0-9-]{1,39})/([A-Za-z0-9._-]{1,100}?)(?:\.git)?/?(?:[?#].*)?$",
    )
    .unwrap()
});
static DEEP_LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^https?://(?:www\.)?github\.com/([A-Za-z0-9-]{1,39})/([A-Za-z0-9._-]{1,100})/.*$").unwrap()
});
static SEPARATORS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[-_.]+").unwrap());

/// What an admin typed to add a recomp, checked (TS `cleanCustomRecomp`). Errors are for the person.
pub fn clean_custom_recomp(input: &Value, platforms: &[&str]) -> Result<Value, String> {
    let empty = Value::Null;
    let o = |k: &str| input.get(k).unwrap_or(&empty);
    let link = o("repo").as_str().unwrap_or("").trim().to_string();
    let caps = LINK
        .captures(&link)
        .ok()
        .flatten()
        .or_else(|| DEEP_LINK.captures(&link).ok().flatten())
        .ok_or("Paste the recomp's GitHub link, like https://github.com/owner/name")?;
    let (owner, name) = (&caps[1], &caps[2]);
    let repo = format!("{owner}/{name}");
    let platform = o("platform").as_str().unwrap_or("");
    if !platforms.contains(&platform) || platform == "pc" {
        return Err("Pick the console the recomp's game is from".into());
    }
    let mut titles: Vec<String> = Vec::new();
    for t in strings(o("titles"), 10).iter().map(|t| squash(t)) {
        if t.len() >= 3 && !titles.contains(&t) {
            titles.push(t);
        }
    }
    if titles.is_empty() {
        return Err("Add the title of the game it plays, as it's named in your library".into());
    }
    let id: String = squash(name).chars().take(40).collect();
    let known = built_in().iter().any(|r| id_of(r) == id);
    if id.is_empty() || known {
        return Err(if known {
            "LootDen already knows that recomp".into()
        } else {
            "That link doesn't name a repository".into()
        });
    }
    let display = trimmed(o("name"), 80).unwrap_or_else(|| SEPARATORS.replace_all(name, " ").into_owned());
    let game = trimmed(o("game"), 120).unwrap_or_else(|| {
        strings(o("titles"), 1)
            .first()
            .map(|t| t.trim().chars().take(120).collect())
            .unwrap_or_default()
    });
    Ok(json!({
        "id": id,
        "name": display,
        "game": game,
        "repo": repo,
        "platform": platform,
        "titles": titles,
        "programs": [],
        "custom": true,
    }))
}

/// Which kind of PC a release file is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecompOs {
    Win32,
    Linux,
}

impl RecompOs {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Win32 => "win32",
            Self::Linux => "linux",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecompArch {
    X64,
    Arm64,
}

impl RecompArch {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::X64 => "x64",
            Self::Arm64 => "arm64",
        }
    }
}

static NOT_THE_GAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)debug|symbols|\.pdb|source|\.(sha256|sig|asc|txt|json)$").unwrap());

/// Picks the release file for this PC from the words in its name (TS `pickRecompAsset`).
pub fn pick_recomp_asset<S: AsRef<str>>(names: &[S], os: RecompOs, arch: RecompArch) -> Option<String> {
    let mut best: Option<(&str, i32)> = None;
    for name in names.iter().map(AsRef::as_ref) {
        if NOT_THE_GAME.is_match(name).unwrap_or(false) {
            continue;
        }
        let lower = name.to_lowercase();
        let w: Vec<&str> = lower
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|s| !s.is_empty())
            .collect();
        let has = |xs: &[&str]| xs.iter().any(|x| w.contains(x));
        let app_image = lower.ends_with(".appimage");
        let archive = lower.ends_with(".zip") || lower.ends_with(".7z");
        if !archive && !(os == RecompOs::Linux && app_image) {
            continue;
        }
        if has(&["macos", "mac", "osx", "darwin", "android", "ios", "apple"]) {
            continue;
        }
        let for_windows = has(&["windows", "win", "win64", "win32", "msvc"]);
        let for_linux = has(&["linux"]) || app_image;
        if match os {
            RecompOs::Win32 => !for_windows || for_linux,
            RecompOs::Linux => !for_linux || for_windows,
        } {
            continue;
        }
        let arm = has(&["arm64", "aarch64", "arm"]);
        if (arch == RecompArch::X64) == arm {
            continue;
        }
        let mut score = 0;
        if has(&["x64", "x86", "amd64", "64"]) {
            score += 1;
        }
        if has(&["flatpak", "steamdeck", "deck"]) {
            score -= 2;
        }
        if lower.ends_with(".zip") {
            score += 1;
        }
        if best.is_none_or(|(_, s)| score > s) {
            best = Some((name, score));
        }
    }
    best.map(|(n, _)| n.to_string())
}

/// "sha256:abc..." as GitHub gives it for each release file (TS `sha256FromDigest`).
pub fn sha256_from_digest(digest: &Value) -> Option<String> {
    let d = digest.as_str()?.trim();
    let hex = d
        .get(..7)
        .filter(|p| p.eq_ignore_ascii_case("sha256:"))
        .map(|_| &d[7..])?;
    (hex.len() == 64 && hex.chars().all(|c| c.is_ascii_hexdigit())).then(|| hex.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_what_an_admin_typed() {
        let p = ["pc", "ps2", "n64"];
        let r = clean_custom_recomp(
            &json!({"repo": "https://github.com/luckvj/streetball-revival", "platform": "ps2", "titles": ["NBA Street Vol. 2"]}),
            &p,
        )
        .unwrap();
        assert_eq!(r["id"], "streetballrevival");
        assert_eq!(r["name"], "streetball revival");
        assert_eq!(r["game"], "NBA Street Vol. 2");
        assert_eq!(r["titles"], json!(["nbastreetvol2"]));
        assert_eq!(
            clean_custom_recomp(&json!({"repo": "a/b.git", "platform": "ps2", "titles": "Game"}), &p).unwrap()["repo"],
            "a/b"
        );
        assert!(clean_custom_recomp(&json!({"repo": "x", "platform": "ps2", "titles": ["G"]}), &p).is_err());
        assert!(
            clean_custom_recomp(&json!({"repo": "a/b", "platform": "pc", "titles": ["Game"]}), &p)
                .unwrap_err()
                .contains("console")
        );
        assert!(
            clean_custom_recomp(
                &json!({"repo": "Zelda64Recomp/Zelda64Recomp", "platform": "n64", "titles": ["Majora"]}),
                &p
            )
            .unwrap_err()
            .contains("already")
        );
        assert_eq!(
            squash("The Legend of Zelda: Majora’s Mask é"),
            "thelegendofzeldamajorasmaske"
        );
    }

    #[test]
    fn picks_release_files() {
        let names = [
            "Zelda64Recompiled-v1.2-Windows-x64.zip",
            "Zelda64Recompiled-v1.2-Linux-x64.AppImage",
            "Zelda64Recompiled-v1.2-Linux-ARM64.zip",
            "Zelda64Recompiled-v1.2-macOS.zip",
            "Zelda64Recompiled-v1.2-Windows-x64-debug.zip",
        ];
        assert_eq!(
            pick_recomp_asset(&names, RecompOs::Win32, RecompArch::X64).as_deref(),
            Some(names[0])
        );
        assert_eq!(
            pick_recomp_asset(&names, RecompOs::Linux, RecompArch::X64).as_deref(),
            Some(names[1])
        );
        assert_eq!(
            pick_recomp_asset(&names, RecompOs::Linux, RecompArch::Arm64).as_deref(),
            Some(names[2])
        );
        assert_eq!(pick_recomp_asset(&names, RecompOs::Win32, RecompArch::Arm64), None);
        let digest = format!("sha256:{}", "A".repeat(64));
        assert_eq!(sha256_from_digest(&json!(digest)), Some("a".repeat(64)));
        assert_eq!(sha256_from_digest(&json!("md5:00")), None);
        assert!(recomp_info("zelda64recomp", &[]).is_some());
    }
}
