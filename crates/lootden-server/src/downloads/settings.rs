//! Download client, indexer and import settings: port of connectors/settings.ts. Stored as
//! JSON in the `settings` row "connectors", the same row and shape the TS server uses.

use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const KEY: &str = "connectors";
pub const SECRET: &str = "********";
/// Secret fields, masked when sent to the browser and kept when the mask comes back.
const SECRETS: [(&str, &str); 9] = [
    ("qbittorrent", "password"),
    ("transmission", "password"),
    ("deluge", "password"),
    ("sabnzbd", "apiKey"),
    ("prowlarr", "apiKey"),
    ("itch", "apiKey"),
    ("scan", "virusTotalKey"),
    ("nexus", "apiKey"),
    ("notify", "chatWebhook"),
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TorrentClientSettings {
    pub url: String,
    #[serde(default)]
    pub username: String,
    pub password: String,
    pub category: String,
    pub save_path: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SabSettings {
    pub url: String,
    pub api_key: String,
    pub category: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProwlarrSettings {
    pub url: String,
    pub api_key: String,
    pub categories: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathMapping {
    pub from: String,
    pub to: String,
}

/// Clean-up applied while importing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TidyOptions {
    /// Delete site links, NFOs, "install tutorial" folders and similar.
    pub strip_junk: bool,
    /// Unpack archives inside the download (and archives inside those).
    pub extract: bool,
    /// "zip" packs the cleaned game into "<Title> v<version>.zip"; "folder" leaves a folder.
    pub repack: String,
    /// Unpack Inno Setup installers on the server. On unless false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installers: Option<bool>,
}

impl Default for TidyOptions {
    fn default() -> Self {
        Self {
            strip_junk: true,
            extract: true,
            repack: "zip".into(),
            installers: Some(true),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportSettings {
    /// move (the default) deletes the download once imported; copy keeps torrents seeding; off leaves files alone.
    pub mode: String,
    pub path_mappings: Vec<PathMapping>,
    pub tidy: TidyOptions,
    /// A folder (as this server sees it) where finished downloads land.
    pub folder: String,
    pub auto_import_folder: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseRules {
    pub must_contain: Vec<String>,
    pub must_not_contain: Vec<String>,
    pub preferred: Vec<String>,
    #[serde(serialize_with = "whole")]
    pub min_size_mb: f64,
    #[serde(serialize_with = "whole")]
    pub max_size_mb: f64,
    #[serde(serialize_with = "whole")]
    pub min_seeders: f64,
    pub prefer_protocol: String,
    pub blocked_indexers: Vec<String>,
}

/// A number as JSON.stringify writes it: 3, not 3.0.
fn whole<S: serde::Serializer>(v: &f64, s: S) -> Result<S::Ok, S::Error> {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        s.serialize_i64(*v as i64)
    } else {
        s.serialize_f64(*v)
    }
}

/// Everything under Settings, Downloads. Sections the Rust server doesn't use yet (itch,
/// wanted, notify, scan, nexus, hltb) are kept as JSON so they round-trip unchanged.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorSettings {
    pub qbittorrent: TorrentClientSettings,
    pub transmission: TorrentClientSettings,
    pub deluge: TorrentClientSettings,
    pub torrent_client: String,
    pub sabnzbd: SabSettings,
    pub prowlarr: ProwlarrSettings,
    pub import: ImportSettings,
    pub itch: Value,
    pub rules: ReleaseRules,
    pub wanted: Value,
    pub notify: Value,
    pub scan: Value,
    pub nexus: Value,
    pub hltb: Value,
}

/// The TS `DEFAULT_CONNECTORS`.
pub fn defaults() -> Value {
    json!({
        "qbittorrent": { "url": "", "username": "", "password": "", "category": "games", "savePath": "" },
        "transmission": { "url": "", "username": "", "password": "", "category": "games", "savePath": "" },
        "deluge": { "url": "", "password": "", "category": "games", "savePath": "" },
        "torrentClient": "qbittorrent",
        "sabnzbd": { "url": "", "apiKey": "", "category": "games" },
        // 4000 = PC games in the Newznab/Torznab category tree that Prowlarr uses.
        "prowlarr": { "url": "", "apiKey": "", "categories": [4000] },
        "import": { "mode": "move", "pathMappings": [], "tidy": { "stripJunk": true, "extract": true, "repack": "zip", "installers": true }, "folder": "", "autoImportFolder": false },
        "itch": { "apiKey": "" },
        "rules": {
            "mustContain": [], "mustNotContain": ["soundtrack", "ost", "artbook", "wallpaper", "trainer", "demo"],
            "preferred": [], "minSizeMb": 0, "maxSizeMb": 0, "minSeeders": 1, "preferProtocol": "any", "blockedIndexers": []
        },
        "wanted": { "autoSearch": false, "autoGrab": false, "intervalHours": 12, "onlyReleased": true },
        "notify": { "appriseUrl": "", "appriseTargets": "", "chatWebhook": "", "released": true, "found": true, "grabbed": true, "imported": true,
            "updates": true, "flagged": true, "sources": true, "requests": true, "deals": true, "installed": true, "timeLimit": true, "gameNight": true, "saveFailed": true },
        "scan": { "clamav": "off", "clamdHost": "clamav", "clamdPort": 3310, "virusTotalKey": "", "hold": true },
        "nexus": { "apiKey": "" },
        "hltb": { "enabled": true }
    })
}

/// `{ ...base, ...over }`, each section spread one level, and `import.tidy` too (TS `merge`).
fn merge(base: &Value, over: &Value) -> Value {
    let mut out = base.clone();
    let (Some(o), Some(over)) = (out.as_object_mut(), over.as_object()) else {
        return out;
    };
    let sections: Vec<String> = defaults()
        .as_object()
        .map(|d| {
            d.iter()
                .filter(|(_, v)| v.is_object())
                .map(|(k, _)| k.clone())
                .collect()
        })
        .unwrap_or_default();
    for (k, v) in over {
        if sections.contains(k) {
            let mut sec = o.get(k).cloned().filter(Value::is_object).unwrap_or_else(|| json!({}));
            if let (Some(s), Some(vo)) = (sec.as_object_mut(), v.as_object()) {
                for (kk, vv) in vo {
                    s.insert(kk.clone(), vv.clone());
                }
            }
            o.insert(k.clone(), sec);
        } else {
            o.insert(k.clone(), v.clone());
        }
    }
    let base_tidy = base["import"]["tidy"].clone();
    let over_tidy = over
        .get("import")
        .and_then(|i| i.get("tidy"))
        .cloned()
        .unwrap_or(Value::Null);
    let mut tidy = base_tidy;
    if let (Some(t), Some(ot)) = (tidy.as_object_mut(), over_tidy.as_object()) {
        for (k, v) in ot {
            t.insert(k.clone(), v.clone());
        }
    }
    if let Some(imp) = o.get_mut("import").and_then(Value::as_object_mut) {
        imp.insert("tidy".into(), tidy);
    }
    out
}

fn stored(c: &Connection) -> rusqlite::Result<Value> {
    let raw: Option<String> = c
        .query_row("SELECT value FROM settings WHERE key = ?", [KEY], |r| r.get(0))
        .optional()?;
    Ok(merge(
        &defaults(),
        &raw.and_then(|r| serde_json::from_str(&r).ok()).unwrap_or(json!({})),
    ))
}

/// The settings in force, with defaults for anything never saved.
pub fn load(c: &Connection) -> rusqlite::Result<ConnectorSettings> {
    let v = stored(c)?;
    Ok(serde_json::from_value(v.clone()).unwrap_or_else(|_| {
        // A row with odd types: whatever reads, over the defaults.
        serde_json::from_value(merge(&defaults(), &lenient(&v)))
            .unwrap_or_else(|_| serde_json::from_value(defaults()).expect("defaults read"))
    }))
}

/// Drops values whose type doesn't match the defaults, so the rest still loads.
fn lenient(v: &Value) -> Value {
    let d = defaults();
    let mut out = json!({});
    for (k, dv) in d.as_object().into_iter().flatten() {
        let Some(sv) = v.get(k) else { continue };
        if let (Some(dobj), Some(sobj)) = (dv.as_object(), sv.as_object()) {
            let mut sec = serde_json::Map::new();
            for (kk, vv) in sobj {
                if dobj.get(kk).is_none_or(|dvv| {
                    std::mem::discriminant(dvv) == std::mem::discriminant(vv) || (dvv.is_number() && vv.is_number())
                }) {
                    sec.insert(kk.clone(), vv.clone());
                }
            }
            out[k] = Value::Object(sec);
        } else if std::mem::discriminant(dv) == std::mem::discriminant(sv) {
            out[k] = sv.clone();
        }
    }
    out
}

/// A comma or newline separated text, or a list, as trimmed words (TS `list`).
fn list(v: &Value) -> Value {
    let items: Vec<String> = match v {
        Value::Array(a) => a
            .iter()
            .map(|x| x.as_str().map(String::from).unwrap_or_else(|| x.to_string()))
            .collect(),
        Value::Null => Vec::new(),
        Value::String(s) => s.split([',', '\n']).map(String::from).collect(),
        other => other.to_string().split([',', '\n']).map(String::from).collect(),
    };
    json!(
        items
            .into_iter()
            .map(|x| x.trim().to_string())
            .filter(|x| !x.is_empty())
            .collect::<Vec<_>>()
    )
}

/// `Number(x) || 0`.
fn num(v: &Value) -> f64 {
    let n = match v {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::String(s) if s.trim().is_empty() => 0.0,
        Value::String(s) => s.trim().parse().unwrap_or(f64::NAN),
        Value::Bool(b) => *b as i64 as f64,
        _ => f64::NAN,
    };
    if n.is_nan() { 0.0 } else { n }
}

fn starts_http(s: &str) -> bool {
    let l = s.to_lowercase();
    l.starts_with("http://") || l.starts_with("https://")
}

/// Saves settings; a secret sent back as the mask keeps its stored value.
pub fn save(c: &Connection, incoming: &Value) -> Result<ConnectorSettings, String> {
    let current = stored(c).map_err(|e| e.to_string())?;
    let mut m = merge(&current, incoming);
    for (section, field) in SECRETS {
        if m[section][field] == SECRET {
            m[section][field] = current[section][field].clone();
        }
    }
    let folder = m["import"]["folder"].as_str().unwrap_or("").trim().to_string();
    m["import"]["folder"] = json!(folder);
    let auto = match &m["import"]["autoImportFolder"] {
        Value::Bool(b) => *b,
        Value::Null => false,
        Value::String(s) => !s.is_empty(),
        Value::Number(n) => n.as_f64().unwrap_or(0.0) != 0.0,
        _ => true,
    };
    m["import"]["autoImportFolder"] = json!(auto);
    if !["zip", "folder"].contains(&m["import"]["tidy"]["repack"].as_str().unwrap_or("")) {
        return Err("Unknown repack option; use zip or folder".into());
    }
    for k in ["qbittorrent", "transmission", "deluge", "sabnzbd", "prowlarr"] {
        let url = m[k]["url"]
            .as_str()
            .unwrap_or("")
            .trim()
            .trim_end_matches('/')
            .to_string();
        if !url.is_empty() && !starts_http(&url) {
            return Err(format!("The {k} address needs to start with http:// or https://"));
        }
        m[k]["url"] = json!(url);
    }
    if !["copy", "move", "off"].contains(&m["import"]["mode"].as_str().unwrap_or("")) {
        return Err("Unknown import mode; use copy, move or off".into());
    }
    if !["qbittorrent", "transmission", "deluge"].contains(&m["torrentClient"].as_str().unwrap_or("")) {
        return Err("Unknown torrent client".into());
    }
    let r = m["rules"].clone();
    let protocol = r["preferProtocol"]
        .as_str()
        .filter(|p| ["torrent", "usenet", "any"].contains(p))
        .unwrap_or("any");
    m["rules"] = json!({
        "mustContain": list(&r["mustContain"]),
        "mustNotContain": list(&r["mustNotContain"]),
        "preferred": list(&r["preferred"]),
        "minSizeMb": num(&r["minSizeMb"]).max(0.0),
        "maxSizeMb": num(&r["maxSizeMb"]).max(0.0),
        "minSeeders": num(&r["minSeeders"]).max(0.0),
        "preferProtocol": protocol,
        "blockedIndexers": list(&r["blockedIndexers"]),
    });
    let hours = num(&m["wanted"]["intervalHours"]);
    m["wanted"]["intervalHours"] = json!((if hours == 0.0 { 12.0 } else { hours.round() }).clamp(1.0, 168.0) as i64);
    if !["off", "clamd", "clamscan"].contains(&m["scan"]["clamav"].as_str().unwrap_or("")) {
        return Err("Unknown ClamAV mode".into());
    }
    let port = num(&m["scan"]["clamdPort"]);
    m["scan"]["clamdPort"] = json!(if port == 0.0 { 3310 } else { port as i64 });
    let apprise = m["notify"]["appriseUrl"]
        .as_str()
        .unwrap_or("")
        .trim()
        .trim_end_matches('/')
        .to_string();
    m["notify"]["appriseUrl"] = json!(apprise);
    let hook = m["notify"]["chatWebhook"].as_str().unwrap_or("").trim().to_string();
    if !hook.is_empty() && !starts_http(&hook) {
        return Err("The chat webhook needs to start with http:// or https://".into());
    }
    m["notify"]["chatWebhook"] = json!(hook);
    // Whole numbers stay whole, as JS's JSON.stringify writes them.
    for k in ["minSizeMb", "maxSizeMb", "minSeeders"] {
        if let Some(f) = m["rules"][k].as_f64().filter(|f| f.fract() == 0.0 && f.abs() < 1e15) {
            m["rules"][k] = json!(f as i64);
        }
    }
    let settings: ConnectorSettings =
        serde_json::from_value(m.clone()).map_err(|e| format!("Those settings don't read: {e}"))?;
    c.execute(
        "INSERT INTO settings (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        rusqlite::params![KEY, m.to_string()],
    )
    .map_err(|e| e.to_string())?;
    Ok(settings)
}

/// Settings as shown to the admin UI, with secrets masked.
pub fn masked(s: &ConnectorSettings) -> Value {
    let mut v = serde_json::to_value(s).unwrap_or(Value::Null);
    for (section, field) in SECRETS {
        let set = v[section][field].as_str().is_some_and(|x| !x.is_empty());
        v[section][field] = json!(if set { SECRET } else { "" });
    }
    // Deluge signs in with a password only; TS has no username there.
    if v["deluge"]["username"] == "" {
        v["deluge"].as_object_mut().map(|o| o.remove("username"));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_masks_and_keeps_secrets() {
        let c = crate::db::open_in_memory().unwrap();
        let s = save(
            &c,
            &json!({ "qbittorrent": { "url": "http://qbit:8080/", "password": "pw" }, "rules": { "mustContain": "GOG, DRM-free", "minSeeders": "3" } }),
        )
        .unwrap();
        assert_eq!(s.qbittorrent.url, "http://qbit:8080");
        assert_eq!(s.qbittorrent.category, "games");
        assert_eq!(s.rules.must_contain, ["GOG", "DRM-free"]);
        assert_eq!(s.rules.min_seeders, 3.0);
        let shown = masked(&s);
        assert_eq!(shown["qbittorrent"]["password"], SECRET);
        assert_eq!(shown["sabnzbd"]["apiKey"], "");
        let again = save(&c, &json!({ "qbittorrent": shown["qbittorrent"].clone() })).unwrap();
        assert_eq!(again.qbittorrent.password, "pw");
        assert!(save(&c, &json!({ "prowlarr": { "url": "prowlarr:9696" } })).is_err());
        assert!(save(&c, &json!({ "import": { "mode": "teleport" } })).is_err());
        assert_eq!(load(&c).unwrap().import.tidy.repack, "zip");
    }
}
