//! Stardew Valley mods (SMAPI) shared by the household. Port of the TS `shared/src/stardewmods.ts`.
//!
//! The server keeps one mod set: each mod's zip as downloaded (from Nexus, or uploaded), what its
//! manifest.json files say, and whether an admin has it switched on. The desktop app makes each
//! PC's Mods folder match that set, so co-op players always have the same mods. A mod is switched
//! off by putting a dot in front of its folder's name, which SMAPI skips.

use std::cmp::Ordering;
use std::sync::LazyLock;

use fancy_regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::collate::locale_compare_base;

pub const STARDEW_STEAM_APP_ID: &str = "413150";
pub const STARDEW_NEXUS_URL: &str = "https://www.nexusmods.com/stardewvalley/mods";

fn re(src: &str) -> Regex {
    Regex::new(src).expect("valid regex")
}

/// Whether a game is Stardew Valley, by its Steam app id or its title.
pub fn is_stardew(steam_app_id: Option<&str>, title: Option<&str>) -> bool {
    static TITLE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)stardew\s*valley"));
    steam_app_id == Some(STARDEW_STEAM_APP_ID) || TITLE.is_match(title.unwrap_or("")).unwrap_or(false)
}

/// A mod another mod needs. SMAPI treats a dependency as required unless it says IsRequired: false.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SmapiDependency {
    pub unique_id: String,
    pub minimum_version: Option<String>,
    pub required: bool,
}

/// What one manifest.json says about the mod in its folder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SmapiManifest {
    pub unique_id: String,
    pub name: String,
    pub author: Option<String>,
    pub version: String,
    pub description: Option<String>,
    /// For a content pack, the mod that loads it (Content Patcher, for "[CP]" packs).
    pub content_pack_for: Option<SmapiDependency>,
    pub dependencies: Vec<SmapiDependency>,
    /// Like "Nexus:1915", where SMAPI checks for updates.
    pub update_keys: Vec<String>,
    /// The mod's folder inside the zip ("" for a manifest at the top), "/" between folders.
    pub folder: String,
}

/// SMAPI's own mods, installed with it in every Mods folder; LootDen leaves them alone.
pub fn is_smapi_bundled(unique_id: &str) -> bool {
    unique_id.len() >= 6 && unique_id[..6].eq_ignore_ascii_case("SMAPI.")
}

/// Lets manifest.json be what SMAPI accepts: a BOM, // and /* comments, trailing commas.
fn loose_json(text: &str) -> Option<Value> {
    let src: Vec<char> = text.strip_prefix('\u{feff}').unwrap_or(text).chars().collect();
    let mut out = String::with_capacity(src.len());
    let mut in_string = false;
    let mut i = 0;
    while i < src.len() {
        let c = src[i];
        if in_string {
            out.push(c);
            if c == '\\' {
                i += 1;
                if let Some(&n) = src.get(i) {
                    out.push(n);
                }
            } else if c == '"' {
                in_string = false;
            }
        } else if c == '"' {
            in_string = true;
            out.push(c);
        } else if c == '/' && src.get(i + 1) == Some(&'/') {
            while i < src.len() && src[i] != '\n' {
                i += 1;
            }
            out.push('\n');
        } else if c == '/' && src.get(i + 1) == Some(&'*') {
            i += 2;
            while i < src.len() && !(src[i] == '*' && src.get(i + 1) == Some(&'/')) {
                i += 1;
            }
            i += 1;
        } else {
            out.push(c);
        }
        i += 1;
    }
    static TRAILING: LazyLock<Regex> = LazyLock::new(|| re(r",(\s*[}\]])"));
    serde_json::from_str(&TRAILING.replace_all(&out, "$1")).ok()
}

/// A key of a manifest, whatever its case (SMAPI doesn't mind "UniqueID" or "uniqueId").
fn pick<'a>(obj: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    obj.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v)
}

/// `Number(x)` for the values a manifest holds.
fn js_number(v: Option<&Value>) -> f64 {
    match v {
        None | Some(Value::Null) => 0.0,
        Some(Value::Bool(b)) => f64::from(u8::from(*b)),
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                0.0
            } else {
                t.parse().unwrap_or(f64::NAN)
            }
        }
        Some(_) => f64::NAN,
    }
}

