//! PS3 licence files (.rap) an admin uploads for a game, kept in `<data>/licences/<game id>/`
//! under the name the emulator looks for: port of packages/server/src/emulation/licences.ts.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use fancy_regex::Regex;
use lootden_shared::GameDetail;
use lootden_shared::licences::{GameLicence, RAP_BYTES, content_id_in, pkg_content_id, rap_file_name};

/// Game ids are hashes; anything else never becomes part of a path.
static SAFE_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]{1,128}$").unwrap());
static RAP_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z0-9_-]+\.rap$").unwrap());

fn is(re: &Regex, s: &str) -> bool {
    re.is_match(s).unwrap_or(false)
}

fn game_dir(data_dir: &Path, game_id: &str) -> Result<PathBuf, String> {
    if !is(&SAFE_ID, game_id) {
        return Err("Not a game id".into());
    }
    Ok(data_dir.join("licences").join(game_id))
}

pub fn list(data_dir: &Path, game_id: &str) -> Result<Vec<GameLicence>, String> {
    let dir = game_dir(data_dir, game_id)?;
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| e.file_name().into_string().ok())
                .filter(|n| is(&RAP_NAME, n))
                .collect()
        })
        .unwrap_or_default();
    // JavaScript's default sort: by UTF-16 code units; these names are ASCII.
    names.sort();
    let mut out = Vec::new();
    for name in names {
        let Ok(meta) = std::fs::metadata(dir.join(&name)) else {
            continue;
        };
        if meta.is_file() {
            out.push(GameLicence {
                content_id: name[..name.len() - 4].to_string(),
                size: meta.len(),
                uploaded_at: crate::scanner::mtime(&meta),
                name,
            });
        }
    }
    Ok(out)
}

/// The file on disk, or None when the game has no licence by that name.
pub fn path(data_dir: &Path, game_id: &str, name: &str) -> Result<Option<PathBuf>, String> {
    if !is(&RAP_NAME, name) {
        return Ok(None);
    }
    let file = game_dir(data_dir, game_id)?.join(name);
    Ok(std::fs::metadata(&file).is_ok_and(|m| m.is_file()).then_some(file))
}

/// Stores a licence for a game. The name has to carry the content id it unlocks; a licence
/// saved as "license(1).rap" takes the content id from the game's one PKG instead.
pub fn add(
    data_dir: &Path,
    games_dir: &Path,
    game: &GameDetail,
    uploaded: &str,
    data: &[u8],
) -> Result<GameLicence, String> {
    if game.summary.platform != "ps3" {
        return Err("Licence files are for PS3 games".into());
    }
    if !uploaded.to_lowercase().ends_with(".rap") {
        return Err("Upload the game's .rap file".into());
    }
    if data.len() != RAP_BYTES {
        return Err(format!("A .rap file is {RAP_BYTES} bytes; this one is {}", data.len()));
    }
    let base = uploaded.rsplit(['/', '\\']).next().unwrap_or(uploaded);
    let content_id = content_id_in(base)
        .or_else(|| package_content_id(games_dir, game))
        .ok_or("Name the file after the content id it unlocks, like UP0001-BLUS30001_00-0000000000000001.rap (the emulator looks for it by that name)")?;
    let name = rap_file_name(&content_id)?;
    let dir = game_dir(data_dir, &game.summary.id)?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let temp = dir.join(format!(".{name}.uploading"));
    std::fs::write(&temp, data).map_err(|e| e.to_string())?;
    std::fs::rename(&temp, dir.join(&name)).map_err(|e| e.to_string())?;
    list(data_dir, &game.summary.id)?
        .into_iter()
        .find(|l| l.name == name)
        .ok_or_else(|| "The licence went missing".into())
}

pub fn remove(data_dir: &Path, game_id: &str, name: &str) -> Result<bool, String> {
    match path(data_dir, game_id, name)? {
        Some(f) => {
            let _ = std::fs::remove_file(f);
            Ok(true)
        }
        None => Ok(false),
    }
}

/// The content id in the header of a game's one PKG, when it has exactly one.
fn package_content_id(games_dir: &Path, game: &GameDetail) -> Option<String> {
    let pkgs: Vec<_> = game
        .files
        .iter()
        .filter(|f| f.path.to_lowercase().ends_with(".pkg"))
        .collect();
    if pkgs.len() != 1 {
        return None;
    }
    let full = crate::scanner::resolve_game_file(games_dir, game.summary.layout, &game.summary.source, &pkgs[0].path)?;
    let mut head = Vec::with_capacity(0x30 + 36);
    std::fs::File::open(full)
        .ok()?
        .take(0x30 + 36)
        .read_to_end(&mut head)
        .ok()?;
    pkg_content_id(&head)
}
