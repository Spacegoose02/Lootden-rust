//! Archives, split archive sets and setup programs, as `packages/shared/src/index.ts` tells them apart.

use std::collections::{BTreeMap, HashSet};
use std::sync::LazyLock;

use fancy_regex::Regex;
use serde::{Deserialize, Serialize};

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("valid pattern")
}

/// True when `pattern` matches `text`; a pattern that gives up (backtracking limit) counts as no match.
pub(crate) fn is(pattern: &Regex, text: &str) -> bool {
    pattern.is_match(text).unwrap_or(false)
}

/// The archive formats the desktop app unpacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ArchiveKind {
    Zip,
    #[serde(rename = "7z")]
    SevenZ,
    Rar,
}

static ARCHIVE_PATTERNS: LazyLock<Vec<(Regex, ArchiveKind)>> = LazyLock::new(|| {
    vec![
        (re(r"(?i)\.zip$"), ArchiveKind::Zip),
        (re(r"(?i)\.z\d{2}$"), ArchiveKind::Zip),
        (re(r"(?i)\.zip\.\d{3}$"), ArchiveKind::Zip),
        (re(r"(?i)\.7z$"), ArchiveKind::SevenZ),
        (re(r"(?i)\.7z\.\d{3}$"), ArchiveKind::SevenZ),
        (re(r"(?i)\.rar$"), ArchiveKind::Rar),
        (re(r"(?i)\.r\d{2}$"), ArchiveKind::Rar),
    ]
});

/// Detects archive files, including the extra volumes of split archives.
pub fn archive_kind_of(file_name: &str) -> Option<ArchiveKind> {
    ARCHIVE_PATTERNS.iter().find(|(p, _)| is(p, file_name)).map(|(_, k)| *k)
}

/// One archive, split or not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveSet {
    pub kind: ArchiveKind,
    /// The volume to hand to the extractor.
    pub first: String,
    /// Every file of the set, first volume included, sorted.
    pub volumes: Vec<String>,
}

static PART_RAR: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^(.*)\.part(\d+)\.rar$"));
static OLD_RAR: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^(.*)\.(rar|r\d{2})$"));
static NUMBERED: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^(.*)\.(7z|zip)\.(\d{3})$"));
static OLD_ZIP: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^(.*)\.(zip|z\d{2})$"));
static SEVEN: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^(.*)\.7z$"));

/// Groups archive paths into sets so split archives are unpacked once and all their volumes
/// are cleaned up together (`game.part1.rar`, `game.rar` + `.r00`, `game.7z.001`,
/// `game.zip.001`, `game.zip` + `.z01`). Volumes only group within the same folder.
pub fn group_archive_sets<S: AsRef<str>>(paths: &[S]) -> Vec<ArchiveSet> {
    // Insertion order, as the TS Map keeps it.
    let mut order: Vec<String> = Vec::new();
    let mut sets: BTreeMap<String, ArchiveSet> = BTreeMap::new();
    let mut add = |key: String, kind: ArchiveKind, path: &str, is_first: bool| {
        let set = sets.entry(key.clone()).or_insert_with(|| {
            order.push(key);
            ArchiveSet {
                kind,
                first: String::new(),
                volumes: Vec::new(),
            }
        });
        set.volumes.push(path.to_string());
        if is_first {
            set.first = path.to_string();
        }
    };
    for path in paths {
        let path = path.as_ref();
        if let Ok(Some(m)) = PART_RAR.captures(path) {
            add(
                format!("rar:{}", m[1].to_lowercase()),
                ArchiveKind::Rar,
                path,
                m[2].parse::<u64>().ok() == Some(1),
            );
        } else if let Ok(Some(m)) = OLD_RAR.captures(path) {
            add(
                format!("rar:{}", m[1].to_lowercase()),
                ArchiveKind::Rar,
                path,
                m[2].eq_ignore_ascii_case("rar"),
            );
        } else if let Ok(Some(m)) = NUMBERED.captures(path) {
            let kind = if m[2].eq_ignore_ascii_case("7z") {
                ArchiveKind::SevenZ
            } else {
                ArchiveKind::Zip
            };
            let tag = m[2].to_lowercase();
            add(
                format!("{tag}:{}", m[1].to_lowercase()),
                kind,
                path,
                m[3].parse::<u64>().ok() == Some(1),
            );
        } else if let Ok(Some(m)) = OLD_ZIP.captures(path) {
            add(
                format!("zip:{}", m[1].to_lowercase()),
                ArchiveKind::Zip,
                path,
                m[2].eq_ignore_ascii_case("zip"),
            );
        } else if let Ok(Some(m)) = SEVEN.captures(path) {
            add(format!("7z:{}", m[1].to_lowercase()), ArchiveKind::SevenZ, path, true);
        }
    }
    order
        .into_iter()
        .filter_map(|k| sets.remove(&k))
        .filter(|s| !s.first.is_empty())
        .map(|mut s| {
            s.volumes.sort();
            s
        })
        .collect()
}

