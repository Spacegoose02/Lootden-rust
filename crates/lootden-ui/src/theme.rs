//! The 50 themes of the TS web app (packages/web/src/theme.ts), the device's appearance choices
//! (theme, logo colours, touch mode, banner size), and the Appearance settings with the theme
//! picker (ThemePicker.tsx, AppearanceSettings).
//!
//! A theme is a few colours; [`tokens`] derives the CSS variables styles.css reads. On the web
//! they go on `<html>` as inline style, with `data-theme`, `data-family`, `data-scheme`,
//! `data-logo`, `data-touch` and `data-poster`, exactly as the TS app sets them. The native
//! renderer has no `<html>` the app can touch, so there they sit on the app's root element and
//! the stylesheet's `:root[data-...]` / `html[data-...]` selectors are pointed at it
//! ([`native_stylesheet`]).

use dioxus::prelude::*;

use crate::prefs;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Modern,
    Glow,
    Retro,
}

impl Group {
    pub fn name(self) -> &'static str {
        match self {
            Group::Modern => "Modern",
            Group::Glow => "Glow",
            Group::Retro => "Retro",
        }
    }
}

/// One theme, as theme.ts's `ThemeDef`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Theme {
    pub id: &'static str,
    pub name: &'static str,
    pub note: &'static str,
    pub group: Group,
    /// Laser, Nuclear and Neon variants share extra styling in styles.css, keyed by data-family.
    pub family: Option<&'static str>,
    pub dark: bool,
    pub bg: &'static str,
    pub bg2: &'static str,
    pub panel: &'static str,
    pub border: &'static str,
    pub text: &'static str,
    pub muted: &'static str,
    pub accent: &'static str,
    pub accent2: &'static str,
    pub accent_text: Option<&'static str>,
    pub radius: u32,
    /// The monospace font of the terminal themes.
    pub mono: bool,
    pub glow: Option<&'static str>,
    /// Extra page background layers (gradients) behind everything.
    pub page_bg: Option<&'static str>,
    /// Bars and the main button are drawn as glowing outlines instead of solid fills.
    pub outline: bool,
    /// Colour of a fine square grid drawn over the page (and the picker tile).
    pub grid: Option<&'static str>,
}

const MONO: &str = r#""JetBrains Mono", "Cascadia Mono", Consolas, ui-monospace, monospace"#;
const SANS: &str = r#""Inter", "Segoe UI", system-ui, -apple-system, sans-serif"#;

