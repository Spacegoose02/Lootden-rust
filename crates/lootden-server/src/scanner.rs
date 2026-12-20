//! Scans the games folder: one entry per top-level folder or archive, plus the Emulation,
//! Android, Updates and DLC folders. A port of `packages/server/src/catalog/scanner.ts`.

use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;
use std::time::SystemTime;

use fancy_regex::Regex;
use lootden_shared::platforms::{
    ANDROID_PLATFORM, ARCADE_PLATFORM, PC_PLATFORM, arcade_game, arcade_profile_for, platform_for, rom_title,
};
use lootden_shared::{
    GameFile, Layout, PackageKind, SetupKind, archive_kind_of, package_info, setup_kind_of, version_from_files,
};
use sha1::{Digest, Sha1};

/// What the scanner knows from disk alone; the library adds database and metadata fields.
#[derive(Debug, Clone, PartialEq)]
pub struct ScannedGame {
    pub id: String,
    pub title: String,
    pub source: String,
    pub layout: Layout,
    pub platform: String,
    pub size_bytes: u64,
    pub file_count: usize,
    pub packed: bool,
    pub needs_setup: Option<SetupKind>,
    pub modified_at: String,
    pub kind: PackageKind,
    pub version: Option<String>,
    pub from_version: Option<String>,
    /// For updates and DLC: the game's name without the update wording, for finding the base game.
    pub base_title: String,
    pub files: Vec<GameFile>,
    /// The folder's (or file's) own "Date modified", which moves when a game is copied in.
    pub entry_modified_at: String,
}

fn re(p: &str) -> Regex {
    Regex::new(p).expect("valid pattern")
}

fn is(p: &Regex, s: &str) -> bool {
    p.is_match(s).unwrap_or(false)
}

/// Files that are never part of a game (OS clutter, partial transfers).
static IGNORED: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)^(\..*|thumbs\.db|desktop\.ini|.*\.(part|crdownload|!qb|tmp|importing))$"));
/// Top-level folders that hold emulated systems instead of being a game.
pub static EMULATION_FOLDERS: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^(emulation|roms)$"));
/// A top-level Android folder holds Android games (APKs), as Emulation/android does.
pub static ANDROID_FOLDERS: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^(android|apks?)$"));
/// Top-level folders whose entries are all updates (or DLC) for other games.
pub static UPDATE_FOLDERS: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^(updates|patches)$"));
pub static DLC_FOLDERS: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^dlcs?$"));
static SYSTEM_SKIP: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^(bios|system|firmware)$"));

/// A game's id: the first 12 hex digits of the SHA-1 of its source path, as the TS server makes it.
pub fn game_id_for(source: &str) -> String {
    hex_sha1(source)[..12].to_string()
}

