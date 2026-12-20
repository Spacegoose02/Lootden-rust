//! Telling full games apart from update and DLC packages by their names, as
//! `packages/shared/src/packages.ts` does.

use std::sync::LazyLock;

use fancy_regex::Regex;
use serde::{Deserialize, Serialize};

use crate::archives::is;

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("valid pattern")
}

/// A full game, or a patch or extra content applied over an installed game.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PackageKind {
    Game,
    Update,
    Dlc,
}

impl PackageKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "game" => Some(Self::Game),
            "update" => Some(Self::Update),
            "dlc" => Some(Self::Dlc),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Game => "game",
            Self::Update => "update",
            Self::Dlc => "dlc",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageInfo {
    pub kind: PackageKind,
    /// The game's name with the update or DLC wording and version removed.
    pub base_title: String,
    /// The version the package brings the game to, or a full game's own version.
    pub version: Option<String>,
    /// The version an update expects to be installed first, when the name says.
    pub from_version: Option<String>,
}

const VERSION: &str = r"v(?:ersion)?[ ._]?(\d+(?:[._]\d+){0,3}[a-z]?)";
static UPDATE_WORD: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)(?<![a-z])(title[ ._-]?update|update|patch|hot[ ._-]?fix|tu\d+)(?![a-z])"));
static DLC_WORD: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)(?<![a-z])(dlc|expansion[ ._-]?pack|season[ ._-]?pass|add[ ._-]?on)(?![a-z])"));
static BUNDLED: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)(?<![a-z])(incl(?:uding|\.)?|with|plus|and|\+|complete|goty|edition|bundle|collection)[ ._-]*(?:all[ ._-]+)?(?:\d+[ ._-]*)?(?:the[ ._-]+)?(title[ ._-]?update|update|patch|hot[ ._-]?fix|dlcs?|expansions?)",
    )
});
static FROM_TO: LazyLock<Regex> = LazyLock::new(|| re(&format!(r"(?i){VERSION}[ ._]*(?:to|-|_|→|->)[ ._]*{VERSION}")));
static FROM: LazyLock<Regex> = LazyLock::new(|| re(&format!(r"(?i)(?<![a-z])from[ ._]+{VERSION}")));
static ANY_VERSION: LazyLock<Regex> = LazyLock::new(|| re(&format!(r"(?i)(?<![a-z0-9]){VERSION}(?![a-z0-9])")));
static VERSION_START: LazyLock<Regex> = LazyLock::new(|| re(&format!(r"(?i)(?<![a-z0-9]){VERSION}")));
static FROM_WORD: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(?<![a-z])from[ ._]"));
static BARE_FROM_TO: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)(?<![\d.])(\d+(?:\.\d+){2,3})[ ._]+(?:to|→|->)[ ._]+(\d+(?:\.\d+){2,3})(?![\d.])"));
static SPACED_FROM_TO: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)(?<![\w.])(\d+(?: \d+){2,3}) (?:to|→|->) (\d+(?: \d+){2,3})(?![\w.])"));
static BUILD: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(?<![a-z0-9])build[ ._]?(\d{3,})(?!\d)"));
static BRACKETED: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)[(\[]v?(\d+(?:\.\d+){1,3}[a-z]?)[)\]]"));
static BARE_DOTTED: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(?<=^|[\s_(-])(\d+(?:\.\d+){2,3}[a-z]?)(?![\w.])"));
static PACKAGE_EXT: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(\.part\d+)?\.(zip|7z|rar|exe|msi)(\.\d{3})?$"));
static NAME_EXT: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(\.part\d+)?\.(zip|7z|rar|exe|msi|iso)(\.\d{3})?$"));

fn clean(v: &str) -> String {
    v.replace('_', ".")
}

fn strip(pattern: &Regex, name: &str) -> String {
    pattern.replace(name, "").into_owned()
}

/// Index of the first match, or None.
fn search(pattern: &Regex, text: &str) -> Option<usize> {
    pattern.find(text).ok().flatten().map(|m| m.start())
}

fn all_versions(base: &str) -> Vec<String> {
    ANY_VERSION
        .captures_iter(base)
        .filter_map(|c| c.ok())
        .map(|c| clean(&c[1]))
        .collect()
}

struct BareFromTo {
    from: String,
    to: String,
    at: usize,
}

/// A from and to version written without a "v". Spaced ones only count when both sides have
/// the same number of parts, so a title's own number isn't swallowed.
fn bare_from_to(base: &str) -> Option<BareFromTo> {
    if let Ok(Some(m)) = BARE_FROM_TO.captures(base) {
        return Some(BareFromTo {
            from: m[1].to_string(),
            to: m[2].to_string(),
            at: m.get(0).unwrap().start(),
        });
    }
    for m in SPACED_FROM_TO.captures_iter(base).filter_map(|c| c.ok()) {
        let from: Vec<&str> = m[1].split(' ').collect();
        let to: Vec<&str> = m[2].split(' ').collect();
        if from.len() == to.len() {
            return Some(BareFromTo {
                from: from.join("."),
                to: to.join("."),
                at: m.get(0).unwrap().start(),
            });
        }
    }
    None
}

/// A version written without a "v": "Build 12345", "[1.0.3]" or a bare "1.0.2".
fn loose_version(base: &str) -> Option<String> {
    if let Ok(Some(b)) = BUILD.captures(base) {
        // A name that starts with it ("Build 1000 Houses") is a title.
        if b.get(0).unwrap().start() > 0 {
            return Some(format!("Build {}", &b[1]));
        }
    }
    if let Ok(Some(m)) = BRACKETED.captures(base) {
        return Some(m[1].to_string());
    }
    BARE_DOTTED.captures(base).ok().flatten().map(|m| m[1].to_string())
}

/// The version a file or folder name gives, if any: "Game v1.2", "Game Build 12345", "Game [1.0.3]".
pub fn version_from_name(name: &str) -> Option<String> {
    let base = strip(&NAME_EXT, name);
    all_versions(&base)
        .pop()
        .or_else(|| bare_from_to(&base).map(|b| b.to))
        .or_else(|| loose_version(&base))
}

static GOG_SETUP: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^setup_.+?_v?(\d+(?:\.\d+)+[a-z]?)(?:_|\.exe$)"));
static NOT_THE_GAME: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)(^|/)(_commonredist|redist|redistributables?|directx|physx|vcredist|dotnet|__installer|support|prerequisites?)(/|$)",
    )
});
static WHOLE_FILE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\.(exe|msi|zip|7z|rar|iso)(\.\d{3})?$"));