/// Every theme, in the picker's order (theme.ts `DEFS`).
#[rustfmt::skip]
pub const THEMES: &[Theme] = &[
    Theme { id: "wavelength", name: "Wavelength", note: "Neon synthwave on deep purple", group: Group::Modern, family: None, dark: true, bg: "#0d0820", bg2: "#160d33", panel: "#1e1342", border: "#3a2a6e", text: "#f3eeff", muted: "#b3a6d9", accent: "#ff4fd8", accent2: "#2ef2ff", accent_text: Some("#12051f"), radius: 14, mono: false, glow: Some("0 0 24px rgba(255, 79, 216, 0.35)"), page_bg: Some("radial-gradient(1200px 600px at 10% -10%, #3b136b 0%, transparent 60%), radial-gradient(900px 500px at 110% 10%, #0b4a6b 0%, transparent 55%)"), outline: false, grid: None },
    Theme { id: "manatee", name: "Manatee", note: "Calm slate blues, soft and rounded", group: Group::Modern, family: None, dark: true, bg: "#1d2633", bg2: "#253141", panel: "#2e3c4f", border: "#41546b", text: "#eef3f8", muted: "#a5b4c6", accent: "#7fb4e8", accent2: "#9ad8c8", accent_text: Some("#0f1a26"), radius: 22, mono: false, glow: None, page_bg: Some("linear-gradient(180deg, #273447 0%, transparent 420px)"), outline: false, grid: None },
    Theme { id: "midnight-gold", name: "Midnight Gold", note: "Near-black with warm gold", group: Group::Modern, family: None, dark: true, bg: "#0f1014", bg2: "#17181e", panel: "#1b1c23", border: "#2c2d36", text: "#f2efe8", muted: "#a19c90", accent: "#f2b84b", accent2: "#f28c38", accent_text: Some("#1a1206"), radius: 14, mono: false, glow: None, page_bg: None, outline: false, grid: None },
    Theme { id: "nord", name: "Nord", note: "Arctic blue-grey, frosty accents", group: Group::Modern, family: None, dark: true, bg: "#2e3440", bg2: "#3b4252", panel: "#3b4252", border: "#4c566a", text: "#eceff4", muted: "#c0c8d6", accent: "#88c0d0", accent2: "#b48ead", accent_text: Some("#1d2129"), radius: 14, mono: false, glow: None, page_bg: None, outline: false, grid: None },
    Theme { id: "deep-ocean", name: "Deep Ocean", note: "Dark navy with neon reef colours", group: Group::Modern, family: None, dark: true, bg: "#070b1d", bg2: "#0d1430", panel: "#111a3a", border: "#1f2b57", text: "#e6ecff", muted: "#8f9cc8", accent: "#22d3ee", accent2: "#f43f8e", accent_text: Some("#041018"), radius: 14, mono: false, glow: None, page_bg: None, outline: false, grid: None },
    Theme { id: "daylight", name: "Daylight", note: "Clean and bright", group: Group::Modern, family: None, dark: false, bg: "#f4f5f9", bg2: "#ffffff", panel: "#ffffff", border: "#dde1ea", text: "#171a21", muted: "#5d6576", accent: "#d9731a", accent2: "#2563eb", accent_text: Some("#ffffff"), radius: 14, mono: false, glow: Some("0 6px 20px rgba(30, 30, 60, 0.08)"), page_bg: None, outline: false, grid: None },
    Theme { id: "dracula", name: "Dracula", note: "Classic dark purple and pink", group: Group::Modern, family: None, dark: true, bg: "#282a36", bg2: "#303241", panel: "#343746", border: "#44475a", text: "#f8f8f2", muted: "#b6b9cf", accent: "#bd93f9", accent2: "#ff79c6", accent_text: Some("#1b1530"), radius: 14, mono: false, glow: None, page_bg: None, outline: false, grid: None },
    Theme { id: "tokyo-night", name: "Tokyo Night", note: "Deep indigo city lights", group: Group::Modern, family: None, dark: true, bg: "#1a1b26", bg2: "#1f2335", panel: "#24283b", border: "#33395a", text: "#c0caf5", muted: "#8a92b8", accent: "#7aa2f7", accent2: "#bb9af7", accent_text: Some("#11131c"), radius: 14, mono: false, glow: None, page_bg: None, outline: false, grid: None },
    Theme { id: "gruvbox", name: "Gruvbox", note: "Warm retro-modern browns", group: Group::Modern, family: None, dark: true, bg: "#282828", bg2: "#32302f", panel: "#3c3836", border: "#504945", text: "#ebdbb2", muted: "#bdae93", accent: "#fabd2f", accent2: "#fe8019", accent_text: Some("#1d2021"), radius: 14, mono: false, glow: None, page_bg: None, outline: false, grid: None },
    Theme { id: "solarized", name: "Solarized Dark", note: "Teal-blue base, measured accents", group: Group::Modern, family: None, dark: true, bg: "#002b36", bg2: "#073642", panel: "#073642", border: "#0f4a57", text: "#eee8d5", muted: "#93a1a1", accent: "#2aa198", accent2: "#b58900", accent_text: Some("#002b36"), radius: 14, mono: false, glow: None, page_bg: None, outline: false, grid: None },
    Theme { id: "mocha", name: "Mocha", note: "Soft pastels on dark espresso", group: Group::Modern, family: None, dark: true, bg: "#1e1e2e", bg2: "#232336", panel: "#2a2a3d", border: "#3b3b54", text: "#cdd6f4", muted: "#a6adc8", accent: "#cba6f7", accent2: "#f5c2e7", accent_text: Some("#1e1e2e"), radius: 14, mono: false, glow: None, page_bg: None, outline: false, grid: None },
    Theme { id: "midnight", name: "Midnight", note: "Plain dark with a blue accent", group: Group::Modern, family: None, dark: true, bg: "#0e1116", bg2: "#161b22", panel: "#161b22", border: "#2a313c", text: "#e6edf3", muted: "#8b949e", accent: "#4c9aff", accent2: "#a371f7", accent_text: Some("#ffffff"), radius: 10, mono: false, glow: None, page_bg: None, outline: false, grid: None },
    Theme { id: "rose-pine", name: "Rosé Pine", note: "Muted rose and gold on dusky violet", group: Group::Modern, family: None, dark: true, bg: "#191724", bg2: "#1f1d2e", panel: "#26233a", border: "#403d52", text: "#e0def4", muted: "#a19dbb", accent: "#ebbcba", accent2: "#f6c177", accent_text: Some("#191724"), radius: 16, mono: false, glow: None, page_bg: None, outline: false, grid: None },
    Theme { id: "kanagawa", name: "Kanagawa", note: "Ink-wash blues with autumn highlights", group: Group::Modern, family: None, dark: true, bg: "#16161d", bg2: "#1f1f28", panel: "#2a2a37", border: "#363646", text: "#dcd7ba", muted: "#a6a69c", accent: "#7e9cd8", accent2: "#ffa066", accent_text: Some("#16161d"), radius: 8, mono: false, glow: None, page_bg: None, outline: false, grid: None },
    Theme { id: "evergreen", name: "Evergreen", note: "Deep forest green with amber light", group: Group::Modern, family: None, dark: true, bg: "#0f1a14", bg2: "#14231b", panel: "#1a2c22", border: "#2b4536", text: "#e4f0e6", muted: "#9db8a5", accent: "#7fd18b", accent2: "#f2b84b", accent_text: Some("#0a1a0f"), radius: 14, mono: false, glow: None, page_bg: Some("linear-gradient(180deg, #17301f 0%, transparent 400px)"), outline: false, grid: None },
    Theme { id: "aurora", name: "Aurora", note: "Northern lights over a polar night", group: Group::Modern, family: None, dark: true, bg: "#060d1a", bg2: "#0b1628", panel: "#101f36", border: "#1e3557", text: "#e8f4ff", muted: "#93aecb", accent: "#4dffb4", accent2: "#b07cff", accent_text: Some("#03140c"), radius: 18, mono: false, glow: Some("0 0 24px rgba(77, 255, 180, 0.28)"), page_bg: Some("radial-gradient(1100px 520px at 20% -15%, #0d4d3f 0%, transparent 60%), radial-gradient(900px 480px at 95% 0%, #3a1f6b 0%, transparent 55%)"), outline: false, grid: None },
    Theme { id: "tropical", name: "Tropical Sunset", note: "Coral and mango on a dark lagoon", group: Group::Modern, family: None, dark: true, bg: "#0b1f24", bg2: "#10292f", panel: "#15333a", border: "#245059", text: "#fff3ea", muted: "#a9c9c8", accent: "#ff6f59", accent2: "#ffc145", accent_text: Some("#2a0b05"), radius: 18, mono: false, glow: None, page_bg: Some("radial-gradient(1000px 500px at 100% -10%, #5a2a2a 0%, transparent 55%)"), outline: false, grid: None },
    Theme { id: "latte", name: "Latte", note: "Soft pastels on warm cream", group: Group::Modern, family: None, dark: false, bg: "#eff1f5", bg2: "#e6e9ef", panel: "#ffffff", border: "#ccd0da", text: "#4c4f69", muted: "#6c6f85", accent: "#8839ef", accent2: "#d20f39", accent_text: Some("#ffffff"), radius: 14, mono: false, glow: None, page_bg: None, outline: false, grid: None },
    Theme { id: "sakura", name: "Sakura", note: "Cherry blossom pink, light and airy", group: Group::Modern, family: None, dark: false, bg: "#fdf2f5", bg2: "#fff8fa", panel: "#ffffff", border: "#f2d3dc", text: "#3d2530", muted: "#8a6572", accent: "#d63d6f", accent2: "#5c8f4e", accent_text: Some("#ffffff"), radius: 20, mono: false, glow: None, page_bg: Some("linear-gradient(180deg, #fbe1ea 0%, transparent 380px)"), outline: false, grid: None },
    Theme { id: "paper", name: "Paper", note: "Ink on warm sepia pages", group: Group::Modern, family: None, dark: false, bg: "#f4ecd8", bg2: "#efe4cb", panel: "#fbf6ea", border: "#d9c9a3", text: "#3b2f1e", muted: "#7a6a4f", accent: "#a2471d", accent2: "#2f5d62", accent_text: Some("#ffffff"), radius: 6, mono: false, glow: None, page_bg: None, outline: false, grid: None },
    Theme { id: "laser-grid", name: "Laser Grid", note: "Neon cyan outlines on a black grid", group: Group::Glow, family: Some("laser"), dark: true, bg: "#03070b", bg2: "#060d14", panel: "#08121b", border: "#0e3a47", text: "#d9fbff", muted: "#6fb3c2", accent: "#00e5ff", accent2: "#2b8cff", accent_text: Some("#001318"), radius: 4, mono: false, glow: Some("0 0 14px rgba(0, 229, 255, 0.45)"), page_bg: None, outline: true, grid: Some("rgba(0, 229, 255, 0.07)") },
    Theme { id: "laser-grid-magenta", name: "Laser Grid Magenta", note: "Hot magenta outlines on a black grid", group: Group::Glow, family: Some("laser"), dark: true, bg: "#0b0309", bg2: "#140611", panel: "#1b0817", border: "#4a0e3d", text: "#ffe0f6", muted: "#c77fb4", accent: "#ff2bd6", accent2: "#a64dff", accent_text: Some("#1a0015"), radius: 4, mono: false, glow: Some("0 0 14px rgba(255, 43, 214, 0.45)"), page_bg: None, outline: true, grid: Some("rgba(255, 43, 214, 0.07)") },
    Theme { id: "laser-grid-amber", name: "Laser Grid Amber", note: "Amber outlines on a black grid", group: Group::Glow, family: Some("laser"), dark: true, bg: "#0b0703", bg2: "#140d06", panel: "#1b1208", border: "#4a300e", text: "#fff1d9", muted: "#c9a06f", accent: "#ffb21a", accent2: "#ff6a1a", accent_text: Some("#1a0d00"), radius: 4, mono: false, glow: Some("0 0 14px rgba(255, 178, 26, 0.45)"), page_bg: None, outline: true, grid: Some("rgba(255, 178, 26, 0.07)") },
    Theme { id: "laser-grid-green", name: "Laser Grid Green", note: "Phosphor green outlines on a black grid", group: Group::Glow, family: Some("laser"), dark: true, bg: "#030b05", bg2: "#06140a", panel: "#081b0d", border: "#0e4a1d", text: "#dcffe4", muted: "#7fc290", accent: "#2bff6a", accent2: "#00d9a3", accent_text: Some("#00180a"), radius: 4, mono: false, glow: Some("0 0 14px rgba(43, 255, 106, 0.45)"), page_bg: None, outline: true, grid: Some("rgba(43, 255, 106, 0.07)") },
    Theme { id: "laser-grid-violet", name: "Laser Grid Violet", note: "Ultraviolet outlines on a black grid", group: Group::Glow, family: Some("laser"), dark: true, bg: "#06030b", bg2: "#0c0614", panel: "#11081b", border: "#2c0e4a", text: "#ece0ff", muted: "#a58fd1", accent: "#a970ff", accent2: "#ff4fd8", accent_text: Some("#0e001a"), radius: 4, mono: false, glow: Some("0 0 14px rgba(169, 112, 255, 0.45)"), page_bg: None, outline: true, grid: Some("rgba(169, 112, 255, 0.07)") },
    Theme { id: "laser-grid-red", name: "Laser Grid Red", note: "Red laser outlines on a black grid", group: Group::Glow, family: Some("laser"), dark: true, bg: "#0b0303", bg2: "#140606", panel: "#1b0808", border: "#4a0e0e", text: "#ffe0e0", muted: "#cf8585", accent: "#ff3b3b", accent2: "#ff9a2b", accent_text: Some("#1a0000"), radius: 4, mono: false, glow: Some("0 0 14px rgba(255, 59, 59, 0.45)"), page_bg: None, outline: true, grid: Some("rgba(255, 59, 59, 0.07)") },
    Theme { id: "nuclear", name: "Nuclear", note: "Toxic green and hazard yellow glow", group: Group::Glow, family: Some("nuclear"), dark: true, bg: "#070a04", bg2: "#0c1207", panel: "#111a0a", border: "#2c4214", text: "#eaffd6", muted: "#9fbf7a", accent: "#76ff2e", accent2: "#ffe11a", accent_text: Some("#0a1402"), radius: 8, mono: false, glow: Some("0 0 22px rgba(118, 255, 46, 0.4)"), page_bg: Some("radial-gradient(900px 520px at 15% -10%, rgba(118, 255, 46, 0.18) 0%, transparent 60%), radial-gradient(800px 460px at 105% 5%, rgba(255, 225, 26, 0.12) 0%, transparent 55%)"), outline: false, grid: None },
    Theme { id: "nuclear-cherenkov", name: "Cherenkov", note: "Reactor-pool blue glow under water", group: Group::Glow, family: Some("nuclear"), dark: true, bg: "#03070d", bg2: "#060d18", panel: "#0a1424", border: "#173357", text: "#dcecff", muted: "#8aa8cf", accent: "#3ab4ff", accent2: "#7df9ff", accent_text: Some("#00101f"), radius: 8, mono: false, glow: Some("0 0 22px rgba(58, 180, 255, 0.4)"), page_bg: Some("radial-gradient(900px 520px at 15% -10%, rgba(58, 180, 255, 0.18) 0%, transparent 60%), radial-gradient(800px 460px at 105% 5%, rgba(125, 249, 255, 0.12) 0%, transparent 55%)"), outline: false, grid: None },
    Theme { id: "nuclear-meltdown", name: "Meltdown", note: "Molten orange core and warning red", group: Group::Glow, family: Some("nuclear"), dark: true, bg: "#0d0603", bg2: "#170b05", panel: "#211007", border: "#4d2410", text: "#ffe9d9", muted: "#cf9a7a", accent: "#ff7a1a", accent2: "#ff3b2b", accent_text: Some("#1a0800"), radius: 8, mono: false, glow: Some("0 0 22px rgba(255, 122, 26, 0.4)"), page_bg: Some("radial-gradient(900px 520px at 15% -10%, rgba(255, 122, 26, 0.18) 0%, transparent 60%), radial-gradient(800px 460px at 105% 5%, rgba(255, 59, 43, 0.12) 0%, transparent 55%)"), outline: false, grid: None },
    Theme { id: "nuclear-radium", name: "Radium", note: "Glow-in-the-dark dial green on black", group: Group::Glow, family: Some("nuclear"), dark: true, bg: "#040a08", bg2: "#08120f", panel: "#0c1a15", border: "#1f4236", text: "#e0fff3", muted: "#8fc2ad", accent: "#3dffb0", accent2: "#d4ff5c", accent_text: Some("#00170d"), radius: 8, mono: false, glow: Some("0 0 22px rgba(61, 255, 176, 0.4)"), page_bg: Some("radial-gradient(900px 520px at 15% -10%, rgba(61, 255, 176, 0.18) 0%, transparent 60%), radial-gradient(800px 460px at 105% 5%, rgba(212, 255, 92, 0.12) 0%, transparent 55%)"), outline: false, grid: None },
    Theme { id: "nuclear-isotope", name: "Isotope", note: "Plutonium violet with a hazard yellow edge", group: Group::Glow, family: Some("nuclear"), dark: true, bg: "#08040d", bg2: "#0f0818", panel: "#160c22", border: "#35205a", text: "#f1e6ff", muted: "#ae98cf", accent: "#c06bff", accent2: "#ffe11a", accent_text: Some("#12001f"), radius: 8, mono: false, glow: Some("0 0 22px rgba(192, 107, 255, 0.4)"), page_bg: Some("radial-gradient(900px 520px at 15% -10%, rgba(192, 107, 255, 0.18) 0%, transparent 60%), radial-gradient(800px 460px at 105% 5%, rgba(255, 225, 26, 0.12) 0%, transparent 55%)"), outline: false, grid: None },
    Theme { id: "neon-nights", name: "Neon Nights", note: "Pink and blue sign tubes on a dark wall", group: Group::Glow, family: Some("neon"), dark: true, bg: "#0a0710", bg2: "#120c1c", panel: "#181126", border: "#36264f", text: "#fbefff", muted: "#b8a6d1", accent: "#ff4fc3", accent2: "#4fb8ff", accent_text: Some("#1a0012"), radius: 12, mono: false, glow: Some("0 0 18px rgba(255, 79, 195, 0.5), 0 0 2px rgba(255, 79, 195, 0.9)"), page_bg: Some("radial-gradient(1000px 480px at 0% -10%, rgba(255, 79, 195, 0.16) 0%, transparent 60%), radial-gradient(900px 460px at 100% 0%, rgba(79, 184, 255, 0.12) 0%, transparent 55%)"), outline: false, grid: None },
    Theme { id: "neon-diner", name: "Neon Diner", note: "Cherry red and teal roadside sign", group: Group::Glow, family: Some("neon"), dark: true, bg: "#0b0809", bg2: "#141011", panel: "#1c1517", border: "#3d2a2e", text: "#fff0ee", muted: "#c4a4a4", accent: "#ff3d55", accent2: "#2ee6c9", accent_text: Some("#1a0005"), radius: 12, mono: false, glow: Some("0 0 18px rgba(255, 61, 85, 0.5), 0 0 2px rgba(255, 61, 85, 0.9)"), page_bg: Some("radial-gradient(1000px 480px at 0% -10%, rgba(255, 61, 85, 0.16) 0%, transparent 60%), radial-gradient(900px 460px at 100% 0%, rgba(46, 230, 201, 0.12) 0%, transparent 55%)"), outline: false, grid: None },
    Theme { id: "neon-lime", name: "Neon Lime", note: "Electric lime and orange on charcoal", group: Group::Glow, family: Some("neon"), dark: true, bg: "#08090a", bg2: "#0f1112", panel: "#15181a", border: "#2c3236", text: "#f2fbe8", muted: "#a7b39b", accent: "#b8ff2e", accent2: "#ff8a1f", accent_text: Some("#0f1a00"), radius: 12, mono: false, glow: Some("0 0 18px rgba(184, 255, 46, 0.5), 0 0 2px rgba(184, 255, 46, 0.9)"), page_bg: Some("radial-gradient(1000px 480px at 0% -10%, rgba(184, 255, 46, 0.16) 0%, transparent 60%), radial-gradient(900px 460px at 100% 0%, rgba(255, 138, 31, 0.12) 0%, transparent 55%)"), outline: false, grid: None },
    Theme { id: "neon-ultraviolet", name: "Neon Ultraviolet", note: "Blacklight violet with a cyan flicker", group: Group::Glow, family: Some("neon"), dark: true, bg: "#07051a", bg2: "#0d0a26", panel: "#130f33", border: "#2e2766", text: "#f0edff", muted: "#aaa2dd", accent: "#9d6bff", accent2: "#3ff7ff", accent_text: Some("#0c0026"), radius: 12, mono: false, glow: Some("0 0 18px rgba(157, 107, 255, 0.5), 0 0 2px rgba(157, 107, 255, 0.9)"), page_bg: Some("radial-gradient(1000px 480px at 0% -10%, rgba(157, 107, 255, 0.16) 0%, transparent 60%), radial-gradient(900px 460px at 100% 0%, rgba(63, 247, 255, 0.12) 0%, transparent 55%)"), outline: false, grid: None },
    Theme { id: "neon-sunset", name: "Neon Sunset", note: "Orange and pink tubes at dusk", group: Group::Glow, family: Some("neon"), dark: true, bg: "#0e0710", bg2: "#170c1a", panel: "#1f1124", border: "#432647", text: "#fff0ea", muted: "#cfa6b4", accent: "#ff8a3d", accent2: "#ff4f9a", accent_text: Some("#1a0900"), radius: 12, mono: false, glow: Some("0 0 18px rgba(255, 138, 61, 0.5), 0 0 2px rgba(255, 138, 61, 0.9)"), page_bg: Some("radial-gradient(1000px 480px at 0% -10%, rgba(255, 138, 61, 0.16) 0%, transparent 60%), radial-gradient(900px 460px at 100% 0%, rgba(255, 79, 154, 0.12) 0%, transparent 55%)"), outline: false, grid: None },
    Theme { id: "neon-ice", name: "Neon Ice", note: "Cold white-blue tubes on navy", group: Group::Glow, family: Some("neon"), dark: true, bg: "#040912", bg2: "#08111f", panel: "#0d182b", border: "#1f3557", text: "#eef7ff", muted: "#9ab2cf", accent: "#7fd8ff", accent2: "#c8a6ff", accent_text: Some("#00121f"), radius: 12, mono: false, glow: Some("0 0 18px rgba(127, 216, 255, 0.5), 0 0 2px rgba(127, 216, 255, 0.9)"), page_bg: Some("radial-gradient(1000px 480px at 0% -10%, rgba(127, 216, 255, 0.16) 0%, transparent 60%), radial-gradient(900px 460px at 100% 0%, rgba(200, 166, 255, 0.12) 0%, transparent 55%)"), outline: false, grid: None },
    Theme { id: "doom", name: "Inferno", note: "Hell-red with molten gold, 90s shooter", group: Group::Retro, family: None, dark: true, bg: "#160606", bg2: "#200909", panel: "#2a0c0c", border: "#4a1616", text: "#f6e3d3", muted: "#c29a8a", accent: "#f4b63f", accent2: "#e53b2c", accent_text: Some("#1a0503"), radius: 4, mono: false, glow: None, page_bg: None, outline: false, grid: None },
    Theme { id: "monochrome", name: "Monochrome", note: "Black and white, nothing else", group: Group::Retro, family: None, dark: true, bg: "#0a0a0a", bg2: "#121212", panel: "#161616", border: "#333333", text: "#f2f2f2", muted: "#a0a0a0", accent: "#ffffff", accent2: "#9a9a9a", accent_text: Some("#000000"), radius: 2, mono: false, glow: None, page_bg: None, outline: false, grid: None },
    Theme { id: "arcade-wood", name: "Arcade Cabinet", note: "Woodgrain brown and brass", group: Group::Retro, family: None, dark: true, bg: "#1b130b", bg2: "#241a10", panel: "#2c2014", border: "#4a3721", text: "#f4e6cf", muted: "#c3a985", accent: "#e8a33d", accent2: "#c76a2b", accent_text: Some("#1b1006"), radius: 6, mono: false, glow: None, page_bg: None, outline: false, grid: None },
    Theme { id: "synthwave", name: "Synthwave '84", note: "Hot pink and sunset orange on purple", group: Group::Retro, family: None, dark: true, bg: "#1a0b2e", bg2: "#22103b", panel: "#2a1446", border: "#4a2575", text: "#fbeaff", muted: "#c9a9e0", accent: "#ff3e9a", accent2: "#ffb347", accent_text: Some("#1a0612"), radius: 14, mono: false, glow: None, page_bg: Some("linear-gradient(180deg, #2b0f4a 0%, transparent 380px)"), outline: false, grid: None },
    Theme { id: "vaporwave", name: "Vaporwave", note: "Cyan and pink on electric indigo", group: Group::Retro, family: None, dark: true, bg: "#170f3f", bg2: "#1f1552", panel: "#261a63", border: "#3e2d91", text: "#f2edff", muted: "#b6a9ea", accent: "#21e6ff", accent2: "#ff71ce", accent_text: Some("#06142a"), radius: 14, mono: false, glow: None, page_bg: None, outline: false, grid: None },
    Theme { id: "matrix", name: "Terminal Green", note: "Phosphor green CRT", group: Group::Retro, family: None, dark: true, bg: "#020a03", bg2: "#041006", panel: "#061608", border: "#0f3a14", text: "#b6ffb8", muted: "#5fbf66", accent: "#39ff6a", accent2: "#a6ff4d", accent_text: Some("#001a05"), radius: 0, mono: true, glow: None, page_bg: None, outline: false, grid: None },
    Theme { id: "amber", name: "Amber Terminal", note: "Warm amber monochrome monitor", group: Group::Retro, family: None, dark: true, bg: "#100800", bg2: "#170c01", panel: "#1d1002", border: "#4a2a05", text: "#ffd08a", muted: "#c48a3a", accent: "#ffb000", accent2: "#ff7a00", accent_text: Some("#1a0d00"), radius: 0, mono: true, glow: None, page_bg: None, outline: false, grid: None },
    Theme { id: "cyberpunk", name: "Cyberpunk", note: "Acid yellow and magenta on black", group: Group::Retro, family: None, dark: true, bg: "#0b0b10", bg2: "#121219", panel: "#16161f", border: "#2a2a3a", text: "#f4f4f8", muted: "#9b9bb0", accent: "#fcee0a", accent2: "#ff2a6d", accent_text: Some("#0b0b10"), radius: 0, mono: false, glow: None, page_bg: None, outline: false, grid: None },
    Theme { id: "c64", name: "Commodore 64", note: "READY. Light blue on violet", group: Group::Retro, family: None, dark: true, bg: "#40318d", bg2: "#4b3b9e", panel: "#3a2c80", border: "#7869c4", text: "#d8d2ff", muted: "#a59cf0", accent: "#7ce0ff", accent2: "#a4f0a0", accent_text: Some("#1e1650"), radius: 0, mono: true, glow: None, page_bg: None, outline: false, grid: None },
    Theme { id: "red-visor", name: "Red Visor", note: "Red-on-black 3D headset glow", group: Group::Retro, family: None, dark: true, bg: "#000000", bg2: "#0c0000", panel: "#140101", border: "#4d0606", text: "#ff4a3d", muted: "#b0241b", accent: "#ff1a0d", accent2: "#ff8a80", accent_text: Some("#000000"), radius: 0, mono: true, glow: None, page_bg: None, outline: false, grid: None },
    Theme { id: "famicom", name: "Famicom", note: "Cream plastic, maroon trim, gold dots", group: Group::Retro, family: None, dark: false, bg: "#ece4d4", bg2: "#e2d8c3", panel: "#f6f1e6", border: "#b9a98a", text: "#2b1d16", muted: "#6e5b49", accent: "#9b1b30", accent2: "#c99a2e", accent_text: Some("#ffffff"), radius: 4, mono: false, glow: None, page_bg: None, outline: false, grid: None },
    Theme { id: "gameboy", name: "Pocket Green", note: "Four shades of handheld green", group: Group::Retro, family: None, dark: false, bg: "#9bbc0f", bg2: "#8bac0f", panel: "#a9c71f", border: "#306230", text: "#0f380f", muted: "#306230", accent: "#0f380f", accent2: "#306230", accent_text: Some("#9bbc0f"), radius: 2, mono: true, glow: Some("none"), page_bg: None, outline: false, grid: None },
    Theme { id: "classic-desktop", name: "Classic Desktop", note: "Grey windows and navy title bars", group: Group::Retro, family: None, dark: false, bg: "#c3c3c3", bg2: "#d4d0c8", panel: "#d4d0c8", border: "#808080", text: "#000000", muted: "#404040", accent: "#000080", accent2: "#1084d0", accent_text: Some("#ffffff"), radius: 0, mono: false, glow: Some("inset -1px -1px #404040, inset 1px 1px #ffffff"), page_bg: None, outline: false, grid: None },
];

