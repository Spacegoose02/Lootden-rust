//! Kawaii soft-shaded raccoon avatars on an 80x80 canvas, built from a seed: port of
//! packages/server/src/users/avatars.ts. The SVG must stay byte-for-byte the TS one, so a
//! person's picture doesn't change when the server does.

use lootden_shared::raccoon::{RANDOM_PART_COUNTS, parse_raccoon_seed};
use sha2::{Digest, Sha256};

struct Fur {
    main: &'static str,
    hi: &'static str,
    shade: &'static str,
    mask: &'static str,
    light: &'static str,
    ear: &'static str,
}

const fn fur(
    main: &'static str,
    hi: &'static str,
    shade: &'static str,
    mask: &'static str,
    light: &'static str,
    ear: &'static str,
) -> Fur {
    Fur {
        main,
        hi,
        shade,
        mask,
        light,
        ear,
    }
}

const FURS: [Fur; 12] = [
    fur("#8a8e9e", "#a9aebf", "#585c6b", "#1b1e28", "#f1f3f7", "#eabec8"),
    fur("#9e8270", "#bda08d", "#6b5243", "#241915", "#f7efe8", "#f0c2be"),
    fur("#b4b9c4", "#d2d7e2", "#7c818e", "#242730", "#ffffff", "#f2c8d2"),
    fur("#c47d56", "#de9b76", "#8c4f2e", "#2b170e", "#fcf0e6", "#f2c2b8"),
    fur("#585e72", "#747b91", "#363a4a", "#11131a", "#e7eaf0", "#d9a9b6"),
    fur("#8b8ab8", "#a8a7d4", "#5e5d8a", "#181d2b", "#eef4f8", "#eabec8"),
    fur("#72a89c", "#95cbbd", "#47756b", "#142622", "#eefaf6", "#f2c6cf"),
    fur("#d99ab5", "#f0b9d0", "#a86684", "#2d1a28", "#fff2f7", "#ffd6e6"),
    // Unlocked with levels: Frost, Golden, Cosmic, Neon.
    fur("#cde0f2", "#e6f2fc", "#8da9c4", "#253447", "#ffffff", "#f5ccd6"),
    fur("#e0b44a", "#f7d47c", "#a67b1c", "#3d2906", "#fff7db", "#f7c7be"),
    fur("#5b4bd1", "#8274eb", "#32258f", "#140e38", "#dcd6ff", "#e6b8e0"),
    fur("#22d3ee", "#73ebfc", "#0c8ca3", "#062a33", "#e0fbff", "#f7c1da"),
];

/// [top bg, bottom bg, accent]
const PALETTES: [[&str; 3]; 12] = [
    ["#141824", "#1e2538", "#45f0df"],
    ["#231036", "#3b1757", "#ff6bd6"],
    ["#0f291d", "#18422f", "#59ff8a"],
    ["#33160a", "#522510", "#ffb347"],
    ["#0d213d", "#163866", "#ffd447"],
    ["#2b0d17", "#4a1627", "#ff5c82"],
    ["#14213d", "#233661", "#a3a8ff"],
    ["#0b2422", "#133d39", "#3bf5c0"],
    // Unlocked with levels: Sunset, Laser grid, Nuclear, Holo gold.
    ["#2e1328", "#54223c", "#ff9b54"],
    ["#14062b", "#2a0c52", "#ff3df2"],
    ["#071a07", "#113611", "#7dff3a"],
    ["#2a2108", "#4a3a0d", "#ffe27a"],
];

