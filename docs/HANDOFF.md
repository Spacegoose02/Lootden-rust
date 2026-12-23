# Handoff

Read this first, then [ROADMAP.md](ROADMAP.md) and [PARITY.md](PARITY.md). Update all three when you finish.

## Status (2026-12-19, end of Phase 0)

Phase 0 is done on branch `phase-0` (not merged; no PR). CI passes (fmt; clippy + tests on Ubuntu
and Windows; Docker build). The workspace builds on Windows,
`cargo test --workspace` passes, clippy is clean with `-D warnings`, and the web UI also builds for
wasm32. The TypeScript app is still the product; nothing here is ready for users.

**Update (2026-12-19, GPU test):** the native desktop app was tested on the household gaming PC
(Underwood-51, RTX 4070 SUPER). Interactions are fast (20–100 ms), keyboard input now works (fix
below), the game page was made readable with desktop-only CSS, and startup is ~1.8 s. Verdict:
**keep the Dioxus native renderer for the desktop app**, with the conditions in
[GPU test](#gpu-test-underwood-51-2026-12-19) below. The owner then tested the Xbox controller:
it "works pretty good"; Down in a non-full-screen window moved diagonally, which is now fixed.

## Catch-up with the TS app, round 2 (2026-12-23, branch `ts-catchup-mcp-bandit`)

Ports what TS merged after round 1 (lootden #237 to #240):

- **#237 fixes**: app sign-ins (`POST /api/auth/login` and the pairing code) now use
  `auth::create_device_token`, which replaces the same device's earlier token; `prune_sessions`
  also drops API tokens unused for 180 days. Game files send an `ETag` (size and mtime in hex)
  and honour `If-Range`, so a resumed download of a replaced file comes whole. The client's
  `engine::downloader` keeps the ETag in `<dest>.part.etag` and sends it when resuming
  (`tests/downloader.rs`); repair removes it with the `.part`. `engine::peer` reuses a game's file
  list for 10 minutes instead of statting every file on every file request.
- **#238**: the Rust CLI already had `--json` everywhere TS added it except `updates`, which now
  has it (same extra fields as TS: gameTitle, installedVersion, installed, ready, problem).
- **#239**: Bandit gets a `search_library` tool (`bandit/actions.rs`) instead of up to 500 games
  pasted into the prompt; `bandit/ai.rs` runs tool rounds (at most 4) and sends every result
  back in one message. `HelperPrompt.library` carries the search for the chat route.
- **#240**: `mcp.rs`, a stateless MCP server at `POST /api/mcp` (JSON-RPC, protocol versions
  2025-11-25, 2025-06-18, 2025-03-26), with the same five tools and Origin check as TS.

Not tried against a real Anthropic key or a real MCP client yet; both are tested against stand-ins.

## Catch-up with the TS app (2026-12-23, branch `ts-catchup-guides-calendar`)

A route-by-route check of the TS server (`packages/server/src/routes/*.ts` on `origin/main`) against
the Rust router found every route ported except the ones TS gained after the freeze. This branch
ports what TS merged since:

- **TS #236 Guides & links** (owner-approved exception): migration 50 (`game_guides`, the same
  file as PR #55), `crates/lootden-server/src/guides.rs` (the four routes; same JSON, status codes
  and limits as TS), `GameGuide` in `lootden-shared::guides`, `tests/guides.rs` (guides.test.ts
  ported), the web panel `crates/lootden-ui/src/pages/guides.rs` on the Overview tab after
  Manuals, its strings in `i18n/strings.rs`, and the right stick scrolling a `[data-pad-scroll]`
  reader in `nav_web.rs`. Not tried by hand in a browser yet; the native desktop renderer's look
  of the reader is untested.
- **TS #235 paused kid in browser play**: the Rust route already checked `can_play` without the
  `limited` condition, so only the TS test was ported (`tests/family.rs`).
- **TS #231 release calendar month grid**: `MonthGrid` in `pages/discover.rs` with a unit test for
  the month maths; `assets/styles.css` refreshed from TS `origin/main` (calendar grid and guides
  CSS, past days no longer dimmed). Dates use the same UTC "today" the list view already used, and
  weekday and month names are English like the rest of the Rust calendar page.

Note: the GitHub default branch of this repo is still `phase-0` (1 of 406 items), so tools and
fresh clones that read the default branch see a stale picture. `main` is the real state.

## Workstream: Phase 4 desktop app (branch `phase-4-desktop`, Underwood-51)

Native desktop app work on the GPU PC, in `C:\code\lootden-rust` (no other session uses this
machine). Owns `crates/lootden-desktop`; touches `lootden-ui` only for native-renderer hooks
(listed below, so the Phase 2 UI work knows about them).

### Step 1 (2026-12-20): the desktop checks, fixes, startup and idle CPU

Checked against `lootden-server --demo` on a scratch data folder (`C:\code\lootden-test`,
port 8099, a test admin), release build, with the app's own test settings folder.

**How to check the app without a person at the PC** (new):
- `scripts/drive-desktop.ps1 -Token <api token> -Config <test folder>` starts the app with its
  test driver on (`LOOTDEN_DRIVE`): write `go /library`, `key down` / `enter` / `back` / `lb` /
  `rb` / `lt` / `rt` / `r3` / `guide`, or `css <file>` (swap native.css live, no rebuild) to the
  drive file. Off unless the variable is set.
- `scripts/click-desktop.ps1 -X -Y` posts a click to the window (client pixels) without moving
  the mouse or taking the keyboard.
- `scripts/measure-start.ps1` times the start (window, first content, page drawn) by
  screenshots of the window only; `LOOTDEN_TIMING=<file>` makes the app log its own start
  steps (main, first render, surface/renderer creation, the first 60 frames).
- A release build has no console, so the app now writes panics to `crash.log` beside
  `desktop.json`.

Results of HANDOFF's checklist (Phase 2 UI, "To check on Underwood-51"):

| Check | Result |
| --- | --- |
| 1. Home, Library, game page, Settings | Pass after fixes. **Selects**: Blitz has no `<select>` (drew every option's text in a row, never opened) → new `lootden_ui::Select` (select.rs): a plain `<select>` on the web, a button + list on the desktop; all 22 selects use it. Featured banner showed only its art → fixed. Logo drawn huge over the page → fixed. Game page art too bright → fixed. |
| 2. Themes | Pass after fix: a light theme (Daylight) left the page dark navy with grey text, because `body` kept the default theme's variables; `.ld-root` now paints the page. Choice kept after a restart. Laser Grid, Terminal Green, C64 not clicked through yet. |
| 3. Links, Back | Pass (top bar, section row, cards, Back through memory history). Note: `go /settings/appearance` while on Settings didn't switch the section (clicking the tab does). |
| 4. Controller and keys | Pass via the driver: d-pad moves the `pad-focus` ring, A opens, B back, LT/RT tabs, LB/RB sections, R3 top. The page doesn't scroll to a selected card below the fold (Blitz gives no element positions; Step 4). Real controller not re-tested in this step. |
| 5. Images | Pass: covers, backgrounds and screenshots load with `?token=`. |
| 6. What Blitz draws wrongly | Added to native.css with a reason for each (below). |

Fixes (native.css unless said):
- **Crash 1**: opening a game page straight from Home crashed ("invalid key", dioxus-native-dom
  `assign_node_id` dropping a node that had just been created under a reused id): patched
  copy in `patches/dioxus-native-dom`.
- **Crash 2**: with anything reading the accessibility tree (screen readers, UI Automation),
  a click crashed accesskit ("Focused id is not in the node list"): `patches/blitz-shell`.
- **Idle CPU ~70% of a core** (on `main` too): Blitz redrew every frame forever, because a
  `<canvas>` (our width probe) counts as an animation and because the CSS animations of removed
  elements (loading skeletons) were never forgotten: `patches/blitz-dom`. The Featured
  banner's endless scan line is off on the desktop. Now ~0 ms CPU over 5 s idle on Home,
  Library, a game page and Settings; working set ~350 MB (was ~535).
- **Startup**: first frame ~0.72 s (was ~1.15 s), see the table below. `patches/wgpu_context`
  now creates the wgpu instance with Vulkan alone on Windows when there is a Vulkan adapter.
- **Window**: opens at 1280x820 (was winit's 800x600, below the pages' wide layout).
- Featured banner: art drawn over the slide and tiled → kept under it, not tiled, darkened
  black (`components::banner_art_style`, white text on every theme); only the current slide.
- Art layers (`components::art_style`, game/store/discover pages): darkened and faded with a
  gradient layered over the picture (Blitz has no `filter`/`mask-image`, doesn't paint
  `::after` there).
- The section row (Games, Emulation...) stays above the game page's art.
- Logo: `BrandLogo` writes its size into the SVG on the desktop (Blitz sized `100%` from the
  top bar).
- A row's subtitle ran into its title (flex gap missing); symbols (▾, ▦, ☰) were empty boxes
  (no symbol-font fallback): those elements get "Segoe UI Symbol" / Noto / DejaVu.
- Drop-down lists are lifted above what follows (`.ld-select.open`, `.filters`).

Start-up, Underwood-51 (release, `LOOTDEN_TIMING`, 3 runs each):

| Step | Before | After |
| --- | --- | --- |
| `main` → first render | ~430 ms | ~380 ms |
| GPU surface + device | ~700 ms | ~320 ms |
| vello renderer (shaders) | ~10 ms | ~10 ms |
| First frame | ~1.15 s | ~0.72 s |
| Home drawn with covers (measure-start.ps1) | – | ~1.8 s |

What's left in the start: Vulkan instance creation (~280 ms, loader and the PC's implicit
layers), device creation (~320 ms), then the first `/api/me` + `/api/home` and the covers. With
DX12 instead, vello's shaders take ~4.4 s to compile, so don't force it.

`lootden-ui` changes (for the Phase 2 thread): `select.rs` (`Select`, `opts`) replacing every
`select {}`; `components::art_style` / `banner_art_style`; `BrandLogo` size on native;
`Nav::open(path)`. Web output is unchanged.

Known problems left:
- Settings at narrow widths (< ~1000 px): the section heading overlaps the tabs. The window now
  opens wider.
- `<details>` is always open and its marker is an empty box; inputs show no placeholder.
- A drop-down doesn't close on a click outside it; it has no controller support yet (Step 4).
- The Featured banner's blurb can contain `&quot;` from Steam's text (server side, web too).
- Laser Grid, Terminal Green and C64 themes not clicked through yet.

Next: Step 4, the TS desktop app's own features (handheld mode, controller navigation, store launchers, mod folders, Send to PC), plus tray and desktop sign-on from step 3.

### Step 2 (2026-12-20): install, play, check and remove games from the app

The desktop app now does on this PC what the TS desktop app's bridge does, with
`lootden-client::engine`:

- **lootden-ui `local.rs`** (wasm-safe, nothing shows in a browser): `LocalCommand`s the UI
  sends (Install, Pause, Resume, Cancel, First, Play, Stop, Uninstall, Verify/Repair,
  RunSetup, Apply, OpenFolder, Dismiss) and `LocalUpdate`s it shows (installed games, jobs with
  progress and speed, the running game, the install folder and its free space, notices). The
  desktop app hands both channels over with `set_local_bridge` before launching; `LootDen`
  provides a `Local` context of signals. `LocalPanel` replaces the game page's install panel
  in the app (Install with size and free space; Play/Stop, Check files, Repair, Open folder,
  Uninstall with a Yes/No; Run installer for a downloaded installer; Apply for an update or
  DLC). `LocalDock` (in the shell) lists downloads and messages. Home's "Continue playing"
  banner gets ▶ Play / Stop when the game is installed here.
- **lootden-desktop `local.rs`**: the worker. Installs go through the engine's
  `DownloadQueue` (one at a time; pause, resume, next, cancel), `install_game` reports
  progress (throttled to 4 updates a second). Play: today's allowance first (refuses when time
  is up), `watch_play_time` warns at 10/5/1 min and closes the game at a hard stop,
  `launch_and_track`, reports the play time. Saves: before playing, the newest backup is
  restored when it came from another PC and is newer than the save folder (old saves kept);
  after playing they're backed up (needs a save path on the game and 7-Zip). Verify/repair,
  uninstall (reported), run installer (Windows: into `Installed\` inside the game folder, as
  TS), apply update. Settings come from the `lootden` CLI's config file (install folder,
  7-Zip, library folders); the token follows the app's sign-in.

Checked on Underwood-51 against the demo server, with `LOOTDEN_INSTALL_DIR` set to a test
folder and a stand-in game (a 20 s program, `C:\code\lootden-test\games\LootDen Test Game`)
plus a 1.5 GB one: install with the progress bar and speed (~590 MB/s from localhost), the
dock, Play (process started), Stop (process closed), play time reported to the server, Check
files ("All 2 files are fine"), a deleted file found and Repair downloading it again,
Uninstall (folder removed, server told), Home's ▶ Play. Screenshots in [phase-4/](phase-4/).

Not checked by hand yet: Pause/Resume in the UI (localhost downloads finish too fast; the queue
is unit-tested in the engine), Run installer and Apply (no installer or update among the test
games), play time limits with a kid profile, saves sync (no save path on the test games).

Known problems:
- Blitz keeps what's under the pointer until the pointer moves: right after a page changes, a
  click without moving the mouse goes to what was there before (`click-desktop.ps1` moves
  first). Worth a look in Blitz (re-hit-test after layout).
- `position: fixed` doesn't stay in the window in Blitz; the dock sits at the top right of the
  page instead.
- No drive picker for an install yet (TS has one); the install folder is the CLI's `installDir`.
- Emulated games can't be played from the app yet (as the CLI).


### Step 3 (2026-12-20): setup, links, start-up, auto-update

- **Setup without an installer toolkit** (`lootden-desktop/src/setup.rs`): the Windows build is
  its own setup program. Named `LootDen-native-<version>-windows-x64-setup.exe` (or run with
  `--install`), it copies itself to `%LOCALAPPDATA%\Programs\LootDen Native\LootDen.exe`, adds a
  Start menu shortcut, an entry in Settings, Apps (Uninstall runs `--uninstall`: registrations,
  shortcut, start-up entry, then the folder once the app has exited) and the `lootden://` and
  `gamemanager://` link handlers, for this Windows user only (no administrator prompt), then
  starts the installed copy (passing a server address given to setup). Linux: `--install` puts
  the program in `~/.local/lib/lootden-native`, a .desktop file with the link handler, and
  `xdg-mime` defaults. No WiX, Inno Setup or NSIS needed (none is on Underwood-51).
- **Links** (`setup::parse_link`, `links.rs`, `single.rs`): one copy at a time; a second copy
  (from a link or the Start menu) hands its link to the running one over a local port and
  exits. `lootden://install/<id>` opens the game page and installs it, `lootden://play/<id>`
  starts it (Sunshine), anything else with an id opens its page. Links that arrive before
  sign-in wait.
- **Server address**: the command line (then remembered in `desktop.json`), `LOOTDEN_SERVER`,
  or the one used last time.
- **Start with Windows** (Settings, You, This PC, for the installed copy): HKCU Run value, or
  `~/.config/autostart` on Linux.
- **Auto-update** (`update.rs`, port of updater.ts' idea): a minute after start and twice a day
  the installed copy looks in `/api/clients` for a newer `LootDen-native-<version>-...` build
  (TS builds are ignored, and the TS app ignores these), downloads it beside the program as
  `LootDen.new`; "Restart to update" (This PC, or the dock) swaps it in and starts it. The old
  program is left as `LootDen.old` and deleted by the next start.
- **Builds**: `.github/workflows/desktop-release.yml` builds Windows and Linux; a tag
  `desktop-v<version>` puts them on a GitHub release, which the server's "Get latest release"
  can fetch when its release source points at this repository.
- **This PC** settings section (desktop only): install folder and free space, start-up, app
  version, Check for app updates / Restart to update.

Checked on Underwood-51 under test names (`LOOTDEN_APP_ID="LootDen Dev Test"`,
`LOOTDEN_SCHEME=lootden-devtest`, test `LOCALAPPDATA`/`APPDATA`), so the TypeScript LootDen
app's registrations (it owns `lootden://` here) were never touched: setup installed, wrote the
Apps entry, link handler and shortcut, and started the app; a second copy given
`lootden-devtest://install/<id>` handed over and exited, and the running copy installed the
game; with a fake 0.1.1 build uploaded to the demo server, the installed copy downloaded it
within ~75 s; `--uninstall` removed everything including the folder.

Not done or not checked yet:
- Tray icon and close-to-tray, and `--background` (start-up currently opens the window).
- Desktop single sign-on (`lootden://auth?code=`, `/api/auth/oidc/app`): next.
- "Restart to update" and the This PC toggles weren't clicked (the installed copy is another
  program for computer-use; swapping is unit-tested only for its error path).
- A fresh install that wasn't given a server address uses http://localhost:8080 and shows
  "Can't reach LootDen"; a first-run server address screen is needed (the TS app has one).
- Linux install and links only compiled, not run.
- Taking over `lootden://` from the TS app: whichever installs last owns it.

### Step 4a (2026-12-21): first-run server screen, the newest drop-downs

- **First run** (`first_run.rs`): a fresh install that wasn't given a server (no argument,
  `LOOTDEN_SERVER` or saved `server`) asks for the address, checks `/api/health`, saves it in
  `desktop.json` and starts the app again with it. Checked on screen (screenshot
  [phase-4/native-first-run.jpg](phase-4/native-first-run.jpg)); typing into it wasn't
  checked by hand (posted key messages don't reach Blitz's text input; the sign-in page's
  inputs, which work the same way, were checked by the owner).
- **Drop-downs**: the seven `<select>`s added on main since step 1 (Bandit's model, marks'
  Set status and Add to shelf, the language, attract mode, Library's tag and hidden-games
  filters) now use `lootden_ui::Select`, so they open on the desktop. New pages should use
  `Select` too: a plain `select {}` never opens in the native app.
- Fixed the spacing in the disk note below.

### Step 4b (2026-12-21): controller navigation everywhere

The d-pad (and arrow keys) now move focus over every button, link, field and drop-down on any
page by where they are on screen, scrolling as needed, and A (Enter) clicks the focused one;
B, the bumpers, triggers, R3 and the guide button keep their jobs in `Nav`. Before, only game
cards in rows were reachable. How: `lootden_ui::set_spatial_navigation` (the desktop's
`spatial_key`) hands d-pad and A to the patched dioxus-native-dom's `spatial` module, and
blitz-dom now lets links take focus (see patches/README.md). The focused element gets a ring
in the theme's colour (native.css). Checked with the test driver: Library filters → game card
→ A opens the game → down through the journal, tags and screenshots with the page scrolling
([phase-4/native-pad-focus-library.jpg](phase-4/native-pad-focus-library.jpg),
[native-pad-focus-game.jpg](phase-4/native-pad-focus-game.jpg)).

Known problems: left/right inside a text field move focus away instead of the caret; a
drop-down's list isn't reachable with the d-pad yet (A opens it; the list's options are
buttons, so the d-pad can reach them once it's open, but B doesn't close it). Not yet tried
with the real controller.

### Step 4c (2026-12-21): handheld mode