impl Theme {
    pub fn scheme(&self) -> &'static str {
        if self.dark { "dark" } else { "light" }
    }

    pub fn accent_text(&self) -> &'static str {
        self.accent_text
            .unwrap_or(if self.dark { "#0b0b10" } else { "#ffffff" })
    }

    pub fn font(&self) -> &'static str {
        if self.mono { MONO } else { SANS }
    }
}

/// The theme with this id, or the first (Wavelength), as theme.ts `apply` falls back.
pub fn theme(id: &str) -> &'static Theme {
    THEMES.iter().find(|t| t.id == id).unwrap_or(&THEMES[0])
}

/// A fine square grid as two background layers, for themes that ask for one.
pub fn grid_layers(color: &str, size: u32) -> String {
    format!(
        "linear-gradient({color} 1px, transparent 1px) 0 0 / {size}px {size}px, linear-gradient(90deg, {color} 1px, transparent 1px) 0 0 / {size}px {size}px"
    )
}

/// The CSS variables of a theme (theme.ts `tokens`).
pub fn tokens(t: &Theme) -> Vec<(&'static str, String)> {
    let layers = [t.grid.map(|g| grid_layers(g, 32)), t.page_bg.map(str::to_string)]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(", ");
    let page_bg = if layers.is_empty() {
        t.bg.to_string()
    } else if layers.contains("gradient") {
        format!("{layers}, {}", t.bg)
    } else {
        layers
    };
    let glow = match t.glow {
        Some(g) => g.to_string(),
        None if t.dark => format!("0 0 22px color-mix(in srgb, {} 30%, transparent)", t.accent),
        None => "0 6px 20px rgba(0, 0, 0, 0.08)".into(),
    };
    let pick = |dark: &str, light: &str| if t.dark { dark.to_string() } else { light.to_string() };
    vec![
        ("--bg", t.bg.into()),
        ("--bg-2", t.bg2.into()),
        ("--panel", t.panel.into()),
        ("--panel-solid", t.panel.into()),
        ("--border", t.border.into()),
        ("--text", t.text.into()),
        ("--muted", t.muted.into()),
        ("--accent", t.accent.into()),
        ("--accent-2", t.accent2.into()),
        ("--accent-text", t.accent_text().into()),
        ("--good", pick("#59e38f", "#11804a")),
        ("--warn", pick("#ffd166", "#8a5b00")),
        ("--bad", pick("#ff5c7a", "#b3123a")),
        ("--radius", format!("{}px", t.radius)),
        ("--glow", glow),
        ("--page-bg", page_bg),
        ("--font", t.font().into()),
    ]
}

