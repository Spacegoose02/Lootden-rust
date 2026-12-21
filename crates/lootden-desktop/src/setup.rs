//! Installing the app on this PC without an installer toolkit: the setup program is the app
//! itself. Run as `LootDen-native-<version>-windows-x64-setup.exe` (or with `--install`), it
//! copies itself to `%LOCALAPPDATA%\Programs\LootDen Native`, adds a Start menu shortcut, an
//! entry under Settings, Apps (whose Uninstall runs `--uninstall`), and the `lootden://` link
//! handler, all for this Windows user only (no administrator prompt). Linux gets the same in
//! `~/.local`: the program, a .desktop file and the `x-scheme-handler/lootden` link handler.
//!
//! `LOOTDEN_APP_ID` and `LOOTDEN_SCHEME` change the names, so a test copy never touches a real
//! install (or the TypeScript app's `lootden://` handler).

use std::path::{Path, PathBuf};

/// What this copy registers itself as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Names {
    /// The folder, registry key and Run value name.
    pub id: String,
    /// What Windows shows (Start menu, Settings, Apps).
    pub display: String,
    /// Link schemes handled: lootden://, and gamemanager:// from before the rename.
    pub schemes: Vec<String>,
}

pub fn names() -> Names {
    let id = std::env::var("LOOTDEN_APP_ID")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "LootDen Native".into());
    let schemes = match std::env::var("LOOTDEN_SCHEME").ok().filter(|s| !s.trim().is_empty()) {
        Some(s) => vec![s],
        None => vec!["lootden".into(), "gamemanager".into()],
    };
    Names {
        display: if id == "LootDen Native" {
            "LootDen".into()
        } else {
            id.clone()
        },
        id,
        schemes,
    }
}

/// Where the app installs itself.
pub fn install_dir(names: &Names) -> Option<PathBuf> {
    if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Programs").join(&names.id))
    } else {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("lib").join(slug(&names.id)))
    }
}

/// The installed program.
pub fn installed_exe(names: &Names) -> Option<PathBuf> {
    install_dir(names).map(|d| {
        d.join(if cfg!(windows) {
            "LootDen.exe"
        } else {
            "lootden-desktop"
        })
    })
}

/// Whether this process runs from the installed copy (so start-up and updates apply to it).
pub fn running_installed(names: &Names) -> bool {
    let (Ok(me), Some(inst)) = (std::env::current_exe(), installed_exe(names)) else {
        return false;
    };
    same_path(&me, &inst)
}

/// Whether this program was started as the setup program (by its file name).
pub fn is_setup_program() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()))
        .is_some_and(|n| n.contains("setup"))
}

fn slug(s: &str) -> String {
    s.to_lowercase().replace(' ', "-")
}

fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        std::fs::canonicalize(p)
            .unwrap_or_else(|_| p.to_path_buf())
            .to_string_lossy()
            .to_lowercase()
    };
    norm(a) == norm(b)
}

/// Copies this program into place and registers it. Answers the installed program.
pub fn install(names: &Names) -> std::io::Result<PathBuf> {
    let me = std::env::current_exe()?;
    let exe = installed_exe(names).ok_or_else(|| std::io::Error::other("no install folder"))?;
    if let Some(dir) = exe.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if !same_path(&me, &exe) {
        // A running copy is locked on Windows: move it aside first (it's deleted next start).
        if exe.exists() && std::fs::copy(&me, &exe).is_err() {
            let old = exe.with_extension("old");
            let _ = std::fs::remove_file(&old);
            std::fs::rename(&exe, &old)?;
            std::fs::copy(&me, &exe)?;
        } else if !exe.exists() {
            std::fs::copy(&me, &exe)?;
        }
    }
    platform::register(names, &exe)?;
    Ok(exe)
}

/// Removes the registrations, the shortcut and (once this process has exited) the folder.
pub fn uninstall(names: &Names) -> std::io::Result<()> {
    platform::unregister(names)?;
    if let Some(dir) = install_dir(names) {
        platform::remove_folder_later(&dir);
    }
    Ok(())
}

/// Deletes what an update or reinstall left beside the program.
pub fn tidy(names: &Names) {
    if let Some(exe) = installed_exe(names) {
        let _ = std::fs::remove_file(exe.with_extension("old"));
    }
}

pub fn set_start_with_windows(names: &Names, on: bool) -> std::io::Result<()> {
    let exe = installed_exe(names).ok_or_else(|| std::io::Error::other("no install folder"))?;
    platform::set_run_at_login(names, &exe, on)
}

pub fn starts_with_windows(names: &Names) -> bool {
    platform::runs_at_login(names)
}

#[cfg(windows)]
mod platform {
    use super::Names;
    use std::path::Path;
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