/// `String(n)` for a number, as JavaScript writes it (no ".0" on whole numbers).
pub fn js_number_text(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e21 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

fn number_text(n: &serde_json::Number) -> String {
    if let Some(i) = n.as_i64() {
        i.to_string()
    } else if let Some(u) = n.as_u64() {
        u.to_string()
    } else {
        js_number_text(n.as_f64().unwrap_or(0.0))
    }
}

/// Collapses runs of white space to one space and trims, as `.replace(/\s+/g, " ").trim()` does.
pub fn squash_spaces(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The first `max` characters (UTF-16 units in TS; characters here).
pub fn cut(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

fn text(v: Option<&Value>, max: usize) -> Option<String> {
    let s = match v? {
        Value::Number(n) => number_text(n),
        Value::String(s) => s.clone(),
        _ => return None,
    };
    let s = cut(&squash_spaces(&s), max);
    (!s.is_empty()).then_some(s)
}

/// SMAPI versions can be strings ("1.2.3") or, in old manifests, { MajorVersion, MinorVersion, PatchVersion }.
fn version_of(v: Option<&Value>) -> Option<String> {
    if let Some(v @ (Value::Object(_) | Value::Array(_))) = v {
        let empty = Map::new();
        let o = v.as_object().unwrap_or(&empty);
        let parts: Vec<f64> = ["MajorVersion", "MinorVersion", "PatchVersion"]
            .iter()
            .map(|k| js_number(pick(o, k).filter(|v| !v.is_null())))
            .collect();
        return parts
            .iter()
            .all(|n| n.is_finite())
            .then(|| parts.iter().map(|n| js_number_text(*n)).collect::<Vec<_>>().join("."));
    }
    text(v, 60)
}

fn dependency_of(v: &Value, required_by_default: bool) -> Option<SmapiDependency> {
    let o = match v {
        Value::Object(o) => o,
        _ => return None,
    };
    let unique_id = text(pick(o, "UniqueID"), 200)?;
    Some(SmapiDependency {
        unique_id,
        minimum_version: version_of(pick(o, "MinimumVersion")),
        required: pick(o, "IsRequired")
            .and_then(Value::as_bool)
            .unwrap_or(required_by_default),
    })
}

/// Reads a manifest.json; None when it isn't one (no UniqueID, or not JSON at all).
pub fn parse_smapi_manifest(text_in: &str, folder: &str) -> Option<SmapiManifest> {
    let raw = loose_json(text_in)?;
    let o = raw.as_object()?;
    let unique_id = text(pick(o, "UniqueID"), 200)?;
    let dependencies = match pick(o, "Dependencies") {
        Some(Value::Array(a)) => a.iter().filter_map(|d| dependency_of(d, true)).take(50).collect(),
        _ => vec![],
    };
    let update_keys = match pick(o, "UpdateKeys") {
        Some(Value::Array(a)) => a.iter().filter_map(|k| text(Some(k), 100)).take(10).collect(),
        _ => vec![],
    };
    let folder = folder.replace('\\', "/");
    Some(SmapiManifest {
        name: text(pick(o, "Name"), 200).unwrap_or_else(|| unique_id.clone()),
        author: text(pick(o, "Author"), 200),
        version: version_of(pick(o, "Version")).unwrap_or_else(|| "0.0.0".into()),
        description: text(pick(o, "Description"), 500),
        content_pack_for: pick(o, "ContentPackFor").and_then(|d| dependency_of(d, true)),
        dependencies,
        update_keys,
        folder: folder.trim_matches('/').to_string(),
        unique_id,
    })
}

/// `parseInt(n, 10) || 0`: the leading digits of a part.
fn leading_int(s: &str) -> i64 {
    let s = s.trim_start();
    let (sign, rest) = match s.strip_prefix('-') {
        Some(r) => (-1, r),
        None => (1, s.strip_prefix('+').unwrap_or(s)),
    };
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse::<i64>().map(|n| sign * n).unwrap_or(0)
}

/// `a.localeCompare(b, undefined, { numeric: true, sensitivity: "base" })`, near enough: runs of
/// digits compare as numbers, the rest by base letters.
fn compare_numeric_base(a: &str, b: &str) -> Ordering {
    fn runs(s: &str) -> Vec<(bool, String)> {
        let mut out: Vec<(bool, String)> = Vec::new();
        for c in s.chars() {
            let d = c.is_ascii_digit();
            match out.last_mut() {
                Some((kind, run)) if *kind == d => run.push(c),
                _ => out.push((d, c.to_string())),
            }
        }
        out
    }
    let (x, y) = (runs(a), runs(b));
    for (p, q) in x.iter().zip(&y) {
        let ord = if p.0 && q.0 {
            let (m, n) = (p.1.trim_start_matches('0'), q.1.trim_start_matches('0'));
            m.len().cmp(&n.len()).then_with(|| m.cmp(n))
        } else {
            locale_compare_base(&p.1, &q.1)
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }
    x.len().cmp(&y.len())
}

/// Compares two mod versions the way SMAPI does, near enough: numbers part by part, and a version
/// with a prerelease tag ("1.2.0-beta") before the same version without one. Returns -1, 0 or 1.
pub fn compare_mod_versions(a: &str, b: &str) -> i32 {
    let split = |v: &str| {
        let t = v.trim();
        let t = t.strip_prefix(['v', 'V']).unwrap_or(t);
        let mut parts = t.split(['-', '+']);
        let main = parts.next().unwrap_or("");
        let tag = parts.collect::<Vec<_>>().join("-");
        (main.split('.').map(leading_int).collect::<Vec<_>>(), tag)
    };
    let (x, y) = (split(a), split(b));
    for i in 0..x.0.len().max(y.0.len()) {
        let d = x.0.get(i).copied().unwrap_or(0) - y.0.get(i).copied().unwrap_or(0);
        if d != 0 {
            return d.signum() as i32;
        }
    }
    if x.1 == y.1 {
        return 0;
    }
    if x.1.is_empty() {
        return 1;
    }
    if y.1.is_empty() {
        return -1;
    }
    compare_numeric_base(&x.1, &y.1) as i32
}

/// The Nexus mod page an update key points to ("Nexus:1915"), if it has one.
pub fn stardew_nexus_url(update_keys: &[String]) -> Option<String> {
    static NEXUS: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^nexus\s*:\s*(\d+)"));
    update_keys.iter().find_map(|k| {
        let c = NEXUS.captures(k).ok()??;
        Some(format!("{STARDEW_NEXUS_URL}/{}", &c[1]))
    })
}

/// One mod in the shared set: a zip, which may hold several SMAPI mods (a mod and its content pack).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StardewMod {
    pub id: i64,
    pub title: String,
    pub file_name: String,
    pub size_bytes: i64,
    /// The folder the zip goes into in Mods (switched off, it's ".<folder>").
    pub folder: String,
    /// Switched on for every PC. Only an admin can switch mods on or off.
    pub enabled: bool,
    pub mods: Vec<SmapiManifest>,
    pub source_url: Option<String>,
    pub added_by: Option<String>,
    pub added_at: String,
    /// Changes when a newer zip replaces this one; PCs that installed an older one update.
    pub updated_at: String,
    /// Whether the viewer can delete it or rename it (who added it, or an admin).
    pub can_manage: bool,
}

/// Something a switched-on mod needs that the set doesn't have on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StardewProblem {
    pub mod_id: i64,
    pub mod_name: String,
    pub needs: String,
    /// "missing": not in the set; "off": in the set but switched off; "too-old": on, but older than needed.
    pub kind: String,
    pub needs_name: Option<String>,
    pub minimum_version: Option<String>,
    pub have_version: Option<String>,
}

/// A map that keeps keys in the order first set, like a JavaScript `Map`.
struct Ordered<T>(Vec<(String, T)>);

impl<T> Ordered<T> {
    fn new() -> Self {
        Self(Vec::new())
    }
    fn set(&mut self, key: String, value: T) {
        match self.0.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = value,
            None => self.0.push((key, value)),
        }
    }
    fn get(&self, key: &str) -> Option<&T> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }
}