/// The theme's background at a few opacities (`--bg-35`, `--bg-50`, `--bg-60`), for the
/// desktop's native.css: Blitz has no `color-mix()`, which the web CSS uses for these.
pub fn native_tokens(t: &Theme) -> Vec<(String, String)> {
    let Some([r, g, b]) = rgb(t.bg) else { return Vec::new() };
    [35, 50, 60]
        .into_iter()
        .map(|a| {
            (
                format!("--bg-{a}"),
                format!("rgba({r}, {g}, {b}, {})", a as f64 / 100.0),
            )
        })
        .collect()
}

/// The tokens as an inline `style` value, with the colour scheme (and, for the native
/// renderer, [`native_tokens`]).
pub fn inline_style(t: &Theme) -> String {
    let mut s: String = tokens(t).iter().map(|(k, v)| format!("{k}: {v}; ")).collect();
    for (k, v) in native_tokens(t) {
        s.push_str(&format!("{k}: {v}; "));
    }
    s.push_str(&format!("color-scheme: {}", t.scheme()));
    s
}

/// How big the Featured banner and a game page's poster are; "off" hides the banner.
pub const POSTER_SIZES: &[(&str, &str)] = &[
    ("small", "Small"),
    ("normal", "Normal"),
    ("large", "Large"),
    ("off", "Hide banner"),
];

