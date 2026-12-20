//! Ludusavi's manifest (github.com/mtkennerly/ludusavi-manifest): where thousands of PC games
//! keep their saves. Downloaded once a week into the data folder and looked up by Steam or GOG
//! id, or by title, for other stores' games. Port of packages/server/src/saves/ludusavi.ts.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, Instant, SystemTime};

use fancy_regex::Regex;
use serde::Serialize;

use crate::metadata::http::{Req, SharedFetch};

pub const MANIFEST_URL: &str =
    "https://raw.githubusercontent.com/mtkennerly/ludusavi-manifest/master/data/manifest.yaml";
const WEEK: Duration = Duration::from_secs(7 * 24 * 3600);

/// One place a game keeps saves or settings, in the placeholders LootDen's apps expand.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SaveLocation {
    pub template: String,
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ManifestGame {
    pub name: String,
    pub locations: Vec<SaveLocation>,
}

#[derive(Debug, Clone, Copy)]
struct Entry {
    start: usize,
    end: usize,
}

/// "Stardew Valley™: Deluxe" and "stardew valley deluxe" match.
pub fn manifest_key(title: &str) -> String {
    title
        .to_lowercase()
        .replace(['™', '®', '©'], "")
        .replace('&', "and")
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .collect()
}

/// A YAML key or scalar, unquoted.
pub fn unquote(s: &str) -> String {
    let t = s.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        let inner = &t[1..t.len() - 1];
        let mut out = String::new();
        let mut it = inner.chars().peekable();
        while let Some(c) = it.next() {
            if c == '\\' {
                match it.peek() {
                    Some(&n @ ('"' | '\\' | '/')) => {
                        out.push(n);
                        it.next();
                    }
                    Some('t') => {
                        out.push('\t');
                        it.next();
                    }
                    _ => out.push(c),
                }
            } else {
                out.push(c);
            }
        }
        return out;
    }
    if t.len() >= 2 && t.starts_with('\'') && t.ends_with('\'') {
        return t[1..t.len() - 1].replace("''", "'");
    }
    t.to_string()
}

/// The key of a "key:" or "key: value" line (keys may be quoted and contain ": ").
fn key_of(line: &str) -> Option<(String, String)> {
    let t = line.trim_start();
    let b = t.as_bytes();
    if let Some(&q) = b.first().filter(|q| **q == b'"' || **q == b'\'') {
        let mut i = 1;
        while i < b.len() {
            // A backslash escape in "..." and a doubled '' in '...' both skip two bytes.
            if (q == b'"' && b[i] == b'\\') || (b[i] == q && q == b'\'' && b.get(i + 1) == Some(&b'\'')) {
                i += 2;
            } else if b[i] == q {
                break;
            } else {
                i += 1;
            }
        }
        if b.get(i + 1) != Some(&b':') {
            return None;
        }
        return Some((unquote(&t[..i + 1]), t[i + 2..].trim().to_string()));
    }
    static KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([^:]+?):(?:\s+(.*))?$").unwrap());
    let c = KEY.captures(t).ok()??;
    Some((
        c[1].trim().to_string(),
        c.get(2).map(|m| m.as_str().trim().to_string()).unwrap_or_default(),
    ))
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// A manifest path as a Windows save template, or None when it can't be used.
pub fn manifest_path_to_template(p: &str) -> Option<String> {
    static PH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[A-Za-z]+>").unwrap());
    static GOOD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\{game\}|%[A-Z]+%)").unwrap());
    let mut unknown = false;
    let out = PH.replace_all(p, |c: &fancy_regex::Captures| {
        let v = match &c[0] {
            "<base>" => Some("{game}"),
            "<home>" => Some("%USERPROFILE%"),
            "<storeUserId>" => Some("*"),
            "<osUserName>" => Some("%USERNAME%"),
            "<winAppData>" => Some("%APPDATA%"),
            "<winLocalAppData>" => Some("%LOCALAPPDATA%"),
            "<winLocalAppDataLow>" => Some("%USERPROFILE%/AppData/LocalLow"),
            "<winDocuments>" => Some("%DOCUMENTS%"),
            "<winPublic>" => Some("%PUBLIC%"),
            "<winProgramData>" => Some("%PROGRAMDATA%"),
            "<winDir>" => Some("%WINDIR%"),
            // Places LootDen can't work out on its own, or that aren't on Windows.
            _ => None,
        };
        if v.is_none() {
            unknown = true;
        }
        v.unwrap_or("").to_string()
    });
    if unknown || !GOOD.is_match(&out).unwrap_or(false) {
        return None;
    }
    Some(out.replace('\\', "/").trim_end_matches('/').to_string())
}

