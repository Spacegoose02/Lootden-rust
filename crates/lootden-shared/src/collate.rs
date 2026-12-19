//! `a.localeCompare(b)` as Node (ICU, root collation) orders strings, for the TS server's sorts:
//! punctuation and symbols before digits before letters, case and accents only breaking ties
//! (lowercase first). Covers ASCII and the common Latin accented letters, which is what game
//! titles and file names hold; anything else sorts after them by code point.

use std::cmp::Ordering;

/// CLDR root order of the ASCII punctuation and symbols (all before digits).
const SYMBOLS: &str = "_-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";

/// A letter without its accent, for the common Latin-1 / Latin Extended-A letters.
fn base_letter(c: char) -> Option<(char, u8)> {
    const TABLE: &[(&str, char)] = &[
        ("àáâãäåāăą", 'a'),
        ("çćĉċč", 'c'),
        ("ďđ", 'd'),
        ("èéêëēĕėęě", 'e'),
        ("ĝğġģ", 'g'),
        ("ĥħ", 'h'),
        ("ìíîïĩīĭįı", 'i'),
        ("ĵ", 'j'),
        ("ķ", 'k'),
        ("ĺļľŀł", 'l'),
        ("ñńņňŉ", 'n'),
        ("òóôõöøōŏő", 'o'),
        ("ŕŗř", 'r'),
        ("śŝşšß", 's'),
        ("ţťŧ", 't'),
        ("ùúûüũūŭůűų", 'u'),
        ("ŵ", 'w'),
        ("ýÿŷ", 'y'),
        ("źżž", 'z'),
    ];
    let lower = c.to_lowercase().next().unwrap_or(c);
    for (set, base) in TABLE {
        if let Some(i) = set.chars().position(|x| x == lower) {
            return Some((*base, i as u8 + 1));
        }
    }
    None
}

/// (primary, secondary, tertiary) weights of one character.
fn weights(c: char) -> (u32, u8, u8) {
    let upper = u8::from(c.is_uppercase());
    if c.is_whitespace() {
        return (1, 0, 0);
    }
    if let Some(i) = SYMBOLS.find(c) {
        return (10 + i as u32, 0, 0);
    }
    if let Some(d) = c.to_digit(10)
        && c.is_ascii_digit()
    {
        return (100 + d, 0, 0);
    }
    if c.is_ascii_alphabetic() {
        return (200 + (c.to_ascii_lowercase() as u32 - 'a' as u32) * 2, 0, upper);
    }
    if let Some((base, accent)) = base_letter(c) {
        return (200 + (base as u32 - 'a' as u32) * 2, accent, upper);
    }
    if c.is_ascii() {
        // Control characters: ignorable.
        return (0, 0, 0);
    }
    (1000 + c as u32, 0, upper)
}

fn level(a: &str, b: &str, pick: impl Fn((u32, u8, u8)) -> u32) -> Ordering {
    let key = |s: &str| {
        s.chars()
            .map(weights)
            .filter(|w| w.0 != 0)
            .map(&pick)
            .collect::<Vec<_>>()
    };
    key(a).cmp(&key(b))
}

/// Orders like JavaScript's `a.localeCompare(b)` in Node.
pub fn locale_compare(a: &str, b: &str) -> Ordering {
    level(a, b, |w| w.0)
        .then_with(|| level(a, b, |w| u32::from(w.1)))
        .then_with(|| level(a, b, |w| u32::from(w.2)))
        .then_with(|| a.cmp(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sorted(list: &[&str]) -> Vec<String> {
        let mut v: Vec<String> = list.iter().map(|s| s.to_string()).collect();
        v.sort_by(|a, b| locale_compare(a, b));
        v
    }

    #[test]
    fn sorts_like_node() {
        // Checked against Node 24: [...].sort((a, b) => a.localeCompare(b)).
        assert_eq!(
            sorted(&["hollow_knight.exe", "hollow_knight_Data", "cover.png"]),
            ["cover.png", "hollow_knight_Data", "hollow_knight.exe"]
        );
        assert_eq!(
            sorted(&["b", "B", "a", "A", "é", "e", "2", "10", "_x", "-x"]),
            ["_x", "-x", "10", "2", "a", "A", "b", "B", "e", "é"]
        );
        assert_eq!(
            sorted(&["Zelda", "zebra", "Éclair", "eclair", "Ångström"]),
            ["Ångström", "eclair", "Éclair", "zebra", "Zelda"]
        );
        assert_eq!(
            sorted(&["Game 2", "Game 10", "Game", "Game: Remastered"]),
            ["Game", "Game 10", "Game 2", "Game: Remastered"]
        );
    }
}