pub(crate) fn hex_sha1(text: &str) -> String {
    let digest = Sha1::digest(text.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

static ARCHIVE_SUFFIX: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(\.part\d+)?\.(zip|7z|rar)(\.\d{3})?$"));

/// Turns "The.Sims.4_v1.2" style names into something readable.
pub fn title_from_source(source: &str, is_archive: bool) -> String {
    let name = if is_archive {
        ARCHIVE_SUFFIX.replace(source, "").into_owned()
    } else {
        source.to_string()
    };
    let name = name.replace(['.', '_'], " ");
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() { source.to_string() } else { name }
}

static PACKAGE_SUFFIX: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(\.part\d+)?\.(zip|7z|rar|exe|msi)(\.\d{3})?$"));
static GROUP_SUFFIX: LazyLock<Regex> = LazyLock::new(|| re(r"-[A-Z0-9]{2,}$"));
static LOOSE_DOTS: LazyLock<Regex> = LazyLock::new(|| re(r"(?<!\d)\.|\.(?!\d)|_"));

/// "Cyberpunk.2077.Update.v2.1-GOG.zip" -> "Cyberpunk 2077 Update v2.1": keeps the dots in version numbers.
pub fn package_title(name: &str) -> String {
    let t = PACKAGE_SUFFIX.replace(name, "");
    let t = GROUP_SUFFIX.replace(&t, "");
    let t = LOOSE_DOTS.replace_all(&t, " ");
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.is_empty() { name.to_string() } else { t }
}

/// A time as JavaScript's `toISOString()` writes it: "2026-12-19T15:49:58.123Z".
pub fn iso_time(t: SystemTime) -> String {
    let (secs, millis) = match t.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(d) => (d.as_secs() as i64, d.subsec_millis()),
        Err(e) => {
            let d = e.duration();
            let ms = d.as_millis() as i64;
            (-((ms + 999) / 1000), ((1000 - ms % 1000) % 1000) as u32)
        }
    };
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// Now, as an ISO string.
pub fn now() -> String {
    iso_time(SystemTime::now())
}

/// A file's "Date modified" as Node's `stat().mtime` gives it: rounded to the nearest millisecond.
pub fn mtime(meta: &std::fs::Metadata) -> String {
    iso_time(round_ms(meta.modified().unwrap_or(SystemTime::UNIX_EPOCH)))
}

/// Rounds a file time to the nearest millisecond, as Node does for `stat()` dates.
pub fn round_ms(t: SystemTime) -> SystemTime {
    match t.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(d) => {
            SystemTime::UNIX_EPOCH + std::time::Duration::from_millis(((d.as_nanos() + 500_000) / 1_000_000) as u64)
        }
        Err(_) => t,
    }
}

/// Names in a folder, sorted the way the TS server lists them (case-insensitive, then as is).
fn sorted_entries(dir: &Path) -> std::io::Result<Vec<std::fs::DirEntry>> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.filter_map(Result::ok).collect();
    entries.sort_by(|a, b| {
        let (a, b) = (
            a.file_name().to_string_lossy().into_owned(),
            b.file_name().to_string_lossy().into_owned(),
        );
        // `localeCompare`, like the TS scanner, so file indexes match.
        lootden_shared::collate::locale_compare(&a, &b)
    });
    Ok(entries)
}

fn walk(root: &Path, rel: &str, out: &mut Vec<GameFile>) -> std::io::Result<()> {
    let dir = if rel.is_empty() {
        root.to_path_buf()
    } else {
        root.join(rel)
    };
    for entry in sorted_entries(&dir)? {
        let name = entry.file_name().to_string_lossy().into_owned();
        if is(&IGNORED, &name) {
            continue;
        }
        let rel_path = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        let ft = entry.file_type()?;
        if ft.is_dir() {
            walk(root, &rel_path, out)?;
        } else if ft.is_file() {
            let meta = entry.metadata()?;
            out.push(GameFile {
                index: 0,
                path: rel_path,
                size: meta.len(),
                modified_at: mtime(&meta),
                archive: archive_kind_of(&name),
            });
        }
    }
    Ok(())
}

/// "Daytona3.teknoparrot" or "Daytona3" is shown as the game's name, not its profile name.
fn arcade_title(name: &str) -> String {
    let plain = rom_title(name, false);
    let plain = if plain.is_empty() { name.to_string() } else { plain };
    let squashed: String = plain.split_whitespace().collect();
    if let Some(known) = arcade_profile_for(name, &plain).and_then(|p| arcade_game(&p))
        && !squashed.is_empty()
        && squashed.chars().all(|c| c.is_ascii_alphanumeric())
        && squashed.eq_ignore_ascii_case(known.profile)
    {
        return known.title.to_string();
    }
    plain
}

