//! Installer and disc games: finding the setup program, its silent arguments, running it in
//! place, and zipping an installed folder (TS `prepare.ts`). Uploading a prepared game waits for
//! the server's `/api/games/:id/prepared` routes.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;

use lootden_shared::ArchiveKind;
use tokio::io::AsyncReadExt;

use super::extractor::{SevenZip, command, extract_archive};
use super::installed::{LEGACY_MANIFEST_NAME, MANIFEST_NAME};
use super::{Error, Result, Signal};

fn walk(dir: &Path, depth: u32, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let p = e.path();
        match e.file_type() {
            Ok(t) if t.is_dir() && depth > 0 => walk(&p, depth - 1, out),
            Ok(t) if t.is_file() => out.push(p),
            _ => {}
        }
    }
}

fn name_lower(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// The setup program of a disc or installer: autorun.inf's choice, else setup/install*.exe
/// nearest the top.
pub fn find_setup(dir: &Path) -> Option<PathBuf> {
    let mut files = Vec::new();
    walk(dir, 2, &mut files);
    if let Some(autorun) = files.iter().find(|f| name_lower(f) == "autorun.inf") {
        let text: String = std::fs::read(autorun)
            .unwrap_or_default()
            .iter()
            .map(|b| *b as char)
            .collect();
        let open = text.lines().find_map(|l| {
            let l = l.trim_start();
            let (k, v) = l.split_once('=')?;
            if !k.trim().eq_ignore_ascii_case("open") {
                return None;
            }
            let v = v.trim().trim_start_matches('"');
            let end = v.to_lowercase().find(".exe")? + 4;
            Some(v[..end].to_string())
        });
        if let Some(open) = open {
            let base = autorun.parent().unwrap_or(dir);
            let want = open.replace('\\', "/").to_lowercase();
            let hit = files.iter().find(|f| {
                f.strip_prefix(base)
                    .map(|r| r.to_string_lossy().replace('\\', "/").to_lowercase() == want)
                    .unwrap_or(false)
            });
            if let Some(h) = hit {
                return Some(h.clone());
            }
        }
    }
    let mut setups: Vec<&PathBuf> = files
        .iter()
        .filter(|f| {
            let n = name_lower(f);
            n.ends_with(".exe") && (n.starts_with("setup") || n.starts_with("install"))
        })
        .collect();
    setups.sort_by_key(|f| (f.components().count(), name_lower(f).len()));
    setups.first().map(|p| (*p).clone())
}

/// Silent-ish arguments that point common installer types at our folder.
pub fn installer_args(setup: &Path, target: &Path) -> Vec<String> {
    let mut head = Vec::new();
    if let Ok(f) = std::fs::File::open(setup) {
        use std::io::Read;
        let _ = f.take(4 * 1024 * 1024).read_to_end(&mut head);
    }
    let has = |s: &[u8]| head.windows(s.len()).any(|w| w == s);
    if has(b"Inno Setup") {
        return vec![format!("/DIR={}", target.display()), "/NOICONS".into()];
    }
    if has(b"Nullsoft") {
        return vec![format!("/D={}", target.display())];
    }
    vec![]
}

const ZIP_SKIP_ANYWHERE: &str = ".lootden-backup";

/// The files [`zip_folder`] takes from a folder: (bytes, files).
pub fn measure_folder(folder: &Path) -> (u64, u64) {
    fn go(dir: &Path, top: bool) -> (u64, u64) {
        let (mut bytes, mut files) = (0, 0);
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n == ZIP_SKIP_ANYWHERE || (top && (n == MANIFEST_NAME || n == LEGACY_MANIFEST_NAME)) {
                continue;
            }
            match e.file_type() {
                Ok(t) if t.is_dir() => {
                    let (b, f) = go(&e.path(), false);
                    bytes += b;
                    files += f;
                }
                Ok(t) if t.is_file() => {
                    bytes += e.metadata().map(|m| m.len()).unwrap_or(0);
                    files += 1;
                }
                _ => {}
            }
        }
        (bytes, files)
    }
    go(folder, true)
}

/// 7-Zip's progress (-bsp1): "  12% 345 + Data\\file.pak", redrawn in place with backspaces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SevenZipProgress {
    pub percent: u32,
    pub files: Option<u64>,
    pub current: Option<String>,
}

