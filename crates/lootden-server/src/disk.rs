//! Free and total space on the disk that holds a folder.

use std::path::Path;

use lootden_shared::DiskSpace;

/// The disk's free and total bytes, or None when the system won't say.
pub fn space(dir: &Path) -> Option<DiskSpace> {
    Some(DiskSpace {
        free_bytes: fs4::available_space(dir).ok()?,
        total_bytes: fs4::total_space(dir).ok()?,
    })
}
