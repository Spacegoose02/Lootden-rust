//! Cleaning up a finished download before it joins the library: port of connectors/tidy.ts.
//! Unpacks nested archives with 7-Zip, removes release junk, installs Inno Setup installers
//! with innoextract, and zips the game as "<Title> v<version>.zip" (or keeps a folder).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;

use fancy_regex::Regex;
use lootden_shared::{
    PackageKind, SetupKind, group_archive_sets, missing_archive_volumes, package_info, safe_folder_name, setup_kind_of,
    version_label,
};
use serde::Serialize;

use super::settings::TidyOptions;
use crate::scanner::package_title;
use crate::titles::clean_title;

fn re(p: &str) -> Regex {
    Regex::new(p).expect("valid pattern")
}

/// Files that are always release clutter, wherever they are.
static JUNK_ANYWHERE: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)\.(url|website|lnk|webloc|nfo|sfv|diz|torrent|md5|sha1|par2)$|^(thumbs\.db|desktop\.ini|\.ds_store)$")
});
/// Clutter that only counts near the top of the release, so a game's own readme deep inside stays.
static JUNK_TOP: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)^(_*(install(ation)?[ _-]*)?(tutorial|instructions?|how[ _-]*to[ _-]*install)\b.*|read[ _-]*me.*\.(txt|html?|pdf|rtf)|.*\b[\w-]+\.(com|net|org|to|ws|cc|io|me|xyz|info|ru)\b.*\.(txt|html?|png|jpe?g|gif)|.*\b(torrents?|games?|crack(s|ed)?|repacks?)\.(com|net|org|to|ws|cc)\b.*)$",
    )
});
/// Files a download tool is still writing (qBittorrent ".!qB", browsers' ".part"...).
pub static UNFINISHED_FILE: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)\.(!qb|!ut|bc!|part|partial|crdownload|aria2|opdownload)$"));
/// Data parts of repacks whose setup program unpacks them itself: FitGirl's fg-*.bin, DODI's .doi.
static REPACK_DATA: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^(fg-(\d+|optional|selective)[^/]*\.bin|.*\.doi)$"));

pub fn is_junk(name: &str, depth: usize) -> bool {
    JUNK_ANYWHERE.is_match(name).unwrap_or(false) || (depth <= 1 && JUNK_TOP.is_match(name).unwrap_or(false))
}

/// Where an import is: the step and how far through it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImportProgress {
    pub stage: &'static str,
    pub percent: Option<u32>,
}

pub type ProgressFn<'a> = &'a (dyn Fn(ImportProgress) + Send + Sync);

#[derive(Debug, Clone)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub depth: usize,
    pub dir: bool,
}

