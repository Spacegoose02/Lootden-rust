//! LaunchBox Games Database: port of launchbox.ts. It has no search API, so the whole database
//! (a ~100 MB zip, refreshed monthly) is downloaded and indexed into a local SQLite file under
//! the data folder (`<data>/launchbox/launchbox.db`, the same file and schema as the TS server).

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, SystemTime};

use fancy_regex::Regex;
use lootden_shared::AgeRating;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};

use super::http::{Fetch, Req};
use super::types::{Candidate, ProviderResult, System};

pub const LAUNCHBOX_ZIP: &str = "https://gamesdb.launchbox-app.com/Metadata.zip";
const IMAGES: &str = "https://images.launchbox-app.com/";
const REFRESH_DAYS: u64 = 30;
const COVER_TYPES: [&str; 3] = ["Box - Front", "Box - Front - Reconstructed", "Fanart - Box - Front"];
const SHOT_TYPES: [&str; 3] = [
    "Screenshot - Gameplay",
    "Screenshot - Game Title",
    "Fanart - Background",
];
const REGION_RANK: [&str; 7] = [
    "",
    "North America",
    "United States",
    "World",
    "Europe",
    "United Kingdom",
    "Japan",
];

const SCHEMA: &str = "
  CREATE TABLE games (id TEXT PRIMARY KEY, name TEXT NOT NULL, platform TEXT, year INTEGER, release_date TEXT, overview TEXT,
    genres TEXT, rating REAL, max_players INTEGER, cooperative INTEGER, esrb TEXT);
  CREATE TABLE names (game_id TEXT NOT NULL, norm TEXT NOT NULL);
  CREATE TABLE images (game_id TEXT NOT NULL, type TEXT NOT NULL, region TEXT, file TEXT NOT NULL);
  CREATE TABLE info (key TEXT PRIMARY KEY, value TEXT);
";
const INDEXES: &str = "
  CREATE INDEX names_game ON names (game_id);
  CREATE INDEX images_game ON images (game_id);
  CREATE INDEX games_platform ON games (platform);
";

fn lb_platform(id: &str) -> Option<&'static str> {
    Some(match id {
        "pc" => "Windows",
        "nes" => "Nintendo Entertainment System",
        "snes" => "Super Nintendo Entertainment System",
        "n64" => "Nintendo 64",
        "gb" => "Nintendo Game Boy",
        "gbc" => "Nintendo Game Boy Color",
        "gba" => "Nintendo Game Boy Advance",
        "nds" => "Nintendo DS",
        "gamecube" => "Nintendo GameCube",
        "wii" => "Nintendo Wii",
        "genesis" => "Sega Genesis",
        "saturn" => "Sega Saturn",
        "dreamcast" => "Sega Dreamcast",
        "ps1" => "Sony Playstation",
        "ps2" => "Sony Playstation 2",
        "ps3" => "Sony Playstation 3",
        "psp" => "Sony PSP",
        "xbox" => "Microsoft Xbox",
        "android" => "Android",
        "switch" => "Nintendo Switch",
        "switch2" => "Nintendo Switch 2",
        "arcade" => "Arcade",
        _ => return None,
    })
}

/// Lower-case words without punctuation, for LIKE searches: "Sonic the Hedgehog 2" -> "sonic the hedgehog 2".
pub fn norm_name(s: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    let lower: String = s
        .to_lowercase()
        .nfkd()
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .collect();
    let lower = lower.replace('&', " and ");
    let mut out = String::new();
    let mut gap = false;
    for c in lower.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            if gap && !out.is_empty() {
                out.push(' ');
            }
            gap = false;
            out.push(c);
        } else {
            gap = true;
        }
    }
    out
}