/// Setup programs, uninstallers, redistributables and tools: executables that are never the game itself.
pub static NOT_THE_GAME_EXE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)^(unins\d*|setup.*|install(er)?.*|autorun|vc_?redist.*|vcredist.*|dxsetup|dxwebsetup|directx.*|dotnet.*|ndp\d+.*|ue4prereq.*|uepre.*|physx.*|oalinst|crashreport.*|crashhandler.*|unitycrashhandler.*|errorreporter|easyanticheat.*|cleanup|config(uration)?|settings|7z.*|unrar|quicksfv|.*_?be|steam_?api.*)$",
    )
});
static REDIST_FOLDER: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)(^|/)(_?redist|_commonredist|directx|support|__installer|redistributables?|.*prereq.*)/")
});
/// Scene release folders beside a disc image that hold a cracked .exe, not an installed game.
static CRACK_FOLDER: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)(^|/)(crack|cracked|codex|plaza|skidrow|reloaded|cpy|fairlight|prophet|hoodlum|razor1911|tinyiso|dodi|empress|rune|tenoke|flt)/",
    )
});
static DISC: LazyLock<Regex> = LazyLock::new(|| re(r"\.(iso|mdf|mds|nrg|cue|ccd)$"));
static SETUP_NAME: LazyLock<Regex> = LazyLock::new(|| re(r"^(setup|install(er)?)[^/]*\.(exe|msi)$"));
static SETUP_DATA: LazyLock<Regex> = LazyLock::new(|| re(r"(^setup[^/]*\.bin|\d+\.bin|\.cab|\.w\d{2})$"));

/// What a PC game needs before it can be played.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SetupKind {
    /// A disc image (ISO and friends).
    Disc,
    /// A setup program.
    Installer,
}

/// Disc images and setup programs that need installing once before the game can be played.
/// - Disc: an ISO, MDF/MDS, NRG, CUE/BIN or CCD image with no installed game beside it.
/// - Installer: a setup or install program near the top, with numbered data files beside it,
///   or with no other program that could be the game.
pub fn setup_kind_of<S: AsRef<str>>(paths: &[S]) -> Option<SetupKind> {
    let names: Vec<String> = paths
        .iter()
        .map(|p| p.as_ref().replace('\\', "/").to_lowercase())
        .collect();
    let base = |n: &str| n.rsplit('/').next().unwrap_or(n).to_string();
    let dir = |n: &str| n[..n.rfind('/').map_or(0, |i| i + 1)].to_string();
    let games: Vec<&String> = names
        .iter()
        .filter(|n| {
            n.ends_with(".exe") && !is(&REDIST_FOLDER, n) && !is(&NOT_THE_GAME_EXE, base(n).trim_end_matches(".exe"))
        })
        .collect();
    if names.iter().any(|n| is(&DISC, n)) && !games.iter().any(|n| !is(&CRACK_FOLDER, n)) {
        return Some(SetupKind::Disc);
    }
    let setups: Vec<&String> = names
        .iter()
        .filter(|n| n.split('/').count() <= 2)
        .filter(|n| is(&SETUP_NAME, &base(n)) || n.ends_with(".msi"))
        .collect();
    if setups.is_empty() {
        return None;
    }
    let setup_dirs: HashSet<String> = setups.iter().map(|n| dir(n)).collect();
    if names
        .iter()
        .any(|n| setup_dirs.contains(&dir(n)) && is(&SETUP_DATA, &base(n)))
    {
        return Some(SetupKind::Installer);
    }
    if games.is_empty() {
        Some(SetupKind::Installer)
    } else {
        None
    }
}