/// Everything under `dir`, parents before children.
pub fn walk(dir: &Path) -> std::io::Result<Vec<Entry>> {
    fn go(dir: &Path, depth: usize, out: &mut Vec<Entry>) -> std::io::Result<()> {
        let mut entries: Vec<_> = std::fs::read_dir(dir)?.collect::<Result<_, _>>()?;
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let ft = e.file_type()?;
            let p = e.path();
            out.push(Entry {
                path: p.clone(),
                name: e.file_name().to_string_lossy().into_owned(),
                depth,
                dir: ft.is_dir(),
            });
            if ft.is_dir() {
                go(&p, depth + 1, out)?;
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    go(dir, 0, &mut out)?;
    Ok(out)
}

fn files(dir: &Path) -> Vec<Entry> {
    walk(dir).unwrap_or_default().into_iter().filter(|e| !e.dir).collect()
}

fn rel(root: &Path, p: &Path) -> String {
    p.strip_prefix(root).unwrap_or(p).to_string_lossy().replace('\\', "/")
}

fn name_of(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Names of the files under `dir` (or `dir` itself) that are still being downloaded.
pub fn unfinished_files(dir: &Path) -> Vec<String> {
    let Ok(meta) = std::fs::metadata(dir) else {
        return Vec::new();
    };
    if !meta.is_dir() {
        return if UNFINISHED_FILE.is_match(&name_of(dir)).unwrap_or(false) {
            vec![name_of(dir)]
        } else {
            Vec::new()
        };
    }
    files(dir)
        .into_iter()
        .filter(|f| UNFINISHED_FILE.is_match(&f.name).unwrap_or(false))
        .map(|f| rel(dir, &f.path))
        .collect()
}

/// Why a download isn't the whole game yet: files still being written, or split archives with
/// volumes missing. None when nothing looks missing.
pub fn incomplete_download(dir: &Path) -> Option<String> {
    let unfinished = unfinished_files(dir);
    if !unfinished.is_empty() {
        let first3 = unfinished.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
        let more = if unfinished.len() > 3 { ", ..." } else { "" };
        return Some(if unfinished.len() == 1 {
            format!("{} is still downloading", unfinished[0])
        } else {
            format!("{} files ({first3}{more}) are still downloading", unfinished.len())
        });
    }
    let meta = std::fs::metadata(dir).ok()?;
    let paths: Vec<String> = if meta.is_dir() {
        files(dir)
            .into_iter()
            .map(|f| f.path.to_string_lossy().into_owned())
            .collect()
    } else {
        vec![dir.to_string_lossy().into_owned()]
    };
    let missing: Vec<String> = missing_archive_volumes(&paths)
        .into_iter()
        .map(|f| name_of(Path::new(&f)))
        .collect();
    if missing.is_empty() {
        return None;
    }
    let first3 = missing.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
    let more = if missing.len() > 3 { ", ..." } else { "" };
    Some(if missing.len() == 1 {
        format!("the split archive is missing {}", missing[0])
    } else {
        format!("the split archive is missing {} parts ({first3}{more})", missing.len())
    })
}

/// The version in a release name: "Game.v1.2.3-GOG" -> "1.2.3", "Game Build 12345" -> "Build 12345".
pub fn release_version(name: &str) -> Option<String> {
    static V: LazyLock<Regex> =
        LazyLock::new(|| re(r"(?i)(?<![a-z0-9])v(?:ersion)?[ ._]?(\d+(?:[._]\d+){0,3}[a-z]?)(?![a-z0-9])"));
    static B: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(?<![a-z0-9])build[ ._]?(\d{3,})(?!\d)"));
    if let Ok(Some(m)) = V.captures(name) {
        return Some(m[1].replace('_', "."));
    }
    B.captures(name).ok().flatten().map(|m| format!("Build {}", &m[1]))
}

/// "The.Witcher.3.v4.04-GOG" -> "The Witcher 3 v4.04".
pub fn tidy_name(release: &str) -> String {
    static EXT: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(\.part\d+)?\.(zip|7z|rar|iso)(\.\d{3})?$"));
    let base = EXT.replace(release, "").into_owned();
    // Updates and DLC keep saying so, or they'd be taken for the full game once imported.
    let pkg = package_info(&base, None);
    if pkg.kind == PackageKind::Update {
        let versions = match (&pkg.from_version, &pkg.version) {
            (Some(from), to) => format!(
                "{} to {}",
                version_label(from),
                to.as_deref().map(version_label).unwrap_or_default()
            )
            .trim()
            .to_string(),
            (None, Some(v)) => version_label(v),
            (None, None) => String::new(),
        };
        return safe_folder_name(format!("{} Update {versions}", pkg.base_title).trim());
    }
    if pkg.kind == PackageKind::Dlc {
        return safe_folder_name(&package_title(&base));
    }
    let (query, _) = clean_title(&base);
    let label = match release_version(&base) {
        Some(v) if v.starts_with("Build") => format!("{query} {v}"),
        Some(v) => format!("{query} {}", version_label(&v)),
        None => query,
    };
    safe_folder_name(&label)
}

/// Why an archive file can't be a real one: empty, or not starting the way its kind always
/// does (a host's error page saved under the file's name). None when it looks fine.
pub fn archive_problem(file: &Path) -> Option<String> {
    archive_problem_as(file, &name_of(file))
}

/// [`archive_problem`] for a file still under a temporary name (`x.rar.part`), judged by `name`.
pub fn archive_problem_as(file: &Path, name: &str) -> Option<String> {
    let size = std::fs::metadata(file).map(|m| m.len()).unwrap_or(0);
    if size == 0 {
        return Some(format!("{name} is empty (0 bytes), so the download didn't finish"));
    }
    let lower = name.to_lowercase();
    let (sig, kind): (&[u8], &str) = if lower.ends_with(".rar") {
        (b"Rar!\x1a\x07", "RAR")
    } else if lower.ends_with(".7z") || lower.ends_with(".7z.001") {
        (&[0x37, 0x7a, 0xbc, 0xaf, 0x27, 0x1c], "7z")
    } else {
        return None;
    };
    let mut head = vec![0u8; sig.len()];
    let ok = std::fs::File::open(file)
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut head))
        .is_ok()
        && head == sig;
    (!ok).then(|| format!("{name} isn't a {kind} archive (the host probably sent an error page instead of the file)"))
}

/// A 7-Zip on the server, and whether it can unpack RAR.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SevenZip {
    pub path: PathBuf,
    pub rar: bool,
}