/// What the switched-on mods need that the set doesn't give them. SMAPI itself is never "missing".
pub fn stardew_problems(set: &[StardewMod]) -> Vec<StardewProblem> {
    let mut on = Ordered::new();
    let mut off = Ordered::new();
    for pkg in set {
        for m in &pkg.mods {
            let map = if pkg.enabled { &mut on } else { &mut off };
            map.set(m.unique_id.to_lowercase(), m);
        }
    }
    let mut out = Vec::new();
    for pkg in set.iter().filter(|p| p.enabled) {
        for m in &pkg.mods {
            let needs = m
                .content_pack_for
                .iter()
                .chain(m.dependencies.iter().filter(|d| d.required));
            for d in needs {
                let key = d.unique_id.to_lowercase();
                if is_smapi_bundled(&d.unique_id) || key == "pathoschild.smapi" {
                    continue;
                }
                let base = |kind: &str, needs_name: Option<String>, have_version: Option<String>| StardewProblem {
                    mod_id: pkg.id,
                    mod_name: m.name.clone(),
                    needs: d.unique_id.clone(),
                    kind: kind.into(),
                    needs_name,
                    minimum_version: d.minimum_version.clone(),
                    have_version,
                };
                if let Some(have) = on.get(&key) {
                    if let Some(min) = &d.minimum_version
                        && compare_mod_versions(&have.version, min) < 0
                    {
                        out.push(base("too-old", Some(have.name.clone()), Some(have.version.clone())));
                    }
                } else {
                    let switched_off = off.get(&key);
                    out.push(base(
                        if switched_off.is_some() { "off" } else { "missing" },
                        switched_off.map(|m| m.name.clone()),
                        switched_off.map(|m| m.version.clone()),
                    ));
                }
            }
        }
    }
    out
}