/// A game's version from what's inside its folder, for folders whose own name doesn't say:
/// a GOG installer's name, the one folder everything sits in, or an installer or archive at the top.
pub fn version_from_files<S: AsRef<str>>(files: &[S]) -> Option<String> {
    let paths: Vec<String> = files
        .iter()
        .map(|f| f.as_ref().replace('\\', "/"))
        .filter(|p| !is(&NOT_THE_GAME, p))
        .collect();
    for p in &paths {
        if p.split('/').count() > 2 {
            continue;
        }
        let name = p.rsplit('/').next().unwrap_or(p);
        if let Ok(Some(m)) = GOG_SETUP.captures(name) {
            return Some(m[1].to_string());
        }
    }
    let tops: std::collections::BTreeSet<&str> = paths.iter().map(|p| p.split('/').next().unwrap_or("")).collect();
    if tops.len() == 1
        && paths.iter().all(|p| p.contains('/'))
        && let Some(v) = version_from_name(tops.iter().next().unwrap())
    {
        return Some(v);
    }
    for p in &paths {
        if p.contains('/') || !is(&WHOLE_FILE, p) {
            continue;
        }
        if let Some(v) = version_from_name(p) {
            return Some(v);
        }
    }
    None
}

/// "v1.2" for people, or "Build 12345" as it is.
pub fn version_label(version: &str) -> String {
    if version.to_lowercase().starts_with("build ") {
        version.to_string()
    } else {
        format!("v{version}")
    }
}

static TRAILING_GROUP: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)-[a-z0-9]+$"));
static BRACKET_TAIL: LazyLock<Regex> = LazyLock::new(|| re(r"[(\[{].*$"));