#[derive(Default)]
struct When {
    os: Option<String>,
    store: Option<String>,
}

struct Current {
    path: String,
    tags: Vec<String>,
    when: Vec<When>,
    section: String,
}

/// Reads one game's block of the manifest: only what a Windows PC (or Wine) can back up is kept.
pub fn parse_game_block(block: &str, store: Option<&str>) -> Vec<SaveLocation> {
    let mut out: Vec<SaveLocation> = Vec::new();
    let mut in_files = false;
    let mut cur: Option<Current> = None;
    let flush = |cur: &mut Option<Current>, out: &mut Vec<SaveLocation>| {
        let Some(c) = cur.take() else { return };
        let ok = c.when.is_empty()
            || c.when.iter().any(|w| {
                w.os.as_deref().is_none_or(|o| o.is_empty() || o == "windows")
                    && (w.store.as_deref().is_none_or(str::is_empty)
                        || store.is_none_or(str::is_empty)
                        || w.store.as_deref() == store)
            });
        if let Some(template) = ok.then(|| manifest_path_to_template(&c.path)).flatten()
            && !out.iter().any(|o| o.template == template)
        {
            out.push(SaveLocation { template, tags: c.tags });
        }
    };
    for line in block.split('\n').skip(1) {
        if line.trim().is_empty() {
            continue;
        }
        let ind = indent(line);
        if ind == 2 {
            flush(&mut cur, &mut out);
            in_files = line.trim() == "files:";
            continue;
        }
        if !in_files {
            continue;
        }
        if ind == 4 {
            flush(&mut cur, &mut out);
            cur = key_of(line).map(|(k, _)| Current {
                path: k,
                tags: vec![],
                when: vec![],
                section: String::new(),
            });
            continue;
        }
        let Some(c) = cur.as_mut() else { continue };
        let t = line.trim();
        if ind == 6 {
            c.section = t.strip_suffix(':').unwrap_or(t).to_string();
            continue;
        }
        if c.section == "tags" && t.starts_with("- ") {
            c.tags.push(unquote(&t[2..]));
        } else if c.section == "when" {
            let item = t.starts_with("- ");
            let kv = key_of(if item { &t[2..] } else { t });
            if item || c.when.is_empty() {
                c.when.push(When::default());
            }
            if let (Some((k, v)), Some(w)) = (kv, c.when.last_mut()) {
                match k.as_str() {
                    "os" => w.os = Some(unquote(&v)),
                    "store" => w.store = Some(unquote(&v)),
                    _ => {}
                }
            }
        }
    }
    flush(&mut cur, &mut out);
    out
}

#[derive(Default)]
struct Index {
    text: String,
    names: Vec<(String, Entry)>,
    by_title: HashMap<String, usize>,
    by_steam: HashMap<String, usize>,
    by_gog: HashMap<String, usize>,
    loaded_at: Option<Instant>,
}

pub struct LudusaviManifest {
    file: PathBuf,
    fetch: SharedFetch,
    index: std::sync::RwLock<Index>,
    loading: tokio::sync::Mutex<()>,
}

impl LudusaviManifest {
    pub fn new(data_dir: &Path, fetch: SharedFetch) -> Self {
        Self {
            file: data_dir.join("ludusavi").join("manifest.yaml"),
            fetch,
            index: Default::default(),
            loading: Default::default(),
        }
    }

    pub fn size(&self) -> usize {
        self.index.read().unwrap_or_else(|e| e.into_inner()).names.len()
    }

