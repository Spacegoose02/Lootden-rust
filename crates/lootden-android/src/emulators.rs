//! Which emulator plays what, and how a game is handed to it: a port of the TS Android app's
//! `Emulators.kt`. Everything is decided here, in plain Rust: the result is a [`Launch`], a
//! description of an Android intent that `MainActivity.launch` (Kotlin) builds and starts. The
//! launch details are the ones Android frontends (ES-DE, Daijisho) use.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// How a game is handed to an emulator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handoff {
    /// RetroArch's own launch extras with a file path and a core.
    RetroArch,
    /// A content:// link in an extra, to a named activity.
    Extra,
    /// ACTION_VIEW with a content:// link, to the app's own handler.
    View,
    /// ARMSX3 (PS3): a folder game by its EBOOT.BIN's path (the emulator boots the whole
    /// folder, which one file's link can't reach), anything else like [`Handoff::View`].
    Armsx3,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Emulator {
    pub id: &'static str,
    pub name: &'static str,
    /// Its package names, in the order they're looked for (Play build, GitHub build...).
    pub packages: &'static [&'static str],
    pub handoff: Handoff,
    pub platforms: &'static [&'static str],
    /// The game screen, then the other names it has had in other builds.
    pub activities: &'static [&'static str],
    /// The extra the game goes in ([`Handoff::Extra`]).
    pub extra: Option<&'static str>,
    /// Its Google Play listing, when it has one.
    pub store: Option<&'static str>,
}

/// RetroArch cores per platform, by their Android file name (<core>_libretro_android.so).
pub const RETROARCH_CORES: &[(&str, &str)] = &[
    ("ps1", "pcsx_rearmed"),
    ("ps2", "play"),
    ("psp", "ppsspp"),
    ("nes", "fceumm"),
    ("snes", "snes9x"),
    ("n64", "mupen64plus_next_gles3"),
    ("gb", "gambatte"),
    ("gbc", "gambatte"),
    ("gba", "mgba"),
    ("nds", "melonds"),
    ("gamecube", "dolphin"),
    ("wii", "dolphin"),
    ("genesis", "genesis_plus_gx"),
    ("saturn", "yabasanshiro"),
    ("dreamcast", "flycast"),
];

pub fn retroarch_core(platform: &str) -> Option<&'static str> {
    RETROARCH_CORES.iter().find(|(p, _)| *p == platform).map(|(_, c)| *c)
}

const RETROARCH_PLATFORMS: &[&str] = &[
    "ps1",
    "ps2",
    "psp",
    "nes",
    "snes",
    "n64",
    "gb",
    "gbc",
    "gba",
    "nds",
    "gamecube",
    "wii",
    "genesis",
    "saturn",
    "dreamcast",
];