/// This device's appearance choices, shared through context. Saved under the TS app's keys.
#[derive(Clone, Copy, PartialEq)]
pub struct Appearance {
    pub theme: Signal<String>,
    /// "theme" (the raccoon in the theme's colours) or "raccoon" (black, grey and white).
    pub logo: Signal<String>,
    /// "on" makes buttons and rows bigger for fingers.
    pub touch: Signal<String>,
    pub poster: Signal<String>,
}

impl Appearance {
    /// Reads the saved choices (TS defaults: Wavelength, theme-coloured logo, touch off,
    /// normal banner). Call once at the root.
    pub fn load() -> Self {
        let poster = prefs::get("gm-poster")
            .filter(|p| POSTER_SIZES.iter().any(|(id, _)| id == p))
            .unwrap_or_else(|| "normal".into());
        let logo = if prefs::get("gm-logo").as_deref() == Some("raccoon") {
            "raccoon"
        } else {
            "theme"
        };
        let touch = match prefs::get("gm-touch").as_deref() {
            Some("on") => "on",
            Some("off") => "off",
            _ if coarse_pointer() => "on",
            _ => "off",
        };
        let theme_id = prefs::get("gm-theme").unwrap_or_else(|| "wavelength".into());
        set_current(&theme_id, logo);
        Self {
            theme: Signal::new(theme_id),
            logo: Signal::new(logo.into()),
            touch: Signal::new(touch.into()),
            poster: Signal::new(poster),
        }
    }