/// Makes a string safe to use as a single folder name on Windows and Linux.
pub fn safe_folder_name(name: &str) -> String {
    let replaced: String = name
        .chars()
        .map(|c| {
            if "<>:\"/\\|?*".contains(c) || (c as u32) < 0x20 {
                ' '
            } else {
                c
            }
        })
        .collect();
    let cleaned = replaced.split_whitespace().collect::<Vec<_>>().join(" ");
    let cleaned = cleaned.trim_end_matches(['.', ' ']).to_string();
    static RESERVED: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^(con|prn|aux|nul|com\d|lpt\d)$"));
    if cleaned.is_empty() || is(&RESERVED, &cleaned) {
        let inner = if cleaned.is_empty() { "untitled" } else { &cleaned };
        return format!("game-{inner}");
    }
    cleaned
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_kinds() {
        assert_eq!(archive_kind_of("a.zip"), Some(ArchiveKind::Zip));
        assert_eq!(archive_kind_of("a.Z01"), Some(ArchiveKind::Zip));
        assert_eq!(archive_kind_of("a.7z.002"), Some(ArchiveKind::SevenZ));
        assert_eq!(archive_kind_of("a.part2.rar"), Some(ArchiveKind::Rar));
        assert_eq!(archive_kind_of("a.r00"), Some(ArchiveKind::Rar));
        assert_eq!(archive_kind_of("a.exe"), None);
    }

    #[test]
    fn groups_split_archives() {
        let sets = group_archive_sets(&[
            "g.part2.rar",
            "g.part1.rar",
            "x.7z.001",
            "x.7z.002",
            "old.r00",
            "old.rar",
            "lone.r01",
        ]);
        assert_eq!(sets.len(), 3);
        assert_eq!(sets[0].first, "g.part1.rar");
        assert_eq!(sets[0].volumes, vec!["g.part1.rar", "g.part2.rar"]);
        assert_eq!(sets[1].kind, ArchiveKind::SevenZ);
        assert_eq!(sets[2].first, "old.rar");
    }

    #[test]
    fn finds_installers_and_discs() {
        assert_eq!(setup_kind_of(&["Game.iso"]), Some(SetupKind::Disc));
        assert_eq!(setup_kind_of(&["Game.iso", "Game/Game.exe"]), None);
        assert_eq!(setup_kind_of(&["Game.iso", "CODEX/Game.exe"]), Some(SetupKind::Disc));
        assert_eq!(
            setup_kind_of(&["setup_game_1.2.exe", "setup_game_1.2-1.bin", "Game.exe"]),
            Some(SetupKind::Installer)
        );
        assert_eq!(
            setup_kind_of(&["setup.exe", "Data/assets.bin"]),
            Some(SetupKind::Installer)
        );
        assert_eq!(setup_kind_of(&["setup.exe", "Game.exe"]), None);
        assert_eq!(setup_kind_of(&["Game.exe", "_CommonRedist/vcredist.exe"]), None);
    }

    #[test]
    fn safe_names() {
        assert_eq!(safe_folder_name("Halo: Reach?"), "Halo Reach");
        assert_eq!(safe_folder_name("con"), "game-con");
        assert_eq!(safe_folder_name("..."), "game-untitled");
    }
}