/// A SMAPI mod as a PC reports it: in its Mods folder, switched on or not.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PcStardewMod {
    pub unique_id: String,
    pub name: String,
    pub version: String,
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn yes() -> bool {
    true
}

/// How one mod on a PC compares with the shared set.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StardewModDiff {
    pub unique_id: String,
    pub name: String,
    /// "match", "missing", "outdated", "newer" or "extra".
    pub state: String,
    pub set_version: Option<String>,
    pub pc_version: Option<String>,
}

/// The mods SMAPI loads on a PC (switched on), compared with what's on in the shared set.
pub fn compare_stardew_mods(set: &[StardewMod], pc: &[PcStardewMod]) -> Vec<StardewModDiff> {
    let mut want = Ordered::new();
    for pkg in set.iter().filter(|p| p.enabled) {
        for m in &pkg.mods {
            want.set(m.unique_id.to_lowercase(), m);
        }
    }
    let mut have = Ordered::new();
    for m in pc.iter().filter(|m| m.enabled && !is_smapi_bundled(&m.unique_id)) {
        have.set(m.unique_id.to_lowercase(), m);
    }
    let mut out = Vec::new();
    for (key, m) in &want.0 {
        let here = have.get(key);
        let cmp = here.map(|h| compare_mod_versions(&h.version, &m.version)).unwrap_or(0);
        let state = match here {
            None => "missing",
            Some(_) if cmp < 0 => "outdated",
            Some(_) if cmp > 0 => "newer",
            Some(_) => "match",
        };
        out.push(StardewModDiff {
            unique_id: m.unique_id.clone(),
            name: m.name.clone(),
            state: state.into(),
            set_version: Some(m.version.clone()),
            pc_version: here.map(|h| h.version.clone()),
        });
    }
    for (key, m) in &have.0 {
        if want.get(key).is_none() {
            out.push(StardewModDiff {
                unique_id: m.unique_id.clone(),
                name: m.name.clone(),
                state: "extra".into(),
                set_version: None,
                pc_version: Some(m.version.clone()),
            });
        }
    }
    out.sort_by(|a, b| locale_compare_base(&a.name, &b.name));
    out
}

/// One mod in a PC's report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportedStardewMod {
    pub unique_id: String,
    pub name: String,
    pub version: String,
}

/// What a PC last told the server about its Mods folder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StardewPcReport {
    pub device: String,
    pub user: Option<String>,
    pub reported_at: String,
    /// The mods SMAPI loads there (switched on).
    pub mods: Vec<ReportedStardewMod>,
    /// How they compare with the set as it is now; only the ones that differ.
    pub differences: Vec<StardewModDiff>,
}

