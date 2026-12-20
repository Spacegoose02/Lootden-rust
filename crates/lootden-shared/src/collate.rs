//! `a.localeCompare(b)` as Node orders strings, for the TS server's sorts. Node's
//! `localeCompare` is ICU's root collation (CLDR; English adds no tailoring), so this uses ICU4X,
//! the Rust port of the same rules and data: punctuation and symbols before digits before
//! letters, in every script, with accents and case only breaking ties (lowercase first).
//!
//! A hand-written table used to stand in here; on a real library it put titles with
//! non-ASCII punctuation (’ and ・) after the letters, so lists came out in a different order.

use std::cmp::Ordering;
use std::sync::LazyLock;

use icu_collator::options::{CollatorOptions, Strength};
use icu_collator::{Collator, CollatorBorrowed};

fn collator(strength: Option<Strength>) -> CollatorBorrowed<'static> {
    let mut options = CollatorOptions::default();
    options.strength = strength;
    Collator::try_new(Default::default(), options).expect("ICU root collation data is compiled in")
}

static FULL: LazyLock<CollatorBorrowed<'static>> = LazyLock::new(|| collator(None));
static BASE: LazyLock<CollatorBorrowed<'static>> = LazyLock::new(|| collator(Some(Strength::Primary)));

/// Orders like JavaScript's `a.localeCompare(b)` in Node.
pub fn locale_compare(a: &str, b: &str) -> Ordering {
    FULL.compare(a, b)
}

/// Orders like `a.localeCompare(b, undefined, { sensitivity: "base" })`: base letters only, so
/// "é", "E" and "e" tie.
pub fn locale_compare_base(a: &str, b: &str) -> Ordering {
    BASE.compare(a, b)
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

    #[test]
    fn non_ascii_punctuation_and_scripts_sort_like_node() {
        // Found comparing the two servers on a real library.
        assert_eq!(
            sorted(&["Saga III: X", "Saga I・II", "Saga II"]),
            ["Saga I・II", "Saga II", "Saga III: X"]
        );
        assert_eq!(
            sorted(&["Heroic Camp", "Hero’s Tale", "Hero Zero", "Hero's Quest"]),
            ["Hero Zero", "Hero's Quest", "Hero’s Tale", "Heroic Camp"]
        );
        assert_eq!(
            sorted(&["ポケモン", "Pokémon", "pokemon", "Zelda", "ゼルダ"]),
            ["pokemon", "Pokémon", "Zelda", "ゼルダ", "ポケモン"]
        );
    }

    #[test]
    fn base_sensitivity_ignores_case_and_accents() {
        for x in ["é", "E", "e"] {
            assert_eq!(locale_compare_base("e", x), Ordering::Equal);
        }
        assert_eq!(locale_compare_base("a", "b"), Ordering::Less);
    }
}
