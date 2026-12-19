# LootDen (Rust)

A Rust rewrite of [LootDen](https://github.com/Spacegoose02/lootden), the self-hosted game library
for a household: one server holds the games, and each PC installs and plays them from it.

> **Status: Phase 0.** The server reads the existing LootDen database and serves the library;
> the web and desktop apps are a spike showing the library and a game page. The TypeScript app
> remains the one to use. See [docs/ROADMAP.md](docs/ROADMAP.md) and [docs/HANDOFF.md](docs/HANDOFF.md).

## Layout

| Crate | What it is |
| --- | --- |
| `lootden-shared` | serde types shared by everything (JSON is camelCase, like the TS server) |
| `lootden-server` | the server: axum + tokio + rusqlite, on the TS app's SQLite schema |
| `lootden-client` | API client (reqwest), native and wasm |
| `lootden-cli` | the `lootden` command-line tool |
| `lootden-ui` | the interface in Dioxus; its `lootden-web` binary is the web app |
| `lootden-desktop` | the desktop app on Dioxus's native renderer (Blitz): no webview |

## Build and test

Needs Rust (stable) and, for the desktop app, Python 3 on `PATH` at build time (the
native renderer's CSS engine, stylo, generates code with it). On Linux the desktop app also
needs `libudev-dev libxkbcommon-dev libwayland-dev pkg-config`.

```sh
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
```

## Run

**Server** (same settings as the TS server; `GM_*` names still work):

| Variable | Default | |
| --- | --- | --- |
| `LOOTDEN_DATA_DIR` | `/data` | holds `lootden.db` (or a legacy `game-manager.db`) |
| `LOOTDEN_GAMES_DIR` | `/games` | the games folder (not scanned yet) |
| `LOOTDEN_PORT` | `8080` | |
| `LOOTDEN_HOST` | `0.0.0.0` | |
| `LOOTDEN_WEB_DIR` | unset | a built web UI to serve at `/` |

```sh
LOOTDEN_DATA_DIR=./data cargo run -p lootden-server -- --demo   # --demo adds sample games to an empty library
```

There is no sign-in yet: point it only at a copy of your data, on a trusted network.
The Rust server migrates the database with the same migrations as the TS server, so a
database it has opened stays usable by the TS server at the same schema version.

**CLI:** `cargo run -p lootden-cli -- --server http://localhost:8080 games`

**Desktop app:** `cargo run -p lootden-desktop --release -- http://localhost:8080`

**Web app** (needs the Dioxus CLI: `cargo install dioxus-cli@0.7.10 --locked`):

```sh
cd crates/lootden-ui
dx serve --platform web --features web   # proxies /api/ to localhost:8080 (Dioxus.toml)
```

**Docker:** `docker build -t lootden-rust . && docker run -p 8080:8080 -v /path/to/data:/data -v /path/to/games:/games lootden-rust`

## Licence

MIT, see [LICENSE](LICENSE).