/// Whether a 7-Zip build has the RAR decoder ("7z i" lists Rar codecs).
fn can_unrar(bin: &Path) -> bool {
    let Ok(out) = Command::new(bin)
        .arg("i")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return false;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let codecs = text.split("Codecs:").nth(1).unwrap_or("");
    static RAR: LazyLock<Regex> = LazyLock::new(|| re(r"\bRar5?\b"));
    RAR.is_match(codecs).unwrap_or(false)
}

fn on_path(names: &[&str]) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        for n in names {
            for ext in ["", ".exe"] {
                let p = dir.join(format!("{n}{ext}"));
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    None
}

/// 7-Zip: `LOOTDEN_7Z_PATH` (or `GM_7Z_PATH`), then 7zz/7z on the PATH, then the Windows
/// install folder.
pub fn find_seven_zip() -> Option<SevenZip> {
    let own = std::env::var_os("LOOTDEN_7Z_PATH")
        .or_else(|| std::env::var_os("GM_7Z_PATH"))
        .map(PathBuf::from);
    let found = own
        .filter(|p| p.is_file())
        .or_else(|| on_path(&["7zz", "7z"]))
        .or_else(|| {
            let p = PathBuf::from(r"C:\Program Files\7-Zip\7z.exe");
            (cfg!(windows) && p.is_file()).then_some(p)
        })?;
    let rar = can_unrar(&found);
    Some(SevenZip { path: found, rar })
}

/// innoextract, which unpacks Inno Setup installers without running them.
pub fn find_innoextract() -> Option<PathBuf> {
    if let Some(own) = std::env::var_os("LOOTDEN_INNOEXTRACT_PATH").or_else(|| std::env::var_os("GM_INNOEXTRACT_PATH"))
    {
        let p = PathBuf::from(own);
        return p.is_file().then_some(p);
    }
    on_path(&["innoextract"])
}

/// Runs 7-Zip; reports its "-bsp1" percentages.
fn run_7z(bin: &Path, args: &[&str], cwd: Option<&Path>, on_percent: &dyn Fn(u32)) -> Result<(), String> {
    use std::io::Read;
    let mut cmd = Command::new(bin);
    cmd.args(args.iter().filter(|a| **a != "-bd"))
        .arg("-bsp1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(d) = cwd {
        cmd.current_dir(d);
    }
    let mut child = cmd.spawn().map_err(|e| format!("7-Zip couldn't start: {e}"))?;
    let mut out = child.stdout.take().expect("piped");
    let mut err_pipe = child.stderr.take().expect("piped");
    let err_thread = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = err_pipe.read_to_string(&mut s);
        s
    });
    let mut buf = [0u8; 4096];
    while let Ok(n) = out.read(&mut buf) {
        if n == 0 {
            break;
        }
        let chunk = String::from_utf8_lossy(&buf[..n]);
        let mut last = None;
        for (i, _) in chunk.match_indices('%') {
            let digits: String = chunk[..i]
                .chars()
                .rev()
                .take_while(|c| c.is_ascii_digit())
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            if let Ok(v) = digits.parse::<u32>() {
                last = Some(v.min(100));
            }
        }
        if let Some(v) = last {
            on_percent(v);
        }
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    let err = err_thread.join().unwrap_or_default();
    if status.success() {
        Ok(())
    } else {
        let tail: String = err.trim().chars().take(300).collect();
        Err(format!(
            "7-Zip exited with code {}: {tail}",
            status.code().unwrap_or(-1)
        ))
    }
}

