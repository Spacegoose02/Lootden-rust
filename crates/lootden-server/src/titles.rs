//! Title clean-up and matching, from `packages/server/src/metadata/titles.ts` and `ratings.ts`.

use std::sync::LazyLock;

use fancy_regex::Regex;
use lootden_shared::AgeRating;
use unicode_normalization::UnicodeNormalization;

fn re(p: &str) -> Regex {
    Regex::new(p).expect("valid pattern")
}

/// Release-group, store and packaging tags that are noise when searching for a title.
static NOISE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)\b(gog|steam|steamrip|drm[- ]?free|repack|fitgirl|dodi|elamigos|kaos|codex|plaza|skidrow|reloaded|cpy|empress|tenoke|rune|flt|razor1911|prophet|darksiders|portable|multi\d*|x64|x86|win(dows)?|setup|installer|update|patch|incl|dlcs?|all dlc|crack(ed)?|proper|iso)\b",
    )
});
static ARCHIVE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(\.part\d+)?\.(zip|7z|rar)(\.\d{3})?$"));
static YEAR_BRACKET: LazyLock<Regex> = LazyLock::new(|| re(r"[(\[]((19|20)\d{2})[)\]]"));
static YEAR_LOOSE: LazyLock<Regex> = LazyLock::new(|| re(r"[ ._]((19|20)\d{2})(?=$|[ ._)\]])"));
static BRACKETS: LazyLock<Regex> = LazyLock::new(|| re(r"[(\[{].*?[)\]}]"));
static GROUP: LazyLock<Regex> = LazyLock::new(|| re(r"-[A-Za-z0-9]+$"));
static VERSION: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\bv(ersion)?[ ._]?\d+([._]\d+)*[a-z]?\b"));
static SEPARATORS: LazyLock<Regex> = LazyLock::new(|| re(r"[._]+"));
static BUILD: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\bbuild\s?\d+\b"));
static BARE_YEAR: LazyLock<Regex> = LazyLock::new(|| re(r"\b(19|20)\d{2}\b(?!\s*\w)"));

/// A search query from a folder or archive name: "The.Sims.4.v1.98-GOG" -> "The Sims 4".
pub fn clean_title(source: &str) -> (String, Option<i32>) {
    let s = ARCHIVE.replace(source, "").into_owned();
    let year = YEAR_BRACKET
        .captures(&s)
        .ok()
        .flatten()
        .or_else(|| YEAR_LOOSE.captures(&s).ok().flatten())
        .and_then(|m| m[1].parse::<i32>().ok());
    let s = BRACKETS.replace_all(&s, " ");
    let s = GROUP.replace(&s, " ");
    let s = VERSION.replace_all(&s, " ");
    let s = SEPARATORS.replace_all(&s, " ");
    let s = BUILD.replace_all(&s, " ");
    let s = NOISE.replace_all(&s, " ");
    let s = BARE_YEAR.replace_all(&s, |c: &fancy_regex::Captures| {
        let m = &c[0];
        if year.is_some_and(|y| m.parse::<i32>().ok() == Some(y)) {
            " ".to_string()
        } else {
            m.to_string()
        }
    });
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    (if s.is_empty() { source.to_string() } else { s }, year)
}

fn normalize(s: &str) -> Vec<String> {
    let lower: String = s
        .to_lowercase()
        .nfkd()
        .filter(|c| !('\u{0300}'..='\u{036f}').contains(c))
        .collect();
    let lower = lower.replace('&', " and ");
    let cleaned: String = lower
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() || c == ' ' {
                c
            } else {
                ' '
            }
        })
        .collect();
    cleaned
        .split_whitespace()
        .filter(|w| !matches!(*w, "the" | "a" | "an" | "of"))
        .map(|w| {
            match w {
                "ii" => "2",
                "iii" => "3",
                "iv" => "4",
                "v" => "5",
                "vi" => "6",
                "vii" => "7",
                "viii" => "8",
                "ix" => "9",
                "x" => "10",
                other => other,
            }
            .to_string()
        })
        .collect()
}