pub const EMULATORS: &[Emulator] = &[
    Emulator {
        id: "duckstation",
        name: "DuckStation",
        packages: &["com.github.stenzek.duckstation"],
        handoff: Handoff::Extra,
        platforms: &["ps1"],
        activities: &["com.github.stenzek.duckstation.EmulationActivity"],
        extra: Some("bootPath"),
        store: Some("com.github.stenzek.duckstation"),
    },
    // ARMSX2 (PCSX2 for ARM): Google Play's build is come.nanodata.armsx2, GitHub's com.armsx2.
    Emulator {
        id: "armsx2",
        name: "ARMSX2",
        packages: &["come.nanodata.armsx2", "com.armsx2", "com.armsx2.debug"],
        handoff: Handoff::View,
        platforms: &["ps2"],
        activities: &["com.armsx2.MainActivity", "kr.co.iefriends.pcsx2.MainActivity"],
        extra: None,
        store: Some("come.nanodata.armsx2"),
    },
    Emulator {
        id: "aethersx2",
        name: "NetherSX2 / AetherSX2",
        packages: &["xyz.aethersx2.android"],
        handoff: Handoff::Extra,
        platforms: &["ps2"],
        activities: &["xyz.aethersx2.android.EmulationActivity"],
        extra: Some("bootPath"),
        store: None,
    },
    // ARMSX3 (RPCS3 for ARM): GitHub's build is com.armsx3, Google Play's com.armsx3.play.
    Emulator {
        id: "armsx3",
        name: "ARMSX3",
        packages: &["com.armsx3", "com.armsx3.play"],
        handoff: Handoff::Armsx3,
        platforms: &["ps3"],
        activities: &["com.armsx2.Main", "com.armsx2.MainActivity"],
        extra: None,
        store: Some("com.armsx3.play"),
    },
    // Eden and Citron (the yuzu line): neither is on Google Play.
    Emulator {
        id: "eden",
        name: "Eden",
        packages: &["dev.eden.eden_emulator", "dev.eden.eden_emulator.nightly"],
        handoff: Handoff::View,
        platforms: &["switch"],
        activities: &["org.yuzu.yuzu_emu.activities.EmulationActivity"],
        extra: None,
        store: None,
    },
    Emulator {
        id: "citron",
        name: "Citron",
        packages: &["org.citron.citron_emu", "org.citron.emu"],
        handoff: Handoff::View,
        platforms: &["switch"],
        activities: &["org.citron.citron_emu.activities.EmulationActivity"],
        extra: None,
        store: None,
    },
    Emulator {
        id: "ppsspp",
        name: "PPSSPP",
        packages: &["org.ppsspp.ppssppgold", "org.ppsspp.ppsspp"],
        handoff: Handoff::View,
        platforms: &["psp"],
        activities: &["org.ppsspp.ppsspp.PpssppActivity"],
        extra: None,
        store: Some("org.ppsspp.ppsspp"),
    },
    Emulator {
        id: "dolphin",
        name: "Dolphin",
        packages: &["org.dolphinemu.dolphinemu", "org.dolphinemu.mmjr"],
        handoff: Handoff::Extra,
        platforms: &["gamecube", "wii"],
        activities: &["org.dolphinemu.dolphinemu.ui.main.MainActivity"],
        extra: Some("AutoStartFile"),
        store: Some("org.dolphinemu.dolphinemu"),
    },
    Emulator {
        id: "melonds",
        name: "melonDS",
        packages: &["me.magnum.melonds"],
        handoff: Handoff::Extra,
        platforms: &["nds"],
        activities: &["me.magnum.melonds.ui.emulator.EmulatorActivity"],
        extra: Some("uri"),
        store: Some("me.magnum.melonds"),
    },
    Emulator {
        id: "flycast",
        name: "Flycast",
        packages: &["com.flycast.emulator"],
        handoff: Handoff::View,
        platforms: &["dreamcast"],
        activities: &[],
        extra: None,
        store: Some("com.flycast.emulator"),
    },
    Emulator {
        id: "redream",
        name: "Redream",
        packages: &["io.recompiled.redream"],
        handoff: Handoff::View,
        platforms: &["dreamcast"],
        activities: &[],
        extra: None,
        store: Some("io.recompiled.redream"),
    },
    Emulator {
        id: "mupen64plus",
        name: "Mupen64Plus FZ",
        packages: &["org.mupen64plusae.v3.fzurita"],
        handoff: Handoff::View,
        platforms: &["n64"],
        activities: &[],
        extra: None,
        store: Some("org.mupen64plusae.v3.fzurita"),
    },
    Emulator {
        id: "retroarch",
        name: "RetroArch",
        packages: &["com.retroarch.aarch64", "com.retroarch", "com.retroarch.ra32"],
        handoff: Handoff::RetroArch,
        platforms: RETROARCH_PLATFORMS,
        activities: &["com.retroarch.browser.retroactivity.RetroActivityFuture"],
        extra: None,
        store: Some("com.retroarch.aarch64"),
    },
];

/// The best order for each platform: standalone emulators first where they play better.
const PREFERRED: &[(&str, &[&str])] = &[
    ("ps1", &["duckstation", "retroarch"]),
    ("ps2", &["armsx2", "aethersx2", "retroarch"]),
    ("ps3", &["armsx3"]),
    ("switch", &["eden", "citron"]),
    ("psp", &["ppsspp", "retroarch"]),
    ("gamecube", &["dolphin", "retroarch"]),
    ("wii", &["dolphin", "retroarch"]),
    ("nds", &["melonds", "retroarch"]),
    ("dreamcast", &["flycast", "redream", "retroarch"]),
    ("n64", &["retroarch", "mupen64plus"]),
];

pub fn emulator(id: &str) -> Option<&'static Emulator> {
    EMULATORS.iter().find(|e| e.id == id)
}

/// The emulators that can play a platform, best first.
pub fn options_for(platform: &str) -> Vec<&'static Emulator> {
    let order: &[&str] = PREFERRED
        .iter()
        .find(|(p, _)| *p == platform)
        .map_or(&["retroarch"], |(_, o)| o);
    order
        .iter()
        .filter_map(|id| emulator(id))
        .filter(|e| e.platforms.contains(&platform))
        .collect()
}