/// Reads what a library entry is from its name ("Game.Update.v1.3-GROUP", "Game v1.2 to v1.3 Patch.zip").
pub fn package_info(name: &str, folder_hint: Option<PackageKind>) -> PackageInfo {
    let base = strip(&PACKAGE_EXT, name);
    let v_from_to = FROM_TO.captures(&base).ok().flatten();
    let bare = if v_from_to.is_some() { None } else { bare_from_to(&base) };
    let from_to: Option<(String, String)> = match (&v_from_to, &bare) {
        (Some(m), _) => Some((clean(&m[1]), clean(&m[2]))),
        (None, Some(b)) => Some((b.from.clone(), b.to.clone())),
        _ => None,
    };
    let versions = all_versions(&base);
    let from_version = match &from_to {
        Some((f, _)) => Some(f.clone()),
        None => FROM.captures(&base).ok().flatten().map(|m| clean(&m[1])),
    };
    let version = match &from_to {
        Some((_, t)) => Some(t.clone()),
        None => versions
            .iter()
            .rfind(|v| Some(*v) != from_version.as_ref())
            .cloned()
            .or_else(|| {
                if from_version.is_some() {
                    None
                } else {
                    loose_version(&base)
                }
            }),
    };

    let mut kind = PackageKind::Game;
    if !is(&BUNDLED, &base) {
        // A name that starts with the word ("Patch Quest") is a game's title, not a patch.
        let update_at = search(&UPDATE_WORD, &base);
        if update_at.is_some_and(|i| i > 0) || from_to.is_some() || from_version.is_some() {
            kind = PackageKind::Update;
        } else if is(&DLC_WORD, &base) {
            kind = PackageKind::Dlc;
        }
    }
    if kind == PackageKind::Game
        && let Some(hint) = folder_hint
    {
        kind = hint;
    }

    // The base game's name is everything before the first update/DLC word or version.
    let cut = if kind == PackageKind::Game {
        None
    } else {
        [&*UPDATE_WORD, &*DLC_WORD, &*VERSION_START, &*FROM_WORD]
            .iter()
            .filter_map(|r| search(r, &base))
            .chain(bare.as_ref().map(|b| b.at))
            .filter(|&i| i > 0)
            .min()
    };
    let head = match cut {
        Some(c) => &base[..c],
        None => &base[..],
    };
    let head = BRACKET_TAIL.replace(head, "").into_owned();
    // A trailing -GROUP goes; a trailing "-2" or "-lowercase" stays.
    let head = match TRAILING_GROUP.find(&head).ok().flatten() {
        Some(m) => {
            let tail = m.as_str();
            if tail.chars().any(|c| c.is_ascii_alphabetic()) && tail == tail.to_uppercase() {
                head[..m.start()].to_string()
            } else {
                head.clone()
            }
        }
        None => head,
    };
    let head = head.replace(['.', '_'], " ");
    let head = head.trim_end_matches(|c: char| c.is_whitespace() || c == '-');
    let base_title = head.split_whitespace().collect::<Vec<_>>().join(" ");
    PackageInfo {
        kind,
        base_title: if base_title.is_empty() { base } else { base_title },
        version,
        from_version,
    }
}

/// -1, 0 or 1, comparing dotted version numbers ("1.10.2" > "1.9").
pub fn compare_version(a: &str, b: &str) -> std::cmp::Ordering {
    fn parts(v: &str) -> Vec<i64> {
        let v = v.trim_start();
        let v = if v.len() >= 5 && v[..5].eq_ignore_ascii_case("build") {
            v[5..].trim_start()
        } else {
            v
        };
        v.split(['.', '_', '-']).map(parse_int).collect()
    }
    let (x, y) = (parts(a), parts(b));
    for i in 0..x.len().max(y.len()) {
        let d = x.get(i).copied().unwrap_or(0) - y.get(i).copied().unwrap_or(0);
        if d != 0 {
            return d.cmp(&0);
        }
    }
    std::cmp::Ordering::Equal
}

/// Whether an exe's version is numbered like another version: the first two numbers have to
/// match ("1.0.141.13368" against "1.0.141.3207"). Many games stamp something unrelated on
/// their exe ("1.0.0.0" on a game the library calls v2.3).
fn same_scheme(exe: &str, other: &str) -> bool {
    fn head(v: &str) -> Vec<i64> {
        let v = if v.len() >= 5 && v[..5].eq_ignore_ascii_case("build") {
            v[5..].trim_start()
        } else {
            v
        };
        v.split(['.', '_', '-']).take(2).map(parse_int).collect()
    }
    head(exe) == head(other)
}

/// The version a copy of a game is really at, for checking an update against it (TS
/// `effectiveVersion`): what LootDen recorded (or, when the manifest lost it, the newest
/// version an applied update recorded), or the executable's own version when that's newer than
/// both what LootDen knows and what the update expects, and numbered the same way. Answers
/// (version, whether it came from the exe).
pub fn effective_version(
    version: Option<&str>,
    exe_version: Option<&str>,
    applied: &[Option<&str>],
    update: Option<(Option<&str>, Option<&str>)>,
) -> (Option<String>, bool) {
    let recorded = version
        .filter(|v| !v.is_empty())
        .or_else(|| applied.iter().rev().flatten().find(|v| !v.is_empty()).copied());
    let (u_version, u_from) = update.unwrap_or((None, None));
    let keep = (recorded.map(String::from), false);
    let Some(exe) = exe_version.filter(|v| !v.is_empty()) else {
        return keep;
    };
    let Some(known) = recorded.or(u_from).or(u_version) else {
        return keep;
    };
    if !same_scheme(exe, known) {
        return keep;
    }
    if recorded.is_some_and(|r| compare_version(exe, r).is_le()) {
        return keep;
    }
    if u_from.is_some_and(|f| compare_version(exe, f).is_lt()) {
        return keep;
    }
    (Some(exe.to_string()), true)
}

