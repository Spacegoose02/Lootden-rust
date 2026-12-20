//! Unpacking with 7-Zip (TS `extractor.ts`).

use std::path::{Path, PathBuf};
use std::process::Stdio;

use lootden_shared::ArchiveKind;
use tokio::io::AsyncReadExt;

use super::{Error, Result, Signal, aborted};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SevenZip {
    pub path: PathBuf,
    /// 7za handles zip and 7z but not rar; a full 7-Zip install handles all three.
    pub supports_rar: bool,
}

fn is_executable(p: &Path) -> bool {
    let Ok(m) = std::fs::metadata(p) else { return false };
    #[cfg(unix)]
    let runnable = {
        use std::os::unix::fs::PermissionsExt;
        m.permissions().mode() & 0o111 != 0
    };
    #[cfg(not(unix))]
    let runnable = true;
    m.is_file() && runnable
}

/// A program on PATH (with .exe or .cmd on Windows).
pub fn on_path(name: &str) -> Option<PathBuf> {
    let exts: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ""] } else { &[""] };
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        for ext in exts {
            let c = dir.join(format!("{name}{ext}"));
            if is_executable(&c) {
                return Some(c);
            }
        }
    }
    None
}

/// Finds 7-Zip: the configured path, a normal install, PATH, then 7za beside this program.
pub fn find_seven_zip(configured: &str) -> Result<Option<SevenZip>> {
    if !configured.is_empty() {
        let p = PathBuf::from(configured);
        if !is_executable(&p) {
            return Err(Error::failed(format!(
                "7-Zip not found at configured path {configured}"
            )));
        }
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let supports_rar = !(name == "7za" || name == "7za.exe");
        return Ok(Some(SevenZip { path: p, supports_rar }));
    }
    if cfg!(windows) {
        let pf = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into());
        let pf86 = std::env::var("ProgramFiles(x86)").unwrap_or_else(|_| r"C:\Program Files (x86)".into());
        for base in [pf, pf86] {
            let c = Path::new(&base).join("7-Zip").join("7z.exe");
            if is_executable(&c) {
                return Ok(Some(SevenZip {
                    path: c,
                    supports_rar: true,
                }));
            }
        }
    }
    for name in ["7zz", "7z"] {
        if let Some(p) = on_path(name) {
            return Ok(Some(SevenZip {
                path: p,
                supports_rar: true,
            }));
        }
    }
    // Packaged releases ship 7za next to the executable.
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let beside = dir.join(if cfg!(windows) { "7za.exe" } else { "7za" });
        if is_executable(&beside) {
            return Ok(Some(SevenZip {
                path: beside,
                supports_rar: false,
            }));
        }
    }
    if let Some(p) = on_path("7za") {
        return Ok(Some(SevenZip {
            path: p,
            supports_rar: false,
        }));
    }
    Ok(None)
}

/// A command that shows no console window on Windows.
pub(crate) fn command(program: impl AsRef<std::ffi::OsStr>) -> tokio::process::Command {
    #[allow(unused_mut)]
    let mut c = tokio::process::Command::new(program);
    #[cfg(windows)]
    c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    c
}

/// Extracts an archive (first volume for split sets) into `out_dir`, overwriting existing files.
pub async fn extract_archive(
    seven_zip: &SevenZip,
    kind: ArchiveKind,
    archive: &Path,
    out_dir: &Path,
    signal: Option<&Signal>,
) -> Result<()> {
    if kind == ArchiveKind::Rar && !seven_zip.supports_rar {
        return Err(Error::failed(
            "RAR archives need a full 7-Zip install (7-zip.org on Windows, the 7zip or p7zip-full package on Linux).",
        ));
    }
    let mut out_arg = std::ffi::OsString::from("-o");
    out_arg.push(out_dir);
    // A dummy password makes encrypted archives fail fast instead of waiting on a prompt.
    let mut child = command(&seven_zip.path)
        .arg("x")
        .arg(archive)
        .arg(out_arg)
        .args(["-y", "-bd", "-pgm-no-password"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| Error::failed(format!("Could not start 7-Zip ({}): {e}", seven_zip.path.display())))?;
    let mut stderr = child.stderr.take();
    let read = async {
        let mut s = String::new();
        if let Some(e) = stderr.as_mut() {
            let _ = e.read_to_string(&mut s).await;
        }
        s
    };
    let (status, err) = tokio::select! {
        r = async { tokio::join!(child.wait(), read) } => r,
        r = aborted(signal) => {
            let _ = child.kill().await;
            return Err(Error::Aborted(r));
        }
    };
    let status = status?;
    if status.success() {
        return Ok(());
    }
    let name = archive
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let code = status.code().map(|c| c.to_string()).unwrap_or_else(|| "null".into());
    let details = if err.trim().is_empty() {
        "no details".to_string()
    } else {
        err.trim().to_string()
    };
    Err(Error::failed(format!(
        "7-Zip exited with code {code} on {name}: {details}"
    )))
}
