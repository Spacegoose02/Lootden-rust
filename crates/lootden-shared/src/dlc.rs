//! Matching DLC a PC found in a game's folder to the DLC packages on the server, by name
//! (TS `packages/shared/src/dlc.ts`).

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

/// Lowercase words of letters and digits, accents dropped.
fn words(s: &str) -> Vec<String> {
    let folded: String = s
        .to_lowercase()
        .nfkd()
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c) || !is_combining_mark(*c))
        .collect();
    folded
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()))
        .filter(|w| !w.is_empty())
        .map(String::from)
        .collect()
}

/// A DLC's own name without the game's in front: "The Witcher 3: Wild Hunt - Hearts of Stone"
/// for "The Witcher 3 Wild Hunt" is "hearts of stone". Store names usually lead with the game's.
pub fn dlc_short_name(dlc_name: &str, game_title: &str) -> String {
    let dlc = words(dlc_name);
    let game = words(game_title);
    let mut i = 0;
    while i < dlc.len() && i < game.len() && dlc[i] == game[i] {
        i += 1;
    }
    // Only a whole game title counts as the prefix ("Hades" in "Hades II Soundtrack" doesn't).
    let short = if i == game.len() || i >= 2 { &dlc[i..] } else { &dlc[..] };
    if short.is_empty() {
        dlc.join(" ")
    } else {
        short.join(" ")
    }
}

/// Whether a package's name (or file name) names this DLC.
pub fn package_names_dlc(package_title: &str, dlc_name: &str, game_title: &str) -> bool {
    let pkg = format!(" {} ", words(package_title).join(" "));
    let short = dlc_short_name(dlc_name, game_title);
    !short.is_empty() && pkg.contains(&format!(" {short} "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_dlc_names_without_the_games_name() {
        assert_eq!(
            dlc_short_name("The Witcher 3: Wild Hunt - Hearts of Stone", "The Witcher 3 Wild Hunt"),
            "hearts of stone"
        );
        assert_eq!(dlc_short_name("Hades Soundtrack", "Hades II"), "hades soundtrack");
        assert!(package_names_dlc(
            "Gloomhaven Jaws of the Lion DLC",
            "Gloomhaven - Jaws of the Lion",
            "Gloomhaven"
        ));
        assert!(!package_names_dlc(
            "Gloomhaven Soundtrack",
            "Gloomhaven - Jaws of the Lion",
            "Gloomhaven"
        ));
        assert_eq!(words("Pokémon Café"), ["pokemon", "cafe"]);
    }
}