/// JavaScript's parseInt: leading digits, or 0 when there are none.
fn parse_int(s: &str) -> i64 {
    let s = s.trim_start();
    let (sign, rest) = match s.strip_prefix('-') {
        Some(r) => (-1, r),
        None => (1, s.strip_prefix('+').unwrap_or(s)),
    };
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<i64>().map(|n| n * sign).unwrap_or(0)
}

/// Why LootDen thinks an entry is a full game, an update or DLC, for the badge beside it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KindReason {
    /// "admin", "folder", "name", "size" or "content".
    pub by: String,
    /// "high", "medium" or "low".
    pub confidence: String,
    /// One line for people: "64.2 GB, 98% of Cyberpunk 2077".
    pub note: String,
}

/// A package this size or bigger, next to its game's size, is a full copy of the game.
pub const FULL_GAME_SIZE_RATIO: f64 = 0.7;

static DELTA_FILE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\.(xdelta3?|vcdiff|bsdiff|bps|ups|ppf|delta)$"));
static PATCHER_EXE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(^|[/_ .-])(patch|update|hotfix)[^/]*\.exe$"));
static FULL_INSTALLER_PART: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(^|/)setup_[^/]+-\d+\.bin$"));
static REDIST: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)(^|/)(_commonredist|redist|redistributables?|directx|__installer)/"));

/// What a package's files say it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentSays {
    Full,
    Patch,
}

/// What a package's files say it is: a full game, a patch, or nothing either way.
pub fn content_hint<S: AsRef<str>>(files: &[S]) -> Option<(ContentSays, &'static str)> {
    let names: Vec<String> = files.iter().map(|f| f.as_ref().replace('\\', "/")).collect();
    if names.iter().any(|n| is(&DELTA_FILE, n)) {
        return Some((ContentSays::Patch, "has patch delta files"));
    }
    if names.iter().any(|n| is(&FULL_INSTALLER_PART, n)) {
        return Some((ContentSays::Full, "has a full installer with data files"));
    }
    if names.iter().any(|n| is(&REDIST, n)) {
        return Some((ContentSays::Full, "includes the game's redistributables"));
    }
    if names.len() <= 3 && names.iter().any(|n| is(&PATCHER_EXE, n)) {
        return Some((ContentSays::Patch, "is a patch program"));
    }
    None
}

#[cfg(test)]
mod tests {
    //! Ported from packages/server/test/packages.test.ts.
    use super::*;

    fn info(kind: PackageKind, base: &str, version: Option<&str>, from: Option<&str>) -> PackageInfo {
        PackageInfo {
            kind,
            base_title: base.into(),
            version: version.map(Into::into),
            from_version: from.map(Into::into),
        }
    }

    #[test]
    fn tells_updates_and_dlc_from_full_games() {
        assert_eq!(
            package_info("Cyberpunk.2077.Update.v2.1-GOG.zip", None),
            info(PackageKind::Update, "Cyberpunk 2077", Some("2.1"), None)
        );
        assert_eq!(
            package_info("Stardew Valley v1.5 to v1.6 Patch.zip", None),
            info(PackageKind::Update, "Stardew Valley", Some("1.6"), Some("1.5"))
        );
        assert_eq!(
            package_info("Elden Ring Title Update 3", None).kind,
            PackageKind::Update
        );
        assert_eq!(package_info("Hollow Knight DLC Godmaster", None).kind, PackageKind::Dlc);
        assert_eq!(
            package_info("Hollow Knight DLC Godmaster", None).base_title,
            "Hollow Knight"
        );
        assert_eq!(package_info("Game incl Update 3", None).kind, PackageKind::Game);
        assert_eq!(package_info("The Sims 4 + 5 DLCs", None).kind, PackageKind::Game);
        assert_eq!(package_info("Patch Quest", None).kind, PackageKind::Game);
        assert_eq!(package_info("Hades v1.38.zip", None).kind, PackageKind::Game);
        assert_eq!(package_info("Hades v1.38.zip", None).version.as_deref(), Some("1.38"));
        assert_eq!(
            package_info("Hades 1.39 files", Some(PackageKind::Update)).kind,
            PackageKind::Update
        );
        // What the TS tidyName makes of "Stardew.Valley.v1.5.to.v1.6.Patch-GROUP.rar".
        assert_eq!(
            package_info("Stardew Valley Update v1.5 to v1.6", None)
                .from_version
                .as_deref(),
            Some("1.5")
        );
    }