Settings, You, This PC has a Handheld mode switch (the TS app's): the app restarts full screen
on the main display (borderless, winit `Fullscreen::Borderless`), and turning it on also turns
on the big touch-size controls (`gm-touch`). Kept as `"handheld"` in `desktop.json`. Checked:
with it on, the window opens at 0,0–3440,1440 on Underwood-51. Not ported: starting in handheld
mode by itself on a ROG Ally or Steam Deck (TS detects them), the splash and attract mode at
login.

### Step 4d (2026-12-21): Send to PC, Now Playing, parents' messages

The desktop app now reports to `/api/me/presence` (every `nextInSeconds`, 30 s by default): this
PC's name, the game it's playing (for Now Playing and parents' controls), its disks, platform
and app version (the PCs page), and the `pcKey` the server handed it (kept in `desktop.json`).
From the answer it carries out what others sent this PC: **Send to PC** (`install`: installs
the game through the queue), a parent's **message** (shown in the dock), and **close** (a
warning, then the running game is closed a minute later). `refresh-copy` and `share-dlc` only
say they aren't supported yet. Checked against the demo server: the PC shows online on
`/api/pcs` with platform, version and 6 disks; `POST /api/pcs/Underwood-51/install` installed
the test game within ~40 s; the message reached the app.

### Step 4e (2026-12-21): Linux: Proton/Wine and packages

- **Runners** (`lootden-client` `engine::runners`, port of TS `runners.ts` with its tests): a
  Windows game on Linux starts through a Proton build in LootDen's tools folder
  (`<config>/tools/runners`, Proton-GE downloaded from GitHub and checked against its SHA-512)
  or Wine, each game in its own prefix (`tools/prefixes/<id>`). The desktop app picks the
  game's chosen runner (kept per game as `"runners"` in `desktop.json`), else the newest
  Proton installed, else Wine, and passes it to `launch_and_track`. On Linux the game page
  shows "Runs with" (the Proton builds and Wine) and "Get Proton-GE" when none is installed.
- **Packages** (`desktop-release.yml`, Linux job): besides the bare program, a `.deb`
  (`cargo deb`, metadata in lootden-desktop's Cargo.toml: `/usr/bin/lootden-native`, the
  .desktop file with the `lootden://` handler, the icon) and an AppImage
  (`scripts/build-appimage.sh`). An AppImage copy updates itself: it looks for
  `LootDen-native-<version>-linux-x86_64.AppImage` on the server and replaces its own file.
- Not run on Linux yet (no Linux PC here): the Wine/Proton launch, the packages and the
  AppImage update are compiled and unit-tested only. The release workflow can be run by hand
  (workflow_dispatch) to build the packages.

### Step 4f (2026-12-21): single sign-on in the system browser

When the server has single sign-on (OIDC), the desktop sign-in page now shows "Sign in with
<provider>" (`lootden_ui::set_sso_starter`). It opens the provider's page in the system browser
with a one-time nonce (providers refuse app windows), as the TS app does. The server sends the
browser back to `lootden://auth?code=...`, which reaches the running app (`setup::parse_link`
→ `sso::finish`). The app trades code and nonce at `/api/auth/oidc/app` for a session, uses it
once to create a personal API token (`POST /api/me/tokens`, named "LootDen app (<PC>)"), ends
that session, keeps the token and starts again signed in. Not tried end to end: the demo
server has no OIDC provider. Link parsing is unit-tested.

### Step 4g (2026-12-21): other stores' games on this PC

`lootden-client` `engine::stores` (port of TS `stores/index`, `vdf`, `steam`, `epic`, `gog`,
`folders`, `windows`, with tests): Steam's library folders and app manifests (installed games
only, no Proton or runtimes), the Epic Games Launcher's manifests, GOG Galaxy's registry entries
(`reg query`), Heroic's Epic and GOG lists (Linux, Flatpak too), and picked folders (a Steam
library, GOG and Epic game folders). The desktop app lists them under Library, My installs,
"From other stores on this PC", each with Play through its launcher's link; only the store
schemes in `STORE_LAUNCH_SCHEMES` open. Since then also the EA app (installer data, installed
programs, its library folders), Ubisoft Connect (registry) and the Xbox app (.GamingRoot,
MicrosoftGame.config). Not ported yet: Amazon, Battle.net, Rockstar and Riot, picking folders in the UI, and uninstalling store games. The list wasn't
checked on screen (the computer-use approval had expired); the scanners are unit-tested.

### Step 4h (2026-12-21): Stardew Valley mods

`lootden-client` `engine::stardew` (port of TS `stardewmods.ts`, with a sync test): the Mods
folder is made to match the household's shared set from `/api/stardew-mods`. Shared mods switched
on are added or updated (their `config.json` kept), switched off or removed ones get a dot in
front of their folder (SMAPI skips those), mods put there by hand are never deleted, and copies
of a shared mod put there by hand are switched off; LootDen's own installs are tracked in
`.lootden-stardew.json`. Zips come from `/api/stardew-mods/{id}/file` and are unpacked with
7-Zip. Settings, You, This PC has "Sync Stardew mods now"; the game is found in a LootDen
install or where Steam or GOG put it, and afterwards the app reports what SMAPI loads
(`PUT /api/stardew-mods/report`). Not run against a real Mods folder here (Underwood-51's own
Stardew install is real user data); the sync is covered by the test. Not ported yet: syncing by
itself before playing, the strict mode switch, truck mods (ETS2/ATS) and their load order.

### Step 4i (2026-12-21): truck mods on this PC

`lootden-client` `engine::truckmods` (port of the install, list and remove parts of TS
`truckmods.ts`, with a test): a household mod from `/api/truck-mods/{id}/file` goes into the
game's mod folder (Documents\<game>\mod, or ~/.local/share/<game>/mod), a .scs as it is, an
archive unpacked to its .scs files (7-Zip), a zipped mod as it is; installing again replaces
it; LootDen's own files are listed in `.lootden-mods.json` so it only ever removes those.
Settings, This PC lists the household's ATS and ETS2 mods with "Put on this PC" / "Remove from
this PC". Not run against the real mod folders here (Underwood-51's ETS2/ATS folders are real
user data). Not ported yet: reading manifests and game-version fit, the load order (profile.sii)
and the mod list page's desktop parts.

## Workstream: Android app (branch `android-*`, plan in [ANDROID.md](ANDROID.md))

The TS Kotlin app is ported as `crates/lootden-android`: the shared Dioxus UI in Android's
WebView (Dioxus mobile, wry), with `lootden-client`'s engine behind it, built into an APK by
`scripts/build-android.sh` (dioxus-cli 0.7.10, then Gradle) and in CI (job "Android app (APK)").

### Step 1 (2026-12-21): the app shell

- `lootden-android` crate: a lib (settings, address checks; builds and is tested on every
  platform) and a bin that runs only on Android. `src/settings.rs` keeps the server, a token per
  server and the UI's device choices in `files/lootden.json`; `src/app.rs` shows a connect
  screen (checked against `/api/health` like the TS connect page), then `lootden_ui::LootDen`
  with the native navigation model and the WebView's width for the grid; `src/android.rs` is
  the JNI helper (files folder, version, toasts).
- `android/`: the manifest (landscape, no system bars, cleartext to the LAN server),
  `MainActivity.kt` (WebView setup, controller buttons to keys, calls for Rust), and the app
  module's `build.gradle.kts` (version code from Cargo.toml, signing from
  `LOOTDEN_ANDROID_KEYSTORE*` env vars, minify off so JNI names survive).
- Checked: `cargo clippy -p lootden-android --target aarch64-linux-android -D warnings` and the
  settings tests; the APK is built by CI. Not run on a device yet.

### Step 2 (2026-12-21): installs and emulator launches

- Console games install, play and uninstall from the game page's panel (the desktop's
  `LocalPanel`, answered by `src/worker.rs`). Details in ANDROID.md, "How step 2 works".
- Tests: platform and emulator rules (13 unit tests), `tests/install.rs` against a real server
  (a SNES ROM, a zipped PS1 cue/bin unpacked, a PC game refused, cancel).

### Step 3 (2026-12-21): handheld settings, BIOS, RetroArch saves

- Settings, This PC shows the app's own cards through a new `lootden-ui` hook
  (`local::set_device_settings`); install folder, emulator per system, BIOS from the server,
  Change server. RetroArch saves are restored before play and backed up after. Details in
  ANDROID.md, "How step 3 works".
- Tests: 25 unit tests, `tests/install.rs` and `tests/saves.rs` against a real server.

### Step 4, first half (2026-12-21): PS3 licences and packages, the heartbeat

- `src/ps3.rs` (licences pulled after install and before play; packages and licences go to
  ARMSX3's installer once), `src/presence.rs` (heartbeat body and commands: Playing now,
  parents' messages, Send to handheld). Details in ANDROID.md, "How step 4 works".
- Tests: 30 unit tests, plus the step 2 and 3 server tests.

### Step 4, second half (2026-12-21): Android games, On this handheld

- `src/apk.rs` (bundles, base APK, one package per folder, .obb copy, installer answers),
  the worker's `finish_apk` (Android's package installer through `MainActivity.kt`), play,
  uninstall and forget-removed for Android games; `src/handheld.rs` is On this handheld,
  through a new `lootden-ui` hook (`local::set_handheld_page`; the Library menu shows the page
  only when it is set). Details in ANDROID.md.
- Tests: 34 unit tests; `tests/install.rs` also installs an XAPK. The package installer itself
  is only reachable on a device.

### Step 5, first part (2026-12-21): app updates

- `src/update.rs` and the worker's `check_update`/`install_update`; an App updates card in the
  handheld's settings. To ship an update, put `LootDen-native-<version>-android.apk` (from CI's
  `lootden-android-apk` artifact or `scripts/build-android.sh --release`) in the server's
  clients folder.
- Next: the rest of step 5 (offline library, browser, PS2 player).

## Workstream: Bandit, the AI helper (branch `bandit`)

Status (2026-12-20): **server and web panel done**; the compare-servers run on ai-base is left. Built in a cloud session (ai-base was full).

What landed (PR 1):

- `crates/lootden-shared/src/helper.rs`: the TS `shared/helper.ts` (models with prices, defaults,
  kid-safe sites, `HelperSettings`/`HelperStatus`/`HelperAccess`/`HelperUsageReport`,
  `helper_cost`, `helper_suggestions`). Money serializes like JS numbers (`5`, not `5.0`).
- `crates/lootden-server/src/bandit/`: `mod.rs` (settings in the `helper` settings row with the key
  encrypted by the vault, access and limits in `helper_access`, usage in `helper_usage`, the
  prompts, history cleaning, error wording), `ai.rs` (the provider), `actions.rs` (install, wake,
  shelf buttons and the house list in the prompt), `routes.rs` (all of `routes/helper.ts`, plus
  `AppState::bandit_answer` and `bandit_in_chat`, which now answers in the Dendrop helper channel).
- Config: `LOOTDEN_ANTHROPIC_API_KEY`, `GM_ANTHROPIC_API_KEY` or `ANTHROPIC_API_KEY`.
- Tests: `tests/bandit.rs` ports all of `helper.test.ts` (fake AI for the routes, and a local fake
  Messages API for the SDK path: web tools, pause_turn resume, sources, usage), plus a provider
  failure test (502, the question isn't counted).

Decisions:

- **The official Rust SDK (`anthropic` 0.3, features `rustls-no-provider` + ring installed as the
  process's rustls provider, so no aws-lc C build) instead of raw
  reqwest.** The brief assumed there was no official Rust SDK; there is one now. It gives the TS
  SDK's behaviour for free: 2 retries with backoff, the accumulated final message (needed to send
  a paused turn back exactly), typed errors. Costs: reqwest 0.13 next to the workspace's 0.12, and
  `lootden-server` now needs Rust 1.94.1 (`rust-version` set in its Cargo.toml only; CI and the
  Dockerfile use the latest stable). The SDK is in public beta, so check its CHANGELOG when bumping.
- The request matches the TS one: beta `server-side-fallback-2026-07-01` with `fallbacks:
  "default"`, `output_config.effort`, top-level `cache_control`, the system prompt as two blocks,
  `metadata.user_id = lootden-<id>`, web tools `*_20260209` (Opus/Sonnet) or the basic ones (Haiku).
- The key is never logged or returned (`HelperPrompt`'s Debug leaves it out; the settings show
  `********`).

What landed (PR 2, the web panel):

- `crates/lootden-ui/src/bandit.rs`: the corner raccoon and chat (`Bandit`, rendered by `Shell`
  after the page), streamed answers, greeting, starter questions, the action card (install, wake,
  shelf, only on the button press), the bigger-chat toggle (`lootden.bandit.big` in prefs), the
  questions-left pill; `BanditProfileCard` (Profile); `HelperSection` and the usage table
  (Settings, Bandit (AI helper)). Wording and CSS classes are the TS ones (`.bandit-*` and
  `.helper-*` are already in `styles.css`).
- The game on screen: `use_helper_game` in `GameDetail` and `StoreGame` (the TS `helperGame.ts`),
  kept in a global signal; one chat per game, kept while the app is open.
- `lootden-client`: `Client::ask_helper` streams `POST /api/helper/chat` (reqwest `stream`
  feature, native and wasm).
- Small edits in shared UI files: `layout.rs` (render `Bandit`, `avatar_url` now `pub(crate)`),
  `settings.rs` (the `helper` section), `profile.rs`, `game.rs`, `store.rs` (one line each).

Not done or not checked:

- Not opened in a browser: the cloud session has no `dx`. Checked with native and wasm clippy
  and unit tests (answer formatting, the action line, money and month labels). Run
  `dx serve --platform web --features web` against `cargo run -p lootden-server -- --demo` with an
  AI key in Settings, and look at the panel on a game page, the Profile card and Settings, Bandit.
- The controller's X button to open him (TS `HELPER_EVENT`) and the `data-helper` attribute the
  button hints read are not ported yet; the Profile text leaves out "or X on a controller" until it is.
- The desktop app gets the panel through `Shell` too, but it hasn't been looked at in Blitz.

Next steps:

1. On ai-base: run `scripts/compare-servers.mjs` for `GET /api/helper/settings`,
   `/api/helper/usage`, `/api/me/helper` and `/api/users/:id/helper` (not possible from the cloud).
2. Look at the panel in a browser against a demo server (above), then mark Bandit `[x]` in PARITY.
3. Controller X to open and close him (`nav.rs`/`nav_web.rs`).

## Workstream: server-library (library management and leftovers, branch `server-library`)

Workstream D of the parallel plan, worked in a cloud container (Linux). TS read from
Spacegoose02/lootden `main` at 5957aa6. Split agreed with workstream C: C keeps the store version
check (`/api/updates`, `/api/games/:id/version`, the "Updates available" Home row), NexusMods and
integrations.ts; D takes the import virus scan (`/api/scans*`, the import hold) and
`/api/games/:id/time-to-beat`, and reuses C's `news.rs` (Steam news) for `/api/games/:id/updates`.

### Milestone 1 (2026-12-20): uploads from PCs, library refresh, DLC sharing, peeks, delete

- `src/manage/mod.rs` (routes/games.ts): `PUT /api/games/:id/prepared` (one shot) and the parts
  upload (`GET`/`PUT .../prepared/parts/:upload`, `POST .../finish`) into
  `<games>/.lootden-upload-<id>.part` (409 on a gap, truncated back on a failed part, stale
  parts removed after a day), `finish_prepared` (`<Title> v<version>.zip`, numbered when the
  name is taken), `replace_game` (old copy to `.replaced/<ms>-<source>`, overrides, metadata,
  play history, saves and shelves carried to the new id), `retire`, `delete_game`
  (`DELETE /api/games/:id`, `.deleted/` or `?permanent=true`), `finish_dlc` (into the DLC
  folder as `<Game> DLC - <names>.zip`, matched to its game). The ticket header is
  `x-lootden-ticket`; a ticket lets any signed-in PC upload for that one job.
- `src/manage/jobs.rs` (catalog/refresh.ts + dlcshare.ts): refresh candidates (PCs with a newer
  copy, from `presence::copies_by_pc`), refresh jobs (the admin may give the version), DLC
  candidates (`presence::dlc_by_pc`, `package_names_dlc`) and shares. Jobs are in memory
  (`AppState::pc_uploads`), fail after a day waiting and are dropped after a week, as TS.
  Commands go out through `Presence::send` (`ToPc::RefreshCopy` / `ToPc::ShareDlc`).
- `Library::refresh_plan` (updates up to the PC's version and older full copies; needs the new
  `Views::lookalikes`), `Library::mark_setup`.
- `src/peek.rs` (catalog/peek.ts): after each scan, packed PC games' archives are listed with
  7-Zip (`7z l -slt -ba -p`), three at a time, results in `archive_peeks`; `apply_peeks` reuses
  them on the next scan. `AppState::archives_checked()` waits for it (tests). No 7-Zip: skipped.
- Shared types in `lootden-shared::presence`: `RefreshCandidate`, `RefreshJob`, `DlcCandidate`,
  `DlcShareJob`, `JobState`. `AppError::message()` gives an error's text.
- Tests: `tests/manage.rs` ports prepare.test.ts (minus `setupKindOf`, already in shared),
  refresh.test.ts and dlcshare.test.ts. The peek test needs 7-Zip on the PATH (CI's runners
  have it) and builds its zips with `harness::make_zip`.
- Save paths (`PUT /api/games/:id/save-path`) were already ported by workstream C.
- For the client workstream: the server side of `prepareGame` / `uploadInstalledFolder` and
  `shareDlc` is now there.
- Not ported: live page updates when a job moves on (TS `onChange`, no live.ts yet).

### Milestone 2: release calendar, Discover, HowLongToBeat, Steam update notes

- `src/discover/calendar.rs` (news/calendar.ts): upcoming and recent releases from IGDB, then
  RAWG, then Steam's store search (no keys needed), six-hour caches (`reset()` when settings
  change), game pages via `metadata::details::game_info`, library games marked by title.
- `src/discover/hltb.rs` (metadata/hltb.ts): HowLongToBeat finds its search endpoint in the
  site's scripts (falls back to the known ones), sends the init token and honeypot pair, caches a
  day; IGDB's `game_time_to_beats` is the fallback. `Hours` serializes like a JS number.
- `src/discover/mod.rs`: `/api/calendar`, `/api/calendar/entries` (POST, DELETE `:id`),
  `/api/discover`, `/api/discover/game/:provider/:id`, `/api/discover/search`,
  `/api/games/:id/time-to-beat` (HowLongToBeat unless connectors `hltb.enabled` is false) and
  `/api/games/:id/updates` (workstream C's `news::GameUpdates`).
- `metadata::metadata_search_all` also returns the sources that failed (Discover search says
  "No game source answered: ...").
- Tests: `tests/discover.rs` ports hltb.test.ts, discover.test.ts (minus the YouTube rows) and
  the calendar half of wishlist.test.ts.
- Known difference: TS's cached calendar answers carry a stray `at` field (the cache time);
  Rust leaves it out. Nothing reads it.

### Milestone 3: gaming videos and free games

- `src/discover/videos.rs` (news/videos.ts): YouTube channel rows from the channels' Atom feeds,
  groups in the `video_groups` setting (defaults until edited; "Reviews and Guides" offered once),
  channels given as UC ids, @handles or links are looked up on save. Kids get 403 on the rows.
- `src/discover/freegames.rs` (news/freegames.ts): Epic, Steam, GOG, itch.io and a Prime Gaming
  link, cached three hours; `POST /api/discover/free/itch` downloads an itch.io game's Windows (or
  Linux) build with the admin's itch.io key (`connectors.itch.apiKey`) into its own folder with
  `.itch.json`. itch.io requests go one at a time with a gap (`GM_ITCH_GAP_MS`, 1 s; none for
  test fakes) and retry 429s three times.