/// XML entities in LaunchBox's text.
fn decode_entities(s: &str) -> String {
    static ENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)&(#x[0-9a-f]+|#\d+|\w+);").unwrap());
    ENT.replace_all(s, |c: &fancy_regex::Captures| {
        let e = &c[1];
        if let Some(num) = e.strip_prefix('#') {
            let code = match num.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok(),
                None => num.parse().ok(),
            };
            return code
                .and_then(char::from_u32)
                .map(String::from)
                .unwrap_or_else(|| c[0].to_string());
        }
        match e {
            "amp" => "&",
            "lt" => "<",
            "gt" => ">",
            "quot" => "\"",
            "apos" => "'",
            _ => return c[0].to_string(),
        }
        .to_string()
    })
    .into_owned()
}

pub struct LaunchBox {
    pub enabled: bool,
    dir: PathBuf,
    db: Mutex<Option<Arc<Mutex<Connection>>>>,
    building: tokio::sync::Mutex<()>,
    downloading: std::sync::atomic::AtomicBool,
    pub last_error: Mutex<Option<String>>,
}

impl LaunchBox {
    pub fn new(enabled: bool, dir: PathBuf) -> Self {
        Self {
            enabled,
            dir,
            db: Mutex::new(None),
            building: tokio::sync::Mutex::new(()),
            downloading: Default::default(),
            last_error: Mutex::new(None),
        }
    }

    fn file(&self) -> PathBuf {
        self.dir.join("launchbox.db")
    }