/// Runs a command-line tool, failing with the end of its error output.
fn run_tool(bin: &Path, args: &[&str]) -> Result<(), String> {
    let out = Command::new(bin)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        return Ok(());
    }
    let err = String::from_utf8_lossy(&out.stderr);
    let t = err.trim();
    let tail: String = t
        .chars()
        .rev()
        .take(300)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    Err(format!(
        "{} exited with code {}: {tail}",
        name_of(bin),
        out.status.code().unwrap_or(-1)
    ))
}

fn size_of(list: &[Entry]) -> u64 {
    list.iter()
        .map(|f| std::fs::metadata(&f.path).map(|m| m.len()).unwrap_or(0))
        .sum()
}

fn setup_kind(root: &Path) -> Option<SetupKind> {
    let paths: Vec<String> = files(root).iter().map(|f| rel(root, &f.path)).collect();
    setup_kind_of(&paths)
}

/// Installs an installer game on the server: unpacks its Inno Setup installer into `out` and
/// answers the folder holding the game (Inno's {app}). None, leaving everything as it was,
/// when it isn't an Inno Setup installer or nothing playable came out.
pub fn unpack_installer(root: &Path, out: &Path, bin: &Path, progress: ProgressFn) -> Option<PathBuf> {
    let all = files(root);
    // Repacks (FitGirl, DODI) are Inno Setup outside, but the game is in their own parts.
    if all.iter().any(|f| REPACK_DATA.is_match(&f.name).unwrap_or(false)) {
        return None;
    }
    static SETUP: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^setup[^/\\]*\.exe$"));
    let setup = all
        .iter()
        .filter(|f| f.depth <= 1 && SETUP.is_match(&f.name).unwrap_or(false))
        .min_by_key(|f| (f.depth, f.name.len()))?;
    let _ = std::fs::remove_dir_all(out);
    progress(ImportProgress {
        stage: "installing",
        percent: None,
    });
    let out_s = out.to_string_lossy().into_owned();
    let setup_s = setup.path.to_string_lossy().into_owned();
    if run_tool(bin, &["--silent", "--exclude-temp", "--output-dir", &out_s, &setup_s]).is_err() {
        let _ = std::fs::remove_dir_all(out);
        return None;
    }
    let app = out.join("app");
    let installed = if app.is_dir() { files(&app) } else { Vec::new() };
    let playable = installed.iter().any(|f| f.name.to_lowercase().ends_with(".exe")) && setup_kind(&app).is_none();
    // Much smaller than the installer means innoextract only got the setup's own files.
    let too_small = playable && size_of(&installed) * 2 < size_of(&all);
    if !playable || too_small {
        let _ = std::fs::remove_dir_all(out);
        return None;
    }
    Some(app)
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct TidyReport {
    pub target: PathBuf,
    pub removed: Vec<String>,
    pub extracted: Vec<String>,
    pub warnings: Vec<String>,
}

fn remove_all(p: &Path) -> std::io::Result<()> {
    match std::fs::metadata(p) {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(p),
        Ok(_) => std::fs::remove_file(p),
        Err(_) => Ok(()),
    }
}

/// `rm -rf` with a few retries, for shares that are slow to let go (Node's maxRetries).
pub fn remove_retry(p: &Path) -> std::io::Result<()> {
    let mut last = Ok(());
    for i in 0..5 {
        last = remove_all(p);
        if last.is_ok() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(100 * (i + 1)));
    }
    last
}

