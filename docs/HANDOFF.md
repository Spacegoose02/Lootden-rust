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

## Phase 1 in progress (branch `phase-1`, stopped 2026-12-19 on Underwood-51)

Phase 1 moved to ai-base (it needs no GPU). Work stopped at the **end of milestone 1 (library
scanner)**; milestones 2 (sign-in), 3 (file downloads) and 4 (settings) are not started.
`cargo fmt`, `cargo clippy --workspace --all-targets -D warnings` and `cargo test --workspace` all
pass (the wasm check was not run: no wasm target on Underwood-51). The TS app was read from a clone
of Spacegoose02/lootden `main` at 5957aa6.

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

Half-done or left out (pick up here):

- **No auth yet**: every route is open, including `PATCH /api/games/{id}`, `PUT .../package`
  and `POST /api/library/rescan`, which must become admin-only, and `GET /api/games` must hide
  non-kid-safe games from kid profiles (`kidOnly` in routes/games.ts). That is milestone 2.
- Not ported from library.ts: archive peeking with 7-Zip (installers inside archives;
  `archive_peeks` table), `replaceGame`, `refreshPlan`, `retire`, `deleteGame`, `setSavePath`.
- Images are not downloaded and cached by the server (TS `metadata.imageFile`); uncached art
  redirects to its source.
- Sorting uses lowercase comparison, not ICU `localeCompare`; file order inside a game (and so
  file indexes) can differ from the TS server for names with punctuation or accents. Check in
  the side-by-side comparison.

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
is never sent (nor `onmounted` data). `document::Style` sheets go to `<head>` later than a `<style>` in the body, so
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

- Desktop start is ~1.8 s against a ~1 s target. Not profiled yet: the window itself takes ~1.5 s
  to appear (wgpu device setup and parsing the full 127 KB stylesheet are the suspects).
- Desktop game page: no blur and no soft fade at the bottom of the art; the art layer and
  `.detail::before` end in hard edges. Thin stray horizontal lines under "9 games", under each
  card's meta line and near the bottom of the page are still there (cause not found).
- Desktop: hovering a card does not move the selection (`onmouseenter` never fires in Blitz).
- Desktop grid navigation copies the grid's CSS numbers into Rust (`grid_columns_for_window`);
  Phase 2's spatial navigation should use real card positions once Blitz exposes layout
  (`onmounted`/`onresize` are unimplemented in dioxus-native 0.7).

- No auth: the server serves the library to anyone who can reach it. Run on a copy of /data only.
- One SQLite connection behind a mutex; fine for reads, needs a pool or writer thread in Phase 1.
- The game JSON is a subset (see above); Android/Playnite would break against it today.
- `dx serve` first load in a hidden/background browser tab can look stuck on "Loading…" until the
  tab is visible; that is the browser throttling the tab, not the app.
- Release builds for Windows/Linux and a published Docker image are not set up yet (ROADMAP, Phase 0 leftover).

## Next steps (in order)

0. Phase 1, on ai-base: milestone 2 sign-in (first-run admin setup, sessions/cookies `gm_session`,
   API tokens, users and kid profiles, same password hashing as packages/server/src/auth; then
   gate the routes above), milestone 3 file downloads (`GET /api/games/{id}/files/{index}` with
   ranges, port `parseRange` and its test), milestone 4 settings. See "Phase 1 in progress".
1. Profile desktop start (aim ~1 s): time wgpu device creation vs. stylesheet parse vs. first
   layout (`tracing` feature on dioxus-native), and try loading only the CSS the desktop uses.
2. Phase 2 desktop CSS: write to the subset Blitz draws (list above), keep desktop-only fixes in
   `crates/lootden-desktop/assets/native.css`, and track down the stray lines. Consider a
   pre-blurred background image from the server for the game page.
3. Phase 1 starts with the catalogue: port `packages/server/src/catalog` and its tests (library
   scan, game ids, layouts, packed games, updates/DLC) so `GET /api/games` returns the full
   `GameSummary` identical to TS; then auth (`routes/auth.ts`, sessions, API tokens).
4. Add a parity harness: run the TS and Rust servers on the same copy of /data and diff the JSON
   of each ported route.

## Environment notes (Underwood-51, household gaming PC)

- Repo at `C:\code\lootden-rust`. Rust stable 1.100 (rustup, winget), Visual Studio 2022 Build
  Tools (C++ workload), Python 3.10 (already installed; found as `python`, so `PYTHON3` need not
  be set). Release build of server + desktop: ~4.5 min cold, ~1 min after a desktop-only change.
- No `wasm32` target or dioxus-cli here; use ai-base for the web build.
- Close every `lootden-desktop.exe` before rebuilding (Windows locks the running exe), and
  before `scripts/measure-desktop.ps1` (it finds the window of the process it starts).

## Environment notes (ai-base)

- Repo at `C:\Code\lootden-rust`; the TS app is checked out at `C:\Code\lootden` (on another branch
  with local changes: read it via `git show origin/main:<path>`, never modify it).
- Rust stable 1.99 (rustup), `wasm32-unknown-unknown` target, dioxus-cli 0.7.10 in `~/.cargo/bin`.
- Python 3.13 installed per user (winget, 2026-12-19) for the stylo build; set `PYTHON3` if a shell
  can't find it.