    fn uninstall_key(names: &Names) -> String {
        format!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{}", names.id)
    }

    fn shortcut(names: &Names) -> Option<std::path::PathBuf> {
        std::env::var_os("APPDATA").map(|d| {
            std::path::PathBuf::from(d)
                .join(r"Microsoft\Windows\Start Menu\Programs")
                .join(format!("{}.lnk", names.display))
        })
    }

    pub fn register(names: &Names, exe: &Path) -> std::io::Result<()> {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let exe_s = exe.to_string_lossy().into_owned();
        for scheme in &names.schemes {
            let (key, _) = hkcu.create_subkey(format!(r"Software\Classes\{scheme}"))?;
            key.set_value("", &format!("URL:{} link", names.display))?;
            key.set_value("URL Protocol", &"")?;
            let (icon, _) = key.create_subkey("DefaultIcon")?;
            icon.set_value("", &format!("\"{exe_s}\",0"))?;
            let (cmd, _) = key.create_subkey(r"shell\open\command")?;
            cmd.set_value("", &format!("\"{exe_s}\" \"%1\""))?;
        }
        let (u, _) = hkcu.create_subkey(uninstall_key(names))?;
        u.set_value("DisplayName", &names.display)?;
        u.set_value("DisplayVersion", &env!("CARGO_PKG_VERSION"))?;
        u.set_value("Publisher", &"LootDen")?;
        u.set_value("DisplayIcon", &exe_s)?;
        u.set_value(
            "InstallLocation",
            &exe.parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
        )?;
        u.set_value("UninstallString", &format!("\"{exe_s}\" --uninstall"))?;
        u.set_value("NoModify", &1u32)?;
        u.set_value("NoRepair", &1u32)?;
        if let Some(lnk) = shortcut(names) {
            if let Some(dir) = lnk.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let link = mslnk::ShellLink::new(exe).map_err(std::io::Error::other)?;
            link.create_lnk(&lnk).map_err(std::io::Error::other)?;
        }
        Ok(())
    }

    pub fn unregister(names: &Names) -> std::io::Result<()> {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        for scheme in &names.schemes {
            // Only our own handler: another app may have taken the scheme since.
            let ours = hkcu
                .open_subkey(format!(r"Software\Classes\{scheme}\shell\open\command"))
                .and_then(|k| k.get_value::<String, _>(""))
                .is_ok_and(|cmd| super::installed_exe(names).is_some_and(|e| cmd.contains(&*e.to_string_lossy())));
            if ours {
                let _ = hkcu.delete_subkey_all(format!(r"Software\Classes\{scheme}"));
            }
        }
        let _ = hkcu.delete_subkey_all(uninstall_key(names));
        if let Ok(run) = hkcu.open_subkey_with_flags(RUN, winreg::enums::KEY_SET_VALUE) {
            let _ = run.delete_value(&names.id);
        }
        if let Some(lnk) = shortcut(names) {
            let _ = std::fs::remove_file(lnk);
        }
        Ok(())
    }

    pub fn remove_folder_later(dir: &Path) {
        // The running program can't delete its own folder: a hidden cmd waits for it to exit. (ping,
        // not timeout: timeout refuses to run without a console to read from.)
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("cmd")
            .args(["/C", "ping", "-n", "4", "127.0.0.1", ">NUL", "&", "rmdir", "/S", "/Q"])
            .arg(dir)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }

    pub fn set_run_at_login(names: &Names, exe: &Path, on: bool) -> std::io::Result<()> {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let (run, _) = hkcu.create_subkey(RUN)?;
        if on {
            run.set_value(&names.id, &format!("\"{}\" --background", exe.to_string_lossy()))
        } else {
            match run.delete_value(&names.id) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        }
    }

    pub fn runs_at_login(names: &Names) -> bool {
        RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(RUN)
            .and_then(|k| k.get_value::<String, _>(&names.id))
            .is_ok()
    }
}

#[cfg(not(windows))]
mod platform {
    use super::{Names, slug};
    use std::path::{Path, PathBuf};

    fn home() -> PathBuf {
        std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
    }

    fn desktop_file(names: &Names) -> PathBuf {
        home()
            .join(".local/share/applications")
            .join(format!("{}.desktop", slug(&names.id)))
    }

    fn autostart_file(names: &Names) -> PathBuf {
        home()
            .join(".config/autostart")
            .join(format!("{}.desktop", slug(&names.id)))
    }

    fn entry(names: &Names, exe: &Path, extra: &str) -> String {
        let mimes: String = names.schemes.iter().map(|s| format!("x-scheme-handler/{s};")).collect();
        format!(
            "[Desktop Entry]\nType=Application\nName={}\nExec=\"{}\"{extra} %u\nTerminal=false\nCategories=Game;\nMimeType={mimes}\n",
            names.display,
            exe.to_string_lossy()
        )
    }