/// The latest progress in a chunk of 7-Zip's output, if any.
pub fn parse_seven_zip_progress(chunk: &str) -> Option<SevenZipProgress> {
    let mut found = None;
    for part in chunk.split(['\u{8}', '\r', '\n']) {
        let s = part.trim();
        let Some(pct_end) = s.find('%') else { continue };
        let digits = &s[..pct_end];
        if digits.is_empty() || digits.len() > 3 || !digits.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let rest = s[pct_end + 1..].trim();
        let (files, current) = if rest.is_empty() {
            (None, None)
        } else {
            let mut it = rest.splitn(2, char::is_whitespace);
            let first = it.next().unwrap_or("");
            match first.parse::<u64>() {
                Ok(n) => {
                    let after = it.next().unwrap_or("").trim_start();
                    let cur = ["+ ", "U ", "= "]
                        .iter()
                        .find_map(|p| after.strip_prefix(p))
                        .map(|c| c.trim().to_string());
                    if !after.is_empty() && cur.is_none() {
                        continue;
                    }
                    (Some(n), cur)
                }
                Err(_) => continue,
            }
        };
        found = Some(SevenZipProgress {
            percent: digits.parse::<u32>().unwrap_or(0).min(100),
            files,
            current,
        });
    }
    found
}

/// How far a zip has got.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipProgress {
    pub done: u64,
    pub total: u64,
    pub files: u64,
    pub total_files: u64,
    pub current: Option<String>,
}

/// Zips a folder's contents with 7-Zip (store-fast: games barely compress). LootDen's own files
/// stay out: update backups and the install manifest. Reports how far it has got (measured from
/// the folder, paced by 7-Zip's own percent).
pub async fn zip_folder(
    seven: &SevenZip,
    folder: &Path,
    zip: &Path,
    on_progress: Option<Arc<dyn Fn(ZipProgress) + Send + Sync>>,
    signal: Option<&Signal>,
) -> Result<()> {
    let (bytes, total_files) = if on_progress.is_some() {
        measure_folder(folder)
    } else {
        (0, 0)
    };
    if let Some(s) = signal {
        s.check()?;
    }
    let mut child = command(&seven.path)
        .arg("a")
        .args(["-tzip", "-mx1", "-bso0", "-bsp1", "-y"])
        .arg(zip)
        .arg("*")
        .arg(format!("-xr!{ZIP_SKIP_ANYWHERE}"))
        .arg(format!("-x!{MANIFEST_NAME}"))
        .arg(format!("-x!{LEGACY_MANIFEST_NAME}"))
        .current_dir(folder)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut out = child.stdout.take();
    let mut err_pipe = child.stderr.take();
    let progress = on_progress.clone();
    let read_out = async move {
        let (mut best, mut files) = (0u32, 0u64);
        let mut buf = [0u8; 4096];
        if let Some(o) = out.as_mut() {
            while let Ok(n) = o.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                let Some(p) = parse_seven_zip_progress(&String::from_utf8_lossy(&buf[..n])) else {
                    continue;
                };
                // 7-Zip's percent can step back a little; the bar shouldn't.
                best = best.max(p.percent);
                if let Some(f) = p.files {
                    files = files.max(f.min(total_files));
                }
                if let Some(cb) = &progress {
                    cb(ZipProgress {
                        done: (f64::from(best) / 100.0 * bytes as f64).round() as u64,
                        total: bytes,
                        files,
                        total_files,
                        current: p.current,
                    });
                }
            }
        }
    };
    let read_err = async move {
        let mut s = String::new();
        if let Some(e) = err_pipe.as_mut() {
            let _ = e.read_to_string(&mut s).await;
        }
        s
    };
    let (status, _, err) = tokio::select! {
        r = async { tokio::join!(child.wait(), read_out, read_err) } => r,
        _ = super::aborted(signal) => {
            let _ = child.kill().await;
            return Err(Error::failed("Cancelled"));
        }
    };
    let status = status?;
    if !status.success() {
        let code = status.code().map(|c| c.to_string()).unwrap_or_else(|| "null".into());
        return Err(Error::failed(format!("7-Zip exited with code {code}: {}", err.trim())));
    }
    if let Some(cb) = &on_progress {
        cb(ZipProgress {
            done: bytes,
            total: bytes,
            files: total_files,
            total_files,
            current: None,
        });
    }
    Ok(())
}

