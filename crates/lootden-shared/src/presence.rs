//! Now Playing, parent controls and the household's PCs: port of packages/shared/src/presence.ts.
//! The desktop app reports what runs on its PC every half minute, the server keeps it for the Home
//! page and the family board, and hands back anything a parent sent to that PC.

use serde::{Deserialize, Serialize};

/// Heartbeats every 30 seconds; a PC not heard from in 90 is offline and its games have stopped.
pub const PRESENCE_INTERVAL_SECONDS: i64 = 30;
pub const PRESENCE_TIMEOUT_SECONDS: i64 = 90;

/// One game running on a PC, as the desktop app sees it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunningGame {
    /// A LootDen game id, `roblox:<placeId>`, or `store:<addon>:<externalId>` for other launchers.
    pub game_id: String,
    pub title: String,
    /// lootden, emulated, roblox or store.
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub store: Option<String>,
    pub started_at: String,
}

/// A PC's drive, for the free space on the PCs page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PcDisk {
    pub path: String,
    /// Kept as JSON numbers so whole byte counts print without a ".0", as in JavaScript.
    pub free_bytes: serde_json::Number,
    pub total_bytes: serde_json::Number,
}

/// A JavaScript number as JSON: whole numbers print as integers, as `JSON.stringify` does.
pub fn js_json_number(n: f64) -> Option<serde_json::Number> {
    if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
        Some((n as i64).into())
    } else {
        serde_json::Number::from_f64(n)
    }
}

/// A LootDen game installed on a PC, at the version the PC knows it's at.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PcCopy {
    pub game_id: String,
    pub version: String,
    /// The version came from the game's exe: it was updated outside LootDen.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_exe: bool,
}

/// One DLC: a stable key ("gog:1234567890") and its name.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DlcItem {
    pub key: String,
    pub name: String,
}

/// DLC on a PC for one LootDen game, installed outside LootDen.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PcDlc {
    pub game_id: String,
    pub items: Vec<DlcItem>,
    pub shareable: bool,
}

/// POST /api/games/:id/peer-source: another PC that has this game and shares it, with a ticket.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerSource {
    pub device: String,
    pub urls: Vec<String>,
    pub ticket: String,
    pub version: Option<String>,
}

/// A game someone is playing right now, for the family board.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NowPlaying {
    pub user_id: i64,
    pub name: String,
    pub avatar: String,
    pub kid: bool,
    pub device: String,
    pub game_id: String,
    pub title: String,
    pub source: String,
    pub store: Option<String>,
    pub cover_url: Option<String>,
    pub href: Option<String>,
    pub started_at: String,
    pub remaining_seconds: Option<i64>,
    pub can_control: bool,
}

/// What runs on a PC now, for the PCs page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PcPlaying {
    pub title: String,
    pub name: String,
    pub started_at: String,
}

/// A household PC the desktop app runs on, for Settings, PCs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PcInfo {
    pub name: String,
    pub online: bool,
    pub last_seen_at: String,
    pub last_user: Option<String>,
    pub macs: Vec<String>,
    pub addresses: Vec<String>,
    pub platform: Option<String>,
    pub app_version: Option<String>,
    pub disks: Vec<PcDisk>,
    pub sunshine: bool,
    pub moonlight: bool,
    pub stream_games: Vec<String>,
    pub playing: Vec<PcPlaying>,
}

/// A PC that can stream a game (Sunshine has it), for the game page's Stream button.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamHost {
    pub name: String,
    pub addresses: Vec<String>,
    pub online: bool,
    /// Someone is playing on it right now ("Ben: Minecraft"), so it's the last pick.
    pub busy: Option<String>,
    pub can_wake: bool,
}