/// What the handheld has, read by `MainActivity.device()` (Kotlin) before a launch.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    /// Installed packages LootDen asked about -> their version name.
    #[serde(default)]
    pub packages: BTreeMap<String, String>,
    /// Installed packages -> their APK's path (RetroArch wants it).
    #[serde(default)]
    pub apks: BTreeMap<String, String>,
    /// Shared storage, `/storage/emulated/0`.
    #[serde(default)]
    pub sdcard: String,
    /// The keyboard app in use (RetroArch's IME extra).
    #[serde(default)]
    pub ime: String,
    /// The name this handheld shows under on the PCs page and Playing now.
    #[serde(default)]
    pub name: String,
}

impl Device {
    /// The emulator's package that's on this handheld, if any.
    pub fn package_of(&self, e: &Emulator) -> Option<&'static str> {
        e.packages.iter().copied().find(|p| self.packages.contains_key(*p))
    }
}

/// Every package [`Device`] needs to know about.
pub fn all_packages() -> Vec<&'static str> {
    EMULATORS.iter().flat_map(|e| e.packages.iter().copied()).collect()
}

/// What plays a platform here: the pick under Settings, else the best one installed. None
/// means Android's Open with… ("ask" picked, or nothing installed).
pub fn choice_for(platform: &str, picked: Option<&str>, device: &Device) -> Option<&'static Emulator> {
    if picked == Some("ask") {
        return None;
    }
    let options = options_for(platform);
    if let Some(e) = options
        .iter()
        .find(|e| Some(e.id) == picked && device.package_of(e).is_some())
    {
        return Some(e);
    }
    options.into_iter().find(|e| device.package_of(e).is_some())
}

/// An intent extra: plain text, or a file handed over as a content:// link.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind", content = "value")]
pub enum Extra {
    Text(String),
    FileUri(String),
}

/// An Android intent for `MainActivity.launch` to build and start.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Launch {
    /// "android.intent.action.MAIN" or ".VIEW".
    pub action: String,
    /// The app to start, with `activities` tried in order (the first that exists); none of them
    /// existing means the package's own handler for the action.
    pub package: Option<String>,
    #[serde(default)]
    pub activities: Vec<String>,
    /// A file to send as the intent's data (a content:// link, readable by the app).
    pub data_file: Option<String>,
    #[serde(default)]
    pub extras: Vec<(String, Extra)>,
    /// Start the game screen fresh, so a game already open there doesn't keep running instead.
    #[serde(default)]
    pub clear_task: bool,
    /// For ARMSX3: bring its game screen to the front and hand it the new game.
    #[serde(default)]
    pub single_top: bool,
    /// Android's Open with…, with this title.
    pub chooser: Option<String>,
    /// When the named game screen is gone (moved in an update): open the file with the
    /// package's own handler instead.
    #[serde(default)]
    pub fallback_view: bool,
    /// More files to hand over with the first (ARMSX3's installer takes packages and licences
    /// together): all go in the intent's clip, readable by the app.
    #[serde(default)]
    pub more_files: Vec<String>,
}

pub(crate) const MAIN: &str = "android.intent.action.MAIN";
pub(crate) const VIEW: &str = "android.intent.action.VIEW";

fn file_stem(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rsplit_once('.').map_or(name, |(s, _)| s)
}