/// Runs a setup program and resolves when it closes.
pub type RunInstaller = Arc<
    dyn Fn(PathBuf, PathBuf, Vec<String>) -> std::pin::Pin<Box<dyn Future<Output = Result<()>> + Send>> + Send + Sync,
>;

use std::future::Future;

async fn powershell(script: &str) -> Result<String> {
    let out = command("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .stdin(Stdio::null())
        .output()
        .await?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        let e = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(Error::failed(if e.is_empty() {
            format!("PowerShell exited with {:?}", out.status.code())
        } else {
            e
        }))
    }
}

fn ps_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Mounts an ISO with Windows' built-in support and answers its drive root, like "E:\\".
async fn mount_iso(iso: &Path) -> Result<PathBuf> {
    let letter = powershell(&format!(
        "(Mount-DiskImage -ImagePath {} -PassThru | Get-Volume).DriveLetter",
        ps_quote(&iso.to_string_lossy())
    ))
    .await?;
    if letter.len() != 1 || !letter.as_bytes()[0].is_ascii_alphabetic() {
        return Err(Error::failed(format!(
            "Windows mounted {} but gave no drive letter",
            iso.file_name().unwrap_or_default().to_string_lossy()
        )));
    }
    Ok(PathBuf::from(format!("{letter}:\\")))
}

async fn dismount_iso(iso: &Path) {
    let _ = powershell(&format!(
        "Dismount-DiskImage -ImagePath {} | Out-Null",
        ps_quote(&iso.to_string_lossy())
    ))
    .await;
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let target = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_dir(&e.path(), &target)?;
        } else {
            std::fs::copy(e.path(), target)?;
        }
    }
    Ok(())
}

/// What [`run_local_setup`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalSetup {
    Installed,
    Copied,
}