fn is_mac(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 17
        && b.iter().enumerate().all(|(i, &c)| {
            if i % 3 == 2 {
                c == b':' || c == b'-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
}

/// A MAC address as aa:bb:cc:dd:ee:ff, or None when it isn't one (or is all zeros).
pub fn clean_mac(input: &str) -> Option<String> {
    let s = input.trim();
    if !is_mac(s) {
        return None;
    }
    let mac = s.to_ascii_lowercase().replace('-', ":");
    (mac != "00:00:00:00:00:00").then_some(mac)
}

/// The Wake-on-LAN magic packet: six 0xff bytes, then the MAC sixteen times.
pub fn magic_packet(mac: &str) -> Option<Vec<u8>> {
    let clean = clean_mac(mac)?;
    let bytes: Vec<u8> = clean
        .split(':')
        .map(|h| u8::from_str_radix(h, 16).unwrap_or(0))
        .collect();
    let mut out = vec![0xff; 6];
    for _ in 0..16 {
        out.extend_from_slice(&bytes);
    }
    Some(out)
}

/// A message a parent sends: one line, kept short enough for a notification.
pub fn clean_pc_message(input: &str) -> Result<String, String> {
    let s = input.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.is_empty() {
        return Err("Write a message first".into());
    }
    Ok(crate::organize::slice_utf16(&s, 160))
}

/// "42 min", "1 h 5 min": how long a game has been running, from milliseconds played.
pub fn played_for(ms: i64) -> String {
    let mins = (ms / 60_000).max(0);
    if mins < 1 {
        return "just started".into();
    }
    if mins < 60 {
        return format!("{mins} min");
    }
    let rest = mins % 60;
    if rest == 0 {
        format!("{} h", mins / 60)
    } else {
        format!("{} h {rest} min", mins / 60)
    }
}

/// Text for an iCalendar line: backslashes, commas and newlines escaped. The TS version's
/// semicolon replacement is `"\;"`, which JavaScript reads as a plain ";", so semicolons stay.
pub fn ics_text(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace(',', "\\,")
        .replace("\r\n", "\\n")
        .replace('\n', "\\n")
}

/// JPEG, PNG or WebP by their first bytes; None for anything else.
pub fn image_kind(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        return Some("jpg");
    }
    if bytes.starts_with(&[0x89, 0x50, 0x4e, 0x47]) {
        return Some("png");
    }
    if bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("webp");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_magic_packets_and_reads_mac_addresses() {
        assert_eq!(clean_mac("AA-BB-CC-DD-EE-FF").as_deref(), Some("aa:bb:cc:dd:ee:ff"));
        assert_eq!(clean_mac("00:00:00:00:00:00"), None);
        assert_eq!(clean_mac("nonsense"), None);
        let p = magic_packet("01:02:03:04:05:06").unwrap();
        assert_eq!(p.len(), 102);
        assert_eq!(&p[..6], &[255; 6]);
        assert_eq!(&p[96..], &[1, 2, 3, 4, 5, 6]);
        assert_eq!(played_for(65 * 60_000), "1 h 5 min");
        assert_eq!(played_for(120 * 60_000), "2 h");
        assert_eq!(played_for(30_000), "just started");
    }

    #[test]
    fn cleans_parent_messages() {
        assert_eq!(clean_pc_message("  Dinner   in 5!  ").unwrap(), "Dinner in 5!");
        assert!(clean_pc_message("   ").is_err());
        assert_eq!(clean_pc_message(&"x".repeat(200)).unwrap().len(), 160);
    }

    #[test]
    fn escapes_calendar_text_like_the_ts_app() {
        assert_eq!(ics_text("a,b;c\\d\ne"), "a\\,b;c\\\\d\\ne");
    }

    #[test]
    fn tells_image_kinds() {
        assert_eq!(image_kind(&[0xff, 0xd8, 0xff, 0]), Some("jpg"));
        assert_eq!(image_kind(b"\x89PNG...."), Some("png"));
        assert_eq!(image_kind(b"RIFF\0\0\0\0WEBPVP8 "), Some("webp"));
        assert_eq!(image_kind(b"GIF89a"), None);
    }
}

/// Where an upload a PC was asked for is at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JobState {
    Waiting,
    Uploading,
    Done,
    Failed,
}

/// A PC with DLC the server is missing (`GET /api/library/dlc`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DlcCandidatePc {
    pub device: String,
    pub online: bool,
    pub shareable: bool,
    pub names: Vec<String>,
}

/// A library game with DLC on a PC that the server doesn't have.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DlcCandidate {
    pub game_id: String,
    pub title: String,
    pub cover_url: Option<String>,
    /// The DLC the server is missing, from all PCs.
    pub dlc: Vec<DlcItem>,
    /// PCs that have some of it; shareable ones can upload it.
    pub pcs: Vec<DlcCandidatePc>,
}

/// A DLC share an admin started: where it's at.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DlcShareJob {
    pub ticket: String,
    pub game_id: String,
    pub title: String,
    pub device: String,
    pub names: Vec<String>,
    pub state: JobState,
    pub message: Option<String>,
    pub started_at: String,
    /// The new DLC package's id once it's on the server.
    pub package_id: Option<String>,
}

/// An update or full copy a refresh makes unnecessary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshEntry {
    pub id: String,
    pub title: String,
    pub version: Option<String>,
    pub size_bytes: u64,
}

/// A PC with a newer copy of a library game.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshCandidatePc {
    pub device: String,
    pub version: String,
    pub from_exe: bool,
    pub online: bool,
}

/// A library game that a household PC has a newer copy of than the server does.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshCandidate {
    pub game_id: String,
    pub title: String,
    pub cover_url: Option<String>,
    /// The library copy's own version (null when its name doesn't say).
    pub library_version: Option<String>,
    /// Newest version the server has counting its updates.
    pub latest_version: Option<String>,
    /// Updates on the server that the refresh makes unnecessary (moved out afterwards).
    pub updates: Vec<RefreshEntry>,
    /// Other full copies of the game, older than the PC's, that go too.
    pub old_copies: Vec<RefreshEntry>,
    pub size_bytes: u64,
    /// PCs with a newer copy, newest version first.
    pub pcs: Vec<RefreshCandidatePc>,
}

/// A refresh an admin started: where it's at.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshJob {
    pub ticket: String,
    pub game_id: String,
    pub title: String,
    pub device: String,
    pub version: String,
    pub state: JobState,
    pub message: Option<String>,
    pub started_at: String,
    /// The game's id once the new copy is in (it changes with the file name).
    pub new_game_id: Option<String>,
}
