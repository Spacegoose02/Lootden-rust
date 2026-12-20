//! Checks emulated games' ROMs and disc images against No-Intro and Redump DATs an admin
//! uploads, the way RomVault and clrmamepro do: port of packages/server/src/emulation/romcheck.ts.

use std::io::Read;
use std::path::Path;
use std::sync::LazyLock;

use fancy_regex::Regex;
use lootden_shared::romcheck::{RomCheck, RomDat, RomFileCheck};
use lootden_shared::{GameDetail, GameFile};
use rusqlite::{Connection, OptionalExtension, params};
use sha1::{Digest, Sha1};

/// DATs are XML of a few MB; Redump's biggest are about 30 MB.
pub const MAX_DAT_BYTES: usize = 64 * 1024 * 1024;

/// Files that are never the game itself.
static SKIP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\.(txt|nfo|md|pdf|jpe?g|png|gif|webp|sfv|md5|sha1|dat|xml|url|ini|cfg|m3u|lootden-[\w.-]+)$")
        .unwrap()
});
/// Packed files LootDen can't look inside without unpacking.
static OPAQUE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\.(7z|rar|chd|rvz|wia|cso|zso|gcz|wbfs|nsz|xcz|pbp)$").unwrap());

fn is(re: &Regex, s: &str) -> bool {
    re.is_match(s).unwrap_or(false)
}

// ---- DAT files ---------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatRom {
    pub game: String,
    pub rom: String,
    pub size: i64,
    pub crc: Option<String>,
    pub sha1: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedDat {
    pub name: String,
    pub version: Option<String>,
    pub roms: Vec<DatRom>,
}