/// Cleans a finished download sitting in `staging` (a folder only this import uses):
/// unpacks nested archives, deletes junk, unwraps a lone top folder, then zips it as
/// "<Title> v<version>.zip" in the games folder or renames the folder to that.
pub fn tidy_download(
    staging: &Path,
    release: &str,
    games_dir: &Path,
    opts: &TidyOptions,
    seven: Option<&SevenZip>,
    progress: ProgressFn,
    innoextract: Option<&Path>,
) -> Result<TidyReport, String> {
    let mut report = TidyReport::default();
    if let Some(why) = incomplete_download(staging) {
        return Err(format!(
            "The download isn't complete: {why}. Nothing was added to the library; let it finish (or download the missing parts) and import it again"
        ));
    }
    // A broken archive would be imported as a game nobody can unpack, so stop here instead.
    let paths = |d: &Path| -> Vec<String> { files(d).iter().map(|f| f.path.to_string_lossy().into_owned()).collect() };
    for set in group_archive_sets(&paths(staging)) {
        for v in &set.volumes {
            if let Some(p) = archive_problem(Path::new(v)) {
                return Err(format!("{p}. Nothing was added to the library; download it again"));
            }
        }
    }

    if opts.extract {
        if seven.is_none() {
            report
                .warnings
                .push("7-Zip isn't installed on the server, so archives were left packed".into());
        }
        // Three rounds covers archive-in-archive releases without looping forever on a bad one.
        for round in 0..3 {
            let Some(sz) = seven else { break };
            let sets = group_archive_sets(&paths(staging));
            if sets.is_empty() {
                break;
            }
            let mut moved = false;
            let total = sets.len();
            for (i, set) in sets.iter().enumerate() {
                let first = Path::new(&set.first);
                if set.kind == lootden_shared::ArchiveKind::Rar && !sz.rar {
                    report
                        .warnings
                        .push(format!("{}: RAR needs full 7-Zip on the server", name_of(first)));
                    continue;
                }
                progress(ImportProgress {
                    stage: "unpacking",
                    percent: Some((i * 100 / total) as u32),
                });
                let out_dir = format!("-o{}", first.parent().unwrap_or(staging).display());
                let r = run_7z(
                    &sz.path,
                    &["x", &set.first, &out_dir, "-y", "-bd", "-pgm-no-password"],
                    None,
                    &|n| {
                        progress(ImportProgress {
                            stage: "unpacking",
                            percent: Some(((i as f64 + n as f64 / 100.0) / total as f64 * 100.0) as u32),
                        })
                    },
                );
                match r {
                    Ok(()) => {
                        for v in &set.volumes {
                            let _ = std::fs::remove_file(v);
                        }
                        report.extracted.push(rel(staging, first));
                        moved = true;
                    }
                    // The release itself not unpacking means it's damaged or passworded; archives
                    // found inside it later can be the game's own data, so those only warn.
                    Err(e) if round == 0 => {
                        return Err(format!(
                            "{} couldn't be unpacked, so nothing was added to the library: {e}",
                            name_of(first)
                        ));
                    }
                    Err(e) => report.warnings.push(format!("{}: {e}", name_of(first))),
                }
            }
            if !moved {
                break;
            }
        }
    }

    if opts.strip_junk {
        progress(ImportProgress {
            stage: "cleaning",
            percent: None,
        });
        // Deepest first, so removing a junk folder never trips over its children.
        let mut all = walk(staging).unwrap_or_default();
        all.sort_by_key(|e| std::cmp::Reverse(e.depth));
        for f in all {
            if is_junk(&f.name, f.depth) {
                let _ = remove_all(&f.path);
                report.removed.push(rel(staging, &f.path));
            }
        }
    }

    // A release that is one folder ("Game/") gets its contents moved up a level (one level only).
    let mut root = staging.to_path_buf();
    let top: Vec<_> = std::fs::read_dir(staging)
        .map_err(|e| e.to_string())?
        .flatten()
        .collect();
    if top.len() == 1 && top[0].file_type().map(|t| t.is_dir()).unwrap_or(false) {
        root = top[0].path();
    }
    if std::fs::read_dir(&root).map_err(|e| e.to_string())?.next().is_none() {
        return Err("Nothing left after cleaning up the download".into());
    }

    // An installer is installed here instead of on every PC.
    let installed_to = PathBuf::from(format!("{}.installed", staging.display()));
    if opts.installers != Some(false) && setup_kind(&root) == Some(SetupKind::Installer) {
        match innoextract {
            None => report.warnings.push("innoextract isn't installed on the server, so the installer is kept for a PC to run".into()),
            Some(bin) => match unpack_installer(&root, &installed_to, bin, progress) {
                Some(app) => {
                    let r = rel(staging, &root);
                    report.extracted.push(format!("{} (installer)", if r.is_empty() { "." } else { &r }));
                    root = app;
                }
                None => report.warnings.push(
                    "The installer isn't one the server can unpack (only Inno Setup ones like GOG's, not repacks like FitGirl's), so a PC runs it".into(),
                ),
            },
        }
    }
    let cleanup = |report: &mut TidyReport| {
        for dir in [staging.to_path_buf(), installed_to.clone()] {
            if let Err(e) = remove_retry(&dir) {
                report
                    .warnings
                    .push(format!("Couldn't remove the temporary folder {}: {e}", name_of(&dir)));
            }
        }
    };

    let name = tidy_name(release);
    // An archive the server couldn't unpack stays loose, so the PC unpacks it on install.
    let packed = group_archive_sets(&paths(&root));
    let zip = opts.repack == "zip";
    if !packed.is_empty() && zip {
        let names: Vec<String> = packed.iter().map(|s| name_of(Path::new(&s.first))).collect();
        report.warnings.push(format!(
            "Kept as a folder: {} couldn't be unpacked on the server, so the PC unpacks it",
            names.join(", ")
        ));
    }
    // Disc images and installers get set up once on a PC, so keep them loose.
    let needs_setup = setup_kind(&root).is_some();
    if needs_setup && zip {
        report
            .warnings
            .push("Kept as a folder: it's a disc image or installer to set up with the app first".into());
    }
    match seven.filter(|_| zip && !needs_setup && packed.is_empty()) {
        Some(sz) => {
            let target = games_dir.join(format!("{name}.zip"));
            if target.exists() {
                return Err(format!("{} already exists in the games folder", name_of(&target)));
            }
            let temp = games_dir.join(format!(".{name}.zip.importing"));
            let _ = std::fs::remove_file(&temp);
            progress(ImportProgress {
                stage: "zipping",
                percent: Some(0),
            });
            let temp_s = temp.to_string_lossy().into_owned();
            // -mx1: games barely compress, so favour speed.
            run_7z(
                &sz.path,
                &["a", "-tzip", "-mx1", "-bd", "-y", &temp_s, "*"],
                Some(&root),
                &|n| {
                    progress(ImportProgress {
                        stage: "zipping",
                        percent: Some(n),
                    })
                },
            )?;
            std::fs::rename(&temp, &target).map_err(|e| e.to_string())?;
            cleanup(&mut report);
            report.target = target;
        }
        None => {
            if zip && seven.is_none() {
                report
                    .warnings
                    .push("7-Zip isn't installed on the server, so the game was kept as a folder".into());
            }
            let target = games_dir.join(&name);
            if target.exists() {
                return Err(format!("{name} already exists in the games folder"));
            }
            std::fs::rename(&root, &target).map_err(|e| e.to_string())?;
            if root != staging {
                cleanup(&mut report);
            }
            report.target = target;
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spots_release_junk_but_keeps_game_files() {
        for junk in [
            "XXX-GAMES.COM.url",
            "Read Me.txt",
            "README.html",
            "_INSTALL TUTORIAL",
            "FUCKINGTORRENTS.COM.txt",
            "release.nfo",
            "game.sfv",
            "Thumbs.db",
            "Visit us.website",
        ] {
            assert!(is_junk(junk, 0), "{junk}");
        }
        for keep in ["game.bin", "setup.exe", "README", "data", "game.exe", "Engine.ini"] {
            assert!(!is_junk(keep, 0), "{keep}");
        }
        assert!(!is_junk("readme.txt", 3), "a readme deep inside the game stays");
        assert_eq!(
            tidy_name("The.Witcher.3.Wild.Hunt.v4.04-GOG"),
            "The Witcher 3 Wild Hunt v4.04"
        );
        assert_eq!(tidy_name("Hades_Build_123456.zip"), "Hades Build 123456");
        assert_eq!(tidy_name("Celeste [FitGirl Repack]"), "Celeste");
        assert_eq!(release_version("Game v1_2_3").as_deref(), Some("1.2.3"));
    }
}
