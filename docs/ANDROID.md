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
| 2 | `Installer.kt`, `Library.kt`, `Emulators.kt`, `Prefs.kt` (install folder, emulator per platform) | `lootden_ui::local` bridge: installs to the ROMs folder, folder picker, emulator detection and launch intents |
| 3 | `Saves.kt`, `Bios.kt`, `Ps3Licences.kt`, `Presence.kt`, play sessions in `AppCore.kt` | RetroArch saves sync, BIOS from the server, PS3 licences, heartbeat and play time |
| 4 | `AndroidApps.kt` | Android games (APK install/uninstall), On this handheld, store games |
| 5 | `Updater.kt`, `Covers.kt`, offline page, `BrowserActivity.kt`, `BrowserRules.kt`, `Ps2PlayerActivity.kt` | app updates from `/api/clients`, offline library, built-in browser, PS2 player |

## Not done yet (step 1)

- Only the connect screen and the UI against the server: no installs or play yet.
- Changing server: clear the app's data for now (Settings will get Change server with step 2).
- Controller: A, B (and Back), the d-pad, LB/RB and R3 map to the UI's keys; Y, the triggers
  and the guide button don't do anything yet.
- Handheld mode (bigger type, `data-handheld`) waits for the desktop workstream's handheld mode.
- Not yet run on a device: CI builds the APK, the owner tests it on the Retroid Pocket.