/// Extra layers behind the raccoon for some unlocked backgrounds.
fn backdrop(palette: usize) -> &'static str {
    match palette {
        8 => r##"<circle cx="40" cy="70" r="28" fill="#ff7a59" opacity=".5"/>"##,
        9 => {
            r##"<path d="M0 58 H80 M0 65 H80 M0 72 H80 M10 50 L0 80 M30 50 L25 80 M50 50 L55 80 M70 50 L80 80" stroke="#ff3df2" stroke-opacity=".42" stroke-width=".9"/>"##
        }
        10 => {
            r##"<circle cx="40" cy="42" r="33" fill="none" stroke="#7dff3a" stroke-opacity=".35" stroke-width="2"/><circle cx="40" cy="42" r="25" fill="none" stroke="#7dff3a" stroke-opacity=".22" stroke-width="1.5"/>"##
        }
        11 => {
            r##"<path d="M0 0 L80 80 M20 0 L80 60 M0 20 L60 80" stroke="#fff6c9" stroke-opacity=".18" stroke-width="6"/>"##
        }
        _ => "",
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
// Sleepy is drawable but no EYES pair uses it, as in the TS list.
#[allow(dead_code)]
enum Eye {
    Kawaii,
    Big,
    Happy,
    Sleepy,
    Nervous,
}

const EYES: [[Eye; 2]; 6] = [
    [Eye::Kawaii, Eye::Kawaii],
    [Eye::Big, Eye::Big],
    [Eye::Happy, Eye::Happy],
    [Eye::Kawaii, Eye::Happy],
    [Eye::Nervous, Eye::Nervous],
    [Eye::Big, Eye::Kawaii],
];

/// A number as JavaScript prints it in a template string.
fn n(x: f64) -> String {
    format!("{x}")
}

fn draw_eye(cx: f64, kind: Eye, is_left: bool, light: &str, lashes: bool, iris_id: &str) -> String {
    match kind {
        Eye::Happy => {
            return format!(
                r#"<path d="M{} 41.5 Q{} 36.8 {} 41.5" fill="none" stroke="{light}" stroke-width="2.2" stroke-linecap="round"/>"#,
                n(cx - 4.2),
                n(cx),
                n(cx + 4.2)
            );
        }
        Eye::Sleepy => {
            return format!(
                r#"<path d="M{} 40.5 Q{} 43.5 {} 40.5" fill="none" stroke="{light}" stroke-width="2" stroke-linecap="round"/>"#,
                n(cx - 4.0),
                n(cx),
                n(cx + 4.0)
            );
        }
        _ => {}
    }
    let r = if kind == Eye::Big { 5.1 } else { 4.6 };
    let lash = if lashes {
        format!(
            r#"<path d="M{} 38.2 L{} 36.4 M{} 37.2 L{} 35.2" stroke="{light}" stroke-width="1.3" stroke-linecap="round"/>"#,
            n(if is_left { cx - r } else { cx + r }),
            n(if is_left { cx - r - 2.1 } else { cx + r + 2.1 }),
            n(if is_left { cx - r + 0.9 } else { cx + r - 0.9 }),
            n(if is_left { cx - r - 0.7 } else { cx + r + 0.7 }),
        )
    } else {
        String::new()
    };
    let brow = if kind == Eye::Nervous {
        format!(
            r#"<path d="M{} 34.5 Q{} 32.5 {} 31.8" fill="none" stroke="{light}" stroke-width="1.5" stroke-linecap="round"/>"#,
            n(if is_left { cx - 5.5 } else { cx + 5.5 }),
            n(cx),
            n(if is_left { cx + 4.2 } else { cx - 4.2 }),
        )
    } else {
        format!(
            r#"<path d="M{} 33.2 Q{} 31.6 {} 33.2" fill="none" stroke="{light}" stroke-width="1.3" stroke-linecap="round" opacity=".85"/>"#,
            n(cx - 4.2),
            n(cx),
            n(cx + 4.2)
        )
    };
    [
        brow,
        lash,
        format!(r##"<circle cx="{}" cy="40.5" r="{}" fill="#ffffff"/>"##, n(cx), n(r)),
        format!(
            r#"<circle cx="{}" cy="40.8" r="{:.2}" fill="url(#{iris_id})"/>"#,
            n(cx),
            r * 0.74
        ),
        format!(
            r##"<circle cx="{}" cy="41.1" r="{:.2}" fill="#131126"/>"##,
            n(cx),
            r * 0.41
        ),
        format!(r##"<circle cx="{}" cy="39.1" r="1.3" fill="#ffffff"/>"##, n(cx - 1.3)),
        format!(
            r##"<circle cx="{}" cy="42.1" r="0.65" fill="#ffffff" opacity=".85"/>"##,
            n(cx + 1.3)
        ),
    ]
    .concat()
}

fn mouth(i: usize, d: &str) -> String {
    match i {
        0 => format!(
            r#"<path d="M35.5 53.5 Q37.8 55 40 53.5 Q42.2 55 44.5 53.5" fill="none" stroke="{d}" stroke-width="1.6" stroke-linecap="round"/>"#
        ),
        1 => format!(
            r#"<path d="M35.5 52.8 Q37.8 55.6 40 52.8 Q42.2 55.6 44.5 52.8" fill="none" stroke="{d}" stroke-width="1.6" stroke-linecap="round"/>"#
        ),
        2 => format!(
            r##"<path d="M35.5 52.5 Q40 58.5 44.5 52.5 Z" fill="{d}"/><ellipse cx="40" cy="55.3" rx="2.3" ry="1.3" fill="#ff7d9c"/>"##
        ),
        3 => format!(
            r#"<path d="M36.5 54 Q41 55.2 44.5 52.2" fill="none" stroke="{d}" stroke-width="1.6" stroke-linecap="round"/>"#
        ),
        _ => format!(
            r#"<path d="M35.5 53 Q40 56.5 44.5 53" fill="none" stroke="{d}" stroke-width="1.6" stroke-linecap="round"/>"#
        ),
    }
}

/// Accessories: (drawn behind the head, drawn in front of it).
fn accessory(i: usize, a: &str, d: &str) -> (String, String) {
    let front = |s: String| (String::new(), s);
    match i {
        2 => front(format!(
            r##"<path d="M13 38 Q13 10 40 10 Q67 10 67 38" fill="none" stroke="{a}" stroke-width="3.6" stroke-linecap="round"/><path d="M19 19 L23 6 L31 15 Z M61 19 L57 6 L49 15 Z" fill="{a}"/><path d="M21.5 16.5 L23.5 9.5 L28 14.5 Z M58.5 16.5 L56.5 9.5 L52 14.5 Z" fill="#ffd1e3"/><rect x="9" y="34" width="7.5" height="14" rx="3.7" fill="#232738" stroke="{a}" stroke-width="1.4"/><rect x="63.5" y="34" width="7.5" height="14" rx="3.7" fill="#232738" stroke="{a}" stroke-width="1.4"/>"##
        )),
        3 => front(format!(
            r##"<path d="M13 38 Q13 10 40 10 Q67 10 67 38" fill="none" stroke="#25293a" stroke-width="4"/><path d="M15 36 Q15 12 40 12 Q65 12 65 36" fill="none" stroke="{a}" stroke-width="1.4"/><rect x="9" y="34" width="7.5" height="14" rx="3.5" fill="#25293a" stroke="{a}" stroke-width="1.3"/><rect x="63.5" y="34" width="7.5" height="14" rx="3.5" fill="#25293a" stroke="{a}" stroke-width="1.3"/><path d="M13 46 Q16 58 29 58" fill="none" stroke="#25293a" stroke-width="2" stroke-linecap="round"/><circle cx="30" cy="58" r="2.3" fill="{a}"/>"##
        )),
        4 => front(
            r##"<path d="M15 26 Q16 8 40 8 Q64 8 65 26 Z" fill="#ffb82e" stroke="#cc8400" stroke-width="1"/><path d="M35 8.5 L45 8.5 L44 24 L36 24 Z" fill="#ffd970" opacity=".7"/><rect x="11" y="23.5" width="58" height="4.2" rx="2.1" fill="#ffa31a" stroke="#cc8400" stroke-width="0.8"/><rect x="35" y="14" width="10" height="6.5" rx="2" fill="#232738"/><circle cx="40" cy="17.2" r="2" fill="#45f0df"/>"##
                .to_string(),
        ),
        5 => front(format!(
            r##"<path d="M26 21 L28 9 L34 15 L40 6 L46 15 L52 9 L54 21 Z" fill="#ffd84d" stroke="#b8860b" stroke-width="1"/><circle cx="40" cy="15.5" r="2" fill="{a}"/>"##
        )),
        6 => front(format!(
            r##"<path d="M17 24 Q40 20 63 24" fill="none" stroke="#25293a" stroke-width="3.2"/><rect x="21" y="18" width="16" height="10.5" rx="4.5" fill="#25293a" stroke="{a}" stroke-width="1.4"/><rect x="43" y="18" width="16" height="10.5" rx="4.5" fill="#25293a" stroke="{a}" stroke-width="1.4"/><rect x="23.5" y="20.2" width="11" height="6" rx="2.8" fill="{a}" opacity=".55"/><rect x="45.5" y="20.2" width="11" height="6" rx="2.8" fill="{a}" opacity=".55"/>"##
        )),
        7 => front(format!(
            r##"<path d="M56 21 L47 15 L48.5 26 Z M56 21 L65 15 L63.5 26 Z" fill="{a}" stroke="#fff" stroke-opacity=".4" stroke-width="0.8"/><circle cx="56" cy="21" r="2.8" fill="{a}" stroke="#fff" stroke-opacity=".5" stroke-width="0.8"/>"##
        )),
        8 => front(format!(
            r##"<path d="M29.5 38 C27 35 22.5 36.5 22.5 40.5 C22.5 44 29.5 47.5 29.5 47.5 C29.5 47.5 36.5 44 36.5 40.5 C36.5 36.5 32 35 29.5 38 Z" fill="{a}" fill-opacity=".28" stroke="{a}" stroke-width="1.6"/><path d="M50.5 38 C48 35 43.5 36.5 43.5 40.5 C43.5 44 50.5 47.5 50.5 47.5 C50.5 47.5 57.5 44 57.5 40.5 C57.5 36.5 53 35 50.5 38 Z" fill="{a}" fill-opacity=".28" stroke="{a}" stroke-width="1.6"/><path d="M36.5 40 H43.5" stroke="{a}" stroke-width="1.6"/>"##
        )),
        9 => front(format!(
            r##"<path d="M16 26 Q18 10 40 10 Q62 10 64 26 Z" fill="{a}"/><path d="M58 23 Q69 22 73 27 L60 27.5 Z" fill="#232738"/><rect x="31" y="19.5" width="18" height="4.5" rx="2.2" fill="#232738" opacity=".65"/>"##
        )),
        10 => front(format!(
            r##"<rect x="16" y="34" width="48" height="12" rx="6" fill="{a}" opacity=".82"/><rect x="20" y="36.5" width="40" height="2.4" rx="1.2" fill="#ffffff" opacity=".75"/>"##
        )),
        11 => front(format!(
            r##"<path d="M30 20 L40 2 L50 20 Z" fill="{a}"/><path d="M33.5 13.5 L46.5 13.5 M32 17 L48 17" stroke="#fff" stroke-width="1.6" opacity=".85"/><circle cx="40" cy="3" r="2.6" fill="#ffd84d"/>"##
        )),
        12 => front(format!(
            r##"<path d="M18 25 Q40 30 62 25 L51 20 L41 2 L30 20 Z" fill="{d}"/><path d="M18 25 Q40 30 62 25 L58 22 Q40 26.5 22 22 Z" fill="{a}"/><path d="M38 11 l1.2 2.5 2.8.4-2 1.9.5 2.8-2.5-1.3-2.5 1.3.5-2.8-2-1.9 2.8-.4z" fill="#ffd84d"/>"##
        )),
        13 => front(format!(
            r##"<path d="M12 24 Q40 3 68 24 Q40 17 12 24 Z" fill="{d}"/><circle cx="40" cy="14" r="3.4" fill="#fff"/><path d="M37 18.5 L43 18.5" stroke="#fff" stroke-width="1.4"/>"##
        )),
        14 => front(format!(
            r##"<path d="M18 27 L23 7 L34 21 Z M62 27 L57 7 L46 21 Z" fill="{a}"/><path d="M21.5 23 L24 12.5 L30 20 Z M58.5 23 L56 12.5 L50 20 Z" fill="#ffc2d6"/>"##
        )),
        15 => (
            r##"<circle cx="40" cy="43" r="36" fill="#dfe8f5" opacity=".88"/>"##.to_string(),
            format!(
                r##"<circle cx="40" cy="43" r="31.5" fill="{a}" fill-opacity=".12" stroke="#ffffff" stroke-width="2.8"/><path d="M20 28 Q27 18 37 17" fill="none" stroke="#fff" stroke-width="2.8" stroke-linecap="round" opacity=".8"/>"##
            ),
        ),
        16 => front(format!(
            r##"<rect x="13" y="32" width="54" height="18" rx="6" fill="{d}"/><rect x="17" y="35.5" width="46" height="11" rx="4" fill="{a}" opacity=".9"/><path d="M10 40 H13 M67 40 H70" stroke="{d}" stroke-width="3.2"/>"##
        )),
        17 => (
            r##"<ellipse cx="40" cy="9" rx="17" ry="4.2" fill="none" stroke="#ffe27a" stroke-width="2.8"/>"##.to_string(),
            String::new(),
        ),
        18 => front(
            r##"<path d="M23 23 Q22 13 28 7 Q28 14 33 15 Q32 6 40 1 Q40 10 46 13 Q50 7 52 7 Q58 14 57 23 Z" fill="#ff7a1a"/><path d="M28 23 Q28 16 32 13 Q33 17 36.5 17 Q36.5 10 40 7 Q42.5 14 46 16 Q48.5 14 50 14 Q53.5 18 52 23 Z" fill="#ffd84d"/>"##
                .to_string(),
        ),
        _ => (String::new(), String::new()),
    }
}

/// Twelve hex characters, as the TS `randomAvatarSeed`.
pub fn random_seed() -> String {
    crate::auth::random_bytes::<6>()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Deterministic kawaii SVG raccoon for a seed: same seed, same picture.
pub fn avatar_svg(seed: &str) -> String {
    let h = Sha256::digest(seed.as_bytes());
    let id: String = format!("r{}", h[..4].iter().map(|b| format!("{b:02x}")).collect::<String>());
    let built = parse_raccoon_seed(seed);
    let [c_fur, c_pal, c_eyes, c_mouth, c_acc, c_style] = RANDOM_PART_COUNTS;
    let (pf, pp, pe, pm, pa) = match built {
        Some(b) => (b.fur, b.palette, b.eyes, b.mouth, b.accessory),
        None => (
            usize::from(h[0]) % c_fur,
            usize::from(h[1]) % c_pal,
            usize::from(h[2]) % c_eyes,
            usize::from(h[3]) % c_mouth,
            usize::from(h[4]) % c_acc,
        ),
    };
    let style = built.and_then(|b| b.style).unwrap_or(usize::from(h[5]) % c_style);

    let f = &FURS[pf];
    let [bg1, bg2, accent] = PALETTES[pp];
    let [left, right] = EYES[pe];
    let mouth = mouth(pm, f.mask);
    let (behind, front) = accessory(pa, accent, f.mask);
    let is_girl = style == 0;

    let bangs = if is_girl {
        format!(
            r#"<path d="M23 23 Q30 18 36 25 Q40 18 45 25 Q51 18 57 23 Q50 14 40 14 Q30 14 23 23 Z" fill="{}" opacity=".65"/>"#,
            f.hi
        )
    } else {
        String::new()
    };
    let collar = if is_girl {
        format!(
            r##"<path d="M26 60 Q40 66 54 60" fill="none" stroke="{accent}" stroke-width="2.6" stroke-linecap="round"/><circle cx="40" cy="63.2" r="3" fill="{accent}" stroke="#ffffff" stroke-width="0.7"/>"##
        )
    } else {
        format!(
            r##"<path d="M25 60 Q40 66 55 60" fill="none" stroke="#2d3347" stroke-width="3.2" stroke-linecap="round"/><rect x="35.5" y="60.5" width="9" height="5.5" rx="1.6" fill="{accent}"/>"##
        )
    };
    let sweat = if left == Eye::Nervous || right == Eye::Nervous {
        r##"<path d="M67 28 Q70.5 34 67 37.5 Q63.5 34 67 28 Z" fill="#45f0df" stroke="#aefcf4" stroke-width="0.6"/>"##
    } else {
        ""
    };

    let defs = [
        format!(
            r#"<linearGradient id="{id}-bg" x1="0" y1="0" x2="0" y2="1"><stop offset="0%" stop-color="{bg1}"/><stop offset="100%" stop-color="{bg2}"/></linearGradient>"#
        ),
        format!(
            r#"<radialGradient id="{id}-fur" cx="50%" cy="35%" r="65%"><stop offset="0%" stop-color="{}"/><stop offset="65%" stop-color="{}"/><stop offset="100%" stop-color="{}"/></radialGradient>"#,
            f.hi, f.main, f.shade
        ),
        format!(
            r##"<radialGradient id="{id}-iris" cx="50%" cy="40%" r="60%"><stop offset="0%" stop-color="#5a569e"/><stop offset="100%" stop-color="#221e4a"/></radialGradient>"##
        ),
        format!(
            r##"<radialGradient id="{id}-blush" cx="50%" cy="50%" r="50%"><stop offset="0%" stop-color="#ff8da8" stop-opacity=".75"/><stop offset="100%" stop-color="#ff8da8" stop-opacity="0"/></radialGradient>"##
        ),
    ]
    .concat();

    let iris = format!("{id}-iris");
    let body = [
        behind,
        format!(r#"<path d="M18 80 C18 63 26 57 40 57 C54 57 62 63 62 80 Z" fill="url(#{id}-fur)"/>"#),
        format!(r#"<ellipse cx="40" cy="73" rx="14" ry="12" fill="{}"/>"#, f.light),
        collar,
        format!(
            r#"<circle cx="21" cy="23" r="8.5" fill="url(#{id}-fur)"/><circle cx="59" cy="23" r="8.5" fill="url(#{id}-fur)"/>"#
        ),
        format!(
            r#"<circle cx="21.5" cy="23.5" r="5" fill="{0}"/><circle cx="58.5" cy="23.5" r="5" fill="{0}"/>"#,
            f.ear
        ),
        format!(r#"<ellipse cx="40" cy="40" rx="24.5" ry="20.5" fill="url(#{id}-fur)"/>"#),
        bangs,
        format!(r#"<path d="M40 21 Q42 26 40 31 Q38 26 40 21 Z" fill="{}" opacity=".8"/>"#, f.shade),
        format!(
            r#"<path d="M16 40 C16 32.5 24 31.5 32 33.5 C36 34.5 38 37 40 37 C42 37 44 34.5 48 33.5 C56 31.5 64 32.5 64 40 C64 46.5 56 48 48 46.5 C44 45.7 41.5 44 40 44 C38.5 44 36 45.7 32 46.5 C24 48 16 46.5 16 40 Z" fill="{}"/>"#,
            f.mask
        ),
        format!(r#"<ellipse cx="40" cy="50.5" rx="13.5" ry="9.5" fill="{}"/>"#, f.light),
        format!(
            r#"<circle cx="24" cy="48.5" r="4.5" fill="url(#{id}-blush)"/><circle cx="56" cy="48.5" r="4.5" fill="url(#{id}-blush)"/>"#
        ),
        draw_eye(29.5, left, true, f.light, is_girl, &iris),
        draw_eye(50.5, right, false, f.light, is_girl, &iris),
        format!(
            r##"<ellipse cx="40" cy="47.2" rx="3.4" ry="2.3" fill="{}"/><ellipse cx="39" cy="46.4" rx="1.2" ry=".65" fill="#ffffff" opacity=".65"/>"##,
            f.mask
        ),
        format!(
            r#"<path d="M40 49.5 V53" stroke="{}" stroke-width="1.4" stroke-linecap="round"/>"#,
            f.mask
        ),
        mouth,
        sweat.to_string(),
        front,
    ]
    .concat();

    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 80 80" width="128" height="128"><defs>{defs}</defs><rect width="80" height="80" rx="16" fill="url(#{id}-bg)"/>{}{body}</svg>"#,
        backdrop(pp)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_seed_same_picture() {
        let a = avatar_svg("abc123");
        assert!(a.starts_with("<svg"));
        assert_eq!(a, avatar_svg("abc123"));
        assert_ne!(a, avatar_svg("abc124"));
        assert!(avatar_svg("b-11-11-4-2-18-0").contains("#22d3ee"));
        assert_eq!(random_seed().len(), 12);
    }
}

#[cfg(test)]
mod parity {
    /// tests/fixtures/avatars.tsv holds `seed<TAB>svg` lines made by the TS avatars.ts
    /// (Node 24, --experimental-strip-types): random seeds and built raccoons with every accessory.
    #[test]
    fn matches_the_ts_server_byte_for_byte() {
        let fixture = include_str!("../tests/fixtures/avatars.tsv");
        let mut n = 0;
        for line in fixture.lines().filter(|l| !l.is_empty()) {
            let (seed, svg) = line.split_once('\t').unwrap();
            assert_eq!(super::avatar_svg(seed), svg, "seed {seed}");
            n += 1;
        }
        assert!(n >= 50);
    }
}