fn unescape(s: &str) -> String {
    s.replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

fn attr(tag: &str, name: &str) -> Option<String> {
    let re = Regex::new(&format!(r#"\s{name}="([^"]*)""#)).ok()?;
    let c = re.captures(tag).ok()??;
    Some(unescape(&c[1]))
}

static HEADER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<header>([\s\S]*?)</header>").unwrap());
static GAMES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"<(?:game|machine)\s[^>]*name="([^"]*)"[^>]*>([\s\S]*?)</(?:game|machine)>"#).unwrap()
});
static ROM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<rom\s[^>]*>").unwrap());

/// A JavaScript `Number(...)` of a size attribute, as a whole number (NaN and blanks are 0 here).
fn js_number(s: &str) -> i64 {
    let t = s.trim();
    if t.is_empty() {
        return 0;
    }
    t.parse::<f64>().map(|f| f as i64).unwrap_or(0)
}

/// Reads a Logiqx XML DAT, the format No-Intro (DAT-o-MATIC) and Redump both publish.
pub fn parse_dat(xml: &str) -> Result<ParsedDat, String> {
    let header = HEADER
        .captures(xml)
        .ok()
        .flatten()
        .map(|c| c[1].to_string())
        .unwrap_or_default();
    let field = |n: &str| -> Option<String> {
        let re = Regex::new(&format!("<{n}>([^<]*)</{n}>")).ok()?;
        let v = re.captures(&header).ok()??[1].to_string();
        (!v.is_empty()).then(|| unescape(v.trim()))
    };
    let name = field("name")
        .or_else(|| field("description"))
        .ok_or("That doesn't look like a No-Intro or Redump DAT (no header name)")?;
    let mut roms = Vec::new();
    for g in GAMES.captures_iter(xml).flatten() {
        let game = unescape(&g[1]);
        for r in ROM.find_iter(&g[2]).flatten() {
            let tag = r.as_str();
            let sha1 = attr(tag, "sha1").map(|s| s.to_lowercase());
            let crc = attr(tag, "crc").map(|s| format!("{:0>8}", s.to_lowercase()));
            if sha1.is_none() && crc.is_none() {
                continue;
            }
            roms.push(DatRom {
                game: game.clone(),
                rom: attr(tag, "name").unwrap_or_default(),
                size: js_number(&attr(tag, "size").unwrap_or_default()),
                crc,
                sha1,
            });
        }
    }
    if roms.is_empty() {
        return Err("That DAT has no ROMs with checksums in it".into());
    }
    Ok(ParsedDat {
        name,
        version: field("version"),
        roms,
    })
}

// ---- Hashing -----------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hashes {
    pub size: u64,
    pub sha1: String,
    pub crc: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileHashes {
    pub full: Hashes,
    /// The same without a copier or iNES header, which No-Intro's DATs leave out.
    pub headerless: Option<Hashes>,
}

/// How many leading bytes are a header No-Intro doesn't count.
pub fn header_bytes(name: &str, size: u64, first: &[u8]) -> u64 {
    let at = |range: std::ops::Range<usize>| first.get(range).unwrap_or(&[]);
    if at(0..4) == b"NES\x1a" || at(0..4) == b"FDS\x1a" {
        return 16;
    }
    if at(0..4) == b"LYNX" {
        return 64;
    }
    if at(1..10) == b"ATARI7800" {
        return 128;
    }
    let lower = name.to_lowercase();
    if [".smc", ".sfc", ".swc", ".fig"].iter().any(|e| lower.ends_with(e)) && size % 1024 == 512 {
        return 512;
    }
    0
}

fn finish(sha: Sha1, crc: crc32fast::Hasher, size: u64) -> Hashes {
    Hashes {
        size,
        sha1: super::bios::hex(&sha.finalize()),
        crc: format!("{:08x}", crc.finalize()),
    }
}

pub fn hash_file(file: &Path, name: &str) -> std::io::Result<FileHashes> {
    let mut f = std::fs::File::open(file)?;
    let size = f.metadata()?.len();
    let mut first = vec![0u8; 128];
    let n = read_up_to(&mut f, &mut first)?;
    first.truncate(n);
    let skip = header_bytes(name, size, &first);
    let mut f = std::fs::File::open(file)?;
    let (mut sha, mut crc) = (Sha1::new(), crc32fast::Hasher::new());
    let mut bare = (skip > 0).then(|| (Sha1::new(), crc32fast::Hasher::new()));
    let mut buf = vec![0u8; 1024 * 1024];
    let mut pos = 0u64;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        let chunk = &buf[..n];
        sha.update(chunk);
        crc.update(chunk);
        if let Some((s, c)) = bare.as_mut()
            && pos + n as u64 > skip
        {
            let part = if pos >= skip {
                chunk
            } else {
                &chunk[(skip - pos) as usize..]
            };
            s.update(part);
            c.update(part);
        }
        pos += n as u64;
    }
    Ok(FileHashes {
        full: finish(sha, crc, size),
        headerless: bare.map(|(s, c)| finish(s, c, size - skip)),
    })
}

fn read_up_to(f: &mut std::fs::File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut got = 0;
    while got < buf.len() {
        let n = f.read(&mut buf[got..])?;
        if n == 0 {
            break;
        }
        got += n;
    }
    Ok(got)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipEntry {
    pub name: String,
    pub crc: String,
    pub size: u64,
}

/// A zip's entries with the CRC-32 and size its central directory records, so zipped ROMs need no unpacking.
pub fn zip_entries(file: &Path) -> std::io::Result<Vec<ZipEntry>> {
    use std::io::{Seek, SeekFrom};
    let bad = || std::io::Error::new(std::io::ErrorKind::InvalidData, "Not a zip file");
    let mut f = std::fs::File::open(file)?;
    let size = f.metadata()?.len();
    let tail_len = size.min(65557) as usize;
    let mut tail = vec![0u8; tail_len];
    f.seek(SeekFrom::Start(size - tail_len as u64))?;
    f.read_exact(&mut tail)?;
    let u32_at = |b: &[u8], i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    let u16_at = |b: &[u8], i: usize| u16::from_le_bytes([b[i], b[i + 1]]) as usize;
    if tail_len < 22 {
        return Err(bad());
    }
    let eocd = (0..=tail_len - 22)
        .rev()
        .find(|&i| u32_at(&tail, i) == 0x0605_4b50)
        .ok_or_else(bad)?;
    let cd_size = u32_at(&tail, eocd + 12) as usize;
    let cd_offset = u32_at(&tail, eocd + 16);
    if cd_offset == 0xffff_ffff {
        return Ok(vec![]); // ZIP64: not worth it for ROM sets
    }
    let mut cd = vec![0u8; cd_size];
    f.seek(SeekFrom::Start(cd_offset as u64))?;
    let n = read_up_to(&mut f, &mut cd)?;
    cd.truncate(n);
    let mut out = Vec::new();
    let mut p = 0;
    while p + 46 <= cd.len() && u32_at(&cd, p) == 0x0201_4b50 {
        let name_len = u16_at(&cd, p + 28);
        let extra = u16_at(&cd, p + 30);
        let comment = u16_at(&cd, p + 32);
        let end = (p + 46 + name_len).min(cd.len());
        let name = String::from_utf8_lossy(&cd[p + 46..end]).into_owned();
        if !name.ends_with('/') {
            out.push(ZipEntry {
                name,
                crc: format!("{:08x}", u32_at(&cd, p + 16)),
                size: u32_at(&cd, p + 24) as u64,
            });
        }
        p += 46 + name_len + extra + comment;
    }
    Ok(out)
}

// ---- The checker -------------------------------------------------------------------

pub fn dats(conn: &Connection) -> rusqlite::Result<Vec<RomDat>> {
    let mut st = conn.prepare(
        "SELECT d.*, (SELECT count(DISTINCT game) FROM rom_dat_roms WHERE dat_id = d.id) AS games, \
         (SELECT count(*) FROM rom_dat_roms WHERE dat_id = d.id) AS roms FROM rom_dats d ORDER BY name",
    )?;
    st.query_map([], |r| {
        Ok(RomDat {
            id: r.get("id")?,
            name: r.get("name")?,
            version: r.get("version")?,
            games: r.get("games")?,
            roms: r.get("roms")?,
            uploaded_at: r.get("uploaded_at")?,
        })
    })?
    .collect()
}

/// Adds a DAT, replacing an older one of the same name. Old results are checked again next time.
pub fn add_dat(conn: &Connection, xml: &str) -> Result<RomDat, String> {
    let dat = parse_dat(xml)?;
    let run = || -> rusqlite::Result<()> {
        let tx = conn.unchecked_transaction()?;
        tx.execute("DELETE FROM rom_dats WHERE name = ?", [&dat.name])?;
        tx.execute(
            "INSERT INTO rom_dats (name, version, uploaded_at) VALUES (?, ?, ?)",
            params![dat.name, dat.version, crate::scanner::now()],
        )?;
        let id = tx.last_insert_rowid();
        {
            let mut add =
                tx.prepare("INSERT INTO rom_dat_roms (dat_id, game, rom, size, crc, sha1) VALUES (?, ?, ?, ?, ?, ?)")?;
            for r in &dat.roms {
                add.execute(params![id, r.game, r.rom, r.size, r.crc, r.sha1])?;
            }
        }
        // Games that didn't match before might now.
        tx.execute("UPDATE rom_checks SET stamp = '' WHERE status != 'verified'", [])?;
        tx.commit()
    };
    run().map_err(|e| e.to_string())?;
    dats(conn)
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|d| d.name == dat.name)
        .ok_or_else(|| "The DAT went missing".into())
}

pub fn remove_dat(conn: &Connection, id: i64) -> rusqlite::Result<bool> {
    let gone = conn.execute("DELETE FROM rom_dats WHERE id = ?", [id])? > 0;
    if gone {
        conn.execute("UPDATE rom_checks SET stamp = ''", [])?;
    }
    Ok(gone)
}

fn check_row(r: &rusqlite::Row) -> rusqlite::Result<(RomCheck, String)> {
    let files: String = r.get("files")?;
    Ok((
        RomCheck {
            game_id: r.get("game_id")?,
            status: r.get("status")?,
            matched: r.get("matched")?,
            dat: r.get("dat")?,
            files: serde_json::from_str(&files).unwrap_or_default(),
            checked_at: r.get("checked_at")?,
        },
        r.get("stamp")?,
    ))
}

fn stored(conn: &Connection, game_id: &str) -> rusqlite::Result<Option<(RomCheck, String)>> {
    conn.query_row("SELECT * FROM rom_checks WHERE game_id = ?", [game_id], check_row)
        .optional()
}

pub fn result(conn: &Connection, game_id: &str) -> rusqlite::Result<Option<RomCheck>> {
    Ok(stored(conn, game_id)?.map(|(c, _)| c))
}

/// A game's files, which can change without its id changing.
pub fn stamp_of(files: &[GameFile]) -> String {
    files
        .iter()
        .map(|f| format!("{}:{}:{}", f.path, f.size, f.modified_at))
        .collect::<Vec<_>>()
        .join("|")
}

/// The stored result when nothing changed since it was made (and the check isn't forced).
pub fn fresh(conn: &Connection, game: &GameDetail, force: bool) -> rusqlite::Result<Option<RomCheck>> {
    let stamp = stamp_of(&game.files);
    Ok(stored(conn, &game.summary.id)?
        .filter(|(_, s)| !force && *s == stamp)
        .map(|(c, _)| c))
}

/// What reading one file found, before looking it up in the DATs.
pub enum FileRead {
    Zip(String, Vec<ZipEntry>),
    File(String, FileHashes),
}

/// Reads a game's files (the slow part, done without the database). The count is files that
/// can't be looked into without unpacking.
pub fn read_files(games_dir: &Path, game: &GameDetail) -> std::io::Result<(Vec<FileRead>, usize)> {
    let mut out = Vec::new();
    let mut opaque = 0;
    for f in &game.files {
        if is(&SKIP, &f.path) {
            continue;
        }
        if is(&OPAQUE, &f.path) {
            opaque += 1;
            continue;
        }
        let full = crate::scanner::resolve_game_file(games_dir, game.summary.layout, &game.summary.source, &f.path)
            .ok_or_else(|| std::io::Error::other("Path escapes the games folder"))?;
        if f.path.to_lowercase().ends_with(".zip") {
            out.push(FileRead::Zip(f.path.clone(), zip_entries(&full).unwrap_or_default()));
            continue;
        }
        out.push(FileRead::File(f.path.clone(), hash_file(&full, &f.path)?));
    }
    Ok((out, opaque))
}

type Match = (String, String);

fn by_sha1(conn: &Connection, sha1: &str) -> rusqlite::Result<Option<Match>> {
    conn.query_row(
        "SELECT r.game, d.name AS dat FROM rom_dat_roms r JOIN rom_dats d ON d.id = r.dat_id WHERE r.sha1 = ? LIMIT 1",
        [sha1],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
}

fn by_crc(conn: &Connection, crc: &str, size: u64) -> rusqlite::Result<Option<Match>> {
    conn.query_row(
        "SELECT r.game, d.name AS dat FROM rom_dat_roms r JOIN rom_dats d ON d.id = r.dat_id WHERE r.crc = ? AND r.size = ? LIMIT 1",
        params![crc, size as i64],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
}

/// Looks the files up in the DATs and stores the verdict.
pub fn record(conn: &Connection, game: &GameDetail, reads: Vec<FileRead>, opaque: usize) -> rusqlite::Result<RomCheck> {
    let mut files = Vec::new();
    let mut matches: Vec<Match> = Vec::new();
    for r in reads {
        match r {
            FileRead::Zip(path, entries) => {
                for e in entries {
                    let m = by_crc(conn, &e.crc, e.size)?;
                    files.push(RomFileCheck {
                        path: format!("{path}/{}", e.name),
                        matched: m.as_ref().map(|m| m.0.clone()),
                        sha1: None,
                    });
                    matches.extend(m);
                }
            }
            FileRead::File(path, h) => {
                let mut m = by_sha1(conn, &h.full.sha1)?;
                if m.is_none()
                    && let Some(b) = &h.headerless
                {
                    m = by_sha1(conn, &b.sha1)?;
                }
                if m.is_none() {
                    m = by_crc(conn, &h.full.crc, h.full.size)?;
                }
                if m.is_none()
                    && let Some(b) = &h.headerless
                {
                    m = by_crc(conn, &b.crc, b.size)?;
                }
                files.push(RomFileCheck {
                    path,
                    matched: m.as_ref().map(|m| m.0.clone()),
                    sha1: Some(h.full.sha1),
                });
                matches.extend(m);
            }
        }
    }
    let hits = files.iter().filter(|f| f.matched.is_some()).count();
    let status = if files.is_empty() {
        if opaque > 0 { "unchecked" } else { "unknown" }
    } else if hits == files.len() && opaque == 0 {
        "verified"
    } else if hits > 0 {
        "partial"
    } else if opaque > 0 {
        "unchecked"
    } else {
        "unknown"
    };
    let best = matches.into_iter().next();
    let check = RomCheck {
        game_id: game.summary.id.clone(),
        status: status.into(),
        matched: best.as_ref().map(|b| b.0.clone()),
        dat: best.map(|b| b.1),
        files,
        checked_at: crate::scanner::now(),
    };
    conn.execute(
        "INSERT INTO rom_checks (game_id, status, matched, dat, files, stamp, checked_at) VALUES (?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT(game_id) DO UPDATE SET status = excluded.status, matched = excluded.matched, dat = excluded.dat, \
         files = excluded.files, stamp = excluded.stamp, checked_at = excluded.checked_at",
        params![
            check.game_id,
            check.status,
            check.matched,
            check.dat,
            serde_json::to_string(&check.files).unwrap_or_else(|_| "[]".into()),
            stamp_of(&game.files),
            check.checked_at
        ],
    )?;
    Ok(check)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_dats_and_spots_headers() {
        let dat = parse_dat(
            r#"<datafile><header><name>Nintendo - SNES</name><version>20261101</version></header>
            <game name="A (USA)"><rom name="a.sfc" size="4096" crc="00000000" sha1="ABC"/></game>
            <game name="Zipped &amp; Fine (Europe)"><rom name="z.sfc" size="5" crc="abcd"/></game>
            <game name="No sums"><rom name="n.sfc" size="5"/></game></datafile>"#,
        )
        .unwrap();
        assert_eq!(dat.name, "Nintendo - SNES");
        assert_eq!(dat.version.as_deref(), Some("20261101"));
        assert_eq!(dat.roms.len(), 2);
        assert_eq!(dat.roms[0].sha1.as_deref(), Some("abc"));
        assert_eq!(dat.roms[1].game, "Zipped & Fine (Europe)");
        assert_eq!(dat.roms[1].crc.as_deref(), Some("0000abcd"));
        assert!(parse_dat("<html></html>").is_err());
        assert_eq!(header_bytes("a.nes", 8208, b"NES\x1a"), 16);
        assert_eq!(header_bytes("a.smc", 4096 + 512, &[0; 16]), 512);
        assert_eq!(header_bytes("a.sfc", 4096, &[0; 16]), 0);
    }
}