fn summarize(
    source: &str,
    layout: Layout,
    mut files: Vec<GameFile>,
    platform: &str,
    entry_modified_at: String,
    folder_hint: Option<PackageKind>,
) -> ScannedGame {
    for (i, f) in files.iter_mut().enumerate() {
        f.index = i;
    }
    let newest = files
        .iter()
        .map(|f| f.modified_at.as_str())
        .max()
        .unwrap_or("")
        .to_string();
    let name = source.rsplit('/').next().unwrap_or(source);
    let pc = platform == PC_PLATFORM;
    let pkg = if pc {
        package_info(name, folder_hint)
    } else {
        lootden_shared::PackageInfo {
            kind: PackageKind::Game,
            base_title: name.to_string(),
            version: None,
            from_version: None,
        }
    };
    let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
    let version = pkg.version.clone().or_else(|| {
        if pkg.kind == PackageKind::Game && pc && layout == Layout::Folder {
            version_from_files(&paths)
        } else {
            None
        }
    });
    let title = if pkg.kind != PackageKind::Game {
        package_title(name)
    } else if pc {
        title_from_source(name, layout == Layout::Archive)
    } else if platform == ARCADE_PLATFORM {
        arcade_title(name)
    } else {
        let t = rom_title(name, layout != Layout::Folder);
        if t.is_empty() { name.to_string() } else { t }
    };
    // Emulators play disc images as they are; only PC discs and installers need setting up.
    let needs_setup = if pc && pkg.kind == PackageKind::Game {
        setup_kind_of(&paths)
    } else {
        None
    };
    ScannedGame {
        id: game_id_for(source),
        kind: pkg.kind,
        base_title: pkg.base_title,
        version,
        from_version: pkg.from_version,
        title,
        source: source.to_string(),
        layout,
        platform: platform.to_string(),
        size_bytes: files.iter().map(|f| f.size).sum(),
        file_count: files.len(),
        packed: files.iter().any(|f| f.archive.is_some()),
        needs_setup,
        modified_at: if newest.is_empty() {
            iso_time(SystemTime::UNIX_EPOCH)
        } else {
            newest
        },
        entry_modified_at,
        files,
    }
}

/// Scans the library root. Each top-level folder is one game; each top-level archive is one game.
/// Loose non-archive files at the root are ignored. Sorted by title.
pub fn scan_library(games_dir: &Path) -> std::io::Result<Vec<ScannedGame>> {
    let mut games = Vec::new();
    for entry in sorted_entries(games_dir)? {
        let name = entry.file_name().to_string_lossy().into_owned();
        if is(&IGNORED, &name) {
            continue;
        }
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if is_dir && is(&EMULATION_FOLDERS, &name) {
            games.extend(scan_emulation(games_dir, &name));
            continue;
        }
        if is_dir && is(&ANDROID_FOLDERS, &name) {
            games.extend(scan_system(games_dir, &name, ANDROID_PLATFORM));
            continue;
        }
        if is_dir && (is(&UPDATE_FOLDERS, &name) || is(&DLC_FOLDERS, &name)) {
            let hint = if is(&UPDATE_FOLDERS, &name) {
                PackageKind::Update
            } else {
                PackageKind::Dlc
            };
            for inner in sorted_entries(&games_dir.join(&name)).unwrap_or_default() {
                let inner_name = inner.file_name().to_string_lossy().into_owned();
                if is(&IGNORED, &inner_name) {
                    continue;
                }
                let inner_dir = inner.file_type().map(|t| t.is_dir()).unwrap_or(false);
                if let Some(p) = scan_entry(
                    games_dir,
                    &format!("{name}/{inner_name}"),
                    inner_dir,
                    PC_PLATFORM,
                    Some(hint),
                ) {
                    games.push(p);
                }
            }
            continue;
        }
        if let Some(g) = scan_entry(games_dir, &name, is_dir, PC_PLATFORM, None) {
            games.push(g);
        }
    }
    // As the TS scanner: `localeCompare` with sensitivity "base" (a stable sort, so titles that
    // tie keep the folder order). Lowercase byte order put "Hero’s" after "Heroic".
    games.sort_by(|a, b| lootden_shared::collate::locale_compare_base(&a.title, &b.title));
    Ok(games)
}

/// Emulation/<platform>/<game>: every file or folder inside a platform folder is one game.
fn scan_emulation(games_dir: &Path, folder: &str) -> Vec<ScannedGame> {
    let mut games = Vec::new();
    for system in sorted_entries(&games_dir.join(folder)).unwrap_or_default() {
        let name = system.file_name().to_string_lossy().into_owned();
        if !system.file_type().map(|t| t.is_dir()).unwrap_or(false) || is(&IGNORED, &name) || is(&SYSTEM_SKIP, &name) {
            continue;
        }
        games.extend(scan_system(
            games_dir,
            &format!("{folder}/{name}"),
            &platform_for(&name),
        ));
    }
    games
}

/// One system's folder: every file or folder inside is one game.
fn scan_system(games_dir: &Path, dir: &str, platform: &str) -> Vec<ScannedGame> {
    let mut games = Vec::new();
    for entry in sorted_entries(&games_dir.join(dir)).unwrap_or_default() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if is(&IGNORED, &name) {
            continue;
        }
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if let Some(g) = scan_entry(games_dir, &format!("{dir}/{name}"), is_dir, platform, None) {
            games.push(g);
        }
    }
    games
}