/// The shared set as a page shows it: the mods, what they're missing, and how each PC compares.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StardewModSet {
    pub mods: Vec<StardewMod>,
    pub problems: Vec<StardewProblem>,
    pub pcs: Vec<StardewPcReport>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn manifest(id: &str, name: &str, version: &str, extra: Value) -> String {
        let mut o = json!({"Name": name, "Author": "Someone", "Version": version, "UniqueID": id});
        if let Value::Object(e) = extra {
            o.as_object_mut().unwrap().extend(e);
        }
        o.to_string()
    }

    #[test]
    fn reads_manifests_the_way_smapi_does() {
        let m = parse_smapi_manifest(
            "\u{feff}{
        // A comment
        \"name\": \"Stardew Valley Expanded\",
        \"Author\": \"FlashShifter\",
        \"Version\": \"1.15.3\", /* block */
        \"UniqueId\": \"FlashShifter.SVECode\",
        \"Dependencies\": [
          { \"UniqueID\": \"Pathoschild.ContentPatcher\", \"MinimumVersion\": \"2.0.0\" },
          { \"UniqueID\": \"Some.Optional\", \"IsRequired\": false },
        ],
        \"UpdateKeys\": [\"Nexus:3753\"],
      }",
            "Stardew Valley Expanded/SVE Code",
        )
        .unwrap();
        assert_eq!(m.unique_id, "FlashShifter.SVECode");
        assert_eq!(m.name, "Stardew Valley Expanded");
        assert_eq!(m.version, "1.15.3");
        assert_eq!(
            serde_json::to_value(&m.dependencies).unwrap(),
            json!([
                {"uniqueId": "Pathoschild.ContentPatcher", "minimumVersion": "2.0.0", "required": true},
                {"uniqueId": "Some.Optional", "minimumVersion": null, "required": false},
            ])
        );
        assert_eq!(m.update_keys, ["Nexus:3753"]);
        assert_eq!(m.folder, "Stardew Valley Expanded/SVE Code");
        assert_eq!(
            stardew_nexus_url(&m.update_keys).unwrap(),
            "https://www.nexusmods.com/stardewvalley/mods/3753"
        );
        let old = parse_smapi_manifest(
            &json!({"UniqueID": "a.b", "Version": {"MajorVersion": 1, "MinorVersion": 2, "PatchVersion": 0},
                "ContentPackFor": {"UniqueID": "Pathoschild.ContentPatcher"}})
            .to_string(),
            "",
        )
        .unwrap();
        assert_eq!(old.version, "1.2.0");
        assert_eq!(
            old.content_pack_for,
            Some(SmapiDependency {
                unique_id: "Pathoschild.ContentPatcher".into(),
                minimum_version: None,
                required: true
            })
        );
        assert_eq!(parse_smapi_manifest("{ \"Name\": \"no id\" }", ""), None);
        assert_eq!(parse_smapi_manifest("not json", ""), None);
    }

    #[test]
    fn compares_versions_like_smapi() {
        assert_eq!(compare_mod_versions("1.10.0", "1.9.9"), 1);
        assert_eq!(compare_mod_versions("1.2", "1.2.0"), 0);
        assert_eq!(compare_mod_versions("1.2.0-beta", "1.2.0"), -1);
        assert_eq!(compare_mod_versions("v2.0.0", "1.99"), 1);
        assert_eq!(compare_mod_versions("1.0.0-beta.10", "1.0.0-beta.9"), 1);
    }

    #[test]
    fn finds_what_switched_on_mods_need_and_how_a_pc_differs() {
        let pkg = |id: i64, enabled: bool, mods: Vec<(&str, &str, &str, Value)>| StardewMod {
            id,
            title: mods[0].1.into(),
            file_name: "x.zip".into(),
            size_bytes: 1,
            folder: mods[0].1.into(),
            enabled,
            source_url: None,
            added_by: None,
            added_at: String::new(),
            updated_at: String::new(),
            can_manage: true,
            mods: mods
                .into_iter()
                .map(|(u, n, v, e)| parse_smapi_manifest(&manifest(u, n, v, e), "").unwrap())
                .collect(),
        };
        let set = vec![
            pkg(
                1,
                true,
                vec![("Pathoschild.ContentPatcher", "Content Patcher", "1.9.0", json!({}))],
            ),
            pkg(
                2,
                true,
                vec![(
                    "A.Pack",
                    "[CP] A",
                    "1.0.0",
                    json!({"ContentPackFor": {"UniqueID": "Pathoschild.ContentPatcher", "MinimumVersion": "2.0.0"}}),
                )],
            ),
            pkg(
                3,
                true,
                vec![(
                    "B.Mod",
                    "B",
                    "1.0.0",
                    json!({"Dependencies": [{"UniqueID": "C.Lib"}, {"UniqueID": "D.Lib"}, {"UniqueID": "SMAPI.ConsoleCommands"}]}),
                )],
            ),
            pkg(4, false, vec![("C.Lib", "C Lib", "3.0.0", json!({}))]),
        ];
        let problems: Vec<String> = stardew_problems(&set)
            .iter()
            .map(|p| format!("{}:{}:{}", p.mod_name, p.needs, p.kind))
            .collect();
        assert_eq!(
            problems,
            [
                "[CP] A:Pathoschild.ContentPatcher:too-old",
                "B:C.Lib:off",
                "B:D.Lib:missing"
            ]
        );

        let pc = |u: &str, n: &str, v: &str, enabled: bool| PcStardewMod {
            unique_id: u.into(),
            name: n.into(),
            version: v.into(),
            enabled,
        };
        let diff = compare_stardew_mods(
            &set,
            &[
                pc("pathoschild.contentpatcher", "Content Patcher", "1.9.0", true),
                pc("A.Pack", "[CP] A", "0.9.0", true),
                pc("B.Mod", "B", "1.0.0", false),
                pc("Extra.Mod", "Extra", "1.0.0", true),
                pc("SMAPI.SaveBackup", "Save Backup", "4.0.0", true),
            ],
        );
        let got: Vec<String> = diff.iter().map(|d| format!("{}:{}", d.name, d.state)).collect();
        assert_eq!(
            got,
            ["[CP] A:outdated", "B:missing", "Content Patcher:match", "Extra:extra"]
        );
    }
}
