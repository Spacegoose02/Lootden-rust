//! The raccoon avatar builder's parts and seeds: port of the raccoon half of the TS
//! packages/shared/src/family.ts.

/// Parts a built raccoon is made of, as indexes into each list in [`RACCOON_PARTS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RaccoonParts {
    pub fur: usize,
    pub palette: usize,
    pub eyes: usize,
    pub mouth: usize,
    pub accessory: usize,
    pub style: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PartChoice {
    pub name: &'static str,
    /// The level it unlocks at; None for the base set.
    pub level: Option<u32>,
}

const fn base(name: &'static str) -> PartChoice {
    PartChoice { name, level: None }
}

const fn at(name: &'static str, level: u32) -> PartChoice {
    PartChoice {
        name,
        level: Some(level),
    }
}

pub struct RaccoonCatalog {
    pub style: &'static [PartChoice],
    pub fur: &'static [PartChoice],
    pub palette: &'static [PartChoice],
    pub eyes: &'static [PartChoice],
    pub mouth: &'static [PartChoice],
    pub accessory: &'static [PartChoice],
}

/// Everything the builder offers, base parts first.
pub const RACCOON_PARTS: RaccoonCatalog = RaccoonCatalog {
    style: &[base("Gamer Girl"), base("Gamer Boy Builder")],
    fur: &[
        base("Classic"),
        base("Cocoa"),
        base("Silver"),
        base("Ginger"),
        base("Shadow"),
        base("Lavender"),
        base("Mint"),
        base("Sakura"),
        at("Frost", 3),
        at("Golden", 5),
        at("Cosmic", 8),
        at("Neon", 12),
    ],
    palette: &[
        base("Midnight"),
        base("Grape"),
        base("Forest"),
        base("Ember"),
        base("Blueprint"),
        base("Ruby"),
        base("Twilight"),
        base("Cyber Mint"),
        at("Sunset", 2),
        at("Laser grid", 4),
        at("Nuclear", 6),
        at("Holo gold", 10),
    ],
    eyes: &[
        base("Kawaii"),
        base("Big"),
        base("Happy"),
        base("Wink"),
        base("Nervous"),
        base("Curious"),
    ],
    mouth: &[
        base("Wavy"),
        base("Cat :3"),
        base("Laugh"),
        base("Smirk"),
        base("Smile"),
    ],
    accessory: &[
        base("None"),
        base("None"),
        base("Cat-Ear Headset"),
        base("Gaming Headset + Mic"),
        base("Builder Hard Hat"),
        base("Crown"),
        base("Builder Goggles"),
        base("Pastel Bow"),
        base("Heart Glasses"),
        base("Backwards Cap"),
        at("Neon visor", 2),
        at("Party hat", 3),
        at("Wizard hat", 4),
        at("Pirate hat", 5),
        at("Cat ears", 6),
        at("Astronaut helmet", 7),
        at("VR headset", 8),
        at("Halo", 9),
        at("Flame crown", 11),
    ],
};

/// How many of each part random raccoons pick from, so existing seeds keep their picture:
/// fur, palette, eyes, mouth, accessory, style.
pub const RANDOM_PART_COUNTS: [usize; 6] = [8, 8, 6, 5, 10, 2];

/// A built raccoon's avatar seed: "b-<fur>-<palette>-<eyes>-<mouth>-<accessory>[-<style>]".
pub fn raccoon_seed(p: &RaccoonParts) -> String {
    let base = format!("b-{}-{}-{}-{}-{}", p.fur, p.palette, p.eyes, p.mouth, p.accessory);
    match p.style {
        Some(s) => format!("{base}-{s}"),
        None => base,
    }
}

/// The parts of a built raccoon's seed, or None for a random one.
pub fn parse_raccoon_seed(seed: &str) -> Option<RaccoonParts> {
    let rest = seed.strip_prefix("b-")?;
    let nums: Vec<&str> = rest.split('-').collect();
    if !(5..=6).contains(&nums.len())
        || nums
            .iter()
            .any(|n| n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    // Huge numbers parse as out of range, as JS Number() does.
    let n = |s: &str| s.parse::<usize>().unwrap_or(usize::MAX);
    let c = &RACCOON_PARTS;
    let parts = RaccoonParts {
        fur: n(nums[0]),
        palette: n(nums[1]),
        eyes: n(nums[2]),
        mouth: n(nums[3]),
        accessory: n(nums[4]),
        style: nums.get(5).map(|s| n(s)),
    };
    let ok = parts.fur < c.fur.len()
        && parts.palette < c.palette.len()
        && parts.eyes < c.eyes.len()
        && parts.mouth < c.mouth.len()
        && parts.accessory < c.accessory.len()
        && parts.style.is_none_or(|s| s < c.style.len());
    ok.then_some(parts)
}

/// The first part of a built raccoon that needs a higher level than this, as (name, level).
pub fn locked_part(p: &RaccoonParts, level: u32) -> Option<(&'static str, u32)> {
    let c = &RACCOON_PARTS;
    let mut check = vec![
        c.fur[p.fur],
        c.palette[p.palette],
        c.eyes[p.eyes],
        c.mouth[p.mouth],
        c.accessory[p.accessory],
    ];
    if let Some(s) = p.style {
        check.push(c.style[s]);
    }
    check
        .into_iter()
        .find_map(|item| item.level.filter(|l| *l > level).map(|l| (item.name, l)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeds_round_trip_and_reject_unknown_parts() {
        let p = parse_raccoon_seed("b-1-2-3-4-5-1").unwrap();
        assert_eq!(p.style, Some(1));
        assert_eq!(raccoon_seed(&p), "b-1-2-3-4-5-1");
        assert!(parse_raccoon_seed("b-1-2-3-4-5").unwrap().style.is_none());
        assert!(parse_raccoon_seed("b-99-0-0-0-0").is_none());
        assert!(parse_raccoon_seed("b-0-0-0-0-0-2").is_none());
        assert!(parse_raccoon_seed("abc123").is_none());
        assert!(parse_raccoon_seed("b-0-0-0-0").is_none());
    }

    #[test]
    fn locked_parts_need_levels() {
        let p = parse_raccoon_seed("b-8-0-0-0-0").unwrap();
        assert_eq!(locked_part(&p, 1), Some(("Frost", 3)));
        assert_eq!(locked_part(&p, 3), None);
    }
}