    #[test]
    fn reads_versions_written_without_a_v() {
        let v = |n: &str| package_info(n, None).version;
        assert_eq!(v("Critter Cove Build 15934").as_deref(), Some("Build 15934"));
        assert_eq!(v("Critter.Cove.Build.15934-TENOKE").as_deref(), Some("Build 15934"));
        assert_eq!(v("Occupy Mars The Game [1.0.2]").as_deref(), Some("1.0.2"));
        assert_eq!(v("Occupy Mars The Game (1.2)").as_deref(), Some("1.2"));
        assert_eq!(v("Occupy Mars The Game 1.0.2").as_deref(), Some("1.0.2"));
        assert_eq!(v("PBA Pro Bowling_2.0.1.3").as_deref(), Some("2.0.1.3"));
        assert_eq!(v("Hades v1.38 [1.0.0]").as_deref(), Some("1.38"));
        assert_eq!(v("Critter Cove Build 15934").as_deref(), Some("Build 15934"));
    }

    #[test]
    fn reads_a_from_and_to_version_written_without_a_v() {
        let want = info(
            PackageKind::Update,
            "Update EA SPORTS College Football 27",
            Some("1.0.141.13368"),
            Some("1.0.141.3207"),
        );
        assert_eq!(
            package_info(
                "Update EA SPORTS College Football 27_1.0.141.3207 to 1.0.141.13368",
                None
            ),
            want
        );
        assert_eq!(
            package_info(
                "Update EA SPORTS College Football 27 1 0 141 3207 to 1 0 141 13368",
                None
            ),
            want
        );
        assert_eq!(
            version_from_name("Update EA SPORTS College Football 27_1.0.141.3207 to 1.0.141.13368").as_deref(),
            Some("1.0.141.13368")
        );
        assert_eq!(package_info("Zero to Hero 2", None).kind, PackageKind::Game);
        assert_eq!(package_info("From 1 to 100", None).version, None);
    }

    #[test]
    fn does_not_take_a_titles_own_numbers_for_a_version() {
        for name in [
            "EA Sports College Football 26",
            "Metal Gear Solid 3 Snake Eater",
            "METAL GEAR SOLID MASTER COLLECTION Vol 2",
            "Fallout 3.5",
            "Build 1000 Houses",
            "The.Sims.4.1.0.2",
            "Game (2024)",
        ] {
            assert_eq!(package_info(name, None).version, None, "{name}");
        }
    }

    #[test]
    fn finds_a_version_inside_a_folder_whose_name_does_not_say() {
        assert_eq!(
            version_from_files(&[
                "setup_critter_cove_1.2.3_(64bit)_(78123).exe",
                "setup_critter_cove_1.2.3_(64bit)_(78123)-1.bin"
            ])
            .as_deref(),
            Some("1.2.3")
        );
        assert_eq!(
            version_from_files(&["Occupy Mars v1.0.2/OccupyMars.exe", "Occupy Mars v1.0.2/data.pak"]).as_deref(),
            Some("1.0.2")
        );
        assert_eq!(
            version_from_files(&["PBA.Pro.Bowling.v2.1.iso", "readme.txt"]).as_deref(),
            Some("2.1")
        );
        assert_eq!(
            version_from_files(&[
                "Game.exe",
                "_CommonRedist/PhysX-9.13.0604-SystemSoftware.msi",
                "DirectX/Jun2010/DXSETUP.exe"
            ]),
            None
        );
        assert_eq!(version_from_name("Critter Cove"), None);
        assert_eq!(version_label("1.2"), "v1.2");
        assert_eq!(version_label("Build 15934"), "Build 15934");
    }

    #[test]
    fn compares_versions() {
        use std::cmp::Ordering::*;
        assert_eq!(compare_version("1.10.2", "1.9"), Greater);
        assert_eq!(compare_version("1.0", "1"), Equal);
        assert_eq!(compare_version("Build 100", "Build 99"), Greater);
    }

    #[test]
    fn content_hints() {
        assert_eq!(content_hint(&["a.xdelta"]).map(|h| h.0), Some(ContentSays::Patch));
        assert_eq!(content_hint(&["setup_x_1-1.bin"]).map(|h| h.0), Some(ContentSays::Full));
        assert_eq!(
            content_hint(&["patch_cyberpunk_2.21.exe"]).map(|h| h.0),
            Some(ContentSays::Patch)
        );
        assert_eq!(content_hint(&["Game.exe"]), None);
    }
}