/// 0..1 similarity between two titles (token overlap, order-insensitive).
pub fn title_similarity(a: &str, b: &str) -> f64 {
    let (ta, tb) = (normalize(a), normalize(b));
    if ta.is_empty() || tb.is_empty() {
        return 0.0;
    }
    if ta.join(" ") == tb.join(" ") {
        return 1.0;
    }
    let set_b: std::collections::HashSet<&String> = tb.iter().collect();
    let common = ta.iter().filter(|t| set_b.contains(t)).count();
    (2 * common) as f64 / (ta.len() + tb.len()) as f64
}

/// The calendar's exact-ish key: lowercase, no trademark signs, no leading "the", letters and
/// digits only (TS `titleKey` in metadata/calendar.ts).
pub fn title_key(t: &str) -> String {
    let s: String = t
        .to_lowercase()
        .chars()
        .filter(|c| !matches!(c, '™' | '®' | '©'))
        .collect();
    let s = match s.strip_prefix("the") {
        Some(rest) if rest.starts_with(|c: char| c.is_whitespace()) => rest.trim_start().to_string(),
        _ => s,
    };
    s.chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .collect()
}

static TAGS: LazyLock<Regex> = LazyLock::new(|| re(r"[(\[{][^)\]}]*[)\]}]"));
static EDITION: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)\s*[-:–—]?\s*\b(game of the year|goty|((digital )?deluxe|definitive|complete|ultimate|gold|premium|standard|enhanced|anniversary|special|collector'?s|legendary|launch|day one|expanded|extended|platinum|director'?s|game of the year|goty)\s+(edition|version|cut))(\s+edition)?\s*$",
    )
});

fn roman(w: &str) -> &str {
    match w {
        "ii" => "2",
        "iii" => "3",
        "iv" => "4",
        "v" => "5",
        "vi" => "6",
        "vii" => "7",
        "viii" => "8",
        "ix" => "9",
        "x" => "10",
        "xi" => "11",
        "xii" => "12",
        other => other,
    }
}

/// A forgiving key for "is this the same game": ignores case, accents, punctuation, a leading
/// "The", a bracketed year or tag, edition suffixes and Roman numerals.
pub fn loose_title_key(title: &str) -> String {
    let s: String = title.chars().filter(|c| !matches!(c, '™' | '®' | '©')).collect();
    let mut s = TAGS.replace_all(&s, " ").trim().to_string();
    for _ in 0..3 {
        if !EDITION.is_match(&s).unwrap_or(false) {
            break;
        }
        s = EDITION.replace(&s, "").trim().to_string();
    }
    let base = if s.is_empty() { title } else { s.as_str() };
    let lower: String = base
        .to_lowercase()
        .nfkd()
        .filter(|c| !('\u{0300}'..='\u{036f}').contains(c))
        .collect();
    let lower = lower.replace('&', " and ").replace('\'', "");
    let cleaned: String = lower
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() {
                c
            } else {
                ' '
            }
        })
        .collect();
    let mut words: Vec<&str> = cleaned.split_whitespace().map(roman).collect();
    if words.first() == Some(&"the") && words.len() > 1 {
        words.remove(0);
    }
    words.concat()
}

/// Finds the library game a title (a wishlist entry, a request) refers to. Full games win over
/// updates and DLC that share a name; an exact title wins over the loose match, which also
/// tries the game's folder name with release tags removed.
pub struct LibraryMatcher {
    exact: std::collections::HashMap<String, String>,
    loose: std::collections::HashMap<String, String>,
}

fn flat(t: &str) -> String {
    t.to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .collect()
}

impl LibraryMatcher {
    pub fn new(games: &[lootden_shared::GameSummary]) -> Self {
        let mut sorted: Vec<&lootden_shared::GameSummary> = games.iter().collect();
        sorted.sort_by_key(|g| g.kind != lootden_shared::PackageKind::Game);
        let (mut exact, mut loose) = (std::collections::HashMap::new(), std::collections::HashMap::new());
        for g in sorted {
            let mut keys = vec![loose_title_key(&g.title)];
            if !g.source.is_empty() {
                let last = g.source.rsplit('/').next().unwrap_or(&g.source);
                keys.push(loose_title_key(&clean_title(last).0));
            }
            let f = flat(&g.title);
            if !f.is_empty() {
                exact.entry(f).or_insert_with(|| g.id.clone());
            }
            for k in keys.into_iter().filter(|k| !k.is_empty()) {
                loose.entry(k).or_insert_with(|| g.id.clone());
            }
        }
        Self { exact, loose }
    }