    pub fn register(names: &Names, exe: &Path) -> std::io::Result<()> {
        let file = desktop_file(names);
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&file, entry(names, exe, ""))?;
        let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
        for s in &names.schemes {
            let _ = std::process::Command::new("xdg-mime")
                .args(["default", &name, &format!("x-scheme-handler/{s}")])
                .status();
        }
        Ok(())
    }

    pub fn unregister(names: &Names) -> std::io::Result<()> {
        let _ = std::fs::remove_file(desktop_file(names));
        let _ = std::fs::remove_file(autostart_file(names));
        Ok(())
    }

    pub fn remove_folder_later(dir: &Path) {
        // Linux lets a running program delete its own file.
        let _ = std::fs::remove_dir_all(dir);
    }

    pub fn set_run_at_login(names: &Names, exe: &Path, on: bool) -> std::io::Result<()> {
        let file = autostart_file(names);
        if on {
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(file, entry(names, exe, " --background"))
        } else {
            match std::fs::remove_file(file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        }
    }

    pub fn runs_at_login(names: &Names) -> bool {
        autostart_file(names).exists()
    }
}

/// A link the app was opened with, or handed by a second copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    /// lootden://install/<id>: the game's page, installing it.
    Install(String),
    /// lootden://play/<id>: start an installed game (Sunshine streaming uses these).
    Play(String),
    /// lootden://game/<id> (and anything else with an id): the game's page.
    Game(String),
    /// lootden://auth?code=...: a single sign-on finished in the browser.
    Auth(String),
}

/// Reads `lootden://install/<id>` and friends (and `gamemanager://` from before the rename).
pub fn parse_link(s: &str, schemes: &[String]) -> Option<Link> {
    let rest = schemes
        .iter()
        .chain(["lootden".to_string(), "gamemanager".to_string()].iter())
        .find_map(|scheme| s.strip_prefix(&format!("{scheme}://")))?;
    if let Some(q) = rest.strip_prefix("auth") {
        let code: String = q
            .trim_start_matches('/')
            .trim_start_matches('?')
            .split('&')
            .find_map(|kv| kv.strip_prefix("code="))?
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        return (!code.is_empty()).then_some(Link::Auth(code));
    }
    let mut parts = rest.trim_end_matches('/').splitn(2, '/');
    let what = parts.next()?;
    let id: String = parts
        .next()?
        .split(['?', '#', '/'])
        .next()?
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if id.is_empty() {
        return None;
    }
    Some(match what {
        "install" => Link::Install(id),
        "play" => Link::Play(id),
        _ => Link::Game(id),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s() -> Vec<String> {
        vec!["lootden".into(), "gamemanager".into()]
    }

    #[test]
    fn reads_links() {
        assert_eq!(
            parse_link("lootden://install/3bf6c2ab2f0d", &s()),
            Some(Link::Install("3bf6c2ab2f0d".into()))
        );
        assert_eq!(
            parse_link("lootden://play/abc-1/", &s()),
            Some(Link::Play("abc-1".into()))
        );
        assert_eq!(
            parse_link("gamemanager://install/x1?from=web", &s()),
            Some(Link::Install("x1".into()))
        );
        assert_eq!(parse_link("lootden://game/x1", &s()), Some(Link::Game("x1".into())));
        assert_eq!(parse_link("lootden://install/", &s()), None);
        assert_eq!(
            parse_link("lootden://auth?code=ab-1_c", &s()),
            Some(Link::Auth("ab-1_c".into()))
        );
        assert_eq!(
            parse_link("lootden://auth/?code=x&y=1", &s()),
            Some(Link::Auth("x".into()))
        );
        assert_eq!(parse_link("lootden://auth?code=", &s()), None);
        assert_eq!(parse_link("https://install/x", &s()), None);
        // Anything outside an id's characters is dropped, so a link can't smuggle a path.
        assert_eq!(
            parse_link("lootden://install/..%2F..", &s()),
            Some(Link::Install("2F".into()))
        );
        assert_eq!(
            parse_link("lootden-dev://play/z", &["lootden-dev".into()]),
            Some(Link::Play("z".into()))
        );
    }

    #[test]
    fn names_follow_the_environment() {
        // Not set in tests: the real names.
        if std::env::var_os("LOOTDEN_APP_ID").is_none() && std::env::var_os("LOOTDEN_SCHEME").is_none() {
            let n = names();
            assert_eq!(n.id, "LootDen Native");
            assert_eq!(n.display, "LootDen");
            assert_eq!(n.schemes, ["lootden", "gamemanager"]);
        }
    }
}
