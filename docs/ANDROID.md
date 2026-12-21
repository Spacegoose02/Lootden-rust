# The Android app in Rust

The TS app's Android app (`packages/android`, ~3,700 lines of Kotlin) is a full-screen WebView
of the **server's** web pages, with a `window.lootden` bridge (`bridge.js`) that the web UI
calls to install, play and manage games on the handheld. The Rust rewrite keeps the WebView
but moves the rest into Rust, the same way the desktop app works:

- **UI**: `lootden-ui`, the shared Dioxus UI, drawn by Dioxus's mobile renderer (wry) in
  Android's WebView. The UI runs as native Rust on the handheld and talks to the server with
  `lootden-client`, exactly as the desktop app does (API token sign-in, device choices in the
  app's own settings file). It uses the UI's own navigation model (`set_native_renderer`), so
  the d-pad, A, B and the bumpers work the same as on the desktop.
- **Engine**: installs, downloads, saves and play time through `lootden-client::engine`, behind
  `lootden_ui::local`'s commands, like `crates/lootden-desktop/src/local.rs`. The Android-only
  parts (emulators, the package installer, the folder picker, storage permission) are JNI
  calls from Rust (`src/android.rs`) into a small `MainActivity` (Kotlin).
- **Build**: `scripts/build-android.sh`. dioxus-cli 0.7.10 builds the Rust library and a Gradle
  project; the script swaps in `android/build.gradle.kts` (version code from Cargo.toml,
  release signing from the environment) and builds the APK with Gradle. CI builds it on every
  push (job "Android app (APK)", artifact `lootden-android-apk`).
- **App id** `app.lootden.next`, label "LootDen", APK name `LootDen-native-<version>-android.apk`:
  apart from the TS app's `app.lootden.android`, so both can be installed side by side while
  this one catches up, and neither updates to the other.

Why not keep the Kotlin app and point it at the Rust server? The Rust web UI doesn't speak
`window.lootden` (its installs go through `lootden_ui::local`, which the desktop app answers in
Rust), so the Kotlin bridge would need a second, JavaScript-facing copy of the local layer. With
the UI in Rust on the device, the desktop's engine code is shared and the offline library comes
almost for free (the UI is already on the handheld).

## Port plan (Kotlin file → Rust)

| Step | TS Kotlin | Rust |
| --- | --- | --- |
| 1 ✓ | `MainActivity.kt` (window, connect page), `Prefs.kt` (server) | `src/app.rs`, `src/settings.rs`, `android/MainActivity.kt`, CI APK build |
| 2 ✓ | `Installer.kt`, `Library.kt`, `Emulators.kt`, `Prefs.kt` (install folder, emulator per platform) | `lootden_ui::local` bridge: installs to the ROMs folder, folder picker, emulator detection and launch intents |
| 3 ✓ | `Saves.kt`, `Bios.kt`, This handheld settings (`chooseFolder`, `androidEmulators`, `changeServer`) | Settings, This PC: install folder, emulator per system, BIOS from the server, change server; RetroArch saves restored before and backed up after play |
| 4 | `Ps3Licences.kt`, ARMSX3 packages in `Emulators.kt`, `Presence.kt`, `AndroidApps.kt` | PS3 licences and packages, the heartbeat (Playing now, messages, Send to handheld), Android games (APKs), On this handheld |
| 5 | `Updater.kt`, `Covers.kt`, offline page, `BrowserActivity.kt`, `BrowserRules.kt`, `Ps2PlayerActivity.kt` | app updates from `/api/clients`, offline library, built-in browser, PS2 player |

## How step 2 works

- `src/install.rs`: downloads into `<install folder>/<platform>/<game>` with lootden-client's
  resuming downloader, unzips zips the platform's emulators can't open (pure-Rust `zip`), warns
  about 7z/rar, picks the file to open (`src/platforms.rs`, port of `pickRom`), records the game in
  `files/installed.json` (the TS app's fields) and tells the server ("installed").
- `src/emulators.rs`: the emulator table, preferred order and RetroArch cores from
  `Emulators.kt`; `launch_for` turns a game into a `Launch` (action, package, activities to try,
  data file, extras), all tested on the host. `MainActivity.launch` (Kotlin) only builds and starts
  that intent, turning files into `content://app.lootden.next.files/...` links through
  `RomProvider` (a small stand-in for FileProvider, whose XML resource dx's Gradle project can't carry).
- `src/worker.rs`: the `lootden_ui::local` bridge: Install (one at a time, Cancel keeps the
  `.part` file), Play (the session ends when LootDen comes back to the front; 5 s or more counts
  as play time, reported as "played"), Uninstall (only the game's own folder), Open folder (a
  notice with the path). Storage: All files access is asked for on the first Install.

## How step 3 works

- `lootden-ui` got one hook: `local::set_device_settings(fn() -> Element)` replaces Settings,
  This PC with the app's own cards (and `settings_ui` is public for its `Card`).
  `src/device_settings.rs`: Games on this handheld (Change folder: Android's folder picker,
  turned into a path emulators can open), Emulators on this handheld (per system: Best
  installed, an emulator, or Ask each time; a Get button opens Google Play), BIOS and firmware
  (`src/bios.rs`: every server BIOS file into `<install folder>/bios`, checked by size and SHA-1,
  RetroArch's also into its system folder, with what to do in each emulator), Server (Change
  server forgets it and restarts the app).
- `src/saves.rs`: before a RetroArch game starts, the newest backup made on another device is
  written over an older local save (once per backup); after the session the save that changed
  goes up as this handheld's backup (`saves/<rom>.srm` in a zip, the desktop's and web player's
  layout). Tested against a real server (`tests/saves.rs`).

## How step 4 works (first half)

- `src/ps3.rs`: after a PS3 install, and again before each play, the game's licences (`.rap`)
  come from `/api/games/:id/licences` into `<game>/licences`. With ARMSX3, the first play
  of a package (`.pkg`) and any licence not sent yet go to ARMSX3's installer
  (`com.armsx3.action.INSTALL`, extra files as a clip); the sent sets are kept in
  `lootden.json` so they go once.
- `src/presence.rs` + the worker's `beat`: the heartbeat (`POST /api/me/presence`) every 30 s or
  what the server asks (10–300 s), and right after a game starts or stops. It sends the
  device name, version, what's playing, IPv4 addresses, disks and whether Moonlight is
  installed. Its commands: notices (parents' messages) become a toast and a notice; Send to
  handheld starts the install.

## How step 4 works (second half): Android games

- `src/apk.rs` + `install.rs`: an Android game (Emulation/android) downloads into
  `<install folder>/android/<game>`, .xapk and .apks bundles are unpacked, and the base APK is
  recorded. The worker (`finish_apk`) asks Android which package each APK installs (one game
  per folder), copies .obb files to `Android/obb/<package>`, and hands the APKs to Android's
  package installer (`installApks`; the player confirms; LootDen polls `apkStatus`). The record
  keeps `package`, as the TS app's did.
- Play opens the app; the session and play time work as for emulators. Uninstall asks Android
  to remove the app, and Android games removed outside LootDen drop off the list on refresh.
- On this handheld (`/handheld`, in the Library's menu only in the Android app) is
  `src/handheld.rs`, shown through a new `lootden-ui` hook (`local::set_handheld_page`). It
  lists the apps with icons, Games and Apps tabs, search, Move to Games/Apps (kept in the
  same `lootden.apps` preferences as the TS app), App info and Uninstall.

## How step 5 works (so far): app updates

- `src/update.rs`: at start-up and on Check for app updates (Settings, This PC, App updates),
  the newest `LootDen-native-<version>-android.apk` on the server's Get the app page
  (`/api/clients`) newer than this app is downloaded into the app's files. Install update hands
  it to Android's installer (the player confirms; Android restarts the app). Only that name
  counts, so the native app never "updates" to the TS app's `LootDen-<version>.apk` (another
  app id). The TS app also looked at GitHub releases; this one only at the server for now.

## Not done yet

- Offline library, the built-in browser and the PS2 player (rest of step 5); app updates from
  GitHub releases.
- Check files. The library's "Android" store (Android games on the device that LootDen didn't
  install, shown as store games) isn't there yet.
- Controller: A, B (and Back), the d-pad, LB/RB and R3 map to the UI's keys; Y, the triggers
  and the guide button don't do anything yet.
- Handheld mode (bigger type, `data-handheld`) waits for the desktop workstream's handheld mode.
- Not yet run on a device: CI builds the APK, the owner tests it on the Retroid Pocket.