/// How to start `rom` (a full path) for `platform`, with the emulator `choice` (None: Open with…).
pub fn launch_for(platform: &str, rom: &str, choice: Option<&Emulator>, device: &Device) -> Result<Launch, String> {
    let Some(emu) = choice else {
        return Ok(Launch {
            action: VIEW.into(),
            data_file: Some(rom.into()),
            chooser: Some(format!("Play {} with", file_stem(rom))),
            ..Default::default()
        });
    };
    let pkg = device
        .package_of(emu)
        .ok_or_else(|| format!("{} isn't installed on this handheld", emu.name))?;
    let activities: Vec<String> = emu.activities.iter().map(|s| s.to_string()).collect();
    Ok(match emu.handoff {
        Handoff::RetroArch => {
            let core = retroarch_core(platform).ok_or("RetroArch has no core set for this system")?;
            let external = format!("{}/Android/data/{pkg}/files", device.sdcard);
            let text = |k: &str, v: String| (k.to_string(), Extra::Text(v));
            Launch {
                action: MAIN.into(),
                package: Some(pkg.into()),
                activities,
                clear_task: true,
                extras: vec![
                    text("ROM", rom.into()),
                    text("LIBRETRO", format!("/data/data/{pkg}/cores/{core}_libretro_android.so")),
                    text("CONFIGFILE", format!("{external}/retroarch.cfg")),
                    text("IME", device.ime.clone()),
                    text("DATADIR", format!("/data/data/{pkg}")),
                    text("APK", device.apks.get(pkg).cloned().unwrap_or_default()),
                    text("SDCARD", device.sdcard.clone()),
                    text("EXTERNAL", external),
                ],
                ..Default::default()
            }
        }
        Handoff::Extra => Launch {
            action: MAIN.into(),
            package: Some(pkg.into()),
            activities,
            clear_task: true,
            extras: vec![(emu.extra.unwrap_or("uri").to_string(), Extra::FileUri(rom.into()))],
            fallback_view: true,
            data_file: None,
            ..Default::default()
        },
        Handoff::View => Launch {
            action: VIEW.into(),
            package: Some(pkg.into()),
            clear_task: !activities.is_empty(),
            activities,
            data_file: Some(rom.into()),
            fallback_view: true,
            ..Default::default()
        },
        Handoff::Armsx3 => {
            // ARMSX3's game screen is singleTop and takes a new game in onNewIntent; tearing it
            // down ends its whole process, the new game's too, so it isn't started fresh.
            let eboot = rom.to_ascii_lowercase().ends_with("/eboot.bin");
            Launch {
                action: if eboot { MAIN.into() } else { VIEW.into() },
                package: Some(pkg.into()),
                activities,
                single_top: true,
                // A bare path (not a file:// link, which Android refuses to hand over), read
                // with ARMSX3's All files access.
                extras: if eboot {
                    vec![("path".into(), Extra::Text(rom.into()))]
                } else {
                    vec![]
                },
                data_file: (!eboot).then(|| rom.to_string()),
                fallback_view: !eboot,
                ..Default::default()
            }
        }
    })
}

/// One row of Settings' Emulators on this handheld.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlatformEmulators {
    pub platform: &'static str,
    pub name: &'static str,
    pub picked: Option<String>,
    pub using: Option<&'static str>,
    pub core: Option<&'static str>,
    pub options: Vec<EmulatorOption>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EmulatorOption {
    pub id: &'static str,
    pub name: &'static str,
    pub installed: bool,
    pub store: Option<&'static str>,
    pub version: Option<String>,
}