- Tests: the video and free-games cases of discover.test.ts and freegames.test.ts, in
  `tests/discover.rs` and unit tests beside the code.

### Milestone 4: the Download Manager (file-host links)

- `src/direct/hosts.rs` (direct/hosts.ts): MediaFire, Datanodes and other XFileSharing sites,
  Pixeldrain, Buzzheavier, Google Drive and plain file links resolved to direct downloads;
  Gofile, 1fichier, MEGA and Rapidgator refused with a clear message.
- `src/direct/mod.rs` (direct/manager.ts + routes/direct.ts): packages in `direct_packages` /
  `direct_files`, one game at a time (`AppState::direct`), files resumed from `.part` with a
  Range request, archives checked (`tidy::archive_problem_as`) before the import, staging in
  `<games>/.lootden-direct/<id>`, failures raise a "failed" alert. `main.rs` calls
  `direct_resume_all()` at start. `POST /api/downloads/link` sends file-host links here.
- `downloads::manager`: `AppState::import_downloaded` (TS `importDownloaded`, move + tidy +
  rescan) and `import_progress(key)`.
- Not ported: live page updates (TS `onChange`).
- Tests: `tests/direct.rs` ports direct.test.ts; the downloads link test now expects the
  Download Manager.

### Milestone 5: virus scan before import

- `src/scans.rs` (connectors/scan.ts + the `/api/scans` routes of routes/extras.ts): ClamAV
  (clamd over TCP with `MULTISCAN`, or the `clamscan` command) and VirusTotal hash lookups of
  the four biggest programs, from the connectors `scan` settings. Results in the `scans` table.
- `AppState::after_import(target, name)` is TS `afterImport`: scans, moves a flagged import to
  `<games>/.held/<ms>-<name>` when "hold" is on, sends the "flagged" or "imported" alert. It runs
  in `import_from_folder`, the reconcile import of client downloads and `import_downloaded`
  (Download Manager), each with the TS "Held for review" messages.
- Tests: `tests/scans.rs` (a fake clamd on a local port), unit test for the output parser.

`scripts/compare-servers.mjs` compares the offline ones (`LIBRARY_ROUTES`: refresh and DLC jobs, the
Download Manager, scans, video groups); the rest ask the internet.

All of workstream D's routes are ported. Still open for the UI workstreams: the pages for the
Download Manager, held imports, videos, free games, calendar and Discover; live page updates
(TS `onChange` for the Download Manager and PC upload jobs).

## Workstream: server-family (family and social server routes)

Branch `server-family`, worked in a cloud container (Linux), not on ai-base. Ports the TS routes
`family`, `requests`, `wishlist` (plus the wishlist and wanted-list routes of `extras.ts`, agreed
with the server-emulation workstream), then `gamenight`, `screenshots`, `achievements`,
`presence`, `chat`, `push`, `news` and `denduty`. TS read from Spacegoose02/lootden `main`.

### Milestone 1 (2026-12-20): family, shelves, requests, wishlist, alerts

- `lootden-shared::family`: play limits (`clean_limits`, bedtimes past midnight), the allowance
  (`compute_allowance`, `seconds_left`), `PlayerStats`, the 26 household achievements, XP and
  levels/ranks, the weekly recap types. Time zones are worked out by the server and passed in as
  `ZonedParts`, so the crate stays free of I/O and wasm-friendly. `lootden-shared::organize`:
  game marks, smart shelf rules (`clean_smart_rules`, `matches_rules`, `smart_shelf_games`).
  `lootden-shared` now depends on `serde_json`.
- `family.rs` (users/family.ts + routes/family.ts): household settings (time zone checked against
  the tz database, `effectiveTimeZone`), play sessions from `POST /api/me/activity` (late reports
  count on the day they happened), limits, bonus time asks/approve/decline/give, pausing
  profiles, games a kid earns (`earned_games`, `game_unlocks`), achievements recorded as they
  unlock, levels, the profile card, celebrations (shown ones marked seen; legacy requests settled
  quietly), roulette spins and the weekly recap (kids see "A grown-up game" for games they can't
  open). Time zones use `jiff` (bundled tz data on Windows). `family::play_block(conn, user,
  game)` is the one check launchers make (allowance + game lock): the server-emulation
  workstream's in-browser player calls it (through their `family_gate::play_block`).
- `shelves.rs` (users/shelves.ts): personal and household shelves, smart shelves (rule context
  from `journal`, `game_marks` and `user_games`), kid profiles see only kid-safe games.
- `requests.rs` (news/requests.ts): ask, de-duplicate per person, approve onto the wanted list
  (and search right away when Prowlarr is set up), decline with a reason, withdraw; status
  pending/declined/searching/downloading/ready from the library (`titles::LibraryMatcher`, the
  TS `libraryMatcher`) and the wish's download.
- `wishlist.rs` (news/wishlist.ts + news/wanted.ts): Steam wishlist sync (vanity names, store
  items 100 at a time, release dates and hashed asset covers), RSS/RSS 1.0/Atom list feeds
  (`roxmltree`), manual entries, merge by Steam app id or title key, removals remembered,
  covers/dates filled from the Steam store once a day per entry, the wanted list (search with
  the wanted title rule, `found` alert, auto-grab, "is out" alerts, the 30-minute pass). Timers in
  `main.rs`: wishlist sync 30 s after start then every 6 h; wanted pass 90 s then every 30 min.
  `download_search_for(q, wanted)` adds the TS `judgeRelease(..., wantedTitle)` rule.
- `alerts.rs` (alerts/notifier.ts): `AppState::notify` records into `notifications` (last 200),
  posts to Apprise when the kind is on, and calls listeners registered with
  `state.alerts.listen(...)` (Web Push and the chat link will). The `/api/alerts` routes are the
  server-emulation workstream's (extras.ts) and should read `alerts::list` / `alerts::mark_read`.
- `titles.rs`: `title_key` (calendar's key), `loose_title_key`, `LibraryMatcher`, `list_title`.
- `PATCH /api/me` now checks raccoon parts against the real level; `POST /api/me/activity`
  records play sessions and the "installed" alert.
- Tests: `tests/family.rs` (family.test.ts, plus pausing/earned games and settings),
  `tests/requests.rs` (requests.test.ts and wishlist.test.ts without its calendar half), sharing
  `tests/family_support/mod.rs` (TS `makeApp`/`person`, a fake fetch).

Hooks left empty until their milestone (search for them when doing it): `time_decided` /
`request_decided` (push notifications), the `energy_wh` of a session (power meter, integrations).

Not ported in milestone 1: the release calendar (`/api/calendar`, used by wishlist.test.ts's
second half), the in-browser player's own test (another workstream's route).

### Milestone 2 (2026-12-20): Now Playing, PCs, screenshot wall, game night, Den Duty