    pub fn find(&self, title: &str) -> Option<String> {
        self.exact
            .get(&flat(title))
            .or_else(|| self.loose.get(&loose_title_key(title)))
            .cloned()
    }
}

/// A list title as an indexer query: "Halo: Campaign Evolved (2026)" -> "Halo Campaign Evolved".
pub fn list_title(raw: &str) -> String {
    let t = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if !t.contains(' ') && t.contains(['.', '_']) {
        return clean_title(&t).0;
    }
    static BRACKET_TAG: LazyLock<Regex> = LazyLock::new(|| re(r"\s*\[[^\]]*\]"));
    let s = BRACKET_TAG.replace_all(&t, "").trim().to_string();
    if s.is_empty() { t } else { s }
}

/// Ratings at or below these are treated as suitable for kids (roughly "ages 10 and under").
fn kid_safe_pattern(org: &str) -> Option<&'static str> {
    Some(match org {
        "ESRB" => r"(?i)^(RP|EC|E|E10\+?|EVERYONE( 10\+)?)$",
        "PEGI" => r"(?i)^(PEGI ?)?(3|7|THREE|SEVEN)$",
        "USK" => r"(?i)^(USK ?)?(0|6)$",
        "CERO" => r"(?i)^(CERO ?)?A$",
        "GRAC" => r"(?i)^(GRAC ?)?(ALL|ALL AGES)$",
        "ACB" => r"(?i)^(ACB ?)?(G|PG)$",
        "CLASS_IND" => r"(?i)^(L|10)$",
        "STEAM" => r"^([0-9]|10)\+?$",
        _ => return None,
    })
}

/// True when every known rating is kid-friendly, false when any says otherwise, None when there
/// is nothing to go on.
pub fn kid_safe_from_ratings(ratings: &[AgeRating]) -> Option<bool> {
    let mut verdict = None;
    for r in ratings {
        let org: String = r
            .organization
            .to_uppercase()
            .chars()
            .filter(|c| c.is_ascii_uppercase() || *c == '_')
            .collect();
        let Some(pattern) = kid_safe_pattern(&org) else {
            continue;
        };
        if !re(pattern).is_match(r.rating.trim()).unwrap_or(false) {
            return Some(false);
        }
        verdict = Some(true);
    }
    verdict
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_titles() {
        assert_eq!(clean_title("The.Sims.4.v1.98-GOG").0, "The Sims 4");
        // As in TS: a trailing number that looks like a year is taken for one ("Cyberpunk 2077").
        assert_eq!(clean_title("Cyberpunk 2077").0, "Cyberpunk");
        assert_eq!(clean_title("Portal 2").0, "Portal 2");
        assert_eq!(
            clean_title("Hades (2020) [FitGirl Repack].zip"),
            ("Hades".into(), Some(2020))
        );
    }

    #[test]
    fn similarity() {
        assert_eq!(title_similarity("The Sims 4", "Sims 4"), 1.0);
        assert_eq!(title_similarity("Final Fantasy VII", "final fantasy 7"), 1.0);
        assert!(title_similarity("Cyberpunk 2077", "Cyberpunk 2077 Phantom Liberty") < 0.8);
        assert_eq!(title_similarity("", "x"), 0.0);
    }

    #[test]
    fn kid_safe_ratings() {
        let r = |o: &str, v: &str| AgeRating {
            organization: o.into(),
            rating: v.into(),
        };
        assert_eq!(kid_safe_from_ratings(&[r("ESRB", "E10+"), r("PEGI", "7")]), Some(true));
        assert_eq!(kid_safe_from_ratings(&[r("ESRB", "M")]), Some(false));
        assert_eq!(kid_safe_from_ratings(&[r("Unknown", "M")]), None);
    }
}