    pub fn set_theme(mut self, id: &str) {
        prefs::set("gm-theme", id);
        set_current(id, &self.logo.peek());
        self.theme.set(id.to_string());
    }

    pub fn set_logo(mut self, logo: &str) {
        prefs::set("gm-logo", logo);
        set_current(&self.theme.peek(), logo);
        self.logo.set(logo.to_string());
    }

    pub fn set_touch(mut self, on: bool) {
        let v = if on { "on" } else { "off" };
        prefs::set("gm-touch", v);
        self.touch.set(v.into());
    }

    pub fn set_poster(mut self, size: &str) {
        prefs::set("gm-poster", size);
        self.poster.set(size.into());
    }

    /// The attributes theme.ts puts on `<html>`: (name, value).
    pub fn data_attributes(&self) -> Vec<(&'static str, String)> {
        let t = theme(&self.theme.read());
        let mut out = vec![
            ("data-theme", t.id.to_string()),
            ("data-scheme", t.scheme().to_string()),
            ("data-logo", self.logo.read().clone()),
            ("data-touch", self.touch.read().clone()),
            ("data-poster", self.poster.read().clone()),
        ];
        if let Some(f) = t.family {
            out.push(("data-family", f.to_string()));
        }
        out
    }

    /// Puts the theme on the page `<html>` (web), as theme.ts `apply` does.
    pub fn apply_to_document(&self) {
        #[cfg(feature = "web")]
        {
            let Some(root) = web_sys::window()
                .and_then(|w| w.document())
                .and_then(|d| d.document_element())
            else {
                return;
            };
            let t = theme(&self.theme.read());
            let _ = root.set_attribute("style", &inline_style(t));
            let _ = root.remove_attribute("data-family");
            for (k, v) in self.data_attributes() {
                let _ = root.set_attribute(k, &v);
            }
        }
    }
}