- `lootden-shared::presence`: the presence types (`RunningGame`, `NowPlaying`, `PcInfo`,
  `StreamHost`, ...), `clean_mac`, `magic_packet`, `clean_pc_message`, `played_for`,
  `ics_text` (TS's `"\;"` is a plain ";" in JavaScript, so semicolons stay unescaped there too),
  `image_kind`. `family::js_string` / `truthy` mirror JS `String(x ?? "")` and truthiness.
- `presence.rs` (users/presence.ts + routes/presence.ts): heartbeats (`POST /api/me/presence`)
  kept in memory per AppState (`state.presence`), commands queued per PC until its next
  heartbeat (messages and closes 10 minutes, installs and library jobs a day), the PC name bound
  to its app's key once sent back (403 otherwise), earned games closed once per launch, Now
  Playing with kids' views hidden, Send to PC (not PC games to Android handhelds), LAN copy
  tickets (HMAC with the PC's key, only from PCs an admin or the asker uses), Sunshine hosts and
  stream-pick, the PCs page, Wake-on-LAN (UDP; `presence.set_wake` swaps it in tests).
  `AppState::close_games_of` now closes a paused profile's games. `Presence::send` also takes
  `RefreshCopy` / `ShareDlc` for the library refresh and DLC share jobs when they're ported;
  `copies_by_pc` / `dlc_by_pc` are there for them.
- `screenshots.rs` (users/screenshots.ts): uploads as raw image bodies (16 MB body limit, 15 MB
  picture), files in `<data>/screenshots`, kid-safe filtering, reactions, deletes.
- `gamenight.rs` (users/gamenight.ts + routes/gamenight.ts, and `GET /api/family/wall` from
  routes/screenshots.ts): the picker, nights, RSVPs, the .ics feed with its secret key,
  Surprise-us sharing through the chat webhook (`AppState::chat` in alerts.rs, TS
  `notifier.chat`), `due_reminders` (for the house watch alerts, not ported yet).
- `denduty.rs` (users/denduty.ts + routes/denduty.ts): settings with the token in the vault, the
  60-second poll (timer in `main.rs`), game time handed out once (claimed first), time-out
  closes once per lock, shop unlocks, the play time report, `lock_for` feeding the allowance.
  Den Duty's last answer is kept in a TEMP table (`temp.denduty_state`): it's per connection,
  never written to lootden.db (no schema change), and lets `family::allowance`, which only gets
  a connection, read the locks.
- Tests: `tests/presence.rs`, `tests/screenshots.rs`, `tests/gamenight.rs`, `tests/denduty.rs`
  (the TS tests, plus pausing closes games and earned-game closes).

Not ported in milestone 2: live page updates (`GET /api/events`, live.ts: `live.publish("playing")`
and `"screenshots"` are no-ops here; nobody owns live.ts yet), Home Assistant's house state and
controls and the Discord webhook (integrations), the house watch alerts (game night within the
hour, play time used up).

### Milestone 3 (2026-12-20): achievements, play history, the Dendrop chat link

- `achievements.rs` (users/achievements.ts + routes/achievements.ts): Steam (schema, the
  player's unlocks, global rarity; hidden ones show "Hidden achievement" and the grey icon until
  unlocked), RetroAchievements (an emulated game found by loose title in the player's completion
  list), Xbox through OpenXBL, the 6-hour `achievement_cache`, the profile summary and the family
  board. Accounts come from the add-on registry (`addons::registry::account_config`).
  `GET /api/games/:id/sessions` and `GET /api/me/play-history` (per day/weekday/hour in the
  browser's `tz`, which, like TS, only accepts letters, `_`, `+` and `-`, so `Etc/GMT+5` falls
  back to the household zone). Fresh unlocks (not on the first look) with rarity of 10% or less
  go to the family chat.
- `chat.rs` (integrations/chat.ts + routes/chat.ts): settings (`settings` key `chat`, secrets
  shown as `********`), posting through the bot or the webhook, Share to chat, Looking for a
  group (with "Installed on" PCs), the in-game family channel (read; grown-ups can post),
  request / time-ask posts with buttons (an `alerts.listen` hook registered in
  `AppState::with_fetch`), other wanted alerts, new games five minutes after a scan finds them
  (the first scan only remembers), rare achievements. Clicks and messages come over Dendrop's
  gateway, a WebSocket (`tokio-tungstenite`, rustls with webpki roots; ping every 25 s, retry
  5 s doubling to 5 min). `state.chat.set_socket` swaps the socket in tests. Started from
  `main.rs` (`chat_restart`) and again on every save.
- `requests.rs` / `family.rs`: `AppState::decline_request` and `AppState::decide_time_request`
  (used by the routes and the chat buttons; both still call the empty `request_decided` /
  `time_decided` hooks that push notifications will fill).
- Tests: `tests/achievements.rs` and `tests/chat.rs` (the TS tests).

Not ported in milestone 3: Bandit answering in his chat channel. The helper (Bandit) isn't in
the Rust server yet; `state.chat.set_helper(...)` is the hook it plugs into, and until then
questions in his channel get no answer. The journal's "finished a game" post
(`chat_finished`) waits for the journal routes. Discord's copies of these posts wait for the
Discord integration.

### Milestone 4 (2026-12-20): Web Push and news

- `push.rs` (alerts/webpush.ts + routes/push.ts): VAPID keys in `<data>/vapid.json` (same file
  and format as TS, so browsers subscribed through either server keep working), RFC 8291
  aes128gcm encryption and the ES256 VAPID header (`p256` with `ecdh`, `aes-gcm`, `hmac`),
  subscriptions in `push_subscriptions`, devices dropped on 404/410. Admins get wanted alerts
  (an `alerts.listen` hook); `request_decided` and `time_decided` now push to the person who
  asked.
- `newsfeeds.rs` (news/service.ts + routes/news.ts): feeds in the `news_feeds` setting, RSS 2.0 and
  Atom (reusing the wishlist feed helpers), RFC 822 dates through `jiff::fmt::rfc2822`, a
  30-minute cache per AppState, feed errors listed beside the items.
- Tests: `tests/push.rs` (push.test.ts, plus a declined request reaching the kid's phone),
  `tests/news.rs`, and the parser test in `newsfeeds.rs` (`news.rs` is the Steam news of `news/updates.ts`, from workstream C).

All section B routes are now `[x]` in PARITY.md.

`scripts/compare-servers.mjs` now seeds family data through the TS server (household time zone,
a kid's limits, a request, a time ask, a shelf, a wish, a game night, a PC) and compares the
section B GET routes as the admin and the kid (`FAMILY_ROUTES`, plus per-game earners, lock,
shelves, sessions, achievements and stream hosts, and every user's limits and card). Run in
the cloud container on 2026-12-20 against TS 5957aa6 with a seeded data folder (not the real
data copy): 158 requests, 0 problems. The new expected differences, with reasons, are in
`KNOWN`: household achievements' `unlockedAt` (written when progress is first read, so each
server records its own moment), the game night calendar feed key (made on first view) and
backup times (each copy's file times). `routeMatches` now takes `*` for one path segment.
Still worth a run on ai-base with the real data copy.

The Dockerfile's cargo cache mounts are `sharing=locked`: the server and web stages ran at the
same time and now and then failed with "failed to unpack package ... File exists".

Next: the gaps listed above (Bandit in chat, journal "finished" posts, house watch, Home
Assistant, Discord) as their owners land.

## Workstream: server emulation, saves and add-ons (branch `server-emulation`)

Workstream C of the parallel plan: port the TS routes emulation, arcade, saves, workshop,
stardewmods, truckmods, truckmodlist, addons, roblox, licences, integrations, media and extras
(minus the extras.ts wishlist routes and `POST /api/wanted/run`, which workstream B takes with
its wishlist service). Worked in a cloud container, one PR per milestone, merged with a merge
commit. The TS app was read from Spacegoose02/lootden `origin/main` at 5957aa6.

**Milestone 1 (emulation), done:**

- Shared tables: `scripts/export-shared-data.mjs` bundles the TS `packages/shared/src` with
  esbuild (via npx, into a temp folder) and writes `crates/lootden-shared/data/*.json`
  (PLATFORMS, EMULATORS, RECOMPS, ARCADE_GAMES, RETROARCH_CORES). `GET /api/emulation` and
  `GET /api/recomps` send that JSON as is, so whole numbers like `coverAspect: 1` stay `1`. Re-run
  the script when the TS tables change. New shared modules: `emulation.rs` (full `PlatformInfo`,
  `platform_info`, `browser_rom_file`, `shared_save_path`, emulators and `bios_requirement_for`,
  `ArcadeLobby`, `arcade_max_cabinets`), `recomps.rs` (`clean_custom_recomp`, `pick_recomp_asset`,
  `sha256_from_digest`, `squash`), `licences.rs`, `romcheck.rs` (types).
- Server `src/emulation/`: `bios.rs` (upload streamed to `<data>/bios`, SHA-1, the refile of
  wrongly filed BIOS rows at start), `romcheck.rs` (Logiqx DAT parser, CRC-32/SHA-1 with
  headerless hashes for iNES/Lynx/7800/SNES copier headers, zip central directories, results
  in `rom_checks` with the TS stamp; hashing runs off the database lock; "check all" runs in the
  background with progress), `recomp_cache.rs` (GitHub releases list cached an hour, one shared
  download per file, SHA-256 checked, older versions removed, `?prepare=1` progress),
  `play.rs` (the EmulatorJS page byte for byte with the TS save-sync script in `play-sync.js`,
  PS2 status and the TabStationToo URL), `licences.rs` (PS3 .rap files, content id from the
  name or the game's one PKG), `arcade.rs` (in-memory race lobbies, 10-minute timeout).
- `/emulators/ps2/*` is served from `LOOTDEN_PS2_EMULATOR_DIR` when it holds an index.html, with
  the isolation headers and no web-UI CSP, and 404 when an admin turned it off; `/play/:id` of a
  PS2 game gets COOP/COEP credentialless. `LOOTDEN_EMULATORJS_DATA` points EmulatorJS at a
  self-hosted copy. The Dockerfile doesn't build TabStationToo yet (the TS image runs
  scripts/build-tabstationtoo.sh); until then PS2 in the browser says the server doesn't include it.
- `Fetch::open` (metadata/http.rs): streamed responses for big downloads; `Network` streams with
  reqwest, fakes get a one-piece default.
- `family_gate::play_block` is a stub (always may play). Workstream B agreed to make it call its
  allowance and game-lock checks when the family module lands.
- `settings_row.rs`: load/save a JSON value in the `settings` table by key.
- Tests: `tests/emulation.rs` ports romcheck, arcade, recomps, ps2-browser and licences tests (plus
  a recomp download through a fake GitHub and the EmulatorJS page); bios.test.ts is in
  `emulation/bios.rs` and `lootden-shared::emulation`. `tests/harness/mod.rs` is a reusable
  `makeApp(makeLibrary())` with people signed in by API tokens.

**Milestone 2 (saves and mods), done:**

- `src/saves/`: backups per player under `<data>/saves/<user>/<game>/` (streamed through a
  `.part`, 2 GB cap, 10 kept per game and runner), browser save states (`runner=state:browser`)
  and recomp saves kept apart, save paths per game with suggestions from PCGamingWiki
  (`metadata::sources::pcgw_save_paths`) and Ludusavi (`saves/ludusavi.rs`: the manifest is
  kept in `<data>/ludusavi/manifest.yaml` and indexed by Steam id, GOG id and title
  without a YAML crate). Store games' backups go under `/api/store-games/:addon/:id/...`.
  `POST .../saves/failed` only logs for now: the admin alert comes when workstream B's
  `alerts.rs` (Notifier) is on main.
- `src/addons/registry.rs`: the read side of the add-on settings (switches, shared and per-person
  config, decrypted with the vault) and `steam_key`, which the Workshop browse needs. The full
  add-on registry and its routes are milestone 3.
- `src/workshop.rs`: Workshop settings per game (admins), item lookup by pasted links or ids
  (no key), browsing with a Steam Web API key; kid profiles get 403.
- `src/stardewmods/`: the Stardew mod set (`zip.rs` reads manifest.json files out of a zip
  without unpacking), PC reports and the differences. Shared `stardewmods.rs` holds the SMAPI
  manifest parser (comments, trailing commas, any key case), version compare, problems and diffs.
- `src/truckmods/`: truck mod files per game (`mod.rs`) and the mod list and load orders
  (`list.rs`), with Workshop checks through `workshop::details`. Shared `truckmods.rs` has the
  file-name cleaning, `clean_mod_url` (the `url` crate, WHATWG like JS `URL`), `mod_key`,
  `mod_file_key`. The page checks and profile.sii parts of the TS shared files are the desktop
  app's and were not ported.
- `src/upload.rs`: the streamed `.part` upload with a size cap, `clean_source`, `stored_name`.
- Tests: `tests/saves.rs`, `tests/workshop.rs`, `tests/stardewmods.rs`, `tests/truckmods.rs`
  (the TS tests; the shared parts as unit tests). `tests/harness` gained `kid()` and `make_zip()`.
- Known differences: the harness capitalises display names ("Wife", not "wife"), so tests
  check those; `PATCH /api/truck-mods/:id` with a bad id answers 400 "Mod not found" as TS does.

**Milestone 3, part 1 (media and compat), done:**

- `src/media.rs`: manuals (PDFs among a game's files, not inside archives, plus one an admin
  uploads to `<data>/manuals/<id>.pdf`), served inline; `GET /api/games/:id/preview` with the
  trailer remembered a day per game (`AppState::previews`, failures too, 2000 at most).
- `src/metadata/details.rs`: `game_info(sources, fetch, provider, id)`, the TS `gameInfo` for
  IGDB, RAWG and Steam (shared `gameinfo.rs`: `GameListing`, `GameInfo`, `Trailer`,
  `GameManual`). Discover and store-game pages can use it. `Igdb::post` and `Rawg::get` are
  now `pub(crate)` for it.
- `src/integrations/compat.rs`: ProtonDB and Steam Deck badges cached a week in
  `compat_cache`, one lookup per app at a time (`AppState::compat`); a source that fails keeps
  the last answer.
- Tests: `tests/media.rs`, `tests/integrations.rs` (the compat part).

**Milestone 3, part 2 (add-ons, store games, Roblox), done:**

- `src/addons/`: `types.rs` (`LibraryAddon`, `AddonCtx` with `save` for refreshed tokens,
  `OwnedGame`), `stores.rs` (Steam, JSON list, itch.io, RetroAchievements, Xbox through OpenXBL,
  GOG, Epic) and `consoles.rs` (Humble Bundle, PlayStation, Xbox console), each a port of its TS
  file. `accounts.rs` is the rest of the TS `AddonRegistry`: the add-on list
  (`AppState::addons`, `set_list`/`set_resolver` for tests), masked views, connect, save
  fields, disconnect, sync (one per account at a time, tokens kept even when the sync fails,
  rows not seen deleted), `sync_all`, the store games list (library match by
  `title_key(clean_title(..))`, custom titles and covers, plays from LootDen, Roblox games), plays.
  Stored plaintext configs are encrypted when `AppState` starts. `guard.rs` is the add-ons'
  fetch: http/https only, 5 redirect hops by hand, 30 s, private addresses refused unless the
  account is an admin's (the resolver is injectable). `signin.rs` is Steam's OpenID sign-in
  (10-minute one-time states). `details.rs` ports `addons/details.ts`: title matches shared by
  everyone (one search at a time), details cached a month, a person's title, match and art,
  uploads under `<data>/artwork/store/`. `routes.rs` ports `routes/addons.ts`.
- `src/roblox/`: the catalog and admin routes (`mod.rs`) and the posters (`poster.rs`, an SVG
  with Roblox's pictures inlined as data: URLs; only `*.rbxcdn.com` is fetched). Shared
  `roblox.rs` has `RobloxGame`, `parse_roblox_place`, the launch and page links.
- `metadata::source_search` and `AppState::live` are `pub(crate)` for the store-game matches.
- Tests: `tests/addons.rs` (addons.test.ts), `tests/store_games.rs` (store-games.test.ts
  without the pairing codes, which tests/auth.rs has), `tests/roblox.rs`; unit tests for the
  pasted-code readers, private addresses, `store_query`, posters and Roblox links. The harness
  gained `FakeNet` (a closure as the network), `json_resp`, `raw_resp`, `param`, `req_header`.
- Known differences: the TS Roblox routes publish a "library" live event; the Rust server has no
  live events yet, so they don't. `sync_all` runs from main.rs 10 minutes after start, then every
  12 hours, as the TS index.ts does.

### Milestone 3, part 3a (alerts, journal, update checks, mods): done

- `src/extras.rs`: `/api/alerts`, `/read`, `/test` (Apprise), the journal (`/api/games/:id/journal`,
  entries; store games as `store:<addon>:<id>`), `/api/backlog`, `/api/backlog/roulette`,
  `/api/stats/library`. Port of `users/journal.ts` and those parts of `routes/extras.ts`.
- Saves: a failed backup now sends the "saveFailed" alert (`state.notify`).
- `src/news.rs`: Steam's news feed (`GameUpdates::for_steam_app`, 3-hour cache at
  `AppState::news`, `steam_markup_to_text`). Workstream D reuses it for `/api/games/:id/updates`.
- `src/versions.rs`: the update check (`news/version-check.ts`): itch.io upload notes, GOG's
  installer version, Steam patch notes; `/api/updates`, `GET`/`POST /api/games/:id/version`;
  "updates" alert when a game newly falls behind; daily pass from main.rs (10 minutes after
  start, then every 24 hours). Home's "Updates available" row is back for admins.
- `src/nexus.rs`: NexusMods trending mods and the key test (`news/nexus.ts`).
- Tests: `tests/extras.rs`, `tests/versions.rs`, `tests/nexus.rs`, unit tests in each module.
- Known gap: the journal's onStatus hook (posting "finished" to chat and Discord when a game
  becomes done or completed) waits for the chat/Discord port.
- Split agreed with workstream D: D takes virus scans (`/api/scans*`, the import hold) and
  time to beat; C keeps the rest of extras.ts and integrations.ts.

### Milestone 3, part 3b (integrations.ts): done

- `src/integrations/prices.rs`: IsThereAnyDeal wishlist prices (`integrations/prices.ts`): settings
  (key masked), lookups remembered in `wish_prices`, one "deals" alert per drop, targets.
  Routes `/api/wishlist/prices`, `/settings`, `/check`, `PUT /api/wishlist/:id/target`. main.rs
  checks 2 minutes after start, then every 12 hours.
- `src/integrations/discord.rs`: the webhook (`integrations/discord.ts`). New game nights
  (gamenight.rs), finished games (the journal's status hook in extras.rs) and new games (after
  each scan, five minutes later, first scan only remembers) are posted, and achievements from
  `achievements.rs` (rare ones or all, as set); game night reminders wait for the house watch
  (TS `alerts/housewatch.ts`, not ported).
- `src/integrations/mqtt.rs`: the MQTT 3.1.1 publish/subscribe client on tokio; mqtts:// through
  tokio-rustls with webpki roots (both were already in the tree through reqwest).
- `src/integrations/power.rs`: smart plug readings into `pc_energy` five-minute slots;
  `family::record_play` now stores `energy_wh` like the TS `energyFor` hook.
- `src/integrations/homeassistant.rs`: the bridge (`integrations/homeassistant.ts`). The household
  comes through the `House` trait (`AppHouse` for the app; tests swap it with
  `HomeAssistant::set_house`). main.rs connects at start and republishes every 5 minutes;
  presence reports and pausing a kid nudge it (debounced 1 s).
- Tests: `tests/prices.rs`, `tests/discord.rs`, `tests/homeassistant.rs` (a fake broker on
  127.0.0.1), unit tests for packets, power slots, money formatting and settings.
- Known differences: the TS `chat.ts` family chat link (finished/new game posts to chat) isn't
  ported; money in the deals alert is formatted by a small table, not `Intl`, so rare
  currencies read "SEK 9.99" as Intl does but a few symbols may differ.

**Next:** workstream C's routes are all ported. What's left is compare-servers against the data
copy on ai-base (needs the owner's PC; this thread runs in the cloud), and the house watch /
chat link if no other workstream takes them.

## Real-data comparison (2026-12-20, branch `compare-real-data`)

`scripts/compare-servers.mjs` was run again on ai-base against the scratch copy of the owner's
data folder (`C:\Code\lootden-data-copy\scratch`, roughly 2,500 library entries, placeholder
game files in `stub-games`), with the throwaway admin and kid sign-ins (fresh random passwords
set in the scratch copy only, kept outside the repo). TS server: `origin/main` 1d208ac; Rust
server: main 757bab2 (before PR #17).

- **Result: 8,809 requests (7,591 as the admin, the rest as the kid), 0 unexplained
  differences.** 11 requests differ only in listed ways: the Rust version and schema version
  in `/api/health`, request and scan times, free disk space, the OS wording of a missing
  downloads folder, store-version results (the TS server's online check runs during the
  comparison), and now each server's own background wishlist sync times (`syncedAt`,
  `checkedAt` on `/api/wishlist`, new in `KNOWN`).
- **Routes added to the script** (`LIBRARY_ROUTES`, for both the admin and the kid): emulation
  (`/api/emulation`, BIOS list for both, PS2-in-browser status), recomps, saves, store games
  and plays, backlog, library stats, alerts, add-ons, custom store games, truck mod list and
  load orders; per game (the first PC games and one game of each emulated system): journal,
  ROM check, licences, workshop settings and saves. Routes that look things up online
  (Discover, calendar, workshop items, save-path suggestions, recomp releases) are left out.
- Script: progress lines every 500 requests; `CARGO_TARGET_DIR` is honoured (a worktree can
  build elsewhere). The first run listed `/api/me/journal`, which isn't a TS route (both
  answered 404 with each framework's own 404 body); it was dropped.
- **Speed** (not a JSON difference, debug build): on this library some Rust routes took ~3 s
  (`/api/stats/library`) or ~1 s (`/api/store-games`, `/api/family/recap`) where TS answers in
  0.1–0.6 s, and the run took about an hour. **Profiled 2026-12-20 (release build, a copy of
  the scratch database, ~2,500 entries):** stats 30 ms, store games 80–110 ms, family recap
  150–170 ms (TS 125, 133 and 633 ms); the debug build is ~6× slower, and in the comparison
  run the TS server shared the CPU. The ~3 s answers were **stalls, not the routes**: every
  request (even `/api/auth/providers`) waited ~3 s at the wanted pass, 90 s after start. The
  pass lists the wishlist twice, and each list built a `LibraryMatcher` over every library
  title (cleaning each with regexes) while holding the database: ~240 ms in release, ~3 s in
  debug. Fixed: `Library::matcher` caches it with the views (same key, rebuilt only when the
  library changes); the wishlist and requests use it. `/api/wishlist` 240 ms → 25 ms; after a
  library write the first read rebuilds it (~250 ms) once. Test:
  `wishlist_links_follow_library_changes_while_the_title_matcher_is_cached` in
  `tests/requests.rs`. Store games still match every library title per request (~80 ms of its
  ~100 ms); it could use the same cache if it ever matters.
- Not covered: anything reading real game files (placeholders are empty), routes needing the
  network, and writes (only GETs are compared). PR #17 (wishlist prices, Discord, Home
  Assistant) wasn't on main yet: run again once it is.

### Comparison rerun after PR #17 (2026-12-20)

Same scratch copy and throwaway sign-ins; TS `origin/main` 5dae14d, Rust main 69999cd (with
PR #17). **8,819 requests, 0 unexplained differences** (12 differ only in listed ways). Added
to the admin list: `/api/wishlist/prices`, `/api/discord`, `/api/homeassistant`,
`/api/homeassistant/pcs`; the kid also asks `/api/wishlist/prices`. All identical.

The script on main didn't parse: server-library's library routes and this workstream's both
declared `const LIBRARY_ROUTES`. This workstream's list is now `PLAY_ROUTES`. The comparison's
work and build folders on ai-base were deleted afterwards (they held copies of the data).

## Workstream: i18n (other languages, branch `i18n`)

Port of the TS `packages/web/src/i18n.ts`. Same five languages (English, Español, Français,
Deutsch, Português), the same 74 English-keyed strings and translations, the same fallback to
English for anything not in the table, and the same per-device choice under the `gm-language`
key (localStorage on the web, the desktop's pref store there). The default follows the
browser's `navigator.languages`, or the computer's locales on the desktop (`sys-locale`).

- `crates/lootden-ui/src/i18n/mod.rs`: `t("English text")`, `t_with("After {n} minutes", &[("n", &5)])`,
  `language()`, `set_language("fr" | "")`, `LANGUAGES`. `strings.rs` is the table, generated
  from the TS file (copy new keys across when TS adds them).
- Changing language reloads the page on the web (as TS does). On the desktop `t()` subscribes
  the component it runs in to a global signal, so the app redraws in place.
- Settings > You > Appearance has the Language card (`theme.rs`, `LanguageCard`).
- Strings going through `t()`: the top bar and its menus, the section links, sign-in, the
  Settings heading and Language card, Home's rows (server row titles like "Recently added" too,
  via `GameRow`), the game page's tabs, Install, Screenshots and Files, manuals, and the
  in-browser player's "Back to the game". That is every string of the TS table whose feature
  exists in the Rust UI.
- Scope: the TS app only translates the strings in its table. Wrapping strings that have no
  translation changes nothing on screen, so this workstream wraps what the table covers.
- Checked in headless Chrome against a `--demo` server in all five languages (Home, Library,
  game page, Settings). To build the web UI in the cloud container: `NO_DOWNLOADS=1` with
  `esbuild`, `wasm-bindgen` (0.2.130) and binaryen's `wasm-opt` on PATH, since dx's own
  downloads don't trust the proxy's certificate.

Still to translate when their features are ported (the keys are already in the table): the
in-game menu ("Back to the game", "Family chat", "Send"), attract mode ("Press any button"),
the Video previews and Attract mode settings ("Off", "After {n} minutes"), the overflowing
menu's "More ▾", "Ready to play" (desktop Home), "Coming soon" and "Latest news" rows, the
game Trailer heading, and "Install on this handheld". Use `crate::t("…")`; for a new string
with no translation, add a line to `strings.rs` (and to the TS table if it ships there).

## Workstream: Phase 2 UI

Branch `phase-2` (ai-base, `C:\Code\lootden-rust`). Other workstreams run in their own worktrees
(`C:\Code\lootden-rust-wt\<branch>`) and own `crates/lootden-client`, `lootden-cli` and new
server modules; this one owns `crates/lootden-ui` and `crates/lootden-desktop`.

### Milestone 1 (2026-12-20): app shell, themes, Home, Library, game page, Settings, navigation

`cargo fmt`, `cargo clippy --workspace --all-targets -D warnings`, `cargo test --workspace` and the
wasm clippy pass. The TS web UI was read from `origin/main` 5957aa6.

- **Router** (`router.rs`, dioxus-router 0.7.10): the TS paths (`/`, `/library?...`,
  `/games/:id?tab=`, `/settings`, `/settings/:section`); every other TS path opens `NotYet`
  ("isn't in the new app yet"). Library filters, sort and tab live in the query string (`Query`,
  URLSearchParams-like). Web: real URLs (the server already falls back to index.html). Desktop:
  dioxus-native's memory history.
- **Shell** (`layout.rs`): top bar (raccoon logo, Home / Library / Discover / Family /
  Downloads (admins) / Settings, avatar, Sign out), burger menu for phones, the section's
  second row (Games, Emulation, Updates, Get the app...). Not ported: More-menu width fitting
  (all items always show), alerts bell, clock/battery, Bandit, quick menus, attract mode.
- **Themes** (`theme.rs`): all 50 from theme.ts (table generated from `DEFS`), `tokens()` as
  theme.ts, Appearance settings (banner size, theme picker with mock tiles, Dark/Light filter,
  logo colours). Saved under the TS keys (`gm-theme`, `gm-logo`, `gm-touch`, `gm-poster`).
  Web: inline style + `data-theme/-family/-scheme/-logo/-touch/-poster` on `<html>` via web-sys
  (no eval). Native: the same on the app's root `div.ld-root`, and the stylesheets'
  `:root[data-*]` / `html[data-*]` selectors are rewritten to `.ld-root[data-*]`
  (`theme::native_stylesheet`); the logo gets the theme's colours worked out in Rust
  (`theme::logo_colors`, styles.css's color-mix done by hand).
- **Device choices** (`prefs.rs`): localStorage on the web; the desktop app hands over a store
  (`set_pref_store`) that keeps them under `"prefs"` in `%APPDATA%\LootDen\desktop.json` beside
  the tokens.
- **Server**: `GET /api/home` (`home.rs`, port of routes/games.ts incl. the TS test "tracks
  installs and playtime and surfaces them on the home page"); no "Updates available" row until
  the store version check exists. Shared: `HomeData` & co., `PlatformInfo`/`platform_info`
  (names, short labels, cover shapes, colours), `together_label`. Client: `home`,
  `games_where`, `genres`, `platforms`, `my_games`, `library_stats`, `get_json`/`send_json`/
  `send_as`/`send_bytes`, `with_query`. (Client changes were made before the client
  workstream started; coordinate with it if these move.)
- **Home**: resume hero (game played last) or Featured slideshow (8 s, dots), Continue playing,
  Installed, Play together, Recently added, Top rated, Great with a controller, then the
  server's other rows (setup note included). Not ported (no routes yet): store games, news,
  videos, calendar, shelves, play time, game night, family wall, Game of the Day.
- **Library**: tabs (My installs, All games; Backlog/Shelves/Family/Stats say not yet), search,
  system, genre, controller, format, play together, sort (incl. Recently played from
  `/api/me/games`), kid-safe, Everything/Installed toggle, view picker (grid, compact, cover
  wall, list; grouping none/genre/system/installed/A-Z, saved per user as
  `lootden.view.<user>.library`), console cover shapes, empty and error states. My installs:
  installs on any of the person's devices (tiles or list). Not ported: favourites, hidden, tags,
  Select (bulk), other stores.
- **Game page**: art, facts, update/DLC line with kind badge, badges, age ratings, summary,
  install panel (web: `lootden://install/<id>` + copy the CLI command; desktop: disabled Install
  until Phase 3), tabs Overview (screenshots), Updates (addons), Saves & files (download links;
  the desktop adds `?token=`), Admin (game/update/DLC and setup, metadata search/apply/refresh/
  clear, title/version/kid-safe/controller/together overrides, artwork: find, URL, upload,
  reset). Not ported: delete game, journal, achievements, saves, trailers, mods, Send to PC...
- **Settings**: tabs You / Library / Downloads / Family / Server as TS; ported sections:
  Appearance, Controller & handheld (touch mode and a button guide), Library (games folder,
  rescan, metadata status and refresh, profiles: kid, role, reset 2-step, delete, add),
  Downloads (Prowlarr, torrent client, SABnzbd, importing, path mappings), Sign-in & services
  (public address, OIDC, metadata keys with tests, source priority, refresh), Backups. Others
  say not yet. Confirmations are inline "Sure? Yes/No" (no `confirm()` on the desktop).
- **Navigation**: web = `nav_web.rs`, a port of gamepad.ts (DOM focus by position, zones,
  sticky-bar aware scrolling, the `.pad-ring` box, select editing, Gamepad API polling with
  repeat, LB/RB sections, LT/RT tabs, Y zones, R3 top, guide Home). Pure geometry in `nav.rs`
  is unit-tested. Desktop: Blitz gives no element positions or focus control, so `Nav` keeps a
  rows-of-games model the pages fill (`set_rows`/`set_tabs`): arrows/d-pad move a
  `pad-focus` over game cards, A opens, B back, LB/RB sections, LT/RT tabs, R3 top. Keys on the
  desktop: arrows, Enter, Esc/Backspace, PageUp/PageDown (sections), Home (top).
- **Checked in a browser** on ai-base: Rust server `--demo` on a scratch data folder (port 8099)
  serving the dx debug build, headless Edge via `scripts/screenshot-web.mjs` (Node, DevTools
  protocol, no packages): 19 pages and themes, no console errors (apart from dx's Google Fonts
  import, blocked by the CSP as before). Screenshots in [phase-2/](phase-2/).
- **Note**: a `dx build --release` downloaded `wasm-opt` (binaryen 129) into
  `%USERPROFILE%\.dx\tools` on its own and then failed; debug builds don't use it. Delete that
  folder if unwanted.

### Milestone 2 (2026-12-20): the web UI in the server and the Docker image

- **Release web build**: `cd crates/lootden-ui && dx build --platform web --features web --release --profile wasm-release`.
  The workspace's `[profile.release]` has `strip = true`, which removes the wasm's custom
  sections and made wasm-bindgen fail inside dx ("target_features custom section is missing",
  then wasm-opt "Failed opening"). `[profile.wasm-release]` inherits release with
  `strip = false`, `opt-level = "s"`. Output: `target/dx/lootden-web/release/web/public`
  (index.html without inline scripts, `assets/lootden-web-<hash>.js` and `_bg-<hash>.wasm`,
  4.1 MB after wasm-opt). Checked in headless Edge against the server:
  [phase-2/web-release-build-home.png](phase-2/web-release-build-home.png).
- **Server**: `/assets/*` answers carry `cache-control: public, max-age=31536000, immutable`
  (as app.ts for Vite's assets); `.br`/`.gz` copies next to a file are served to browsers that
  accept them; unknown non-API paths still get index.html. Test: `tests/web.rs`.
- **Docker**: a `web` stage installs dioxus-cli 0.7.10 (`cargo install`, in its own cached
  layer before the sources are copied) and the wasm32 target, runs the release web build, and
  the image serves it from `/web` (`LOOTDEN_WEB_DIR=/web`). dx downloads wasm-bindgen and
  wasm-opt itself during the image build. Not built on ai-base (no Docker); CI's docker job
  builds it.

### Milestone 3 (2026-12-20): Profile, Updates, Downloads

Rust on ai-base is now 1.100.1, as CI (a rustup self-update on the way removed `rustup.exe`
from `~/.cargo/bin`; it was put back by copying `cargo.exe`, which is the same proxy binary).

- **Profile** (`pages/profile.rs`, `/profile`): name, a raccoon from eight random seeds (the
  builder waits for family levels), my games per device, two-step sign-in (authenticator app
  with its QR code drawn by `qrcodegen` as SVG, new recovery codes, turn off; passkeys: add
  (web, `passkeys::create_passkey`), remove; the passkey's name is a text box instead of
  `prompt()`), TinyAuth link (header link, OIDC link, unlink), devices and tokens (pairing
  code, manual token, revoke), password. Not ported: holo card, achievements, play time,
  Bandit, library export, game libraries, push notifications.
- **Updates** (`pages/updates.rs`, `/updates`): updates and DLC grouped by game, tabs All /
  Updates / DLC / Update only, "Full games named as updates", how to apply (the app or
  `lootden apply <id>`; applying from here is Phase 3). The game page's Updates tab says the same.
- **Downloads** (`pages/downloads.rs`, `/downloads`, admins): Prowlarr search with Send to and
  release-rule hiding, Get, the queue by stage (active, queued, done) with speed, ETA,
  pause/resume/remove (deleting files is a tick box instead of `confirm()`), refreshed every
  5 s, other downloads in the category, the downloads folder with Import (system guess for
  Switch dumps and repacks; the TS guess also reads ROM extensions) and Skip, import progress.
  Not ported: the Download Manager tab (file-host links), held for review (virus scan).
- Shared: `known_platforms()`. UI: `RowSkeletons`, `RefreshMe` (asks `/api/me` again).

### Milestone 4 (2026-12-20): emulation and family pages

For the server routes the emulation and family workstreams merged into main:

- **Emulation** (`pages/emulation.rs`, `/emulation`, `/emulation/:platform`): system tiles
  (count, size, emulator from `GET /api/emulation`), one system's shelf with its cover shape,
  search and sort in the URL, admins' metadata refresh for the system. `/emulation/setup`
  (emulators and BIOS) says not yet.
- **Requests** (`pages/requests.rs`, `/requests`): ask for a game, follow it, admins approve or
  decline with a reason, withdraw/remove; admins also answer bonus-time requests (Yes, Half, No).
- **Wishlist** (`pages/wishlist.rs`, `/wishlist`): sources, sync, add by name, filters (All,
  Wanted, Not in library, In library, Out now, Coming out), release lines, admins' wanted line
  (Watch, found release, Search now, Grab), Request it for others. Not ported: prices, All results.
- **Game night** (`pages/gamenight.rs`, `/game-night`): coming up and recent nights, planner
  (Den Duty goals, who's playing, suggested games, Surprise us drum roll, share to chat, date,
  time, note), the calendar feed and a new feed address.
- **Family wall** (`pages/wall.rs`, `/screenshots`): screenshots newest first, reactions, picture
  view with download and delete, uploads, older pages.
- **Shelves** (`pages/shelves.rs`): the Library's Shelves tab (make, edit, delete, take games
  off; smart shelves keep their rules, making rules here comes later), Add to shelf on a game's
  page, and shelves marked for Home on Home.
- **Family recap** (`pages/family.rs`): the Library's Family tab, the weekly leaderboard week by
  week. Not ported: the share picture, holo cards, the achievement board.

### Milestone 5 (2026-12-20): Backlog, Stats, Discover, Calendar

- **Library Backlog and Stats tabs** (`pages/views.rs`): statuses with counts and "Pick something
  for me" (`/api/backlog`, `/api/backlog/roulette`); the library in numbers, columns and bars
  (`/api/stats/library`). Not ported: play history charts, other stores' numbers.
- **Discover** (`pages/discover.rs`, `/discover?q=`): search every game, recently released,
  Request it (non-admins) or Find downloads (admins: opens `/downloads?q=`, which now searches
  straight away, as TS). The Free games tab came in Milestone 11.
- **A game outside the library** (`/discover/:provider/:id`): details, trailer (YouTube
  no-cookie frame, allowed by the page policy, or a video file), screenshots, In your library,
  Request it or Search for releases.
- **Release calendar** (`/calendar`): PC or all platforms, past range, length, months and days,
  "Date to be confirmed", custom dates (add, remove), Request it.

### Milestone 6 (2026-12-20): alerts bell, News

- **Alerts bell** (`alerts.rs`, admins, top bar): unread count, the last 30 alerts with links,
  marks them read on opening, Alert settings link; read again every 5 minutes (the event
  stream isn't wired yet).
- **News** (`pages/news.rs`, `/news`): articles from the RSS feeds, and the Videos tab with
  rows of YouTube videos that play in a no-cookie frame.
- Still not ported (no page yet): a store game's page (`/store/:addon/:id`), in-browser
  emulation (`/play/:id`), emulator and BIOS setup, Apps, Handheld, Browser.

### Milestone 7 (2026-12-20): store game, emulator setup, in-browser play, app-only pages

- **Store game** (`pages/store.rs`, `/store/:addon/:id?title=`): details from IGDB, RAWG or
  Steam (`GameMedia`, now shared with Discover), Open in the store's launcher (counts a play,
  `POST .../played`), store page, In LootDen, and Edit: the person's own title, a metadata
  match picked from a search, Refresh details, Match automatically. The web can't see what's
  installed on this PC, so there's no Play/Install/Uninstall split. Not ported: journal,
  marks and tags, achievements, saves, local screenshots, workshop and mod panels, artwork.
- **Emulators and BIOS** (`pages/setup.rs`, `/emulation/setup`, its own route now): each
  emulator's systems, homepage and BIOS needs; recomps (built-in and added); admins add and
  remove recomps, switch PS2-in-the-browser, and upload and delete the server's BIOS files.
  Setting emulators up on a PC is the desktop app's. Not ported: the connected-controller
  line, the arcade setup panel and ROM DATs.
- **In-browser play** (`pages/play.rs`, `/play/:id`): the server's player in a frame; today's
  allowance first (blocked → the reason), heads-ups at 10, 5 and 1 minutes, time's up asks
  the player to save, a hard stop closes it a minute later (`check`, unit-tested); the session
  is reported with a beacon on pagehide or when leaving the page. PS2 needs https and a
  cross-origin isolated page (one reload, as TS). The game page shows Play in the browser
  when one file can load (`browser_rom_file`), and for PS2 only when the server's status says
  it's on and available. Checked in headless Edge: the SNES demo cart loads its core.
- **Handheld** redirects to the library and **Browser** says it's part of the app, as the TS
  web app does (both are Android/desktop bridge pages).
- **Apps** stays "not yet": `/api/clients` isn't ported on the server.

### Milestone 8 (2026-12-20): app downloads, Get the app, game panels

- **Server: hosted app downloads** (`clients.rs`, port of `clients/store.ts` and
  `routes/clients.ts`): `GET/PUT/DELETE /api/clients[/:name]` in `<data>/clients` (signed-in
  players download, admins upload and delete), `GET /api/clients/source`, and
  `POST/GET /api/clients/github`: the latest GitHub release fetched in the background, one at
  a time, with progress; older builds of the same kind are pruned (`outdated`, `build_kind`,
  `compare_versions`), and once a release was fetched newer ones are fetched by themselves (5
  minutes after start, then every 12 hours, `main.rs`). Tests: `tests/clients.rs` (the TS
  `client-prune.test.ts` cases, the ARM and rename labels, and the routes). Not checked yet by
  `compare-servers.mjs`: add `/api/clients` and `/api/clients/source` to its lists.
- **Get the app** (`pages/apps.rs`, `/apps`) and **App downloads** in Settings, News & apps
  (`AdminApps`): upload, Get latest release with progress (picked up again after a reload),
  remove. News feeds and video rows in that section still say "in the TS app for now".
- **Game page panels** (`pages/extras.rs`): `JournalPanel` (status, stars, notes, dated
  entries, time to beat for library games), `AchievementsPanel` (Steam, RetroAchievements,
  Xbox; Mark as Completed 100%), `ModsPanel` (NexusMods trending), `WorkshopPanel` (browse,
  search, look up links; admins set a library game's app id and mods folder; adding items to a
  PC is the desktop app's), `StoreSavesPanel` (a store game's backups: upload a zip, download,
  delete). Library game pages show journal, achievements, mods and Workshop; store game pages
  show journal, achievements (Steam, Xbox), saves, Workshop (Steam games) and artwork.
- **ArtworkPicker** (`pages/game.rs`) is now shared: library games (admins) and store games
  (`?title=` for games known only by title).
- **Stardew shared mods** (`pages/stardew.rs`) and **truck mods** (`pages/truck.rs`), web
  versions: the shared set or server mods, problems, PCs compared, admins' on/off, upload a
  zip, Download, Delete, Forget a PC. This PC's mod folders, syncing and installing are the
  desktop app's. Shown on Stardew Valley and ATS/ETS2 pages (library and Steam store games).
- Not ported yet: tags and marks (no server routes), the truck mod list and load order
  (`TruckModListPanel`, desktop-heavy), local screenshots and play sessions on a game's page.

### Milestone 9 (2026-12-20): tags and marks, manuals, badges, delete

- **Server: marks** (`marks.rs`, port of `users/marks.ts` and the marks and export half of
  `routes/organize.ts`): `GET /api/me/marks`, `GET /api/me/tags`, `PATCH /api/me/marks/:key`
  (library ids or `store:<addon>:<id>`), `POST /api/me/marks/bulk` (up to 2000 games, all or
  nothing, with a backlog status and a shelf along), `GET /api/me/export/library.{json,csv}`
  (formula-safe CSV with custom fields). `apply_marks`/`clean_fields` are in
  `lootden-shared::organize`; `shelves::put_game` is shared by the shelf route and bulk edit.
  Tests: `tests/marks.rs` (the TS organize cases for marks, export and smart shelves).
- **UI** (`marks.rs`): marks loaded once by the page frame (`provide_marks` in `Shell`), ♥
  Favourite and Hide on game and store pages, the tags and fields panel, the Library's tag,
  favourites and hidden filters (`?tag=`, `?fav=1`, `?hidden=1|only`), Select… with the bulk
  edit bar (favourite, hide, tags, status, add to shelf), and Export my library on Profile.
- **Game page**: manuals (reader, admins upload or remove a PDF under Admin), ProtonDB and
  Steam Deck badges for PC games with a Steam app id, Delete game under Admin.

### Milestone 10 (2026-12-20): PARITY sweep, part 1

- **House watch** (`housewatch.rs`, every minute from `main.rs`): "kid reached today's play
  time" (once a day per kid, while playing) and game night reminders within the hour (alert,
  Web Push to the players, Discord). With "installed" and "saveFailed" already sent, the More
  alerts item is done.
- **Browser rules** (`profiles.rs`, shared `browser.rs`): `GET /api/me/browser`,
  `GET/PUT /api/users/:id/browser`. **Merging profiles**: `GET/POST /api/users/:id/merge`
  (every user-owned row moves; the kept profile's copy wins; sign-in links move; preview rolls
  back). **Yamtrack export**: `GET /api/me/export/yamtrack.csv`. Tests: `tests/profiles.rs`
  (the merge test skips the TinyAuth header part, covered in tests/auth.rs).
- **Live updates** (`live.rs`): `GET /api/events` (SSE, bursts debounced per topic, alerts and
  downloads admins only, 1 h streams, 25 s keep-alive). Fired by scans, metadata, alerts,
  presence and family changes, game nights, screenshots and the Download Manager (download
  client imports don't fire yet). Web (`lootden-ui/src/live.rs`): one EventSource in the page
  frame; the alerts bell, Library, Downloads and the family wall refetch on their topics. The
  desktop app has no EventSource yet. Tests: `tests/live.rs`.
- **Release sources** (`sources/`): GOG new releases, itch.io new games, RSS/Atom and JSON
  feeds; a host-checked (private addresses refused unless "On my network"), redirect-checked,
  rate-limited client; `/api/sources` (list, save with a masked key, test), `latest`, `for`,
  `download` (only links the release listed: file hosts to the Download Manager, magnets to
  the torrent client); wishlist alerts once per release; a run every 30 minutes. UI: Settings,
  Release sources and Discover's "From your sources". Tests: `tests/sources.rs`.

### Milestone 11 (2026-12-20): PARITY sweep, part 2

- **Install as an app** (`pwa.rs`, `assets/pwa/`): `/manifest.webmanifest` (TS `brand.ts`
  values), `/sw.js` (the TS service worker, no-cache) and the icons, copied from the TS
  `packages/web/public`. The web page links them in `lib.rs` and registers the service worker
  in release builds on a secure origin (`main.rs`).
- **Trailer previews and attract mode** (`lootden-ui/src/preview.rs`): resting the mouse (or
  the controller's selection) on a game card for 0.9 s plays its trailer muted over the cover
  (`/api/games/:id/preview`, asked once per game per page load); after 2/5/10/20 idle minutes
  with a controller, trailers from the library play full screen until any key, pointer or pad
  input. Settings, Appearance has the Video previews toggle and the attract mode choice
  (`gm-media-prefs`, as TS). Off when the system asks for reduced motion, and off on the
  desktop renderer (no video or frames in Blitz).
- **Bandit checks** (after PRs #31/#32): the server now reads `ANTHROPIC_BASE_URL`, as the TS
  server's Anthropic SDK does, so a stand-in API can answer for screenshots. Screenshots:
  `docs/phase-2/web-bandit-settings-no-key.png` ("Needs a key", no corner button:
  `web-bandit-hidden-no-key.png`), `web-bandit-settings.png` and `web-bandit-chat.png` (with a
  key, answering). Fixed: sending a typed question panicked (`text.peek()` in `send.call(...)`'s
  argument stayed borrowed while `send` emptied `text`), which killed the page and let the form
  reload it. The web build now prints panics to the console (`main.rs`). compare-servers has
  Bandit's GET routes (`/api/me/helper`, `/api/helper/settings`, `/api/helper/usage`,
  `/api/users/:id/helper`, a missing user): 240 requests, no problems. `screenshot-web.mjs`
  shots can now click, type and wait (`steps`).
- **Free games tab** (Discover, `pages/discover.rs` `FreeGames`, from TS
  `components/FreeGames.tsx`): Epic, Steam, GOG, Prime Gaming and itch.io offers from
  `/api/discover/free`, with "Free from/until" dates, store errors per section, and admins'
  "Add to library" for itch.io (`POST /api/discover/free/itch`) once an itch.io key is set.
- **Play limits in the browser**: `GET /api/games/:id/play` already asked `family_gate`; a
  route test now covers a pause and a used-up daily limit (`tests/emulation.rs`). One
  deliberate difference from TS: TS only blocks when limits are set (`limited && !canPlay`),
  so a kid paused by a grown-up but with no limits can still play in the browser there; Rust
  blocks them, as every other launcher does. Worth a one-line TS bug fix.
- PARITY: `/api/home` ticked (the "Updates available" row came with the update checks port).

### Milestone 12 (2026-12-21): web UI for features whose server side was done

An audit of the TS web app against the Rust UI found these missing; all now ported from TS
`packages/web/src` (same classes, wording and API calls). Browser-checked on `--demo`: 46 pages
screenshot with no page errors (`docs/phase-2/report.json`), new shots `web-settings-pcs`,
`web-settings-denduty`, `web-settings-chat`.

- **Settings, PCs / Den Duty / Chat** (`pages/admin_family.rs` `PcsSection`, `DenDutySection`;
  `pages/admin_chat.rs` `ChatSection`), which used to show "isn't in the new app yet".
- **Wishlist prices** (`pages/wishlist.rs` `WishPriceLine`, `PriceSettingsPanel`): IsThereAnyDeal
  prices, lowest ever, alert price; admins' key and Check prices now.
- **Game page** (`pages/gamepanels.rs`): ROM badge, play history, Send to PC, earn-lock banner and
  Earned by (admin), saves panel (list, upload, download, delete; "save state" label), latest
  store updates. Chat buttons (`chat_buttons.rs`) on the game page and the game night pick.
  `pages/setup.rs` `RomDats`: DAT upload, remove, check all.
- **Home** (`pages/nowplaying.rs`, `home.rs`): Playing now (countdown, +15 min, close, message),
  next game night card, screenshots strip.
- **Library, Stats** (`pages/playstats.rs`): play history charts (per day/week, weekday, hour,
  genre, PC with energy, latest sessions; Everyone for admins).
- **Updates page** (`pages/pcshare.rs`): Refresh from PC and DLC from PCs (admins).
- Differences from TS: dates and money are formatted in English rather than the browser's locale
  (the desktop renderer has no Intl); browser `confirm()`s are `ConfirmButton`s; the saves panel
  has no desktop "Back up now"/"Restore" (TS desktop bridge); the backlog roulette has no chat
  buttons (TS only has them in the Roulette modal, not ported yet).
- Not tried by hand: the in-player save-state slot, Send to PC / PCs with a real PC, Den Duty and
  Dendrop against real servers.

### Milestone 13 (2026-12-21): the last web pages, and the Docker image's tools

A second audit of PARITY.md against both apps found the remaining web/server gaps were all web
pages on finished server routes, plus the Docker image. Ported from TS `packages/web/src`:

- **Settings**: Home Assistant, Discord, Steam & wishlist (`pages/admin_integrations.rs`), Roblox
  (`admin_roblox.rs`), News feeds and video rows (`admin_content.rs`), Wanted & rules and
  Scanning & alerts (`settings.rs`), play limits and the family time zone card
  (`admin_playtime.rs`), the Profiles row's Play time / Browser / TinyAuth / Merge editors
  (`admin_profiles.rs`), and Services' "Other services" (itch.io, NexusMods, HowLongToBeat).
  No Settings section shows "isn't in the new app yet" now.
- **Downloads**: the Download Manager tab (`pages/linkdownloads.rs`, `/api/direct*`) and Held for
  review (`/api/scans`).
- **Top bar**: the "More ▾" menu keeps as many links as fit (web: ResizeObserver through
  js_sys, falling back to window resize; native shows every link as before).
- **Library and Home**: store games (`pages/storegames.rs`: Library filter "Library", grouped
  copies, Xbox remote play links; Home's Continue mixes store games, "Play on your Xbox",
  "Recently played on your other stores").
- **Truck mod list** (`pages/truck.rs` `TruckModListPanel`): list, filters, paste from a
  spreadsheet, Workshop link checks, edit, retire, remove. The load order stays the desktop's.
- **Profile**: holo card and LootDen badges, game achievements summary, play time card (also on
  Home and Requests; kids ask for more time), push notifications (`pages/push.rs`), Game
  libraries (`pages/libraries.rs`, `/api/addons*`), the raccoon builder. **Family**: the
  achievements board. **Game page**: PS3 licences.
- **Docker image**: now `debian:bookworm-slim` (user 65532 as before) with the official static
  7-Zip (RAR checked at build), innoextract, and TabStationToo at `/emulators/ps2`
  (`LOOTDEN_PS2_EMULATOR_DIR`), as the TS image. Before this the image had no 7-Zip, so imports
  in Docker couldn't unpack archives. Keep `TABSTATIONTOO_COMMIT` in step with the TS
  `emulators/tabstationtoo.env`.
- Left on PARITY for web/server: the connected-controller panel on Emulators and BIOS (browser
  gamepad API). Everything else open is the desktop or Android app's.
- Browser-checked on `--demo`: 53 pages screenshot with no page errors (`docs/phase-2/report.json`,
  new shots for the Settings sections and `web-downloads-links`); the More menu at 820 px. Fixed
  there: the bar slid sideways when More was clicked (`.topbar .nav { overflow: clip }` in
  spike.css; styles.css's `overflow: hidden` still lets the page scroll it).
- Not tried by hand: push notifications, store
  sign-ins, Download Manager with real links, Roblox, Home Assistant and Discord against real
  services.

To check on Underwood-51 (native desktop, needs the GPU):

1. `cargo run -p lootden-desktop --release -- http://localhost:8099` against `--demo`: Home
   (Featured banner rotating every 8 s, rows), Library (4 layouts, grouping, filters as
   `<select>`s: do Blitz selects open and change?), a game page (tabs, admin), Settings.
2. Theme switching: pick Daylight, Laser Grid, Terminal Green, C64 in Settings, Appearance;
   colours, fonts, the grid background and the logo should change at once and stay after a
   restart (`desktop.json` "prefs").
3. Links: every top-bar link, sub-links, cards, Back (Esc/B) through memory history.
4. Controller and keys: d-pad over Home rows and the Library grid (`pad-focus` ring), A opens,
   B back, LB/RB sections, LT/RT Library tabs and Settings tabs, R3 top.
5. Images: covers and backgrounds load with `?token=`; file download links open.
6. Note what Blitz draws wrongly into native.css. The game page's art fade now uses
   `--bg-35/50/60` (the theme's background at that opacity, set in Rust because Blitz has no
   `color-mix()`): check it on a light theme (Daylight) and a dark one.

## Phase 1 in progress (branch `phase-1`, on ai-base)

Milestone 1 (library scanner) was done on Underwood-51; **milestones 2 (sign-in), 3 (file
downloads), 4 (settings), 5 (sign-in screen), 6 (passkeys), 7 (OIDC), 8 (metadata sources) and
9 (backups)** were done on ai-base on 2026-12-19; that is the whole list the owner gave. Then
**milestones 10 (download connectors) and 11 (side-by-side check)**, from the owner's next list, and **milestone 12** (the side-by-side check on a copy of the real data). `cargo fmt`,
`cargo clippy --workspace --all-targets -D warnings`, `cargo test --workspace` and the wasm check
(`cargo clippy -p lootden-ui --features web --target wasm32-unknown-unknown -D warnings`) all
pass on ai-base. The TS app was read from Spacegoose02/lootden `origin/main` at 5957aa6.

Done in milestone 12 (side-by-side check on a copy of the owner's real data, 2026-12-20, ai-base):

- The owner provided a copy of the live data folder (database, art, saves, backups; no games
  folder). It lives **outside the repo** at `C:\Code\lootden-data-copy\` on ai-base and holds
  private data (password hashes, `secret.key`, tokens): never commit it, copy it elsewhere or
  quote from it. `game-manager\` there is the pristine copy; `scratch\` is a working copy with
  two throwaway sign-ins added (an admin and a kid, `zz-compare-*`; passwords only in the
  agent's run, not stored anywhere in the repo), so no real password was needed.
- No games folder came with it, so `stub-games\` there mirrors every live game's path from the
  database with empty placeholder files (folders get one empty file). That exercises the real
  rows: titles, overrides, metadata, kid-safety, art, store versions, sorts and filters, on a
  library of roughly 2,500 entries across PC and several emulated systems.
- Run: `node scripts/compare-servers.mjs --data C:\Code\lootden-data-copy\scratch --games
  C:\Code\lootden-data-copy\stub-games --user zz-compare-admin --password <pw> --kid
  zz-compare-kid --kid-password <pw>` (new `--kid` / `--kid-password` options sign a kid in on
  real data so the kid routes run too). Result: **7,864 requests, 0 problems**; 33 requests
  differ only in listed ways.
- Found and fixed:
  - **Speed**: every signed-in request rebuilt the whole library view (~3 s per request in a
    debug build on this library, so a page of games took minutes). The view cache was keyed on
    SQLite `total_changes()`, and each request touches its session. It is now keyed on a
    per-connection counter of writes to `games`, `metadata` and `game_updates`, kept by TEMP
    triggers (`db::library_changes`); TEMP objects live in the connection only, so the database
    file and schema are unchanged. Game requests now take ~20–40 ms in a debug build.
  - **Sort order**: titles with non-ASCII punctuation (’ and ・) sorted after the letters. The
    hand-written collation table was replaced with ICU4X (`icu_collator`, root collation, the
    same CLDR rules and data Node's `localeCompare` uses), plus `locale_compare_base` for
    `sensitivity: "base"`.
  - The scanner sorted games by lowercase bytes; TS sorts by `localeCompare` with sensitivity
    "base". The title sort in `GET /api/games` now compares lowercased titles like TS.
- Intended differences added to `KNOWN`: `storeVersion.*` (the TS server runs its online store
  version check 10 minutes after start, with no setting to turn it off; the Rust server has no
  version check yet) and the OS error text in `GET /api/downloads/folder` (Node's "ENOENT: ..."
  vs Rust's wording; the message around it is the same).
- Not covered by this run: anything that reads game files (placeholders are empty: real archive
  contents, sizes, package verdicts by size, file downloads' bytes, installers), routes that need
  the network, and writes (only GETs are compared).

Done in milestone 11 (side-by-side check):

- `scripts/compare-servers.mjs` (`node scripts/compare-servers.mjs`, Node 22+; tested with
  Node 24 on ai-base): exports the TS server at `origin/main` from `../lootden` (git archive, so
  the checkout is never touched), links that checkout's `node_modules` (nothing is installed),
  builds it with tsc, builds the Rust server, builds a realistic test library (folders, a GOG
  installer, a FitGirl repack, multi-part RARs, zips, an update and a DLC, an ISO, ROMs for five
  systems, local cover art, things a scan skips), seeds a data folder through the TS server
  (admin, adult, kid, tokens, install and play activity, title/kid-safe/controller/together
  overrides, download tools and a downloads folder, backup settings and a backup, IGDB-style
  metadata rows), copies it twice and runs both servers on the copies. It then GETs 80 requests
  as the admin and as the kid (lists with sorts and filters, every game's detail, cover and first
  file, settings, connectors, downloads, backups incl. the backup file) and diffs the JSON (or
  the bytes). Report: `target/compare/report.md`; exit code 1 on a difference not listed in its
  `KNOWN` table. Options: `--data <copy of /data> --user <admin> --password <pw>` and
  `--games <dir>` to run on real data (only copies are written).
- Found and fixed: `baseTitle` was missing from game JSON; file order inside a game (and so file
  indexes) now follows `localeCompare` (new `lootden_shared::collate::locale_compare`, also used
  for title sorting); file and backup times are rounded to the nearest millisecond like Node's
  `stat()` (they were truncated, 1 ms off); `deluge.username` was shown in `GET /api/connectors`.
- Intended differences: `/api/health` `version` (Rust's own) and `schemaVersion` (added);
  request times (`lastUsedAt`), each server's own scan time (`lastScanAt`, `lastScanMs`) and
  free disk space.
- Not covered: routes that need the network (metadata search, connector tests against real
  services), live data from the owner's server (a copy of the real /data would exercise far more
  of the library code; the script takes it with `--data`).

Done in milestone 10 (download connectors):

- `src/downloads/` ports packages/server/src/connectors and routes/downloads.ts:
  `settings.rs` (the "connectors" settings row, TS defaults, merge, validation messages, secrets
  masked as `********` and kept when sent back), `torrent.rs` (magnet / .torrent info hash,
  following indexer links hop by hop without auto-redirects, release rules and judging),
  `clients.rs` (qBittorrent, Transmission, Deluge, SABnzbd, Prowlarr; whole-number JSON like JS),
  `tidy.rs` (junk removal, unpacking with 7-Zip, repack to zip/folder, Inno Setup installers via
  innoextract, incomplete-download and fake-archive checks), `manager.rs` (path mappings, grab,
  list, pause/resume/remove, reconcile = import finished downloads, the downloads folder list,
  import and skip, staging folders `.import-<id>` kept for retry after a failed move, adopting an
  older random-id staging folder), `mod.rs` (routes). Reconcile runs every 60 s (main.rs) and
  in the background after `GET /api/downloads`.
- New config: `LOOTDEN_TORRENT_VERIFY_MS` (TS `GM_TORRENT_VERIFY_MS`, default 1000).
- Shared: `links.rs` (download link kind and title), `missing_archive_volumes` in archives.rs.
- Tests: `tests/downloads.rs` ports downloads.test.ts (17 tests) against the same fake
  qBittorrent / SABnzbd / Prowlarr, through a fake `Fetch`. The Inno Setup test uses a fake
  innoextract (`.cmd` on Windows, shell script elsewhere). 7-Zip tests skip when 7-Zip is missing.
- Not ported (on purpose, listed in PARITY): the Download Manager for file-host links
  (`POST /api/downloads/link` refuses them with a message), the virus scan before import
  (scan.ts), wanted list / alerts / itch / Nexus / HLTB sections (kept as raw JSON in settings).

Done in milestone 9 (backups):

- `backups.rs` ports settings/backups.ts and the backup routes of routes/organize.ts: the
  "backups" settings row (daily on by default, keep 1-60, default 7), `VACUUM INTO`
  `<data>/backups/lootden-<yyyymmdd-hhmmss>-<manual|daily|upload>.db`, pruning to `keep`,
  download, delete, upload (application/octet-stream, streamed to disk, up to 2 GB, checked to
  be a LootDen database no newer than this server's schema), and restore at the next start:
  staging copies the backup to `<data>/restore-pending.db` after a safety backup, and
  `main.rs` swaps it in before the database opens, keeping the old one as
  `<db>.before-restore` (a bad file is left in place and logged). The daily backup runs
  5 minutes after start and then hourly checks, as in TS. Names are checked, so
  `..%2Fsecret.key` is refused.
- Test: `tests/backups.rs` ports organize.test.ts "database backups".
- New crate: `futures-util` (already used by the desktop crate).

Done in milestone 8 (metadata sources):

- `src/metadata/` ports metadata/service.ts and its sources: `sources.rs` (IGDB with the
  Twitch token and the legacy-field fallback, RAWG, the keyless Steam store, PCGamingWiki
  controller support, SteamGridDB), `retro.rs` (ScreenScraper by ROM MD5 or name, credentials
  stripped from stored links and added back only for the server's own downloads; TheGamesDB),
  `launchbox.rs` (downloads Metadata.zip, reads the zip's central directory incl. zip64,
  inflates and indexes Metadata.xml as it streams into `<data>/launchbox/launchbox.db`, the TS
  schema; local LIKE search with alternate names), `http.rs` (the `Fetch` trait over reqwest,
  per-host rate limiters, retries on 429/5xx), `types.rs` (results; each system's IGDB/RAWG ids).
- `mod.rs`: the admin's source order per PC/emulated, best match per source (0.6 threshold,
  exact ROM hits win), filling gaps from the next sources, Steam/PCGamingWiki enrichment and
  SteamGridDB portrait covers, storing into `metadata` (TS columns and JSON), locked manual
  matches, refresh, clear, the background queue (`queue_missing` after each scan when
  `LOOTDEN_METADATA_AUTO` is on, as TS; `queue_refresh` by scope; unmatched games retried after
  7 days), searches with a 12 s budget per source, artwork options, and image downloads into the
  shared cache (`<data>/covers|backgrounds|screenshots`, TS file names). Cover/background no
  longer redirect: they download on first request, then serve from disk.
- Routes: metadata status/refresh/search/apply/clear, artwork options/upload (16 MB body
  limit)/URL/clear, screenshots; the Settings test buttons now really query each source.
  Saving keys in Settings rebuilds the sources (`MetadataService::configure`).
- Tests: `tests/metadata.rs` (9) ports metadata.test.ts's service tests and
  retro-metadata.test.ts (ScreenScraper checksum + credentials, TheGamesDB platforms, LaunchBox
  download/index/alternate names, source order and gap filling, refresh/queue), all through a
  fake `Fetch` answering like the TS tests' fake fetch. **Tests must set
  `metadata_auto: false`** (or use `AppState::with_fetch` with a fake), or a rescan in a test
  would query the real Steam store. A live check on ai-base matched Portal 2 at the real Steam
  store (controller support "full", cover downloaded).
- Not ported (separate features): HowLongToBeat / time to beat, the release calendar, store
  game details, PCGamingWiki save paths (saves feature). `metadata.rating` from LaunchBox and
  others serializes as `92.0` where TS sends `92` (same number in JSON).
- New crates: `md-5`, `flate2`.

Done in milestone 7 (OIDC single sign-on):

- `oidc.rs` ports auth/oidc.ts and the OIDC routes without openid-client: discovery (cached
  per issuer and client, dropped when Settings change; the issuer must match), PKCE S256 and a
  random state (10 minutes), the code exchange with `client_secret_post` (or `client_id` only
  without a secret, as openid-client's `None()`), the ID token checked against the provider's
  JWKS (RS256, ES256, EdDSA; issuer, audience, expiry with a minute's skew), and userinfo merged
  when its `sub` matches. Accounts as TS: by subject, then an admin's TinyAuth link by
  `preferred_username`, then a verified email, else created when auto-create is on (first
  account or the admin group -> admin); **never by username**. Linking from a signed-in
  account, and the desktop hand-off (`?app=<nonce>` -> a page that opens
  `lootden://auth?code=...` -> `/api/auth/oidc/app`). Redirects are 302 like Fastify.
- Live settings: `/api/auth/providers` and `/api/me/sso` say OIDC is on when the effective
  issuer, client ID and public address are set (UI over environment); the Settings Test button
  for OIDC now discovers the provider ("Found <issuer>").
- Tests: `tests/oidc.rs` ports all of oidc.test.ts (6 tests) against a fake provider that runs
  on a socket and signs ES256 tokens; `oidc.rs` checks a Node-signed RS256 token
  (`tests/fixtures/oidc-rs256.json`).
- Web sign-in page: "Sign in with <name>" (already there) now works, and a failed sign-on's
  `/login?error=` message shows on the page. **Desktop**: no SSO button yet. The server side of
  the hand-off is done; the app still needs to open the system browser with a nonce and receive
  `lootden://auth?code=` (a URL scheme the installer registers, Phase 3), then exchange the code
  for a token instead of a cookie (the TS desktop app's way; check its code when doing it).
- New dependency in the server: `reqwest` (rustls), already used by the client crate.

Done in milestone 6 (passkeys):

- `webauthn.rs` ports auth/webauthn.ts: a CBOR decoder (bounded), authenticator data, COSE keys
  to SPKI DER (P-256, RSA, Ed25519 via the RustCrypto `p256`, `rsa`, `ed25519-dalek` crates;
  only signature checks, no private-key use), client data checks (type, challenge, origin host
  = the request's host name), "none" attestation, assertion signatures and the clone counter.
  `tests/fixtures/passkey-keys.json` holds keys and signatures made by Node: Rust writes the
  **same SPKI bytes** as Node's export and verifies Node's signatures, so passkeys stored by the
  TS server keep working and the other way round.
- `mfa.rs`: challenges (in memory, 5 minutes, per kind and person), registration and assertion
  options (same JSON as TS), `add_passkey` (first one comes with recovery codes), `use_passkey`.
  Routes: `POST /api/auth/passkey/options`, `POST /api/auth/passkey` (alone or after a
  password's ticket), `POST /api/me/security/passkeys/options`, `POST /api/me/security/passkeys`.
  `Client::hostname` is Fastify's `req.hostname` (X-Forwarded-Host only from a trusted proxy).
- Test: `tests/auth.rs` `adds_a_passkey_and_signs_in_with_it` ports mfa.test.ts's SoftKey (a
  P-256 software key): add, sign in alone, replay refused, phishing origin refused, another host
  refused, passkey as the second step, removing it turns two-step off.
- Sign-in page: "Sign in with a passkey" / "Use my passkey" (web only, when the page is a secure
  context with WebAuthn; `lootden-ui/src/passkeys.rs` ports passkeys.ts with js-sys). Checked in
  a browser with a stubbed `navigator.credentials.get`: the options arrive (32-byte challenge,
  rpId, userVerification) and the answer is posted; the real ceremony needs a real
  authenticator. The desktop app has no WebAuthn (Blitz), so it shows no passkey button; people
  with only a passkey sign the desktop in with a pairing code or a recovery code.
  Screenshot: [phase-1/web-sign-in.png](phase-1/web-sign-in.png).
- Adding passkeys from the UI waits for the Profile page (Phase 2); the server side is there.

Done in milestone 5 (sign-in screen):

- `lootden-ui/src/login.rs` ports pages/Login.tsx with its markup and class names, so
  styles.css draws it as the TS web UI does (screenshot: [phase-1/web-first-run-setup.png](phase-1/web-first-run-setup.png)):
  first-run "Create the admin account", password sign-in, the two-step code (authenticator or
  recovery code, Back), "Sign in with a code" (pairing), errors in the server's words, and the
  raccoon `BrandLogo` (logoSvg with the CSS-variable colours). `LootDen` now asks `/api/me`
  first: Loading…, the sign-in page on 401, a "Can't reach LootDen / Try again" panel on other
  errors, else the app with the person's name and **Sign out** in the top bar.
- Web: session cookie, as the TS web UI. Checked in a browser on ai-base against the Rust server
  serving the dx build (`LOOTDEN_WEB_DIR`): setup, sign out, sign in, wrong and right
  authenticator codes all work.
- Desktop: `lootden_ui::set_token_saver` switches the page to tokens (`client: true`, device
  "LootDen desktop"; an account with two-step sign-in gets the code field and the password is
  sent again with the code; pairing asks for a token). The token is kept per server in
  `%APPDATA%\LootDen\desktop.json` (`$XDG_CONFIG_HOME/lootden/desktop.json` on Linux, mode 600);
  `LOOTDEN_TOKEN` still overrides it. Sign out forgets it (the token stays listed under the
  person's API tokens until revoked).
- `lootden-client`: `providers`, `setup`, `sign_in` (browser, may answer an MFA ticket),
  `sign_in_code`, `redeem_pairing_code`, `logout`, typed `me()`; the token is shared by clones
  (`set_token`), so signing in updates every copy; `Error::message()` gives the server's words.
- **CSP fix**: the TS page policy blocked the Dioxus app (no `wasm-unsafe-eval`; dx's index.html
  has an inline script). The server now adds `'wasm-unsafe-eval'` and the sha256 of each inline
  script in the built index.html (still no unsafe-inline/unsafe-eval). Also, **don't use
  `document::Title` or `document::eval` in the web UI**: dioxus-web runs them through
  `new Function`, the CSP blocks it, and the exception stops the whole app (it was stuck on
  "Loading…"). The title comes from index.html (Dioxus.toml).
- dx's index.html imports the Inter font from Google Fonts, which the CSP blocks (harmless:
  styles.css has its own font stack).

**Checked on Underwood-51 (GPU, native app), 2026-12-20: all pass** after the fixes below.
Release build, `lootden-server --demo` on a fresh data folder (port 8099), window 1400×900,
input sent as real Windows key and mouse events. Screenshots in [phase-1/](phase-1/)
(`desktop-*.png`).

- First-run "Create the admin account" ([desktop-first-run-setup.png](phase-1/desktop-first-run-setup.png)):
  username autofocused; typing, Backspace, Tab to the password, Enter submits
  ([desktop-setup-typed.png](phase-1/desktop-setup-typed.png)) and lands in the library.
- Sign out returns to the sign-in page and removes the server's entry from
  `%APPDATA%\LootDen\desktop.json`. A wrong password shows "Wrong username or password"; the
  right one signs in, by Enter or by clicking Sign in.
- Two-step: with an authenticator turned on, the password leads to the Code step
  ([desktop-two-step-code.png](phase-1/desktop-two-step-code.png)); a wrong code shows "That
  code isn't right", the right one signs in.
- "Sign in with a code" ([desktop-pairing-code.png](phase-1/desktop-pairing-code.png)): a
  pairing code from `POST /api/auth/pair` signs in and the token is saved.
- Closing and reopening the app stays signed in (token in desktop.json).
- Server stopped: "Can't reach LootDen" with the error and address
  ([desktop-cant-reach.png](phase-1/desktop-cant-reach.png)); after starting the server, Try
  again goes to the library.
- The raccoon logo draws, the `.login` panel is centred on the page background.
- Library grid and keys re-checked after sign-in ([desktop-library-signed-in.png](phase-1/desktop-library-signed-in.png),
  [desktop-library-keyboard.png](phase-1/desktop-library-keyboard.png), [desktop-game-page.png](phase-1/desktop-game-page.png)):
  arrows, Enter, Esc work. **The controller was not re-tested** (no one at the PC); its code
  path (gilrs → `Nav::press`) is unchanged since the owner's test.
- Minimising and restoring the window no longer crashes the app (patch below).

Fixed for this (desktop only; the web page is unchanged):

- **Password shown in the clear**: Blitz 0.2 ignores `type="password"`. On the native renderer
  (`lootden_ui::set_native_renderer()`, called by the desktop) the field's text is drawn
  transparent with a span of bullets over it (`.masked-field` in native.css). Swapping the value
  for bullets would move the caret to the start on every key.
- **Enter / Sign in did nothing**: Blitz sends no `submit` event, so on the native renderer the
  button's click and Enter in any field call the same submit code (guarded against double
  submits by `busy`). The web keeps the browser's form submission.
- **Black logo**: inline SVG in Blitz is drawn as its own document and doesn't see the page's CSS
  variables, so the native renderer gets the default (Wavelength) theme's colours written in.
  When themes come (Phase 2) the desktop logo needs the theme's colours passed in.
- **Window title** "Dioxus App" → "LootDen" (`WindowAttributes` in the desktop `main`).
- **Crash on minimise** ("failed to get surface texture: Outdated"): `wgpu_context` 0.1.2
  `expect`ed a surface texture; a minimised (0×0) window makes the surface Outdated on Windows.
  `patches/wgpu_context` is that crate with the frame skipped instead (`[patch.crates-io]` in
  the workspace Cargo.toml; see patches/README.md for when to drop it).

Small things left: the masked password's caret sits a little right of the bullets (it follows
the transparent real text, which is wider); the "Can't reach" panel shows reqwest's technical
error text; the thin stray lines Blitz draws (see Known problems) also show under the heading
and labels of the sign-in panel.

Done in milestone 4 (settings):

- `settings.rs` ports settings/integrations.ts and routes/settings.ts: `GET`/`PUT
  /api/settings/integrations` (admin only) read and write the TS server's `settings` row
  "integrations" (same JSON), mask secrets as `********` (sending the mask back keeps the stored
  value), trim the public address and OIDC issuer and check they start with http(s)://, and list
  `fromEnvironment`, `callbackUrl` and `ready`. The source order helpers (`normalize_entries`,
  `enabled_ids`) port metadata/sources.ts.
- The live values (UI over environment, as the TS `apply()`) sit in `AppState::settings`
  (`settings::Live`); secure cookies and the OIDC button name read them, so a public address
  saved in Settings takes effect without a restart. Config now reads every TS key variable
  (`LOOTDEN_IGDB_*`, `_RAWG_API_KEY`, `_STEAMGRIDDB_API_KEY`, `_SCREENSCRAPER_*`,
  `_THEGAMESDB_API_KEY`, `_LAUNCHBOX`, `_OIDC_*`) into `Config::keys` / `Config::oidc`.
- `POST /api/settings/integrations/{name}/test` runs the TS "enter the key first" checks; a
  configured source answers 502 "This server can't test <name> yet" until the metadata sources
  and OIDC are ported (then call their real tests here).
- Tests: `tests/settings.rs` (5): masking, source order and `ready`, environment fallback,
  reading a row the TS server saved, admin-only.

Done in milestone 3 (file downloads):

- `files.rs`: `GET /api/games/{id}/files/{index}` and `.../{index}/{name}` as the TS route:
  `Accept-Ranges`, `Content-Disposition: attachment; filename*=UTF-8''<name>`, one
  `bytes=start-end` range (open, closed, suffix) answered 206 with `Content-Range`, 416 with
  `bytes */size` when it can't be met, the whole file for several ranges or other units, 404
  "File is gone from disk; rescan the library" for a file deleted since the scan, and kid
  profiles get 404 for games not known to be kid-safe. Files are streamed (256 KB reads), not
  read into memory. `parse_range` ports `parseRange` and its test, plus every branch.
- Client: `Client::download_file` resumes from what is already on disk (`Range: bytes=<have>-`,
  appends on 206, rewrites on 200, treats 416 with the same size as done and a bigger local
  file as a restart) with a progress callback; `lootden download <id> <index> [--out]`.
  `tests/download.rs` runs it against the server on a real socket.

Done in milestone 2 (sign-in):

- **Every `/api/` route needs sign-in now**, except the TS public list (`/api/health`,
  `/api/auth/*`, `/api/avatars/*`, the game-night calendar feed, the Steam sign-in callback).
  `http.rs` ports app.ts's onRequest hook as axum middleware: `Authorization: Bearer` or
  `?token=` (personal `gmt_` tokens and the `LOOTDEN_API_TOKEN` service token), else the
  `gm_session` cookie, else forward-auth headers from `LOOTDEN_TRUSTED_PROXIES`. Paths are
  %-decoded before the check. Every answer gets the TS security headers; HTML pages of the web UI
  get its Content-Security-Policy. Extractors: `Principal`, `Admin` (403 "Admins only"),
  `Person` (400 for the service token), `Client` (address, headers), `Body` (JSON that may be
  missing, read like `String(x ?? "")`).
- **Locked down**: `PATCH /api/games/{id}`, `PUT /api/games/{id}/package` and
  `POST /api/library/rescan` are admin-only. **Kid profiles** only see kid-safe games in
  `/api/games`, `/api/genres`, `/api/platforms`, and get 404 for any other game's detail and
  art (`AppState::visible_game`, the TS `visibleGame`; use it for the file route too).
- `auth.rs`: scrypt hashes in the TS format (`scrypt$16384$8$1$salt$hash`, checked against a
  hash made by Node), sessions (sha256 of the token in `sessions`, 30 days), API tokens,
  the service token, forward-auth (TinyAuth linking by username or email, Google-style
  `alex_gmail.com` names, `name-2` for taken names, admin group), Fastify's `req.ip` through
  trusted proxies, the login limiter (10 failures per address+name in 15 minutes, counted
  before the slow check) and pairing codes. Hashing runs on a blocking thread outside the
  database lock (`AppState::cpu`, `AppState::create_user`).
- `mfa.rs`: TOTP (RFC 6238 vectors), recovery codes, two-step tickets, and the vault
  (AES-256-GCM, key from `LOOTDEN_SECRET_KEY` or `<data>/secret.key`, the same file and format
  as the TS server; checked against a value Node encrypted).
- `users.rs` (users/repo.ts), `avatars.rs` (the raccoon SVGs, byte-for-byte the TS ones:
  `tests/fixtures/avatars.tsv` was rendered by the TS code), `lootden-shared::raccoon`
  (builder parts, seeds, unlock levels), shared types `User`, `Role`, `AuthProviders`,
  `ApiTokenInfo`, `SsoLinkStatus`, `UserGameState`.
- Routes: auth.ts (providers, setup, login with client tokens and the `--code` path, login/mfa,
  me/security TOTP and recovery, passkey delete, admin MFA reset, pair, pair/redeem, logout) and
  users.ts (avatars, me, password change signing other browsers out, TinyAuth link, tokens,
  activity, my games, admin user list/create/update/delete with "Keep at least one admin").
  `LOOTDEN_ADMIN_USERNAME`/`_PASSWORD` make the first admin at start, as in TS.
- Client and CLI: `Client::with_token` (bearer header; image URLs get `?token=`),
  `Client::login`, `lootden login <user> --password ... [--code]` prints a token, `--token` /
  `LOOTDEN_TOKEN` on every command, `lootden me`. The desktop app reads `LOOTDEN_TOKEN` (no
  sign-in screen yet); the web UI relies on the browser's session cookie.
- Tests: `tests/auth.rs` (18) ports server.test.ts "accounts and auth", security.test.ts (auth
  parts), mfa.test.ts (TOTP half) and the pairing tests; `tests/api.rs` now signs in with the
  service token as the TS tests do.

Not ported in milestone 2 (pick up later):

- **Passkeys** (WebAuthn: `/api/auth/passkey*`, adding one under Profile) and **OIDC**
  (`/api/auth/oidc/*`). Accounts with a passkey still get the two-step ticket and can finish
  with a recovery code or authenticator code; `providers` says OIDC is off.
- The desktop browser policy (`/api/me/browser`, `/api/users/{id}/browser`), profile merge,
  the Yamtrack export, and the family side of `/api/me/activity` (play sessions, limits,
  "installed" alerts).
- Family levels: built raccoon avatars with parts past level 1 are refused for now
  (`user_routes::family_level` returns 1) until achievements are ported.
- The web and desktop UIs have no sign-in screen yet (Phase 2): the desktop needs
  `LOOTDEN_TOKEN`; the web UI works once a session cookie exists.

Done in milestone 1:

- `lootden-shared`: `GameSummary` / `GameDetail` now have the TS shape (layout, sizeBytes,
  fileCount, packed, needsSetup, kind, version, fromVersion, baseGameId, kindReason,
  latestVersion, storeVersion, together; detail: files, metadata, overrides, savePath, addons,
  baseGame, packageOverrides). Ports of the TS shared helpers: `archives.rs` (archive kinds,
  split sets, `setup_kind_of`, `safe_folder_name`), `packages.rs` (`package_info`,
  `version_from_name/files`, `compare_version`, `content_hint`), `platforms.rs` (folder aliases,
  `rom_title`, arcade profiles), play-together tags. Regexes use `fancy-regex` (lookbehind).
- `lootden-server`: `scanner.rs` (port of catalog/scanner.ts: ids = sha1(source)[..12], same
  titles, Emulation/Android/Updates/DLC folders, JS-style ISO dates), `titles.rs` (cleanTitle,
  titleSimilarity, kid-safe ratings), `library.rs` (port of catalog/library.ts: package verdicts
  by name/folder/size/content, base-game matching, latest versions, store versions, overrides,
  views cached per scan + `total_changes()`), `images.rs` (cover/background: uploads and the TS
  cache files from `<data>/covers|backgrounds`, else a 307 redirect to the source URL),
  `disk.rs`. Routes: `GET /api/games` (all TS filters and sorts), `GET/PATCH /api/games/{id}`,
  `PUT /api/games/{id}/package`, `GET /api/games/{id}/cover|background`, `GET /api/genres`,
  `GET /api/platforms`, `GET /api/library/stats`, `POST /api/library/rescan`. Rescans: at start,
  every `LOOTDEN_SCAN_INTERVAL_MINUTES` (30), and within ~15 s of a change in the folder's top two
  levels (`LOOTDEN_WATCH`, polling instead of a file watcher, so network shares work).
- `--demo` now makes stand-in game folders in an **empty** games folder and gives them metadata
  after the first scan (the games now come from the scanner, not database rows).
- Tests: `tests/api.rs` ports server.test.ts (scanner, catalog list/search/sort/filter/overrides)
  and packages.test.ts (versions, update/DLC matching, admin package fixes); unit tests in each
  module.
- The UI reads description and age ratings from `detail.metadata` now; the desktop app was rebuilt
  and checked against the new server (library, game page, keys all work).

Left out of milestone 1 (pick up later):

- Not ported from library.ts: archive peeking with 7-Zip (installers inside archives;
  `archive_peeks` table), `replaceGame`, `refreshPlan`, `retire`, `deleteGame`, `setSavePath`.
- Images are not downloaded and cached by the server (TS `metadata.imageFile`); uncached art
  redirects to its source.
- Sorting follows ICU `localeCompare` through `collate::locale_compare` (ICU4X root collation,
  any script; since milestone 12).

## Feature: move installed games between drives (branch `move-installs`, 2026-12-20)

New in Rust (the TS app has no move; the owner asked for it on 2026-12-20). Done:

- `engine::mover::move_game(dir, dest_root, MoveOptions)`: moves an install into `dest_root`,
  keeping its folder name. Same drive: a rename. Across drives (EXDEV / ERROR_NOT_SAME_DEVICE):
  the folder is first renamed aside to `.lootden-moving-<name>` on its own drive (fails while the
  game runs on Windows, giving "is in use; close the game..."), copied with progress and
  modified times kept (Verify and the exe-changed check rely on them) into
  `<dest_root>/.lootden-moving-<name>`, renamed into place, and only then is the old copy deleted.
  A failure or cancel (`Signal`, checked between files) removes the half copy and puts the old
  folder back. Free space is checked before copying. Refuses folders without a manifest, a taken
  target, the same folder, and moving into itself. Absolute `installedDir` / `executable` in the
  manifest that point inside the old folder are rewritten; everything else in the folder
  (`.lootden-files.json`, `.lootden-backup`) is relative already.
- `ClientConfig.library_dirs` (`libraryDirs` in config.json, like the TS desktop setting) and
  `ClientConfig::search_dirs()` = installDir + libraryDirs + each drive's existing `Games`
  folder (TS desktop `searchDirs`). `add_library_dir` remembers a destination. The CLI's
  `installed`, `verify`, `play`, `uninstall` now search all of them.
- CLI: `lootden move <game> --to D:\Games` (progress line, remembers the folder, reports to the server).
- `Activity.moved` (new optional JSON field `moved: true` on `POST /api/me/activity` with
  `event: "installed"`): the Rust server only updates `install_path` (keeps `installed_at`, no
  "was installed on" alert); the TS server ignores the field and records a fresh install.
- Tests: 6 in `engine::mover`, 1 in `engine::config`, and the move case in
  `tests/auth.rs` (tracks_installs_and_playtime...). Checked by hand across filesystems
  (/tmp to /dev/shm) with the CLI.

Next: when the desktop app gets installed-game pages (Phase 4), add a **Move** button beside
Uninstall on the game page: pick a drive from `engine::drives::list_drives()` (show free space,
default folder `<drive>\Games`), run `move_game` with a progress bar and a Cancel that aborts
the `Signal`, then `add_library_dir` the desktop's own settings equivalent and report with
`moved: true`.

## Workstream: Phase 3 client engine (branch `phase-3-client`, ai-base)

Owns `crates/lootden-client` (the `engine` module, native only; the API client part stays
wasm-friendly) and `crates/lootden-cli`. Ported from the TS `packages/client/src` at 5957aa6.

Milestone 1 (2026-12-20): install, verify, repair, uninstall.

- `engine/` modules, each a port of the TS file of the same name: `config` (the TS
  `config.json` in `%APPDATA%\lootden` or the legacy `game-manager` folder, same keys, so the
  TS and Rust CLIs share it; `LOOTDEN_*`/`GM_*` overrides), `throttle` (shared speed limit,
  download window), `queue` (download queue: order, move, pause/resume, cancel, max at once,
  overnight window; jobs get a `Signal` and are re-run after `Abort::Hold`), `downloader`
  (`.part` files resumed with `Range`, 416 restarts, size check), `extractor` (7-Zip found as TS
  does; `-pgm-no-password`), `installer` (`pick_game`, unsafe-path check, free space, unpack
  split sets once, delete volumes, hoist a lone wrapper folder with locked-file retries,
  manifest `.lootden.json`, install report to `POST /api/me/activity`), `installed` (list by
  manifest incl. legacy `.game-manager.json`, setup/version backfill, exe stamp, find copies
  and relink by source/title, adopt a folder, uninstall only folders with a manifest, with
  progress), `verify` (`.lootden-files.json` with head/tail SHA-1 samples, settings files only
  checked to exist, repair by re-download or unpack-to-one-side), `exeversion` (PE version
  resource), `rate` (speed/ETA/status line), `activity` (background job board), `drives`.
  `effective_version` was added to `lootden-shared::packages`.
- `Signal`/`Abort` replace the TS `AbortSignal`; `engine::Error` keeps the TS messages.
- CLI (`lootden`): `health`, `login` (now also saves the token to the config file), `whoami`
  (`me`), `list` (`games`), `info` (`game`), `download`, `install [--dest] [--keep-archives]`,
  `installed`, `verify [--repair]`, `uninstall`, `drives`, `config [show|path|set]`. Server
  and token come from the config file, then env, then `--server`/`--token`.
- Tests: unit tests per module (queue, speed limit and window, rate, config, copies, legacy
  manifests, uninstall progress, exe version) and `crates/lootden-client/tests/install.rs`
  against the Rust server on a socket (install.test.ts, verify/repair from
  downloads-control.test.ts, copies.test.ts's zipped installer). The 7-Zip tests skip when
  7-Zip is missing.
- Checked by hand on ai-base: `lootden-server --demo` on port 8097, then `lootden list`,
  `info`, `install`, `installed`, `verify`, `uninstall`, `drives`, `config`.
- Not yet: PS3 licence download after install (emulation workstream), `stats`/`rescan` CLI
  commands (Phase 2 is adding `library_stats`; reuse it).

Milestone 2 (2026-12-20): play and saves.

- `lootden-shared::launch` ports shared/launch.ts (launch steps, actions, profiles, checks,
  `split_args`, the same JSON). `engine::launcher` (find the exe as TS scores it, remember it,
  list processes: PowerShell `Get-Process` on Windows, `/proc` elsewhere; `processes_in`;
  `launch_and_track`: Wine/Proton runner hook off Windows, keeps timing while anything runs
  from the game's folders, a `Signal` closes it all), `engine::launchactions` (run steps,
  wait, close by name, track an action with a grace period for slow launchers, suspend and
  resume processes), `engine::saves` (expand `%VARS%`, `{game}`, `~` and `*`; zip and upload,
  download and restore keeping the old folder; save slots for people sharing one Windows
  account). Paths in launch steps are handled as text for the target system (`Os`), so the
  TS tests with Linux paths run on Windows too.
- CLI: `play [--exe] [--dir]` (reports play time), `saves`, `backup`, `restore [--id]`.
- Checked on ai-base against `lootden-server --demo`: login, install Celeste, `play --exe
  play.cmd` (a stand-in program; demo games are 4-byte placeholders), verify, `GET
  /api/me/games` shows the install and 5 s of play time, uninstall.
- `tests/saves.rs` ports saves.test.ts's backup and restore against the server's save routes
  (on main since workstream C); play time limits landed later in this milestone (below).
  Emulated games (`play` refuses them) come with emulation.

Milestone 3, part 1 (2026-12-20): updates, DLC and installers.

- `engine::updates` (apply over the game with a backup and `changes.json` written as it goes,
  skip wrapper folders that aren't in the game, unpack updates that are still only archives,
  run setup programs and lone patchers through a caller's `run_installer`, record the version,
  undo the latest), `engine::prepare` (find the setup program incl. autorun.inf, Inno/NSIS
  silent arguments, `run_local_setup` with ISO mount on Windows, `zip_folder` with progress and
  `parse_seven_zip_progress`). Uploading a prepared game (`prepareGame`, `uploadInstalledFolder`)
  waits for the server's `/api/games/:id/prepared` routes, which no workstream owns yet.
- CLI: `updates [game]`, `apply <update> [--force]`, `undo-update <update>`.
- Tests: `tests/updates.rs` ports updates.test.ts (both tests), prepare/progress unit tests.

Milestone 3, part 2: peer copy. `engine::peer` ports peer.ts: `PeerShare` (an axum server on
port 47631 that shares installed games' recorded files with a server-signed ticket, ranges,
the PC's speed limit), `check_ticket` (HMAC-SHA256, base64url, game and expiry),
`install_from_peer` (copies, then `finish_install`; no half copy left when the PC can't be
reached), `peer_source` (`POST /api/games/:id/peer-source`), `lan_addresses`. `tests/peer.rs`
ports peer.test.ts against the server's `POST /api/me/presence` (the PC's key) and
`POST /api/games/:id/peer-source`, now on main.

DLC found outside LootDen: `engine::dlc` (GOG `goggame-*.info` files, `local_dlc`, `dlc_report`,
`dlc_files`, `dlc_to_add`) and `lootden-shared::dlc` (`package_names_dlc`). Uploading a PC's
DLC (`shareDlc`) waits for the server's share-dlc and prepared-upload routes.

Play time limits: `engine::playtime` ports playtime.ts (`offline_allowance`, the `PlayWatch`
state machine with warnings at 10/5/1 min, time's up, hard stop after a minute's grace, bonus
time resetting the heads-ups; `watch_play_time` runs it on a 20 s timer and asks the server
every 2 min) on `lootden-shared::family`, with family.test.ts's watcher tests. `lootden play`
refuses when today's time is gone and closes the game at a hard stop. Checked on ai-base: a
user with a 1-minute limit got the warning, time's up, the game closed after ~2 min, and the
next `play` was refused with the server's reason.

Next: prepared uploads and DLC
sharing once the server has their routes; then the desktop app's pages for downloads, updates,
verify and launch options (Phase 4, with the UI crates).

## Owner decisions

- **UI**: Dioxus for web and desktop (plan doc). Desktop stays on the native renderer (Blitz)
  after the GPU test; revisit only if the conditions below fail.
- **TS app feature freeze (2026-12-19)**: the TypeScript app gets **bug fixes only** while the
  rewrite catches up; no new features go there, so [PARITY.md](PARITY.md) is a fixed target.
  New features resume once the Rust version reaches parity (PARITY.md complete).

## What Phase 0 built

- **Workspace** with six crates (see CLAUDE.md for the layout).
- **Server** (`lootden-server`): opens the existing data folder's `lootden.db` (or `game-manager.db`),
  runs the TS server's 49 migrations (copied verbatim to `migrations/0001.sql`..`0049.sql`, counted by
  `PRAGMA user_version`), and serves:
  - `GET /api/health`: `{status, version, apiVersion: 1, schemaVersion}` (TS has the first three)
  - `GET /api/games`: library games from `games` + `metadata`, by title
  - `GET /api/games/{id}`: one game with description, background, screenshots, age ratings
  - optional static web UI from `LOOTDEN_WEB_DIR`; `--demo` seeds 9 sample games into an empty library
- **Game JSON is a subset of the TS `GameSummary`**: id, title, source, platform, addedAt, coverUrl,
  genres, releaseYear, rating, controllerSupport, kidSafe. The TS server works out the rest
  (layout, sizeBytes, fileCount, packed, needsSetup, kind, versions, together...) by scanning the
  games folder; those come with the scanner in Phase 1. kidSafe is only the admin override for now
  (TS also derives it from age ratings). Uploaded art (`upload:...`) points at `/api/games/{id}/cover`,
  which is not served yet.
- **Client** (`lootden-client`, reqwest, native and wasm) and **CLI** (`lootden health | games | game <id>`).
- **UI spike** (`lootden-ui`): library grid and game page in Dioxus 0.7.10, using the TS web app's
  `styles.css` and `fx.css` verbatim (default Wavelength theme) plus `spike.css`. Navigation is a
  `Nav` signal (route + selected card), driven by mouse, arrow keys/Enter/Esc, or a controller.
- **Desktop** (`lootden-desktop`): the same UI on `dioxus-native` 0.7.10 (Blitz), gilrs for controllers.
- **Dockerfile** (rust:1-bookworm build, distroless/cc nonroot runtime, healthcheck via the CLI),
  **CI** (fmt; clippy + tests on Ubuntu and Windows; wasm clippy; Docker build), README, MIT LICENSE.
- Tests: 14 (config, games mapping, API: migrations, health, list, detail, 404s; shared JSON casing; client URLs).

## Dioxus native renderer: findings

Tested on ai-base (Windows 11 over RDP/Parsec: **no GPU**, so wgpu fell back to software rendering),
release build, 9 demo games with Steam cover art. Screenshots in [phase-0/](phase-0/).

| | Web (Dioxus → wasm, Chromium) | Native (Blitz) |
| --- | --- | --- |
| Library grid, covers, card text | Right | Right: grid `auto-fill`, `aspect-ratio`, rounded covers, gradients, radial page background, pill nav, borders, box-shadow glow all match closely |
| Game page | Right | Mostly right, but the blurred background (`.detail-bg`: `position: fixed`, `inset: 0`, `background-size: cover`, `filter: blur()`, `opacity`, `z-index: -1`) draws unblurred, tiled, at full strength, in the right half of the window **on top of** the content |
| Other CSS | – | Top bar is inset with rounded ends instead of full width (sticky + `backdrop-filter`/`color-mix()` suspected); thin stray horizontal lines under "9 games" and under each card's meta line |
| Mouse | Clicks and hover work | Clicks work (open a game, back link). `onmouseenter` did not move the selection |
| Keyboard | Arrows/Enter/Esc work (columns worked out from `onresize`) | **No key events reached the handler** on the root `div` (`tabindex: 0`, `autofocus`, `dioxus-native` "autofocus" feature on). Likely Blitz only sends keys to a focused element and does not focus a tabindex `div` by click or autofocus. Not yet investigated further |
| Controller | Not wired on web (TS uses the Gamepad API) | gilrs bridge written and compiles; **not tested: no controller on ai-base**. It bypasses DOM focus (calls `Nav::press` directly), so it should not hit the keyboard problem |
| Speed | Instant | First paint 10–25 s and ~40 s of CPU at start; each click several seconds of CPU before the new page shows. Idle CPU 0. This is with software rendering and the full 127 KB stylesheet; it must be re-measured on a PC with a GPU before drawing conclusions |
| Memory / size | – | ~300 MB working set; release exe 25 MB |
| Build | Needs `dx` (dioxus-cli 0.7.x) | Needs Python 3 at build time (stylo); 12.5 min cold release build |

### GPU test (Underwood-51, 2026-12-19)

Windows 11, NVIDIA GeForce RTX 4070 SUPER (wgpu ran on it: `nvidia-smi` lists
`lootden-desktop.exe` as a C+G process), 3440×1440 screen, release build, `lootden-server --demo`
on the same PC, window 1400×900. Measured with [scripts/measure-desktop.ps1](../scripts/measure-desktop.ps1)
(starts the app, then times screen changes after synthetic clicks and key presses; resolution
about ±30 ms), three runs. Screenshots: [phase-0/native-gpu-library.png](phase-0/native-gpu-library.png),
[native-gpu-game.png](phase-0/native-gpu-game.png), [native-gpu-keyboard-selection.png](phase-0/native-gpu-keyboard-selection.png).

| Check | Target | Result | |
| --- | --- | --- | --- |
| First screen | ~1 s | Window shows at ~1.5 s, library drawn at ~1.8 s, covers loaded at ~2.1 s | **Miss** |
| Click (open a game, back) | ~100 ms | 20–55 ms to the next frame; game page complete in 130–180 ms | Pass |
| Keys (arrows, Enter, Esc) | work, ~100 ms | Work after the fix below; 20–120 ms | Pass |
| Game page | blurred background, full-width top bar, no stray lines | Top bar full width and art behind the text after desktop-only CSS fixes; no blur or soft fade; thin stray lines remain | Partial |
| Controller d-pad | moves selection | Owner tested the Xbox Wireless Controller (Bluetooth): works. Down/Up went diagonally when the window wasn't full screen (wrong column count); fixed, see below | Pass |
| Memory | – | ~260 MB working set, ~490 MB private | |
| CPU | – | ~2.2 s CPU to start and do the test run; 0 ms over 10 s idle | |

Compared with ai-base (software rendering): clicks went from several seconds to ~40 ms and start
from 10–25 s to ~1.8 s, so the GPU was the main cost there.

What was fixed, on `phase-0`:

- **Keyboard** (`crates/lootden-ui/src/lib.rs`): root cause found in Blitz 0.2.4. Blitz sends key
  events only to the focused element, or to `<html>` when nothing is focused (where no Dioxus
  handler sits). It decides whether an element can take focus once, when the element is created
  (`ElementData::new` → `flush_is_focussable`), and dioxus-native creates elements *before*
  setting their attributes, so `tabindex` never makes a `div` focusable and `autofocus` on it
  does nothing. Default-focusable tags (`button`, `input`...) do work. Also, every click on
  anything but a form control clears focus. Fix: a hidden `<button class="focus-sink" autofocus>`
  inside the root `div`; its key events bubble up to the root's `onkeydown`. The root's `onclick`
  bumps a counter that is the button's `key`, so after each click a new button is mounted and
  autofocused. On the web it is harmless.
- **Up/Down column count** (`lootden-ui` `grid_columns_for_window`, `Nav::set_window_width`;
  `lootden-desktop` `WindowWidth`): Up/Down move by the grid's column count, which the web app
  gets from `onresize`. dioxus-native doesn't send `onresize` (unimplemented, "requires support
  in blitz"), so the desktop stayed at the default 6 columns and Down landed diagonally at most
  window sizes. The desktop now draws an invisible full-width 1px `<canvas>` with a custom paint
  source; Blitz passes it the canvas size every frame it paints (resizes included), and the
  column count is worked out from the window width with styles.css's numbers (main padding,
  1600px max width, 160px cards, 0.6rem gap). Unit-tested; checked at 800 px (4 columns),
  1400 px (7) and after resizing from one to the other, with keys. If styles.css changes the
  grid or `main`, update `grid_columns_for_window`.
- **Top bar inset** (`crates/lootden-desktop/assets/native.css`): dioxus-native mounts the app
  in `<main id="main">` (web: `<div id="main">`), so styles.css's `main { padding; max-width }`
  wrapped the whole app. `#main { padding: 0; max-width: none }` fixes it.
- **Game page art** (same file): fx.css places the art with `left: 50%` +
  `transform: translateX(-50%)`, darkens it with `filter` and fades it with `mask-image`; Blitz
  applies none of those. native.css places it with `left: calc(50% - 50vw)`, darkens it with an
  inset `box-shadow`, and puts the content above it. Desktop-only, loaded as a `<style>` element
  in the desktop crate's `App`.

Blitz 0.2 CSS found unsupported or different so far (write desktop CSS to avoid these):
`filter` (blur, brightness), `mask-image`, `transform` on positioned layers (translate),
`position: fixed` + `z-index: -1` backgrounds, `::after` on the art layer did not paint, `top`
offsets on that layer land lower than in a browser, `onmouseenter` does not fire, and `onresize`
is never sent (nor `onmounted` data); `type="password"` is drawn in the clear, forms send no
`submit` event, and inline SVG doesn't see the page's CSS variables. `document::Style` sheets go to `<head>` later than a `<style>` in the body, so
cascade order differs from the browser (use specificity, e.g. `#main ...`, to win).

### Recommendation (before the GPU test)

Keep **Dioxus for the web UI**: it works well with the existing CSS unchanged, so the 50 themes
carry over. Do **not** commit the desktop app to the native renderer yet. Before Phase 2:

1. Run `target/release/lootden-desktop.exe` on a PC with a GPU (the household gaming PC) with a
   controller plugged in; check startup time, click latency, and that the d-pad moves the selection.
   Gate: first paint under ~1 s, interactions under ~100 ms, controller works.
2. Get keyboard input working (try a focused element under the pointer, `onmounted` + `set_focus`,
   or handle keys at the window level in a small Blitz/winit hook); check whether dioxus 0.8 (alpha
   now) fixes it.
3. If the gate passes, write Phase 2 CSS to the subset Blitz draws (no `filter`, `backdrop-filter`,
   fixed or negative z-index backgrounds; an `img` layer for backgrounds) and keep a short list of
   unsupported CSS in this file. If it fails, the fallback from the plan is Leptos (web) + Slint or
   iced (desktop), at the cost of writing the UI twice.

## Known problems

- Desktop start: profiled in Phase 4 step 1 (see that section): first frame ~0.72 s, Home with
  covers ~1.8 s. Most of what is left is Vulkan instance and device creation.
- Desktop game page: no blur and no soft fade at the bottom of the art; the art layer and
  `.detail::before` end in hard edges. Thin stray horizontal lines under "9 games", under each
  card's meta line and near the bottom of the page are still there (cause not found).
- Desktop: hovering a card does not move the selection (`onmouseenter` never fires in Blitz).
- Desktop grid navigation copies the grid's CSS numbers into Rust (`grid_columns_for_window`);
  Phase 2's spatial navigation should use real card positions once Blitz exposes layout
  (`onmounted`/`onresize` are unimplemented in dioxus-native 0.7).

- Sign-in has no passkeys or OIDC yet (see milestone 2); people who use only those need a
  password or recovery code. Still run on a copy of /data only.
- One SQLite connection behind a mutex; fine for reads, needs a pool or writer thread in Phase 1.
- The game JSON is a subset (see above); Android/Playnite would break against it today.
- `dx serve` first load in a hidden/background browser tab can look stuck on "Loading…" until the
  tab is visible; that is the browser throttling the tab, not the app.
- Release builds for Windows/Linux and a published Docker image are not set up yet (ROADMAP, Phase 0 leftover).

## Next steps (in order)

0. (Done 2026-12-20: the native sign-in checks under milestone 5.) On ai-base: port the
   file-host Download Manager and the store version check (`/api/games/:id/version`, then drop
   its `KNOWN` entry); then the rest of PARITY.md. Rerun the real-data comparison (milestone 12)
   after each ported area and add its routes to the script's lists. A copy of (part of) the real
   games folder would also cover file contents, sizes and downloads.
1. Profile desktop start (aim ~1 s): time wgpu device creation vs. stylesheet parse vs. first
   layout (`tracing` feature on dioxus-native), and try loading only the CSS the desktop uses.
2. Phase 2 desktop CSS: write to the subset Blitz draws (list above), keep desktop-only fixes in
   `crates/lootden-desktop/assets/native.css`, and track down the stray lines. Consider a
   pre-blurred background image from the server for the game page.
3. Phase 1 starts with the catalogue: port `packages/server/src/catalog` and its tests (library
   scan, game ids, layouts, packed games, updates/DLC) so `GET /api/games` returns the full
   `GameSummary` identical to TS; then auth (`routes/auth.ts`, sessions, API tokens).
4. Parity harness: done (scripts/compare-servers.mjs); add routes to its lists as they are ported.

## Environment notes (Underwood-51, household gaming PC)

- Repo at `C:\code\lootden-rust`. Rust stable 1.100 (rustup, winget), Visual Studio 2022 Build
  Tools (C++ workload), Python 3.10 (already installed; found as `python`, so `PYTHON3` need not
  be set). Release build of server + desktop: ~4.5 min cold, ~1 min after a desktop-only change.
- No `wasm32` target or dioxus-cli here; use ai-base for the web build.
- Disk: C: has ~55 GB free. A full `cargo test --workspace` debug build with debug info grew `target\debug` to ~53 GB and filled it twice; run it with `CARGO_PROFILE_DEV_DEBUG=0` and `CARGO_INCREMENTAL=0` (~9 GB).
- Close every `lootden-desktop.exe` before rebuilding (Windows locks the running exe), and
  before `scripts/measure-desktop.ps1` (it finds the window of the process it starts).

## Environment notes (ai-base)

- Repo at `C:\Code\lootden-rust`; the TS app is checked out at `C:\Code\lootden` (on another branch
  with local changes: read it via `git show origin/main:<path>`, never modify it).
- Rust stable 1.99 (rustup), `wasm32-unknown-unknown` target, dioxus-cli 0.7.10 in `~/.cargo/bin`.
- Python 3.13 installed per user (winget, 2026-12-19) for the stylo build; set `PYTHON3` if a shell
  can't find it.
- Node 24 is installed: TS modules that only need the shared package can be run directly for
  reference output with `node --experimental-strip-types` (how `tests/fixtures/avatars.tsv`
  and the scrypt/vault test values were made), without installing the TS app's packages.
