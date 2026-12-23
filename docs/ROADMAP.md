# Roadmap

From the plan doc, "LootDen full Rust rewrite plan" (https://claude.ai/artifact/4H6nzynGrFyJcfRXqqSn3Y).
Estimates there are guesses from code size: core usable in 4 to 5 months, full parity in 6 to 9.

Tick items as they land, and keep [PARITY.md](PARITY.md) in step. Feature-level tracking lives there;
this file tracks phases.

## Phase 0. Setup (1 to 2 weeks)

- [x] New repository (Spacegoose02/Lootden-rust) and Cargo workspace with the six crates
- [x] Server reads the existing SQLite database (all 49 TS migrations mirrored) and serves `/api/health`, `/api/games`, `/api/games/{id}`
- [x] Same environment variables as the TS server (`LOOTDEN_*`, legacy `GM_*`)
- [x] `lootden` CLI on `lootden-client` (health, games, game)
- [x] CI: fmt, clippy, tests on Windows and Linux, wasm check, Docker build
- [x] Dockerfile: multi-stage, distroless runtime
- [x] UI spike: library grid and game page in Dioxus, web (wasm) and native desktop, with the web app's styles.css
- [x] Verdict on the Dioxus native renderer (docs/HANDOFF.md)
- [x] Native desktop test on a GPU PC: keep the native renderer (clicks ~40 ms, start ~1.8 s); keyboard input fixed
- [x] Controller d-pad test on the GPU PC (works; Up/Down column count fixed for any window size)
- [ ] Release builds: Windows and Linux binaries and a published Docker image on tags
- [x] Decide: freeze new features in the TS app: bug fixes only until the Rust version reaches parity (2026-12-19)

## Phase 1. Server core (4 to 6 weeks)

- [~] Port the TS server's tests as the spec, suite by suite (scanner, catalog, packages, accounts and auth, security, MFA without passkeys, pairing)
- [x] Auth: sessions, API tokens, OIDC and forward-auth, kid profiles, MFA (TOTP, passkeys)
- [x] Catalogue: library scan, game ids, layouts, packed games, updates and DLC matching, archive peeking with 7-Zip, replace/retire/delete (workstream D)
- [x] Full `GameSummary` / `GameDetail` JSON shapes, identical to the TS server (needs the side-by-side check)
- [x] Metadata sources (IGDB, RAWG...), covers and artwork serving, uploads (HowLongToBeat, the release calendar, Discover and store details: server side done in `src/discover/`)
- [x] File downloads for clients (ranges, resume)
- [x] Downloads (torrent and usenet clients), the Download Manager for file-host links, the virus scan before import, settings, backups and restore
- [x] Side-by-side check: same requests against TS and Rust servers on a copy of /data, compare responses (scripts/compare-servers.mjs; matches on a built test library and on a copy of the real /data with placeholder game files: 7,864 requests, no unexplained differences)
- [x] TS features merged after the freeze (2026-12-23): Guides & links with migration 50 (TS #236), release calendar month grid (TS #231), paused-kid browser play test (TS #235).
- [x] TS fixes and features merged 2026-12-22 (TS #237 to #240): device tokens and idle-token pruning, ETag/If-Range resumes, peer-copy file list cache, CLI `updates --json`, Bandit's library-search tool, the MCP endpoint.

## Phase 2. UI core (6 to 8 weeks)

- [x] Sign-in, Home, Library (grid, cover wall, list, filters), game page, Settings (every page and Settings section in the web build by 2026-12-21, see HANDOFF milestones 11 to 13; sign-in with setup, password, two-step code, passkeys, SSO, pairing code and sign out; checked in the native desktop app on Underwood-51 on 2026-12-20)
- [x] Router with real URLs (dioxus-router) on web; history on desktop (memory history, untested on the GPU PC)
- [x] Themes: all 50 from packages/web, with the theme picker (web; native drawing to check on Underwood-51)
- [~] Controller navigation (spatial focus, scrolling into view) shared by web and desktop (web: full gamepad.ts port; desktop: game cards only, rows model, until Blitz exposes layout)
- [ ] Desktop start under ~1 s (now ~1.8 s on an RTX 4070); desktop CSS to the Blitz subset
- [x] Serve the built web UI from the server and the Docker image (release build via `--profile wasm-release`; image serves /web)

## Phase 3. Client and CLI (4 to 6 weeks)

- [~] Downloads with resume, unpack zip/7z/rar, installers and disc images (resume, unpack, queue, speed limit, running installers and disc images done; uploading prepared games waits for the server)
- [~] Install, update, verify and repair, launch, play time, saves (install, update/undo, verify, repair, uninstall, launch, play time tracking, save backup/restore done; play time limits next)
- [~] CLI parity with the TS `lootden` CLI
- [x] Move an installed game to another folder or drive (new in Rust: `engine::mover`, `lootden move`; desktop button comes with Phase 4)

## Phase 4. Desktop app (3 to 5 weeks)

- [x] Step 1: the Phase 2 desktop checks on Underwood-51, two renderer crashes and the idle redraw loop fixed (patched Blitz crates), first frame ~0.72 s (was ~1.15 s), drop-downs on the native renderer
- [x] Step 2: install (queue and progress), play (play time limits, saves sync), check/repair, uninstall, run installer and apply updates from the desktop app's game page
- [x] Step 3: self-installing setup (Start menu, Apps entry, uninstall), lootden:// links to the running app, start with Windows, auto-update from /api/clients, a release workflow for Windows and Linux builds (tray and desktop sign-on still to do)
- [ ] Move button on an installed game's page (engine done: `engine::mover`)
- [ ] Native window, tray, gamepad (gilrs), handheld mode, auto-update, offline library
- [ ] Windows and Linux packages

## Phase 5. Parity (2 to 4 months)

- [~] Emulation, family features, requests, mods, achievements, integrations, Bandit, and the rest of the TS FEATURES.md (see PARITY.md). Server side, branch `server-family`: milestone 1 (play time limits, bonus time, levels, celebrations, recap, shelves, requests, wishlist and wanted list, alerts) done; milestone 2 (Now Playing and parents' controls, PCs and Wake-on-LAN, Send to PC, LAN copies, streaming hosts, screenshot wall, family wall, game night, Den Duty link) done; milestone 3 (game achievements, play history, Dendrop family chat link) done; milestone 4 (Web Push notifications, news feeds) done Bandit, branch `bandit`: server done (settings, limits, budget, usage, streaming chat through the official `anthropic` SDK, web search, actions, chat channel) and web panel done; compare-servers run and controller X left.
- [~] Server parity, workstream C (emulation, saves, add-ons; branch `server-emulation`): milestone 1 done (emulation, arcade, recomps, ROM checks, BIOS, PS2 in the browser, PS3 licences); milestone 2 done (save sync with Ludusavi and PCGamingWiki paths, Steam Workshop, Stardew mods, truck mods and the truck mod list); milestone 3 part 1 done (manuals, trailer previews, ProtonDB and Steam Deck badges); milestone 3 part 2 done (the ten store add-ons, store accounts and sync, Steam sign-in, store game pages and artwork, Roblox); milestone 3 part 3a done (alerts, journal, backlog, library stats, update checks, NexusMods); milestone 3 part 3b done (wishlist prices, Discord, Home Assistant over MQTT, smart plug power)

## Android app (plan in ANDROID.md)

- [x] Step 1: Rust app shell (connect screen, shared UI in the WebView, controller keys), APK in CI
- [x] Step 2: installs to the ROMs folder and emulator launches
- [x] Step 3: Settings (install folder, emulators, BIOS, change server) and RetroArch saves
- [x] Step 4a: PS3 licences and packages, heartbeat (Playing now, parents' messages, Send to handheld)
- [x] Step 4b: Android games (APKs), On this handheld
- [x] Step 5a: app updates from the server
- [ ] Step 5b: offline library, built-in browser, PS2 player

## Switch-over

- [~] Run the Rust server next to the TS one on a copy of /data and the games folder (scripts/compare-servers.mjs); done on a copy of the real /data with placeholder files for the games folder (2026-12-20: 8,819 requests incl. emulation, saves, add-ons, family, prices, Discord and Home Assistant routes, no unexplained differences)
- [ ] Compare API responses until they match
- [ ] Publish the Rust image under a new tag; make it the default once Phase 5 covers what is used
