# LootDen (Rust) — notes for agents

LootDen is a self-hosted game library for a household: a server holds the games (PC games and
console ROMs) with metadata, and each PC's app downloads, installs, updates and launches them,
tracking play time and saves. Kid profiles, family features, emulation and integrations sit on
top. This repository is the **Rust rewrite** of the TypeScript app at
https://github.com/Spacegoose02/lootden (the "TS app"), which is still the shipping version.

- The plan: "LootDen full Rust rewrite plan", https://claude.ai/artifact/4H6nzynGrFyJcfRXqqSn3Y
- Where things stand and what to do next: [docs/HANDOFF.md](docs/HANDOFF.md)
- Phases with checkboxes: [docs/ROADMAP.md](docs/ROADMAP.md)
- Feature and route parity with the TS app: [docs/PARITY.md](docs/PARITY.md)

## Which machine

- Work that needs **no GPU** (server, client, CLI, web UI, docs, wasm build) runs on **ai-base**
  in `C:\Code\lootden-rust`.
- Work that **needs a GPU** (running or testing the native desktop app) runs on **Underwood-51**
  in `C:\code\lootden-rust`.

## Every agent, at the end of its work

Update **docs/HANDOFF.md** (status, what you did, known problems, exact next steps),
**docs/ROADMAP.md** (tick what landed) and **docs/PARITY.md** (mark features and routes
`[~]` / `[x]`) in the same branch as the work. The next agent starts from those files.

## The TS app is frozen for features

Owner decision, 2026-12-19: the TypeScript app gets **bug fixes only** while the rewrite catches
up. No new features go there, so [docs/PARITY.md](docs/PARITY.md) is a fixed target. New features
resume (in Rust) once PARITY.md is complete. If a TS bug fix changes behaviour or JSON, mirror it here.

## The compatibility rule

The Rust server replaces the TS server in place, so:

- **HTTP API**: paths, methods, status codes and JSON shapes stay identical to the TS server
  (`packages/server/src/routes/*.ts`, types in `packages/shared/src`). The Android app (Kotlin),
  the Playnite plugin (C#) and the TS desktop app call it and are not being rewritten. JSON is
  camelCase (`#[serde(rename_all = "camelCase")]`). Adding fields is fine; renaming or removing is not.
- **SQLite schema**: the same database file in the data folder (`lootden.db`, or a legacy
  `game-manager.db`). `crates/lootden-server/migrations/NNNN.sql` mirrors the TS `MIGRATIONS` array
  (`packages/server/src/db/database.ts`) one file per entry, and `PRAGMA user_version` counts them,
  exactly as TS does. Never edit a shipped migration. When the TS app adds a migration, copy it
  here with the next number; a Rust-only schema change must also be added to the TS app first
  (or agreed), or the two can no longer share a database.
  CI's `migrations` job runs `scripts/check-migrations.py` against the TS app's `main` to catch drift;
  run it locally with `python3 scripts/check-migrations.py <ts checkout>/packages/server/src/db/database.ts`.
- **Environment**: `LOOTDEN_DATA_DIR` (/data), `LOOTDEN_GAMES_DIR` (/games), `LOOTDEN_PORT` (8080),
  `LOOTDEN_HOST`; the old `GM_*` names still work, `LOOTDEN_*` wins.
- Port the TS tests for a feature before or with the feature: they are the spec.
- Treat the TS repo as read-only reference. Read it from `origin/main`
  (`git -C <ts checkout> show origin/main:<path>`); a local checkout may sit on another branch.

## Workspace

| Crate | Role |
| --- | --- |
| `crates/lootden-shared` | serde types for the API, plus ports of the TS shared helpers (`archives.rs`, `packages.rs`, `platforms.rs`). No I/O; compiles for wasm. |
| `crates/lootden-server` | binary + lib. `config.rs` (env), `db.rs` (open, migrate), `scanner.rs` (games folder scan), `library.rs` (catalog: package verdicts, views, overrides), `titles.rs`, `images.rs`, `demo.rs` (stand-in games), `lib.rs` (axum router, `AppState`, `AppError`). `build.rs` embeds `migrations/*.sql`. |
| `crates/lootden-client` | reqwest API client; compiles for native and wasm32. |
| `crates/lootden-cli` | the `lootden` binary (clap). |
| `crates/lootden-ui` | Dioxus 0.7 components shared by web and desktop. `assets/styles.css`, `fx.css` and `fun.css` are copied verbatim from the TS `packages/web/src` (refresh them from `origin/main` when TS fixes CSS); Rust-only CSS lives in `assets/spike.css`. Binary `lootden-web` (feature `web`) is the browser app. `router.rs` (pages and URLs, dioxus-router), `layout.rs` (top bar), `pages/` (home, library, game, settings, not_yet), `components.rs` (cards, covers, badges), `theme.rs` (50 themes, picker), `prefs.rs` (device choices: localStorage or the desktop's file), `nav.rs` + `nav_web.rs` (keys and controllers). |
| `crates/lootden-desktop` | native desktop app: `dioxus-native` (Blitz: stylo + taffy + vello/wgpu), no webview; gilrs for controllers. `assets/native.css` holds desktop-only CSS fixes for what Blitz draws differently (see HANDOFF.md for the unsupported CSS list). |
| `crates/lootden-android` | the Android app: `lootden-ui` in Android's WebView (Dioxus mobile), engine from `lootden-client`, JNI to a small Kotlin `MainActivity` (`android/`). Build with `scripts/build-android.sh`; see docs/ANDROID.md. |

## Build, test, run

```sh
cargo build --workspace                 # desktop crate needs Python 3 at build time (stylo)
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
cargo clippy -p lootden-ui --features web --target wasm32-unknown-unknown -- -D warnings

LOOTDEN_DATA_DIR=./data cargo run -p lootden-server -- --demo   # demo games in an empty library
cargo run -p lootden-cli -- games
cargo run -p lootden-desktop --release -- http://localhost:8080
cd crates/lootden-ui && dx serve --platform web --features web   # dioxus-cli 0.7.x; proxies /api to :8080
cd crates/lootden-ui && dx build --platform web --features web --release --profile wasm-release   # release web UI (not plain --release: strip breaks wasm-bindgen)
node scripts/screenshot-web.mjs --url http://localhost:8099 --user admin --password <pw>   # web screenshots to docs/phase-2 (headless Edge)
powershell -File scripts/measure-desktop.ps1   # Windows: times desktop start, clicks, keys; saves screenshots to docs/phase-0
```

On Windows (the dev machine "ai-base", `C:\Code\lootden-rust`) Python is installed per user at
`%LOCALAPPDATA%\Programs\Python\Python313`; if a shell does not find it, set
`PYTHON3=<that>\python.exe`. CI (`.github/workflows/ci.yml`) runs fmt, clippy and tests on
Ubuntu and Windows, the wasm check, and a Docker build.

## Conventions

- Rust 2024 edition, stable toolchain, `cargo fmt` (rustfmt.toml), clippy clean with `-D warnings`.
- Errors: `anyhow` in binaries and server internals, `thiserror` in libraries; API errors are
  `{"error": "..."}` like the TS server.
- Database work goes through `AppState::with_db` (a blocking thread); keep SQL in the module of
  the feature that owns the table.
- Tests: unit tests beside the code, API tests in `crates/lootden-server/tests/` using
  `db::open_in_memory()` and `tower::ServiceExt::oneshot`.
- Comments say why, in plain words. User-facing text matches the TS app's wording.
- Branches: one per phase or feature (`phase-0`, ...); commit with clear messages; don't push
  to `main` or open PRs unless the owner asks.