    pub fn downloading(&self) -> bool {
        self.downloading.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The local copy, if there is one. Says whether it is missing or a month old (refresh due).
    fn open(&self) -> (Option<Arc<Mutex<Connection>>>, bool) {
        let mut db = self.db.lock().unwrap_or_else(|e| e.into_inner());
        let meta = std::fs::metadata(self.file()).ok();
        let stale = meta.as_ref().is_none_or(|m| {
            m.modified()
                .ok()
                .and_then(|t| SystemTime::now().duration_since(t).ok())
                .is_some_and(|age| age > Duration::from_secs(REFRESH_DAYS * 86_400))
        });
        if db.is_none()
            && meta.is_some()
            && let Ok(c) = Connection::open_with_flags(self.file(), OpenFlags::SQLITE_OPEN_READ_ONLY)
        {
            *db = Some(Arc::new(Mutex::new(c)));
        }
        (db.clone(), stale)
    }

    /// Number of games in the local copy, or None before the first download finishes.
    pub fn count(&self) -> Option<i64> {
        let db = self.open().0?;
        let c = db.lock().unwrap_or_else(|e| e.into_inner());
        c.query_row("SELECT COUNT(*) FROM games", [], |r| r.get(0)).ok()
    }

    /// Downloads and indexes the database; concurrent calls share one download.
    pub async fn refresh(&self, f: &dyn Fetch) -> Result<(), String> {
        let Ok(_guard) = self.building.try_lock() else {
            // Someone else is building it: wait for them.
            let _ = self.building.lock().await;
            return Ok(());
        };
        self.downloading.store(true, std::sync::atomic::Ordering::Relaxed);
        let r = self.build(f).await;
        self.downloading.store(false, std::sync::atomic::Ordering::Relaxed);
        *self.last_error.lock().unwrap_or_else(|e| e.into_inner()) = r.as_ref().err().cloned();
        if let Err(e) = &r {
            tracing::warn!("LaunchBox database download failed: {e}");
        }
        r
    }

    async fn build(&self, f: &dyn Fetch) -> Result<(), String> {
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        tracing::info!("Downloading the LaunchBox games database");
        let res = f
            .fetch(Req::get(LAUNCHBOX_ZIP).timeout(Duration::from_secs(30 * 60)))
            .await
            .map_err(|e| format!("gamesdb.launchbox-app.com didn't answer: {e}"))?;
        if !res.ok() {
            return Err(format!("gamesdb.launchbox-app.com answered {}", res.status));
        }
        let zip = self.dir.join("Metadata.zip");
        let file = self.file();
        let body = res.body;
        let games = tokio::task::spawn_blocking({
            let (zip, file) = (zip.clone(), file.clone());
            move || -> Result<i64, String> {
                std::fs::write(&zip, &body).map_err(|e| e.to_string())?;
                let tmp = file.with_extension("db.tmp");
                let _ = std::fs::remove_file(&tmp);
                let conn = Connection::open(&tmp).map_err(|e| e.to_string())?;
                conn.execute_batch("PRAGMA journal_mode = OFF; PRAGMA synchronous = OFF;")
                    .map_err(|e| e.to_string())?;
                conn.execute_batch(SCHEMA).map_err(|e| e.to_string())?;
                let games = index_xml(zip_entry(&zip, "Metadata.xml")?, &conn)?;
                conn.execute_batch(INDEXES).map_err(|e| e.to_string())?;
                conn.execute(
                    "INSERT INTO info (key, value) VALUES ('built_at', ?)",
                    [crate::scanner::now()],
                )
                .map_err(|e| e.to_string())?;
                drop(conn);
                Ok(games)
            }
        })
        .await
        .map_err(|e| e.to_string())??;
        *self.db.lock().unwrap_or_else(|e| e.into_inner()) = None;
        std::fs::rename(file.with_extension("db.tmp"), &file).map_err(|e| e.to_string())?;
        let _ = std::fs::remove_file(&zip);
        tracing::info!("LaunchBox games database ready ({games} games)");
        Ok(())
    }

    /// The local copy, starting a background download when it is missing or old.
    fn db_or_refresh(&self, f: &Arc<dyn Fetch>, me: &Arc<LaunchBox>) -> Option<Arc<Mutex<Connection>>> {
        let (db, stale) = self.open();
        if stale && !self.downloading() {
            let (f, me) = (f.clone(), me.clone());
            tokio::spawn(async move {
                let _ = me.refresh(f.as_ref()).await;
            });
        }
        db
    }

    pub fn search(self: &Arc<Self>, f: &Arc<dyn Fetch>, q: &str, system: Option<System>) -> Vec<Candidate> {
        let Some(db) = self.db_or_refresh(f, self) else {
            return Vec::new();
        };
        let words: Vec<String> = norm_name(q)
            .split(' ')
            .filter(|w| w.len() > 1 || w.bytes().any(|b| b.is_ascii_digit()))
            .take(6)
            .map(String::from)
            .collect();
        if words.is_empty() {
            return Vec::new();
        }
        let s = system.unwrap_or_else(|| super::types::system("pc"));
        let platform = lb_platform(s.id).unwrap_or(s.name);
        let sql = format!(
            "SELECT DISTINCT g.id, g.name, g.year FROM names n JOIN games g ON g.id = n.game_id WHERE g.platform = ? {} LIMIT 20",
            words
                .iter()
                .map(|_| "AND (' ' || n.norm || ' ') LIKE ?")
                .collect::<Vec<_>>()
                .join(" ")
        );
        let c = db.lock().unwrap_or_else(|e| e.into_inner());
        let mut values: Vec<String> = vec![platform.to_string()];
        values.extend(words.iter().map(|w| format!("% {w} %")));
        let rows: Vec<(String, String, Option<i32>)> = c
            .prepare(&sql)
            .and_then(|mut st| {
                st.query_map(rusqlite::params_from_iter(values), |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?
                .collect()
            })
            .unwrap_or_default();
        rows.into_iter()
            .map(|(id, name, year)| Candidate {
                provider: "launchbox".into(),
                cover_url: images(&c, &id, &COVER_TYPES).into_iter().next(),
                provider_id: id,
                name,
                year,
                exact: false,
            })
            .collect()
    }

    pub fn fetch(self: &Arc<Self>, f: &Arc<dyn Fetch>, id: &str) -> Option<ProviderResult> {
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let db = self.db_or_refresh(f, self)?;
        let c = db.lock().unwrap_or_else(|e| e.into_inner());
        #[allow(clippy::type_complexity)]
        let g: Option<(String, String, Option<String>, Option<String>, Option<String>, Option<f64>, Option<i64>, Option<i64>, Option<String>)> = c
            .query_row(
                "SELECT id, name, release_date, overview, genres, rating, max_players, cooperative, esrb FROM games WHERE id = ?",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?)),
            )
            .optional()
            .ok()
            .flatten();
        let (gid, name, release, overview, genres, rating, max_players, coop, esrb) = g?;
        let esrb = esrb
            .as_deref()
            .and_then(|e| e.split(" - ").next())
            .map(str::trim)
            .map(String::from);
        let age_ratings = match esrb {
            Some(e) if !e.is_empty() && e != "Not Rated" => vec![AgeRating {
                organization: "ESRB".into(),
                rating: e,
            }],
            _ => Vec::new(),
        };
        let modes = [
            match max_players {
                Some(p) if p > 1 => Some("Multiplayer"),
                Some(1) => Some("Single player"),
                _ => None,
            },
            coop.filter(|c| *c != 0).map(|_| "Co-op"),
        ];
        Some(ProviderResult {
            provider: "launchbox".into(),
            cover_url: images(&c, &gid, &COVER_TYPES).into_iter().next(),
            screenshots: images(&c, &gid, &SHOT_TYPES).into_iter().take(8).collect(),
            provider_id: gid,
            name,
            summary: overview.map(|o| o.trim().to_string()).filter(|o| !o.is_empty()),
            genres: genres
                .unwrap_or_default()
                .split(';')
                .map(str::trim)
                .filter(|g| !g.is_empty())
                .map(String::from)
                .collect(),
            themes: Vec::new(),
            game_modes: modes.into_iter().flatten().map(String::from).collect(),
            release_date: release,
            // Community ratings are out of 5.
            rating: rating.filter(|r| *r != 0.0).map(|r| (r * 20.0).round()),
            age_ratings,
            controller_support: None,
            steam_app_id: None,
        })
    }
}

