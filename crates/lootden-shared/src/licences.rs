//! PS3 licence files (.rap), from `packages/shared/src/licences.ts`.

use std::sync::LazyLock;

use fancy_regex::Regex;
use serde::{Deserialize, Serialize};

/// A licence an admin uploaded for one game, for every player's emulator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameLicence {
    pub name: String,
    pub content_id: String,
    pub size: u64,
    pub uploaded_at: String,
}

/// A RAP is exactly this many bytes: one encrypted 128-bit key.
pub const RAP_BYTES: usize = 16;

/// Platforms whose games can carry licence files.
pub const LICENCE_PLATFORMS: &[&str] = &["ps3"];

static CONTENT_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Z]{2}[0-9]{4}-[A-Z]{4}[0-9]{5}_[0-9]{2}-[A-Z0-9_]{16}$").unwrap());
static CONTENT_ID_IN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[A-Z]{2}[0-9]{4}-[A-Z]{4}[0-9]{5}_[0-9]{2}-[A-Z0-9_]{16}").unwrap());

fn is_content_id(s: &str) -> bool {
    CONTENT_ID.is_match(s).unwrap_or(false)
}

/// The content id in a text, or None (TS `contentIdIn`).
pub fn content_id_in(text: &str) -> Option<String> {
    let upper = text.to_uppercase();
    let m = CONTENT_ID_IN.find(&upper).ok().flatten()?.as_str().to_string();
    is_content_id(&m).then_some(m)
}

/// The file name a licence must have for the emulator to find it (TS `rapFileName`).
pub fn rap_file_name(content_id: &str) -> Result<String, String> {
    let id = content_id.to_uppercase();
    if !is_content_id(&id) {
        return Err(format!(
            "{content_id} isn't a PS3 content id (like UP0001-BLUS30001_00-0000000000000001)"
        ));
    }
    Ok(format!("{id}.rap"))
}

/// The content id a PS3 package (.pkg) is for, from its header (TS `pkgContentId`).
pub fn pkg_content_id(head: &[u8]) -> Option<String> {
    if head.len() < 0x30 + 36 || &head[..4] != b"\x7fPKG" {
        return None;
    }
    // Latin-1, as String.fromCharCode reads it.
    let text: String = head[0x30..0x30 + 36].iter().map(|&b| b as char).collect();
    is_content_id(&text).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "UP0001-NPUB30001_00-ABCDEF0123456789";

    fn pkg_head(id: &str) -> Vec<u8> {
        let mut h = vec![0u8; 0x100];
        h[..4].copy_from_slice(b"\x7fPKG");
        h[0x30..0x30 + id.len()].copy_from_slice(id.as_bytes());
        h
    }

    #[test]
    fn reads_content_ids_from_names_and_packages() {
        assert_eq!(
            content_id_in("up0001-npub30001_00-abcdef0123456789.rap").as_deref(),
            Some(ID)
        );
        assert_eq!(content_id_in("license(1).rap"), None);
        assert_eq!(rap_file_name(&ID.to_lowercase()).unwrap(), format!("{ID}.rap"));
        assert!(rap_file_name("nope").is_err());
        assert_eq!(pkg_content_id(&pkg_head(ID)).as_deref(), Some(ID));
        assert_eq!(pkg_content_id(&[0u8; 0x100]), None);
    }
}