static SETUP_EXE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\.(exe|msi)$"));

fn scan_entry(
    games_dir: &Path,
    source: &str,
    is_dir: bool,
    platform: &str,
    folder_hint: Option<PackageKind>,
) -> Option<ScannedGame> {
    let full = games_dir.join(source);
    let name = source.rsplit('/').next().unwrap_or(source);
    let result = (|| -> std::io::Result<Option<ScannedGame>> {
        if is_dir {
            let mut files = Vec::new();
            walk(&full, "", &mut files)?;
            if files.is_empty() {
                return Ok(None);
            }
            // Unpacked files keep the dates from inside the archive, so the folder's own date says when it arrived.
            let entry = mtime(&std::fs::metadata(&full)?);
            return Ok(Some(summarize(
                source,
                Layout::Folder,
                files,
                platform,
                entry,
                folder_hint,
            )));
        }
        let archive = archive_kind_of(name);
        // Loose files at the top are games only when they're archives; inside a platform folder any
        // file is a ROM. A patch can be one setup program, so .exe/.msi count in Updates and DLC.
        if archive.is_none() && platform == PC_PLATFORM && !(folder_hint.is_some() && is(&SETUP_EXE, name)) {
            return Ok(None);
        }
        let meta = std::fs::metadata(&full)?;
        if !meta.is_file() {
            return Ok(None);
        }
        let when = mtime(&meta);
        let file = GameFile {
            index: 0,
            path: name.to_string(),
            size: meta.len(),
            modified_at: when.clone(),
            archive,
        };
        let layout = if archive.is_some() {
            Layout::Archive
        } else {
            Layout::File
        };
        Ok(Some(summarize(source, layout, vec![file], platform, when, folder_hint)))
    })();
    match result {
        Ok(g) => g,
        Err(err) => {
            // One unreadable folder should not take down the whole library.
            tracing::warn!("Skipping {source}: {err}");
            None
        }
    }
}

/// Absolute path of a game file on disk, refusing anything that escapes the library root.
pub fn resolve_game_file(games_dir: &Path, layout: Layout, source: &str, file_path: &str) -> Option<PathBuf> {
    let base_rel = if layout == Layout::Folder {
        source.to_string()
    } else {
        source.rsplit_once('/').map(|(d, _)| d.to_string()).unwrap_or_default()
    };
    let rel = Path::new(&base_rel).join(file_path);
    // Only plain names: no "..", no roots or drive letters.
    if rel.components().any(|c| !matches!(c, Component::Normal(_))) {
        return None;
    }
    Some(games_dir.join(rel))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_match_the_typescript_server() {
        // sha1("The.Sims.4") starts with these 12 hex digits.
        assert_eq!(game_id_for("The.Sims.4"), hex_sha1("The.Sims.4")[..12]);
        assert_eq!(hex_sha1("abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
    }

    #[test]
    fn cleans_titles() {
        assert_eq!(title_from_source("Some_Game.part1.rar", true), "Some Game");
        assert_eq!(title_from_source("Game.Name.v1.2", false), "Game Name v1 2");
        assert_eq!(
            package_title("Cyberpunk.2077.Update.v2.1-GOG.zip"),
            "Cyberpunk 2077 Update v2.1"
        );
    }

    #[test]
    fn iso_times_like_javascript() {
        let t = SystemTime::UNIX_EPOCH + std::time::Duration::from_millis(1_766_159_398_123);
        assert_eq!(iso_time(t), "2025-12-19T15:49:58.123Z");
        assert_eq!(iso_time(SystemTime::UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
    }

    #[test]
    fn refuses_paths_out_of_the_library() {
        let root = Path::new("/games");
        assert!(resolve_game_file(root, Layout::Folder, "Game", "../etc/passwd").is_none());
        assert_eq!(
            resolve_game_file(root, Layout::Archive, "Emulation/snes/a.zip", "a.zip").unwrap(),
            Path::new("/games").join("Emulation/snes/a.zip")
        );
    }
}