/// Volumes a split archive set is missing, going by the numbering: a gap ("part3" of
/// part1..part5), or the first volume when only later ones are there. A missing last volume
/// can't be told from the names; 7-Zip notices that when it unpacks. (TS `missingArchiveVolumes`.)
pub fn missing_archive_volumes<S: AsRef<str>>(paths: &[S]) -> Vec<String> {
    struct Volumes {
        numbers: std::collections::BTreeSet<u64>,
        head: bool,
        make: Box<dyn Fn(u64) -> String>,
        head_name: Option<String>,
    }
    static ZIP_VOL: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^(.*)\.(zip|z(\d{2}))$"));
    static RAR_VOL: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^(.*)\.(rar|r(\d{2}))$"));
    let mut order: Vec<String> = Vec::new();
    let mut sets: BTreeMap<String, Volumes> = BTreeMap::new();
    let mut get = |key: String, init: &dyn Fn() -> Volumes| -> String {
        if !sets.contains_key(&key) {
            sets.insert(key.clone(), init());
            order.push(key.clone());
        }
        key
    };
    let mut adds: Vec<(String, Option<u64>)> = Vec::new();
    for p in paths {
        let p = p.as_ref();
        if let Ok(Some(m)) = PART_RAR.captures(p) {
            let (base, num) = (m[1].to_string(), m[2].to_string());
            let width = num.len();
            let k = get(format!("part:{}", base.to_lowercase()), &|| Volumes {
                numbers: Default::default(),
                head: true,
                make: Box::new({
                    let base = base.clone();
                    move |n| format!("{base}.part{n:0width$}.rar")
                }),
                head_name: None,
            });
            adds.push((k, num.parse().ok()));
        } else if let Ok(Some(m)) = RAR_VOL.captures(p) {
            let base = m[1].to_string();
            let k = get(format!("rar:{}", base.to_lowercase()), &|| Volumes {
                numbers: Default::default(),
                head: false,
                make: Box::new({
                    let base = base.clone();
                    move |n| format!("{base}.r{:02}", n - 1)
                }),
                head_name: Some(format!("{base}.rar")),
            });
            // Old-style RAR: .rar first, then .r00, .r01 ...; numbered here from 1 so .r00 is 1.
            adds.push((k, m.get(3).and_then(|n| n.as_str().parse::<u64>().ok()).map(|n| n + 1)));
        } else if let Ok(Some(m)) = NUMBERED.captures(p) {
            let (base, ext, num) = (m[1].to_string(), m[2].to_string(), m[3].to_string());
            let k = get(format!("{}:{}", ext.to_lowercase(), base.to_lowercase()), &|| Volumes {
                numbers: Default::default(),
                head: true,
                make: Box::new({
                    let (base, ext) = (base.clone(), ext.clone());
                    move |n| format!("{base}.{ext}.{n:03}")
                }),
                head_name: None,
            });
            adds.push((k, num.parse().ok()));
        } else if let Ok(Some(m)) = ZIP_VOL.captures(p) {
            let base = m[1].to_string();
            let k = get(format!("zip:{}", base.to_lowercase()), &|| Volumes {
                numbers: Default::default(),
                head: false,
                make: Box::new({
                    let base = base.clone();
                    move |n| format!("{base}.z{n:02}")
                }),
                head_name: Some(format!("{base}.zip")),
            });
            adds.push((k, m.get(3).and_then(|n| n.as_str().parse::<u64>().ok())));
        }
    }
    for (k, n) in adds {
        let s = sets.get_mut(&k).expect("set made above");
        match n {
            Some(n) => {
                s.numbers.insert(n);
            }
            None => s.head = true,
        }
    }
    let mut missing = Vec::new();
    for k in order {
        let s = &sets[&k];
        // A plain .rar or .zip on its own isn't split.
        let Some(&max) = s.numbers.iter().next_back() else {
            continue;
        };
        for n in 1..=max {
            if !s.numbers.contains(&n) {
                missing.push((s.make)(n));
            }
        }
        // Old-style RAR needs its .rar (the first volume); a .z01 set needs its .zip (the last one).
        if !s.head
            && let Some(h) = &s.head_name
        {
            missing.push(h.clone());
        }
    }
    missing
}

#[cfg(test)]
mod missing_tests {
    use super::missing_archive_volumes as m;

    #[test]
    fn finds_gaps_and_missing_first_volumes() {
        assert_eq!(m(&["A.part1.rar", "A.part3.rar"]), ["A.part2.rar"]);
        assert_eq!(m(&["A.part4.rar"]), ["A.part1.rar", "A.part2.rar", "A.part3.rar"]);
        assert!(m(&["A.part1.rar", "A.part2.rar"]).is_empty());
        assert_eq!(m(&["G.r00", "G.r02"]), ["G.r01", "G.rar"]);
        assert!(m(&["G.rar", "G.r00"]).is_empty());
        assert!(m(&["solo.rar", "solo.zip"]).is_empty());
        assert_eq!(m(&["x.7z.002"]), ["x.7z.001"]);
        assert_eq!(m(&["P.z01"]), ["P.zip"]);
    }
}