/// Every platform with what plays it here, as the TS app's androidEmulators answered.
pub fn overview(picks: &BTreeMap<String, String>, device: &Device) -> Vec<PlatformEmulators> {
    crate::platforms::PLATFORMS
        .iter()
        .map(|p| {
            let picked = picks.get(p.id).cloned();
            let choice = choice_for(p.id, picked.as_deref(), device);
            PlatformEmulators {
                platform: p.id,
                name: p.name,
                using: choice.map(|e| e.name),
                core: choice
                    .filter(|e| e.id == "retroarch")
                    .and_then(|_| retroarch_core(p.id)),
                picked,
                options: options_for(p.id)
                    .into_iter()
                    .map(|e| {
                        let pkg = device.package_of(e);
                        EmulatorOption {
                            id: e.id,
                            name: e.name,
                            installed: pkg.is_some(),
                            store: e.store,
                            version: pkg.and_then(|p| device.packages.get(p).cloned()),
                        }
                    })
                    .collect(),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(pkgs: &[&str]) -> Device {
        Device {
            packages: pkgs.iter().map(|p| (p.to_string(), "1.0".to_string())).collect(),
            apks: pkgs
                .iter()
                .map(|p| (p.to_string(), format!("/data/app/{p}/base.apk")))
                .collect(),
            sdcard: "/storage/emulated/0".into(),
            ime: "com.android.inputmethod/.Ime".into(),
            name: "Retroid Pocket 5".into(),
        }
    }

    #[test]
    fn the_best_installed_emulator_plays_unless_one_was_picked() {
        let d = device(&["com.retroarch.aarch64", "com.github.stenzek.duckstation"]);
        assert_eq!(choice_for("ps1", None, &d).unwrap().id, "duckstation");
        assert_eq!(choice_for("ps1", Some("retroarch"), &d).unwrap().id, "retroarch");
        // A pick that isn't installed falls back to the best one that is.
        assert_eq!(choice_for("ps2", Some("armsx2"), &d).unwrap().id, "retroarch");
        assert!(choice_for("ps1", Some("ask"), &d).is_none());
        assert!(choice_for("switch", None, &d).is_none());
        // Platforms without a preferred list go to RetroArch.
        assert_eq!(choice_for("snes", None, &d).unwrap().id, "retroarch");
    }

    #[test]
    fn every_platform_has_an_emulator_and_retroarch_cores_match() {
        for p in crate::platforms::PLATFORMS {
            assert!(!options_for(p.id).is_empty(), "nothing plays {}", p.id);
        }
        for p in RETROARCH_PLATFORMS {
            assert!(retroarch_core(p).is_some(), "no core for {p}");
        }
    }

    #[test]
    fn retroarch_gets_its_own_extras() {
        let d = device(&["com.retroarch.aarch64"]);
        let rom = "/storage/emulated/0/ROMs/snes/Mario/Mario.sfc";
        let l = launch_for("snes", rom, choice_for("snes", None, &d), &d).unwrap();
        assert_eq!(l.action, MAIN);
        assert_eq!(l.package.as_deref(), Some("com.retroarch.aarch64"));
        assert!(l.clear_task);
        let get = |k: &str| l.extras.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
        assert_eq!(get("ROM"), Some(Extra::Text(rom.into())));
        assert_eq!(
            get("LIBRETRO"),
            Some(Extra::Text(
                "/data/data/com.retroarch.aarch64/cores/snes9x_libretro_android.so".into()
            ))
        );
        assert_eq!(
            get("CONFIGFILE"),
            Some(Extra::Text(
                "/storage/emulated/0/Android/data/com.retroarch.aarch64/files/retroarch.cfg".into()
            ))
        );
        assert_eq!(
            get("APK"),
            Some(Extra::Text("/data/app/com.retroarch.aarch64/base.apk".into()))
        );
    }

    #[test]
    fn standalone_emulators_get_a_link() {
        let d = device(&[
            "com.github.stenzek.duckstation",
            "org.ppsspp.ppsspp",
            "com.flycast.emulator",
        ]);
        let l = launch_for("ps1", "/r/ps1/G/G.chd", choice_for("ps1", None, &d), &d).unwrap();
        assert_eq!(
            l.extras,
            vec![("bootPath".into(), Extra::FileUri("/r/ps1/G/G.chd".into()))]
        );
        assert!(l.fallback_view);
        let l = launch_for("psp", "/r/psp/G/G.iso", choice_for("psp", None, &d), &d).unwrap();
        assert_eq!(
            (l.action.as_str(), l.data_file.as_deref()),
            (VIEW, Some("/r/psp/G/G.iso"))
        );
        assert_eq!(l.package.as_deref(), Some("org.ppsspp.ppsspp"));
        assert!(l.clear_task);
        // No named game screen: the app's own handler, not started fresh.
        let l = launch_for("dreamcast", "/r/dc/G.gdi", choice_for("dreamcast", None, &d), &d).unwrap();
        assert!(!l.clear_task && l.activities.is_empty());
    }

    #[test]
    fn nothing_installed_opens_android_open_with() {
        let d = device(&[]);
        let l = launch_for("gba", "/r/gba/Zelda/Zelda.gba", None, &d).unwrap();
        assert_eq!(l.chooser.as_deref(), Some("Play Zelda with"));
        assert_eq!(l.data_file.as_deref(), Some("/r/gba/Zelda/Zelda.gba"));
        assert!(l.package.is_none());
    }

    #[test]
    fn armsx3_boots_folder_games_by_path() {
        let d = device(&["com.armsx3"]);
        let e = choice_for("ps3", None, &d);
        let l = launch_for("ps3", "/r/ps3/G/PS3_GAME/USRDIR/EBOOT.BIN", e, &d).unwrap();
        assert_eq!(l.action, MAIN);
        assert!(l.single_top && !l.clear_task && l.data_file.is_none());
        assert_eq!(l.extras[0].1, Extra::Text("/r/ps3/G/PS3_GAME/USRDIR/EBOOT.BIN".into()));
        let l = launch_for("ps3", "/r/ps3/G/G.iso", e, &d).unwrap();
        assert_eq!(
            (l.action.as_str(), l.data_file.as_deref()),
            (VIEW, Some("/r/ps3/G/G.iso"))
        );
    }

    #[test]
    fn overview_lists_every_platform() {
        let d = device(&["com.retroarch.aarch64"]);
        let mut picks = BTreeMap::new();
        picks.insert("snes".to_string(), "ask".to_string());
        let o = overview(&picks, &d);
        assert_eq!(o.len(), crate::platforms::PLATFORMS.len());
        let snes = o.iter().find(|p| p.platform == "snes").unwrap();
        assert_eq!((snes.using, snes.picked.as_deref()), (None, Some("ask")));
        let gba = o.iter().find(|p| p.platform == "gba").unwrap();
        assert_eq!((gba.using, gba.core), (Some("RetroArch"), Some("mgba")));
        assert_eq!(gba.options[0].version.as_deref(), Some("1.0"));
    }
}
