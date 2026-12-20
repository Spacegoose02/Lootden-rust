//! Drives games can be installed to, with free space (TS `drives.ts`).

use std::path::Path;

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Drive {
    /// Root path to install under, e.g. "D:\\" or "/mnt/games".
    pub path: String,
    pub label: String,
    pub free_bytes: u64,
    pub total_bytes: u64,
}

fn space(p: &Path) -> Option<(u64, u64)> {
    let total = fs4::total_space(p).ok().filter(|t| *t > 0)?;
    Some((fs4::available_space(p).ok()?, total))
}

/// Drives the person can install games to, with free space.
pub fn list_drives() -> Vec<Drive> {
    let mut drives = Vec::new();
    if cfg!(windows) {
        for letter in 'C'..='Z' {
            let root = format!("{letter}:\\");
            if let Some((free, total)) = space(Path::new(&root)) {
                drives.push(Drive {
                    path: root,
                    label: format!("{letter}:"),
                    free_bytes: free,
                    total_bytes: total,
                });
            }
        }
        return drives;
    }
    let mounts = std::fs::read_to_string("/proc/mounts").unwrap_or_else(|_| "/ / ext4 rw 0 0".into());
    const FS: [&str; 14] = [
        "ext2", "ext3", "ext4", "xfs", "btrfs", "f2fs", "ntfs", "ntfs3", "fuseblk", "exfat", "vfat", "zfs", "bcachefs",
        "overlay",
    ];
    let mut seen = std::collections::HashSet::new();
    for line in mounts.lines() {
        let mut parts = line.split(' ');
        let (_, mp, fs) = (parts.next(), parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        let mp = mp.replace("\\040", " ");
        // overlay is not in the TS list: only "/" in a container, so the root still shows.
        if !FS.contains(&fs) || (fs == "overlay" && mp != "/") {
            continue;
        }
        let wanted = mp == "/"
            || mp == "/home"
            || ["/mnt/", "/media/", "/run/media/", "/data/", "/games/"]
                .iter()
                .any(|p| format!("{mp}/").starts_with(p));
        if !wanted || !seen.insert(mp.clone()) {
            continue;
        }
        if let Some((free, total)) = space(Path::new(&mp)) {
            drives.push(Drive {
                path: mp.clone(),
                label: mp,
                free_bytes: free,
                total_bytes: total,
            });
        }
    }
    drives
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_at_least_the_root_drive_with_free_space() {
        let drives = list_drives();
        assert!(!drives.is_empty());
        assert!(drives.iter().all(|d| d.total_bytes > 0));
    }
}
