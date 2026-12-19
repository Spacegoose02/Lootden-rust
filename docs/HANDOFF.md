# Handoff

Read this first, then [ROADMAP.md](ROADMAP.md) and [PARITY.md](PARITY.md). Update all three when you finish.

## Status (2026-12-19, end of Phase 0)

Phase 0 is done on branch `phase-0` (not merged; no PR). The workspace builds on Windows,
`cargo test --workspace` passes, clippy is clean with `-D warnings`, and the web UI also builds for
wasm32. The TypeScript app is still the product; nothing here is ready for users.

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

### Recommendation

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

- No auth: the server serves the library to anyone who can reach it. Run on a copy of /data only.
- One SQLite connection behind a mutex; fine for reads, needs a pool or writer thread in Phase 1.
- The game JSON is a subset (see above); Android/Playnite would break against it today.
- `dx serve` first load in a hidden/background browser tab can look stuck on "Loading…" until the
  tab is visible; that is the browser throttling the tab, not the app.
- Release builds for Windows/Linux and a published Docker image are not set up yet (ROADMAP, Phase 0 leftover).
- CI has not run yet; the first push of `phase-0` triggers it. The Linux apt package list for the
  desktop crate is a best guess.

## Next steps (in order)

1. Check the first CI run of `phase-0` and fix anything Linux-specific.
2. Owner: run the native desktop test on a GPU PC with a controller (step 1 of the recommendation)
   and decide the desktop UI approach. Record the result here.
3. Owner: decide whether new features freeze in the TS app.
4. Phase 1 starts with the catalogue: port `packages/server/src/catalog` and its tests (library
   scan, game ids, layouts, packed games, updates/DLC) so `GET /api/games` returns the full
   `GameSummary` identical to TS; then auth (`routes/auth.ts`, sessions, API tokens).
5. Add a parity harness: run the TS and Rust servers on the same copy of /data and diff the JSON
   of each ported route.

## Environment notes (ai-base)

- Repo at `C:\Code\lootden-rust`; the TS app is checked out at `C:\Code\lootden` (on another branch
  with local changes: read it via `git show origin/main:<path>`, never modify it).
- Rust stable 1.99 (rustup), `wasm32-unknown-unknown` target, dioxus-cli 0.7.10 in `~/.cargo/bin`.
- Python 3.13 installed per user (winget, 2026-12-19) for the stylo build; set `PYTHON3` if a shell
  can't find it.