fn images(c: &Connection, id: &str, types: &[&str]) -> Vec<String> {
    let rows: Vec<(String, Option<String>, String)> = c
        .prepare("SELECT type, region, file FROM images WHERE game_id = ?")
        .and_then(|mut st| st.query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect())
        .unwrap_or_default();
    let rank = |r: &Option<String>| {
        REGION_RANK
            .iter()
            .position(|x| *x == r.as_deref().unwrap_or(""))
            .unwrap_or(REGION_RANK.len())
    };
    let mut wanted: Vec<(usize, usize, usize, String)> = rows
        .into_iter()
        .enumerate()
        .filter_map(|(i, (t, region, file))| {
            let ti = types.iter().position(|x| *x == t)?;
            Some((ti, rank(&region), i, file))
        })
        .collect();
    wanted.sort();
    wanted
        .into_iter()
        .map(|(_, _, _, file)| {
            let path: Vec<String> = file.split('/').map(crate::http::uri_component).collect();
            format!("{IMAGES}{}", path.join("/"))
        })
        .collect()
}

/// One file out of a zip (stored or deflated), reading the central directory for its offsets.
pub fn zip_entry(file: &Path, name: &str) -> Result<Box<dyn Read + Send>, String> {
    let bad = || "The LaunchBox download is not a zip file".to_string();
    let mut fh = std::fs::File::open(file).map_err(|e| e.to_string())?;
    let size = fh.metadata().map_err(|e| e.to_string())?.len();
    let tail_len = size.min(65_557);
    let mut tail = vec![0u8; tail_len as usize];
    fh.seek(SeekFrom::Start(size - tail_len)).map_err(|e| e.to_string())?;
    fh.read_exact(&mut tail).map_err(|e| e.to_string())?;
    let find = |hay: &[u8], sig: [u8; 4]| hay.windows(4).rposition(|w| w == sig);
    let eocd = find(&tail, [0x50, 0x4b, 0x05, 0x06]).ok_or_else(bad)?;
    let u16le = |b: &[u8], o: usize| u16::from_le_bytes([b[o], b[o + 1]]) as u64;
    let u32le = |b: &[u8], o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap()) as u64;
    let u64le = |b: &[u8], o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
    if eocd + 20 > tail.len() {
        return Err(bad());
    }
    let mut count = u16le(&tail, eocd + 10);
    let mut cd_size = u32le(&tail, eocd + 12);
    let mut cd_offset = u32le(&tail, eocd + 16);
    // Zip64: the real values are in the zip64 end record just before.
    if cd_offset == 0xffff_ffff
        && let Some(loc) = find(&tail[..eocd], [0x50, 0x4b, 0x06, 0x07])
    {
        let rec_offset = u64le(&tail, loc + 8);
        let mut rec = [0u8; 56];
        fh.seek(SeekFrom::Start(rec_offset)).map_err(|e| e.to_string())?;
        fh.read_exact(&mut rec).map_err(|e| e.to_string())?;
        count = u64le(&rec, 32);
        cd_size = u64le(&rec, 40);
        cd_offset = u64le(&rec, 48);
    }
    let mut cd = vec![0u8; cd_size as usize];
    fh.seek(SeekFrom::Start(cd_offset)).map_err(|e| e.to_string())?;
    fh.read_exact(&mut cd).map_err(|_| bad())?;
    let mut p = 0usize;
    for _ in 0..count {
        if p + 46 > cd.len() {
            break;
        }
        let method = u16le(&cd, p + 10);
        let mut compressed = u32le(&cd, p + 20);
        let mut uncompressed = u32le(&cd, p + 24);
        let name_len = u16le(&cd, p + 28) as usize;
        let extra_len = u16le(&cd, p + 30) as usize;
        let comment_len = u16le(&cd, p + 32) as usize;
        let mut local = u32le(&cd, p + 42);
        let entry = String::from_utf8_lossy(cd.get(p + 46..p + 46 + name_len).ok_or_else(bad)?).into_owned();
        // Zip64 extra field holds whichever sizes overflowed, in this order.
        let mut e = p + 46 + name_len;
        let end = (e + extra_len).min(cd.len());
        while e + 4 <= end {
            let id = u16le(&cd, e);
            let len = u16le(&cd, e + 2) as usize;
            if id == 1 {
                let mut q = e + 4;
                if uncompressed == 0xffff_ffff && q + 8 <= end {
                    uncompressed = u64le(&cd, q);
                    q += 8;
                }
                if compressed == 0xffff_ffff && q + 8 <= end {
                    compressed = u64le(&cd, q);
                    q += 8;
                }
                if local == 0xffff_ffff && q + 8 <= end {
                    local = u64le(&cd, q);
                }
            }
            e += 4 + len;
        }
        let _ = uncompressed;
        p = end + comment_len;
        if entry != name {
            continue;
        }
        let mut header = [0u8; 30];
        fh.seek(SeekFrom::Start(local)).map_err(|e| e.to_string())?;
        fh.read_exact(&mut header).map_err(|e| e.to_string())?;
        let start = local + 30 + u16le(&header, 26) + u16le(&header, 28);
        fh.seek(SeekFrom::Start(start)).map_err(|e| e.to_string())?;
        let raw = fh.take(compressed);
        return match method {
            0 => Ok(Box::new(raw)),
            8 => Ok(Box::new(flate2::read::DeflateDecoder::new(raw))),
            m => Err(format!("Unsupported zip compression method {m}")),
        };
    }
    Err(format!("{name} is missing from the LaunchBox download"))
}