#[cfg(feature = "web")]
fn coarse_pointer() -> bool {
    web_sys::window()
        .and_then(|w| w.match_media("(pointer: coarse)").ok().flatten())
        .map(|m| m.matches())
        .unwrap_or(false)
}

#[cfg(not(feature = "web"))]
fn coarse_pointer() -> bool {
    false
}

thread_local! {
    static CURRENT: std::cell::RefCell<(String, String)> =
        std::cell::RefCell::new(("wavelength".into(), "theme".into()));
}

fn set_current(theme: &str, logo: &str) {
    CURRENT.with(|c| *c.borrow_mut() = (theme.to_string(), logo.to_string()));
}

/// The logo's colours as fixed values, for the native renderer, whose inline SVG doesn't see the
/// page's CSS variables: styles.css's `.brand-logo` variables worked out for the current theme.
/// (fur a, fur b, line, couch a, couch b, pad, button a, button b)
pub fn logo_colors() -> [String; 8] {
    let (id, logo) = CURRENT.with(|c| c.borrow().clone());
    if logo == "raccoon" {
        return [
            "#e4e6e9", "#7d838b", "#141517", "#4a4e55", "#26282c", "#ffffff", "#9aa0a6", "#d7dade",
        ]
        .map(String::from);
    }
    let t = theme(&id);
    let line = if t.dark { t.bg } else { t.text };
    let pad = if t.dark { t.text } else { "#ffffff" };
    [
        t.accent2.into(),
        t.accent.into(),
        line.into(),
        mix(t.accent, t.panel, 0.40),
        mix(t.accent, t.bg, 0.22),
        pad.into(),
        t.accent.into(),
        t.accent2.into(),
    ]
}

/// `color-mix(in srgb, a <share>, b)` for #rrggbb colours.
pub fn mix(a: &str, b: &str, share: f64) -> String {
    let (Some(x), Some(y)) = (rgb(a), rgb(b)) else {
        return a.to_string();
    };
    let c = |i: usize| (x[i] as f64 * share + y[i] as f64 * (1.0 - share)).round() as u8;
    format!("#{:02x}{:02x}{:02x}", c(0), c(1), c(2))
}

fn rgb(hex: &str) -> Option<[u8; 3]> {
    let h = hex.strip_prefix('#')?;
    if h.len() != 6 {
        return None;
    }
    let p = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some([p(0)?, p(2)?, p(4)?])
}

/// The stylesheet for the native renderer: rules keyed on `<html>`'s data attributes are
/// pointed at the app's root element (`.ld-root`), which carries them there.
pub fn native_stylesheet(css: &str) -> String {
    css.replace(":root[data-", ".ld-root[data-")
        .replace("html[data-", ".ld-root[data-")
}

/// Settings, You, Appearance (ControllerSettings.tsx `AppearanceSettings`): the language, the
/// banner size and the theme picker, and video previews.
#[component]
pub fn AppearanceSettings() -> Element {
    let look = use_context::<Appearance>();
    let poster = look.poster.read().clone();
    let current = theme(&look.theme.read()).name;
    rsx! {
        LanguageCard {}
        crate::preview::MediaSettings {}
        crate::settings_ui::Card {
            title: "Banner and poster size",
            description: "Theme: {current}. The Featured banner on Home and the poster on a game's page.",
            div { class: "segmented", role: "radiogroup", aria_label: "Poster size",
                for (id , label) in POSTER_SIZES.iter().copied() {
                    button {
                        key: "{id}",
                        role: "radio",
                        aria_checked: poster == id,
                        class: if poster == id { "active" },
                        onclick: move |_| look.set_poster(id),
                        "{label}"
                    }
                }
            }
        }
        ThemePicker {}
    }
}

/// The language for this device (ControllerSettings.tsx, the Language card).
#[component]
fn LanguageCard() -> Element {
    use crate::i18n::{LANGUAGES, language, set_language, t};
    let lang = language();
    let device = LANGUAGES
        .iter()
        .find(|(c, _)| *c == lang.current)
        .map(|(_, n)| *n)
        .unwrap_or("English");
    let same = t("Same as this device");
    rsx! {
        crate::settings_ui::Card {
            title: t("Language"),
            description: t("Menus and buttons in this language, on this device. Game descriptions stay as the stores write them."),
            select {
                aria_label: t("Language"),
                value: lang.picked,
                onchange: move |e| set_language(&e.value()),
                option { value: "", selected: lang.picked.is_empty(), "{same} ({device})" }
                for (code , name) in LANGUAGES.iter().copied() {
                    option { key: "{code}", value: code, selected: lang.picked == code, "{name}" }
                }
            }
        }
    }
}

/// Which themes the picker shows.
#[derive(Clone, Copy, PartialEq)]
enum Scheme {
    All,
    Dark,
    Light,
}

/// Every theme as a small mock of the app in its colours (ThemePicker.tsx).
#[component]
pub fn ThemePicker() -> Element {
    let look = use_context::<Appearance>();
    let mut scheme = use_signal(|| Scheme::All);
    let current_id = look.theme.read().clone();
    let current = theme(&current_id);
    let logo = look.logo.read().clone();
    let shown = |t: &Theme| match *scheme.read() {
        Scheme::All => true,
        Scheme::Dark => t.dark,
        Scheme::Light => !t.dark,
    };
    let schemes = [
        (Scheme::All, format!("All ({})", THEMES.len())),
        (Scheme::Dark, "Dark".to_string()),
        (Scheme::Light, "Light".to_string()),
    ];
    rsx! {
        div { class: "theme-toolbar",
            p { class: "muted small",
                "Using "
                strong { "{current.name}" }
                ". Your choice is saved on this device only, so each computer and browser can have its own."
            }
            div { class: "segmented", role: "radiogroup", aria_label: "Show themes",
                for (s , label) in schemes {
                    button {
                        role: "radio",
                        aria_checked: *scheme.read() == s,
                        class: if *scheme.read() == s { "active" },
                        onclick: move |_| scheme.set(s),
                        "{label}"
                    }
                }
            }
        }
        for group in [Group::Modern, Group::Glow, Group::Retro] {
            if THEMES.iter().any(|t| t.group == group && shown(t)) {
                div { key: "{group.name()}",
                    h3 { class: "theme-group", "{group.name()}" }
                    div { class: "themes", role: "radiogroup", aria_label: "{group.name()} themes",
                        for t in THEMES.iter().filter(|t| t.group == group && shown(t)) {
                            ThemeCard { key: "{t.id}", id: t.id, active: t.id == current_id }
                        }
                    }
                }
            }
        }
        div { class: "inline logo-style",
            crate::BrandLogo { size: 48 }
            div { class: "segmented", role: "radiogroup", aria_label: "Logo colours",
                button {
                    role: "radio",
                    aria_checked: logo == "theme",
                    class: if logo == "theme" { "active" },
                    onclick: move |_| look.set_logo("theme"),
                    "Logo in theme colours"
                }
                button {
                    role: "radio",
                    aria_checked: logo == "raccoon",
                    class: if logo == "raccoon" { "active" },
                    onclick: move |_| look.set_logo("raccoon"),
                    "Raccoon black, grey and white"
                }
            }
        }
    }
}