/// Runs the setup program of a downloaded disc or installer game in place, installing into
/// `target`. On Windows ISOs are mounted for the run; elsewhere they're unpacked with 7-Zip.
/// Resolves when the installer closes, or once a disc with no setup program but a game on it
/// has been copied into `target`.
pub async fn run_local_setup(
    dir: &Path,
    target: &Path,
    seven: &SevenZip,
    run_installer: RunInstaller,
    on_step: &(dyn Fn(&str) + Send + Sync),
) -> Result<LocalSetup> {
    let mut media = dir.to_path_buf();
    let mut mounted: Vec<PathBuf> = Vec::new();
    let result = async {
        let mut files = Vec::new();
        walk(dir, 2, &mut files);
        let mut images: Vec<PathBuf> = files.into_iter().filter(|f| name_lower(f).ends_with(".iso")).collect();
        images.sort();
        let from_image = !images.is_empty();
        if let Some(iso) = images.first() {
            let name = iso.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if cfg!(windows) {
                on_step(&format!("Mounting {name}"));
                media = mount_iso(iso).await?;
                mounted.push(iso.clone());
            } else {
                on_step(&format!("Unpacking {name}"));
                media = dir.join(".disc");
                extract_archive(seven, ArchiveKind::Zip, iso, &media, None).await?;
            }
        }
        let Some(setup) = find_setup(&media) else {
            // Some images hold the game ready to play, with nothing to install: copy it out.
            let mut all = Vec::new();
            walk(&media, 3, &mut all);
            if from_image && all.iter().any(|f| name_lower(f).ends_with(".exe")) {
                on_step("No setup program on the disc, but the game is on it. Copying it out.");
                copy_dir(&media, target)?;
                if !cfg!(windows) {
                    let _ = std::fs::remove_dir_all(&media);
                }
                return Ok(LocalSetup::Copied);
            }
            return Err(Error::failed(format!(
                "No setup program found in {}. If the game is already installed, use Already installed to pick its folder and program.",
                media.display()
            )));
        };
        std::fs::create_dir_all(target)?;
        on_step("Running the installer. Finish it, then come back here.");
        let args = installer_args(&setup, target);
        run_installer(setup, target.to_path_buf(), args).await?;
        Ok(LocalSetup::Installed)
    }
    .await;
    for iso in &mounted {
        dismount_iso(iso).await;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_setup_program_preferring_autorun_inf() {
        let work = tempfile::tempdir().unwrap();
        let disc = work.path().join("disc");
        std::fs::create_dir_all(disc.join("Bin")).unwrap();
        std::fs::write(disc.join("Bin/Launch.exe"), "x").unwrap();
        std::fs::write(disc.join("setup.exe"), "x").unwrap();
        assert_eq!(find_setup(&disc), Some(disc.join("setup.exe")));
        std::fs::write(
            disc.join("AUTORUN.INF"),
            "[autorun]\r\nopen=Bin\\Launch.exe\r\nicon=x.ico\r\n",
        )
        .unwrap();
        assert_eq!(find_setup(&disc), Some(disc.join("Bin").join("Launch.exe")));
    }

    #[test]
    fn knows_inno_and_nullsoft_installers() {
        let work = tempfile::tempdir().unwrap();
        let inno = work.path().join("inno.exe");
        std::fs::write(&inno, b"MZ....Inno Setup Setup Data").unwrap();
        let target = work.path().join("Game");
        assert_eq!(
            installer_args(&inno, &target),
            [format!("/DIR={}", target.display()), "/NOICONS".into()]
        );
        let nsis = work.path().join("nsis.exe");
        std::fs::write(&nsis, b"MZ Nullsoft Install System").unwrap();
        assert_eq!(installer_args(&nsis, &target), [format!("/D={}", target.display())]);
        assert!(installer_args(&work.path().join("missing.exe"), &target).is_empty());
    }

    #[test]
    fn reads_7zips_in_place_progress_lines() {
        let b = "\u{8}".repeat(12);
        assert_eq!(
            parse_seven_zip_progress(&format!("  0M Scan{b}  0%{b} 12% 4 + Data\\f4.bin{b}")),
            Some(SevenZipProgress {
                percent: 12,
                files: Some(4),
                current: Some("Data\\f4.bin".into())
            })
        );
        assert_eq!(
            parse_seven_zip_progress(" 75%"),
            Some(SevenZipProgress {
                percent: 75,
                files: None,
                current: None
            })
        );
        assert_eq!(parse_seven_zip_progress("Everything is Ok"), None);
    }

    #[tokio::test]
    async fn reports_zipping_progress_leaving_lootdens_own_files_out() {
        let Some(seven) = super::super::extractor::find_seven_zip("").unwrap() else {
            return;
        };
        let work = tempfile::tempdir().unwrap();
        let game = work.path().join("game");
        std::fs::create_dir_all(game.join("data/.lootden-backup")).unwrap();
        for i in 0..4u8 {
            std::fs::write(game.join(format!("data/pak{i}.bin")), vec![i; 2 * 1024 * 1024]).unwrap();
        }
        std::fs::write(game.join("game.exe"), "MZ").unwrap();
        std::fs::write(game.join("data/.lootden-backup/old.bin"), "backup").unwrap();
        std::fs::write(game.join(MANIFEST_NAME), "{}").unwrap();
        let size = measure_folder(&game);
        assert_eq!(size, (8 * 1024 * 1024 + 2, 5));
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let s = seen.clone();
        let zip = work.path().join("out.zip");
        zip_folder(
            &seven,
            &game,
            &zip,
            Some(Arc::new(move |p| s.lock().unwrap().push(p))),
            None,
        )
        .await
        .unwrap();
        assert!(std::fs::metadata(&zip).unwrap().len() > 0);
        {
            let seen = seen.lock().unwrap();
            let end = seen.last().unwrap();
            assert_eq!(
                (end.done, end.total, end.files, end.total_files),
                (size.0, size.0, 5, 5)
            );
            assert!(seen.windows(2).all(|w| w[1].done >= w[0].done), "never goes backwards");
        }

        // Stops when cancelled.
        let stop = Signal::new();
        stop.abort(super::super::Abort::Stopped);
        assert!(
            zip_folder(&seven, &game, &work.path().join("never.zip"), None, Some(&stop))
                .await
                .is_err()
        );
    }
}