/// Reads Metadata.xml as it streams and writes games, alternate names and images.
/// Answers the game count.
pub fn index_xml(mut stream: Box<dyn Read + Send>, db: &Connection) -> Result<i64, String> {
    static TOP: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"<(Game|GameAlternateName|GameImage)>([\s\S]*?)</\1>").unwrap());
    static CHILD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<(\w+)>([\s\S]*?)</\1>").unwrap());
    static OPEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<Game(AlternateName|Image)?>").unwrap());
    let wanted: Vec<&str> = COVER_TYPES.iter().chain(SHOT_TYPES.iter()).copied().collect();
    let err = |e: rusqlite::Error| e.to_string();
    db.execute_batch("BEGIN").map_err(err)?;
    let mut games = 0i64;
    let mut pending = 0;
    let mut text = String::new();
    let mut carry: Vec<u8> = Vec::new();
    let mut chunk = vec![0u8; 1 << 20];
    let result = (|| -> Result<(), String> {
        let mut ins_game = db
            .prepare("INSERT OR REPLACE INTO games (id, name, platform, year, release_date, overview, genres, rating, max_players, cooperative, esrb) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")
            .map_err(err)?;
        let mut ins_name = db
            .prepare("INSERT INTO names (game_id, norm) VALUES (?, ?)")
            .map_err(err)?;
        let mut ins_image = db
            .prepare("INSERT INTO images (game_id, type, region, file) VALUES (?, ?, ?, ?)")
            .map_err(err)?;
        loop {
            let n = stream.read(&mut chunk).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            carry.extend_from_slice(&chunk[..n]);
            // Keep a multi-byte character split across reads for the next one.
            let valid = match std::str::from_utf8(&carry) {
                Ok(_) => carry.len(),
                Err(e) if e.error_len().is_none() => e.valid_up_to(),
                Err(e) => e.valid_up_to() + e.error_len().unwrap_or(1),
            };
            text.push_str(&String::from_utf8_lossy(&carry[..valid]));
            carry.drain(..valid);
            let mut last = 0;
            for m in TOP.captures_iter(&text) {
                let m = m.map_err(|e| e.to_string())?;
                let tag = &m[1];
                let mut f = std::collections::HashMap::new();
                for c in CHILD.captures_iter(&m[2]).flatten() {
                    f.insert(c[1].to_string(), decode_entities(&c[2]));
                }
                last = m.get(0).map(|x| x.end()).unwrap_or(last);
                let Some(id) = f.get("DatabaseID").cloned() else {
                    continue;
                };
                let get = |k: &str| f.get(k).cloned();
                if tag == "Game" && f.contains_key("Name") {
                    let name = get("Name").unwrap_or_default();
                    let date = get("ReleaseDate").map(|d| d.chars().take(10).collect::<String>());
                    let valid_date = date.clone().filter(|d| {
                        let b = d.as_bytes();
                        b.len() == 10 && b[4] == b'-' && b[7] == b'-'
                    });
                    let year = get("ReleaseYear")
                        .and_then(|y| y.trim().parse::<i64>().ok())
                        .filter(|y| *y != 0)
                        .or_else(|| date.as_deref().and_then(|d| d.get(..4)).and_then(|y| y.parse().ok()))
                        .filter(|y| *y != 0);
                    let num = |k: &str| get(k).and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| *v != 0.0);
                    ins_game
                        .execute(params![
                            id,
                            name,
                            get("Platform"),
                            year,
                            valid_date,
                            get("Overview"),
                            get("Genres"),
                            num("CommunityRating"),
                            num("MaxPlayers").map(|v| v as i64),
                            (get("Cooperative").as_deref() == Some("true")) as i64,
                            get("ESRB")
                        ])
                        .map_err(err)?;
                    ins_name.execute(params![id, norm_name(&name)]).map_err(err)?;
                    games += 1;
                } else if tag == "GameAlternateName"
                    && let Some(alt) = get("AlternateName")
                {
                    ins_name.execute(params![id, norm_name(&alt)]).map_err(err)?;
                } else if tag == "GameImage"
                    && let (Some(file), Some(t)) = (get("FileName"), get("Type"))
                    && wanted.contains(&t.as_str())
                {
                    ins_image.execute(params![id, t, get("Region"), file]).map_err(err)?;
                }
                pending += 1;
                if pending >= 5000 {
                    db.execute_batch("COMMIT; BEGIN").map_err(err)?;
                    pending = 0;
                }
            }
            text.drain(..last);
            // Skip long stretches of other elements (platforms, emulators) instead of buffering them.
            if text.len() > 1_000_000 && !OPEN.is_match(&text).unwrap_or(true) {
                let keep = text.len() - 64;
                let cut = (keep..text.len()).find(|i| text.is_char_boundary(*i)).unwrap_or(keep);
                text.drain(..cut);
            }
        }
        Ok(())
    })();
    match result {
        Ok(()) => {
            db.execute_batch("COMMIT").map_err(err)?;
            Ok(games)
        }
        Err(e) => {
            let _ = db.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_entities() {
        assert_eq!(norm_name("Sonic the Hedgehog 2"), "sonic the hedgehog 2");
        assert_eq!(norm_name("Pokémon: Red & Blue!"), "pokemon red and blue");
        assert_eq!(decode_entities("Tom &amp; Jerry &#39;s &#x41;"), "Tom & Jerry 's A");
    }

    #[test]
    fn reads_a_zipped_metadata_xml() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let xml = "<LaunchBox><Platform><Name>x</Name></Platform>\
            <Game><Name>Sonic the Hedgehog</Name><ReleaseDate>1991-06-23T00:00:00-07:00</ReleaseDate><Overview>Gotta go &amp; fast</Overview>\
            <MaxPlayers>1</MaxPlayers><Cooperative>false</Cooperative><DatabaseID>42</DatabaseID><Platform>Sega Genesis</Platform>\
            <Genres>Platform; Action</Genres><CommunityRating>4.2</CommunityRating><ESRB>E - Everyone</ESRB></Game>\
            <GameAlternateName><AlternateName>Sonic 1</AlternateName><DatabaseID>42</DatabaseID></GameAlternateName>\
            <GameImage><DatabaseID>42</DatabaseID><FileName>abc/front one.jpg</FileName><Type>Box - Front</Type><Region>North America</Region></GameImage>\
            <GameImage><DatabaseID>42</DatabaseID><FileName>banner.jpg</FileName><Type>Banner</Type></GameImage></LaunchBox>";
        // A deflated zip entry, written by hand (local header, data, central directory, end).
        let mut enc = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(xml.as_bytes()).unwrap();
        let data = enc.finish().unwrap();
        let name = b"Metadata.xml";
        let mut zip = Vec::new();
        let local = |z: &mut Vec<u8>| {
            z.extend([0x50, 0x4b, 0x03, 0x04, 20, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            z.extend((data.len() as u32).to_le_bytes());
            z.extend((xml.len() as u32).to_le_bytes());
            z.extend((name.len() as u16).to_le_bytes());
            z.extend(0u16.to_le_bytes());
            z.extend(name);
        };
        local(&mut zip);
        zip.extend(&data);
        let cd_start = zip.len();
        zip.extend([0x50, 0x4b, 0x01, 0x02, 20, 0, 20, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        zip.extend((data.len() as u32).to_le_bytes());
        zip.extend((xml.len() as u32).to_le_bytes());
        zip.extend((name.len() as u16).to_le_bytes());
        zip.extend([0u8; 12]);
        zip.extend(0u32.to_le_bytes());
        zip.extend(name);
        let cd_size = zip.len() - cd_start;
        zip.extend([0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0, 1, 0, 1, 0]);
        zip.extend((cd_size as u32).to_le_bytes());
        zip.extend((cd_start as u32).to_le_bytes());
        zip.extend([0, 0]);
        let path = dir.path().join("m.zip");
        std::fs::write(&path, zip).unwrap();

        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        assert_eq!(index_xml(zip_entry(&path, "Metadata.xml").unwrap(), &conn).unwrap(), 1);
        let (name, date, overview, year): (String, String, String, i64) = conn
            .query_row("SELECT name, release_date, overview, year FROM games", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .unwrap();
        assert_eq!(
            (name.as_str(), date.as_str(), overview.as_str(), year),
            ("Sonic the Hedgehog", "1991-06-23", "Gotta go & fast", 1991)
        );
        let names: i64 = conn.query_row("SELECT COUNT(*) FROM names", [], |r| r.get(0)).unwrap();
        assert_eq!(names, 2);
        assert_eq!(
            images(&conn, "42", &COVER_TYPES),
            ["https://images.launchbox-app.com/abc/front%20one.jpg"]
        );
        assert!(zip_entry(&path, "Other.xml").is_err());
    }
}