#[component]
fn ThemeCard(id: &'static str, active: bool) -> Element {
    let look = use_context::<Appearance>();
    let t = theme(id);
    let r = t.radius.min(10) as f64;
    let mock_bg = match t.grid {
        Some(g) => format!("{}, {}", grid_layers(g, 12), t.bg),
        None => t.bg.to_string(),
    };
    let font = if t.mono {
        format!("font-family: {MONO};")
    } else {
        String::new()
    };
    // Outline themes draw their bars and button as glowing strokes, like the real app does.
    let fill = |c: &str| {
        if t.outline {
            format!("border: 1.5px solid {c}; box-shadow: 0 0 6px {c};")
        } else {
            format!("background: {c}; opacity: 0.85;")
        }
    };
    let button = if t.outline {
        format!(
            "border: 1px solid {a}; color: {a}; box-shadow: 0 0 6px {a}; border-radius: {r}px",
            a = t.accent
        )
    } else {
        format!(
            "background: {}; color: {}; border-radius: {r}px",
            t.accent,
            t.accent_text()
        )
    };
    rsx! {
        button {
            role: "radio",
            aria_checked: active,
            class: if active { "theme-card active" } else { "theme-card" },
            onclick: move |_| look.set_theme(id),
            span {
                class: "theme-mock",
                aria_hidden: "true",
                style: "background: {mock_bg}; color: {t.text}; border-color: {t.border}; {font}",
                span { class: "theme-mock-bar", style: "background: {t.bg2}; border-color: {t.border}",
                    i { style: "background: {t.accent}" }
                    b { style: "background: {t.muted}" }
                    b { style: "background: {t.muted}" }
                }
                span { class: "theme-mock-body",
                    for i in 0..3 {
                        span {
                            class: "theme-mock-card",
                            style: "background: {t.panel}; border-color: {t.border}; border-radius: {r / 2.0}px",
                            span { style: format!("{} border-radius: {}px", fill(if i == 1 { t.accent2 } else { t.accent }), r / 3.0) }
                        }
                    }
                    span { class: "theme-mock-text",
                        span { style: "color: {t.text}", "Aa" }
                        b { style: "background: {t.muted}" }
                    }
                    span { class: "theme-mock-button", style: "{button}", "Play" }
                }
            }
            span { class: "theme-card-name",
                strong { "{t.name}" }
                if active {
                    span { class: "pill", "Active" }
                }
            }
            small { "{t.note}" }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_are_fifty_themes_with_unique_ids() {
        assert_eq!(THEMES.len(), 50);
        let mut ids: Vec<_> = THEMES.iter().map(|t| t.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 50);
        assert_eq!(THEMES.iter().filter(|t| t.group == Group::Glow).count(), 17);
    }

    #[test]
    fn tokens_follow_theme_ts() {
        let w = theme("wavelength");
        let t: std::collections::HashMap<_, _> = tokens(w).into_iter().collect();
        assert_eq!(t["--accent-text"], "#12051f");
        assert_eq!(t["--radius"], "14px");
        assert_eq!(t["--glow"], "0 0 24px rgba(255, 79, 216, 0.35)");
        assert!(t["--page-bg"].starts_with("radial-gradient(1200px"));
        assert!(t["--page-bg"].ends_with(", #0d0820"));
        // No glow given: dark themes glow in their accent, light ones get a soft shadow.
        let nord: std::collections::HashMap<_, _> = tokens(theme("nord")).into_iter().collect();
        assert_eq!(nord["--glow"], "0 0 22px color-mix(in srgb, #88c0d0 30%, transparent)");
        assert_eq!(nord["--page-bg"], "#2e3440");
        let latte: std::collections::HashMap<_, _> = tokens(theme("latte")).into_iter().collect();
        assert_eq!(latte["--glow"], "0 6px 20px rgba(0, 0, 0, 0.08)");
        assert_eq!(latte["--good"], "#11804a");
        // Grid themes put the grid under the colour.
        let laser: std::collections::HashMap<_, _> = tokens(theme("laser-grid")).into_iter().collect();
        assert!(laser["--page-bg"].starts_with("linear-gradient(rgba(0, 229, 255, 0.07) 1px"));
        assert!(laser["--page-bg"].ends_with(", #03070b"));
        assert_eq!(theme("matrix").font(), MONO);
        assert_eq!(theme("unknown").id, "wavelength");
    }

    #[test]
    fn native_tokens_fade_the_background() {
        let w = native_tokens(theme("wavelength"));
        assert_eq!(w[0], ("--bg-35".to_string(), "rgba(13, 8, 32, 0.35)".to_string()));
        assert!(inline_style(theme("wavelength")).contains("--bg-60: rgba(13, 8, 32, 0.6)"));
    }

    #[test]
    fn mixes_like_color_mix() {
        assert_eq!(mix("#ffffff", "#000000", 0.5), "#808080");
        // The raccoon couch on Wavelength: the theme sets --panel to #1e1342.
        assert_eq!(mix("#ff4fd8", "#1e1342", 0.4), "#782b7e");
        assert_eq!(mix("#ff4fd8", "#0d0820", 0.22), "#421848");
    }

    #[test]
    fn native_stylesheet_targets_the_root_element() {
        let css = ":root[data-family=\"neon\"] .card {} html[data-scheme=\"light\"] .x {} :root { }";
        assert_eq!(
            native_stylesheet(css),
            ".ld-root[data-family=\"neon\"] .card {} .ld-root[data-scheme=\"light\"] .x {} :root { }"
        );
    }
}