    /// Builds the lookup tables from the manifest's text.
    pub fn index(&self, text: String) {
        let mut ix = Index::default();
        let mut pos = 0;
        let mut cur: Option<usize> = None;
        let mut section = String::new();
        let len = text.len();
        while pos < len {
            let nl = text[pos..].find('\n').map(|i| pos + i).unwrap_or(len);
            let line = text[pos..nl].strip_suffix('\r').unwrap_or(&text[pos..nl]);
            let first = line.chars().next();
            if let Some(c) = first.filter(|c| ![' ', '#', '-'].contains(c) && line != "---") {
                let _ = c;
                if let Some(i) = cur {
                    ix.names[i].1.end = pos;
                }
                cur = key_of(line).map(|(name, _)| {
                    ix.names.push((name.clone(), Entry { start: pos, end: len }));
                    let i = ix.names.len() - 1;
                    let key = manifest_key(&name);
                    if !key.is_empty() {
                        ix.by_title.entry(key).or_insert(i);
                    }
                    i
                });
                section.clear();
            } else if let Some(i) = cur {
                if line.starts_with("  ") && line.as_bytes().get(2) != Some(&b' ') {
                    section = line.trim().to_string();
                } else if (section == "steam:" || section == "gog:") && line.starts_with("    id: ") {
                    let id = unquote(&line[8..]);
                    if section == "steam:" {
                        ix.by_steam.insert(id, i);
                    } else {
                        ix.by_gog.insert(id, i);
                    }
                }
            }
            pos = nl + 1;
        }
        ix.text = text;
        ix.loaded_at = Some(Instant::now());
        *self.index.write().unwrap_or_else(|e| e.into_inner()) = ix;
    }

    /// Loads the manifest, downloading it when missing or a week old.
    pub async fn ensure(&self) -> Result<(), String> {
        let fresh = |s: &Self| {
            let ix = s.index.read().unwrap_or_else(|e| e.into_inner());
            !ix.names.is_empty() && ix.loaded_at.is_some_and(|t| t.elapsed() < WEEK)
        };
        if fresh(self) {
            return Ok(());
        }
        let _one = self.loading.lock().await;
        if fresh(self) {
            return Ok(());
        }
        let age = std::fs::metadata(&self.file)
            .and_then(|m| m.modified())
            .ok()
            .map(|t| SystemTime::now().duration_since(t).unwrap_or_default());
        if age.is_none_or(|a| a > WEEK)
            && let Err(e) = self.download().await
            && age.is_none()
        {
            // An old copy is better than none.
            return Err(format!("Couldn't download Ludusavi's save list: {e}"));
        }
        let text = tokio::fs::read_to_string(&self.file).await.map_err(|e| e.to_string())?;
        self.index(text);
        Ok(())
    }

    async fn download(&self) -> Result<(), String> {
        let res = self
            .fetch
            .fetch(Req::get(MANIFEST_URL).timeout(Duration::from_secs(120)))
            .await?;
        if !res.ok() {
            return Err(format!("GitHub answered {}", res.status));
        }
        let body = String::from_utf8_lossy(&res.body).into_owned();
        static LOOKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^\S.*:\s*$").unwrap());
        let head: String = body.chars().take(2000).collect();
        if !LOOKS.is_match(&head).unwrap_or(false) {
            return Err("That isn't the Ludusavi manifest".into());
        }
        let dir = self.file.parent().ok_or("No folder")?;
        tokio::fs::create_dir_all(dir).await.map_err(|e| e.to_string())?;
        let part = PathBuf::from(format!("{}.part", self.file.display()));
        tokio::fs::write(&part, body).await.map_err(|e| e.to_string())?;
        tokio::fs::rename(&part, &self.file).await.map_err(|e| e.to_string())
    }

    /// A game's save locations: by Steam id for Steam games, GOG id for GOG, else by title.
    pub fn find(
        &self,
        title: &str,
        steam_app_id: Option<&str>,
        gog_id: Option<&str>,
        store: Option<&str>,
    ) -> Option<ManifestGame> {
        static EDITION: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?i)\s*[:-]\s*(game of the year|goty|definitive|deluxe|complete|enhanced|remastered|anniversary)( edition)?\s*$").unwrap()
        });
        let ix = self.index.read().unwrap_or_else(|e| e.into_inner());
        let i = steam_app_id
            .filter(|s| !s.is_empty())
            .and_then(|s| ix.by_steam.get(s))
            .or_else(|| gog_id.filter(|s| !s.is_empty()).and_then(|g| ix.by_gog.get(g)))
            .or_else(|| ix.by_title.get(&manifest_key(title)))
            .or_else(|| ix.by_title.get(&manifest_key(&EDITION.replace(title, ""))))?;
        let (name, e) = &ix.names[*i];
        Some(ManifestGame {
            name: name.clone(),
            locations: parse_game_block(&ix.text[e.start..e.end], store),
        })
    }
}
