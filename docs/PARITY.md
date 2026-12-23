# Parity with the TypeScript app

What the Rust rewrite has of the TS app (github.com/Spacegoose02/lootden, `main`).
Status: `[ ]` not started, `[~]` in progress (exists, not yet identical to TS), `[x]` done (same behaviour and JSON as TS, with the TS tests for it ported).

Update this file with every change that adds or completes a feature or route.
Generated in Phase 0 from the TS `docs/FEATURES.md` and `packages/server/src/routes/*.ts`; when the TS app gains features, add them here.

## Features (from docs/FEATURES.md)

### Library and metadata

- [x] Scans and watches a games folder, one folder or archive per game.
- [x] Pulls covers, descriptions, genres, age ratings and controller support from IGDB, RAWG, Steam, PCGamingWiki and SteamGridDB, and for console games ScreenScra...
- [x] Installers and disc images: Inno Setup installers (most GOG games) are installed on the server while a download is imported. _(Rust: `downloads/tidy.rs` with innoextract and 7-Zip; the Docker image ships both, as TS. Installing a disc image with the app is the desktop thread's.)_
- [~] Updates and DLC are kept on their own page and applied over an installed game with a backup, so they can be undone. _(Rust: client side in `engine::updates`, `lootden apply/undo-update`; no page yet.)_
- [x] Time to beat from HowLongToBeat, with IGDB's times as the fallback. _(server)_
- [x] ProtonDB and Steam Deck badges on Steam games' pages.
- [x] Manuals: PDFs that come with a game show as "Read the manual" on its page and open full screen (B closes them).
- [x] Guides & links on each game's page (TS #236, owner-approved exception to the freeze): shared ones admins add, each profile's own, kids on kid-safe games; written guides open full screen (B/Esc closes, the right stick scrolls). _(Rust: server `guides.rs` + migration 50, `tests/guides.rs`; web `pages/guides.rs`.)_
- [x] Organizing: your own tags and custom fields (like "Mods installed"), favourites, hiding games, and Select… on the Library page to tag, favourite, hide, set a...
- [x] Admins can delete a game from its page. _(Server: `DELETE /api/games/:id`, to .deleted/ or for good; the button is under Admin.)_
- [~] (Server done: settings, item lookup and browsing; adding them is the desktop client's.) Steam Workshop items for PC games, added to the game's mods folder by the desktop app (games whose Workshop allows anonymous downloads).

### Web UI

- [x] Web UI with grid, cover wall and list views, filters, a release calendar, news, videos, a Discover page and 50 themes. _Phase 2 (2026-12-20): Home, Library (grid, compact, cover wall, list, grouping, search, filters, sorts in the URL), a game's page, Settings (Appearance with all 50 themes, Library, Downloads, Sign-in & services, Backups), Profile, Updates, Downloads, Emulation, Requests, Wishlist, Game night, Family wall, Library Shelves, Family, Backlog and Stats tabs, Discover (with its Free games tab), the release calendar, News and videos, admins' alerts bell, store game pages (with journal, achievements, saves, Workshop, artwork), emulator and BIOS setup, in-browser play, Get the app, real URLs and keyboard/controller navigation, in the Rust web build. Also Download Manager, held for review, store games in Library and Home, the truck mod list, the More menu's width fitting and every Settings section. The truck load order is the desktop app's._
- [x] (Rust web UI: `preview.rs`; server `/api/games/:id/preview`; the native desktop renderer has no video.) Video previews and attract mode: resting on a game in the library plays its trailer muted (from Steam, IGDB or RAWG), and its page shows the trailer.
- [x] Other languages (`crates/lootden-ui/src/i18n/`; strings of features not ported yet, like the in-game menu and attract mode, go through `t()` when they land): menus and the main pages in Spanish, French, German or Portuguese, picked per device under Settings, Appearance (the default follows the dev...
- [x] Release calendar month grid (TS #231): Calendar/List switch (remembered), one month per page with prev/next up to 11 months either way, pick a day to list it; past days in the list no longer dimmed. _(Rust: `pages/discover.rs` `MonthGrid`.)_
- [x] (Rust: `pwa.rs`.) Install it as an app: on a phone or PC, Add to Home Screen or Install app in the browser menu.

### Desktop app (Windows and Linux)

_Phase 0 (2026-12-19): the native desktop window shows the library and a game page, driven by
mouse, keyboard and an Xbox controller (tested on Underwood-51). Phase 1 (2026-12-20): it signs
in on its own sign-in page (first-run setup, password, two-step code, pairing code), keeps its
token between starts and signs out, checked on Underwood-51. None of the features below exist
yet; the renderer verdict and its limits are in HANDOFF.md._

- [~] Desktop app for Windows and Linux: download with resume, unpack zip/7z/rar, delete the archives, play, track play time, uninstall. _(Rust: client engine downloads with resume, unpacks, deletes archives and uninstalls (`lootden-client::engine`, `lootden install/uninstall`); `lootden play` launches, records play time and keeps to play time limits; the desktop app installs (queue, progress), plays (play time limits, saves backed up after and restored when newer from another PC), checks and repairs, and uninstalls from a game's page (Phase 4 step 2).)_
- [~] Download queue, speed limit and overnight downloads (desktop app, Profile, This computer): downloads run one at a time (or two or three), can be moved to the... _(Rust: `engine::queue` and `engine::throttle` with the TS tests; the desktop app runs installs through the queue, one at a time, with pause, resume, next and cancel in its downloads dock. Speed limit and overnight window not settable from the app yet.)_
- [~] Copy games between PCs at home: when another PC in the house has a game installed (at the library's version) and was last signed in by an admin or by you, th... _(Rust: `engine::peer` with peer.test.ts ported against the server's presence and peer-source routes; no desktop page yet.)_
- [~] Verify files and Repair: a game's page checks every file against the list made when it was installed, and downloads only the missing or damaged ones again. _(Rust: `engine::verify`, `lootden verify [--repair]`, TS tests ported; no page yet.)_
- [ ] Windows games on Linux: the app downloads Proton-GE from GitHub (checked against its SHA-512) and starts each Windows game through Proton or Wine with its ow...
- [ ] Add to Steam: puts the PC's LootDen games in Steam as non-Steam games with their covers, so they show in Big Picture and the Steam Deck's Game Mode.
- [~] Launch options (desktop app, per PC): extra ways to start a game, such as SMAPI for Stardew Valley or a mod launcher that has to wait for GTA V to load first... _(Rust: `lootden-shared::launch` and `engine::launchactions` with the TS tests; no page yet.)_
- [ ] Discord status, launch splash and pause: show what you're playing on Discord, cover the screen with the game's art while it loads (handheld mode or always), ...
- [ ] Philips Hue Sync while you play (Windows): LootDen opens the Hue Sync PC app when a game starts and closes it when the last game closes, so the lights sync o...
- [ ] Screenshots on this PC: a game's Steam and Xbox Game Bar screenshots show on its page in the app, one click from the family wall.

- [~] _(Rust only, not in TS)_ Move an installed game to another folder or drive. _(Rust: `engine::mover`, `lootden move <game> --to <folder>`; no desktop page yet.)_

### Android, command line and Playnite

- [~] Android app for handhelds like the Retroid Pocket: installs console games and plays them in RetroArch or standalone emulators, RetroArch saves shared with yo...
- [~] `lootden` command-line client and a Playnite plugin. _(Rust CLI: login, whoami, list, info, install, installed, verify, uninstall, play, saves, backup, restore, updates, apply, undo-update, drives, config; emulators to come; no Playnite plugin.)_

### Emulation

- [~] Emulation: console games in their own section. (Server and web done: Emulation, Emulators and BIOS with ROM check DATs, in-browser play, PS3 licences on game pages. Left: the connected-controller panel on Emulators and BIOS (browser gamepad API); arcade races are the desktop app's.)
- [x] (Rust: server, the game page's ROM badge and the DAT panel under Emulators and BIOS.) ROM checks: upload No-Intro and Redump DATs under Emulation, Emulators and BIOS, and each console game gets a "Verified dump" badge when its files match a kn...
- [~] (Server done: `runner=state:browser` backups kept apart; the game page's saves panel lists them as "save state". The in-player slot isn't tried by hand yet.) Save states follow you: in the browser player, Save State and Load State use a slot on your profile, so a state saved on the laptop loads on the TV.
- [~] (Server done: list, admin-added recomps, GitHub release cache; installing them is the desktop client's.) Recomps: native PC versions of console games (Zelda 64: Recompiled, Star Fox 64: Recompiled).

### Family, kids and PCs

- [x] Profiles: local accounts, OIDC or forward-auth sign-in, kid profiles that only see kid-safe games, per-profile play time, backlog and journal. (Rust: all of it; backlog and journal on the web too.)
- [x] Two-step sign-in: an authenticator app (with recovery codes) or passkeys under Profile. (Server side done, passkeys included and compatible with keys the TS server stored; the sign-in page has the passkey button; Profile has the two-step section.)
- [~] Playing now: Home shows who is playing what, on which PC, for how long and with how much play time left, including Steam, Epic, GOG and other launchers' game... (Server and web done: Home's Playing now strip. The desktop app side is the desktop thread's.)
- [~] Send to PC: on a game's page, pick a PC in the house and its app downloads and installs the game by itself, or when that PC next comes on. (Server and web done: the game page's Send to PC button. The desktop app side is the desktop thread's.)
- [~] PCs: which PCs are on, free space per drive, and Wake-on-LAN to switch one on. (Server and web done: Settings, PCs. The desktop app side is the desktop thread's.)
- [x] Game night: pick who's playing and get games you can all play together (co-op, kid-safe when kids play, installed for most of you first), a "Surprise us" spi... (Server and web done: the Game night page (chat buttons on the pick) and Home's next game night card.)
- [~] Family wall: press Ctrl+Shift+S while playing to share a screenshot with the family (or upload one from a phone), with emoji reactions. (Server and web done: the Family wall page and Home's screenshots strip. The desktop app side is the desktop thread's.)
- [x] Game requests: anyone can ask for a game, and an admin approves it onto the wanted list.

### Saves, achievements and play history

- [~] (Server done: backups per player, pruning, save paths with PCGamingWiki suggestions; the backing up is the desktop client's.) Save backups to the server when a game closes, restored on another PC.
- [~] (Server done: Ludusavi manifest lookups and store-game backups.) Save backups for other stores' games: the app finds Steam, GOG, Epic, Rockstar and other games' saves through Ludusavi's list of save locations, backs them u...
- [x] Game achievements from Steam, Xbox (OpenXBL) and RetroAchievements (for emulated games) on each game's page, with rarity, a profile summary and a family "Ach... (Rust: server, game pages, Profile summary and the Family board.)
- [x] (Rust: server, the game page's play history and Library, Stats charts.) Play history: every session per game (when, which PC, how long), and charts of play time per day, weekday, hour, genre and PC on Library, Stats.

### Other stores and streaming

- [~] (Server done: Humble Bundle, PlayStation and Xbox console add-ons; the desktop launchers' installed games are the desktop client's.) More stores: Amazon Games, Battle.net, the Rockstar Games Launcher and the Riot Client's installed games show up and start from LootDen; Humble Bundle (DRM-f...
- [ ] Stream to the TV: with Sunshine on the gaming PC, LootDen adds its games to Sunshine; a TV PC or laptop with Moonlight gets a 📺 Stream button on game pages.
- [~] (Server done: the Xbox console add-on and its Play remotely links; the player is the desktop app's.) Xbox remote play: stream the games on your own Xbox to the desktop app, in LootDen's own player.

### Wishlist, downloads and backups

- [x] Wishlist prices: with a free IsThereAnyDeal key, each wishlist game shows its cheapest shop right now and its lowest price ever, and LootDen alerts you (bell... _(Rust server: `integrations/prices.rs`, checked 2 minutes after start and twice a day; Wishlist shows prices and admins' price settings.)_
- [x] Optional download tools for admins: Prowlarr search, qBittorrent, Transmission, Deluge and SABnzbd, a download manager for direct file-host links, import cle... _(Rust: server and web: Prowlarr search, clients, SABnzbd, the Download Manager tab, held for review, Settings, Scanning & alerts and Wanted & rules.)_
- [x] Export and backup: download your library as a spreadsheet (CSV) or JSON from Profile; daily database backups (kept for as many days as you choose), download,...

### Bandit (AI helper)

- [x] Bandit searches the library with a `search_library` tool instead of a game list in the prompt (TS #239). _(Rust: `bandit/actions.rs` `search_library`, the tool loop in `bandit/ai.rs`; `tests/bandit.rs`.)_
- [x] MCP endpoint at `/api/mcp` for AI apps: search_library, game_details, household_status, send_to_pc, wake_pc, as the token's person (TS #240). _(Rust: `mcp.rs`; `tests/mcp.rs`.)_
- [x] _(Rust: server and web panel. Browser-checked against a stand-in API (`ANTHROPIC_BASE_URL`, screenshots `docs/phase-2/web-bandit-*.png`); compare-servers matches the TS server on every GET route. Controller X belongs to the desktop thread.)_ Bandit, an AI gaming helper (a raccoon, of course) in the corner of every page: tips and hints for the game you're looking at, with kid-safe answers on kid p...

### Chat, smart home and alerts

- [x] Den Duty link (the family chore tracker): Den Duty time-outs can lock games (or only Roblox), games can wait until today's chores are done, game time bought ... (Server and web done: Settings, Den Duty, the lock banner and Earned by on game pages.)
- [x] Family chat (Dendrop): Share to chat and "Who wants to play?" on game pages, requests with Approve and Decline buttons, kids' more-time asks answered with +1... (Rust: server and web: Settings, Chat, Share to chat and "Who wants to play?" on game pages and the game night pick, kids' more-time asks from the play time card. The in-game overlay chat is the desktop app's. Not yet tried against a real Dendrop server.)
- [x] Home Assistant: sensors over MQTT (with discovery) for who's playing what, games, PCs online and downloads, plus controls: a "games allowed" switch and a +30... _(Rust server: `integrations/homeassistant.rs`, `mqtt.rs` (mqtt:// and mqtts://), `power.rs`; play sessions get their energy; Settings, Home Assistant on the web.)_
- [x] Discord: a channel webhook gets new games, game nights (with a reminder an hour before), rare achievements and finished games. _(Rust server: `integrations/discord.rs`; new games, new game nights, finished games and achievements are posted. Game night reminders go out an hour before from the house watch; Settings, Discord on the web.)_
- [x] More alerts: a game installed on a PC, a kid reaching today's play time while playing, game night starting within the hour, and a save backup that failed.

## Server API routes (from packages/server/src/routes)

_Side-by-side check on a copy of the real data folder (2026-12-20, `scripts/compare-servers.mjs`): every GET route the script lists, now including emulation, saves, add-ons, backlog, stats, alerts and the family routes, answers the same as the TS server (8,809 requests, no unexplained differences; details in HANDOFF.md)._

Every route must keep its path, method and JSON shape: the Android app, the Playnite plugin and the TS desktop app call them.
Also in app.ts: `GET /api/health`, served by Rust already (same `status`, `version`, `apiVersion` as TS, plus `schemaVersion`).
The Dioxus web UI needs two additions to the TS page policy, both still without `'unsafe-inline'` or `'unsafe-eval'`: `'wasm-unsafe-eval'` (compile the app's WebAssembly) and a `'sha256-…'` hash of each inline script in the built index.html, worked out when the server starts.
The app.ts sign-in hook is ported (`http.rs`): bearer tokens (header or `?token=`), the `gm_session` cookie, forward-auth headers from trusted proxies, the same public routes, %-decoded paths, the security headers and the web UI's Content-Security-Policy.

### achievements.ts

- [x] `GET /api/games/:id/achievements`
- [x] `GET /api/store-games/:addon/:id/achievements`
- [x] `GET /api/me/achievements`
- [x] `GET /api/family/achievements`
- [x] `GET /api/games/:id/sessions`
- [x] `GET /api/me/play-history`

### addons.ts

- [x] `GET /api/addons`
- [x] `PUT /api/addons/:id/account`
- [x] `PUT /api/addons/:id/shared`
- [x] `GET /api/addons/steam/signin/callback`
- [x] `POST /api/addons/:id/sync`
- [x] `DELETE /api/addons/:id/account`
- [x] `PUT /api/addons/:id`
- [x] `POST /api/addons/steam/signin`
- [x] `GET /api/store-games`
- [x] `GET /api/store-games/plays`
- [x] `POST /api/store-games/:addon/:externalId/played`
- [x] `GET /api/store-games/custom`
- [x] `GET /api/store-games/:addon/:externalId`
- [x] `GET /api/store-games/:addon/:externalId/cover`
- [x] `GET /api/store-games/:addon/:externalId/background`
- [x] `PUT /api/store-games/:addon/:externalId`
- [x] `POST /api/store-games/:addon/:externalId/refresh`
- [x] `GET /api/store-games/:addon/:externalId/matches`
- [x] `GET /api/store-games/:addon/:externalId/artwork/:kind`
- [x] `PUT /api/store-games/:addon/:externalId/artwork/:kind`
- [x] `DELETE /api/store-games/:addon/:externalId/artwork/:kind`

### arcade.ts

- [x] `GET /api/arcade/link/:id`
- [x] `POST /api/arcade/link/:id/join`
- [x] `POST /api/arcade/link/:id/leave`

### auth.ts

- [x] `GET /api/auth/providers`
- [x] `POST /api/auth/setup`
- [x] `POST /api/auth/login`
- [x] `POST /api/auth/login/mfa`
- [x] `POST /api/auth/passkey/options`
- [x] `POST /api/auth/passkey`
- [x] `GET /api/me/security`
- [x] `POST /api/me/security/totp`
- [x] `POST /api/me/security/totp/confirm`
- [x] `POST /api/me/security/totp/off`
- [x] `POST /api/me/security/recovery`
- [x] `POST /api/me/security/passkeys/options`
- [x] `POST /api/me/security/passkeys`
- [x] `DELETE /api/me/security/passkeys/:id`
- [x] `DELETE /api/users/:id/mfa`
- [x] `POST /api/auth/pair`
- [x] `POST /api/auth/pair/redeem`
- [x] `POST /api/auth/logout`
- [x] `GET /api/auth/oidc/login`
- [x] `GET /api/auth/oidc/link`
- [x] `GET /api/auth/oidc/callback`
- [x] `GET /api/auth/oidc/app`

### chat.ts

- [x] `GET /api/chat`
- [x] `PUT /api/chat` (the TS route exists; it was missing from this list)
- [x] `GET /api/chat/channels`
- [x] `POST /api/chat/test`
- [x] `GET /api/chat/status`
- [x] `GET /api/chat/family`
- [x] `POST /api/chat/family`
- [x] `POST /api/chat/share`
- [x] `POST /api/chat/lfg`

### clients.ts

- [x] `GET /api/clients`
- [x] `GET /api/clients/source`
- [x] `GET /api/clients/:name`
- [x] `PUT /api/clients/:name`
- [x] `DELETE /api/clients/:name`
- [x] `POST /api/clients/github`
- [x] `GET /api/clients/github`

### denduty.ts

- [x] `GET /api/denduty`
- [x] `PUT /api/denduty`
- [x] `POST /api/denduty/sync`

### direct.ts

- [x] `GET /api/direct`
- [x] `POST /api/direct/check`
- [x] `POST /api/direct`
- [x] `POST /api/direct/:id`

### discover.ts

- [x] `GET /api/calendar`
- [x] `POST /api/calendar/entries`
- [x] `DELETE /api/calendar/entries/:id`
- [x] `GET /api/discover/free`
- [x] `POST /api/discover/free/itch`
- [x] `GET /api/discover`
- [x] `GET /api/discover/game/:provider/:id`
- [x] `GET /api/discover/search`
- [x] `GET /api/videos`
- [x] `GET /api/videos/groups`
- [x] `PUT /api/videos/groups`

### downloads.ts

- [x] `GET /api/connectors`
- [x] `POST /api/connectors/:name/test`
- [x] `GET /api/downloads/search`
- [x] `POST /api/downloads`
- [x] `POST /api/downloads/link` (torrents, NZBs, and file-host links to the Download Manager)
- [x] `GET /api/downloads/folder`
- [x] `POST /api/downloads/folder/import`
- [x] `POST /api/downloads/folder/skip`
- [x] `GET /api/downloads`
- [x] `POST /api/downloads/:id`

### emulation.ts

- [x] `GET /api/emulation`
- [x] `GET /api/recomps`
- [x] `GET /api/recomps/:id/release`
- [x] `GET /api/recomps/:id/file`
- [x] `POST /api/recomps`
- [x] `DELETE /api/recomps/:id`
- [x] `GET /api/emulation/ps2-browser`
- [x] `GET /api/games/:id/play` (EmulatorJS page, PS2 redirect, and play time limits, bedtime, pauses and games to earn through `family_gate.rs`. Differs on purpose: TS only blocks when limits are set (`limited && !canPlay`), so a paused kid with no limits still plays in the browser there; Rust blocks them as every launcher does.)
- [x] `PUT /api/emulation/settings`
- [x] `/emulators/ps2/*` (TabStationToo, cross-origin isolated) and the isolation headers on `/play/:id`
- [x] `GET /api/emulation/bios`
- [x] `GET /api/emulation/bios/:name`
- [x] `PUT /api/emulation/bios/:name`
- [x] `DELETE /api/emulation/bios/:name`
- [x] `GET /api/emulation/dats`
- [x] `POST /api/emulation/dats`
- [x] `DELETE /api/emulation/dats/:id`
- [x] `POST /api/emulation/rom-check`
- [x] `GET /api/games/:id/rom-check`
- [x] `POST /api/games/:id/rom-check`

### extras.ts

- [x] `GET /api/alerts`
- [x] `POST /api/alerts/read`
- [x] `POST /api/alerts/test`
- [x] `GET /api/scans`
- [x] `POST /api/scans/:id`
- [x] `POST /api/scans/test`
- [x] `POST /api/wanted/run`
- [x] `PUT /api/wishlist/:id`
- [x] `POST /api/wishlist/:id/search`
- [x] `POST /api/wishlist/:id/grab`
- [x] `PUT /api/wishlist/steam/auto`
- [x] `GET /api/updates`
- [x] `GET /api/games/:id/version` (the daily store version check behind `storeVersion`: `versions.rs`, GOG, itch.io and Steam patch notes)
- [x] `POST /api/games/:id/version`
- [x] `GET /api/games/:id/journal`
- [x] `PUT /api/games/:id/journal`
- [x] `POST /api/games/:id/journal/entries`
- [x] `DELETE /api/journal/entries/:id`
- [x] `GET /api/backlog`
- [x] `GET /api/backlog/roulette`
- [x] `GET /api/games/:id/time-to-beat`
- [x] `GET /api/games/:id/mods`
- [x] `POST /api/mods/test`
- [x] `GET /api/stats/library`

### family.ts

- [x] `GET /api/family/settings`, `PUT /api/family/settings`
- [x] `GET /api/me/allowance`
- [x] `GET /api/users/:id/limits`
- [x] `PUT /api/users/:id/limits`
- [x] `POST /api/users/:id/bonus`
- [x] `PUT /api/users/:id/paused` (pauses, and closes the games running right now)
- [x] `GET /api/family/paused`
- [x] `GET /api/games/:id/earners`
- [x] `PUT /api/games/:id/earners`
- [x] `GET /api/games/:id/lock`
- [x] `GET /api/time-requests`
- [x] `POST /api/time-requests`
- [x] `POST /api/time-requests/:id/approve`
- [x] `POST /api/time-requests/:id/decline`
- [x] `GET /api/me/progress`
- [x] `GET /api/users/:id/card`
- [x] `GET /api/me/celebrations`
- [x] `POST /api/me/celebrations/seen`
- [x] `POST /api/me/roulette`
- [x] `GET /api/family/recap`
- [x] `GET /api/shelves`
- [x] `POST /api/shelves`
- [x] `PATCH /api/shelves/:id`
- [x] `DELETE /api/shelves/:id`
- [x] `PUT /api/shelves/:id/games/:gameId`
- [x] `DELETE /api/shelves/:id/games/:gameId`
- [x] `GET /api/games/:id/shelves`

### gamenight.ts

- [x] `GET /api/game-nights`
- [x] `POST /api/game-nights` (posted to Discord when a webhook is set)
- [x] `POST /api/game-nights/suggest`
- [x] `POST /api/game-nights/share-pick`
- [x] `PUT /api/game-nights/:id/players/:userId`
- [x] `DELETE /api/game-nights/:id`
- [x] `POST /api/game-nights/feed/reset`
- [x] `GET /api/game-nights/feed/:key/game-nights.ics`

### games.ts

- [x] `GET /api/games` (kid profiles see only kid-safe games). Checked against TS on a copy of the real data (milestone 12): same lists, sorts and filters for an admin and a kid
- [x] `GET /api/genres`
- [x] `GET /api/platforms`
- [x] `GET /api/home` (every row, "Updates available" from `versions.rs`; TS test ported in tests/auth.rs)
- [x] `GET /api/games/:id` (404 for kid profiles unless kid-safe)
- [x] `GET /api/games/:id/files/:index` and `GET /api/games/:id/files/:index/:name` (ranges, 416, kid profiles 404; ETag and If-Range, TS #237)
- [x] `GET /api/games/:id/updates`
- [x] `GET /api/games/:id/screenshots/:index`
- [x] `GET /api/games/:id/artwork/:kind`
- [x] `PUT /api/games/:id/artwork/:kind`
- [x] `DELETE /api/games/:id/artwork/:kind`
- [x] `PUT /api/games/:id/prepared`
- [x] `GET /api/games/:id/prepared/parts/:upload`
- [x] `PUT /api/games/:id/prepared/parts/:upload`
- [x] `POST /api/games/:id/prepared/parts/:upload/finish`
- [x] `GET /api/library/dlc`
- [x] `POST /api/games/:id/share-dlc`
- [x] `POST /api/library/dlc/:ticket/fail`
- [x] `GET /api/library/refresh`
- [x] `POST /api/games/:id/refresh`
- [x] `POST /api/library/refresh/:ticket/fail`
- [x] `DELETE /api/games/:id`
- [x] `PATCH /api/games/:id` (admin only)
- [x] `GET /api/games/:id/cover`, `GET /api/games/:id/background` (uploads, the shared image cache, else downloaded into it on first request)
- [x] `PUT /api/games/:id/package` (admin only)
- [x] `GET /api/metadata/status`
- [x] `POST /api/metadata/refresh`
- [x] `POST /api/games/:id/metadata/refresh`
- [x] `GET /api/games/:id/metadata/search`
- [x] `PUT /api/games/:id/metadata`
- [x] `DELETE /api/games/:id/metadata`
- [x] `GET /api/library/stats`
- [x] `POST /api/library/rescan` (admin only)

### guides.ts

_Rust: `crates/lootden-server/src/guides.rs`; tests in `tests/guides.rs`._

- [x] `GET /api/games/:id/guides`
- [x] `POST /api/games/:id/guides`
- [x] `PATCH /api/guides/:id`
- [x] `DELETE /api/guides/:id`

### mcp.ts

_Rust: `crates/lootden-server/src/mcp.rs`; tests in `tests/mcp.rs`._

- [x] `POST /api/mcp`
- [x] `GET /api/mcp` (405)
- [x] `DELETE /api/mcp` (405)

### helper.ts

_Rust: `crates/lootden-server/src/bandit/` (branch `bandit`); tests in `tests/bandit.rs`._

- [x] `GET /api/helper/settings`
- [x] `PUT /api/helper/settings` (missing from the generated list)
- [x] `GET /api/helper/usage`
- [x] `GET /api/users/:id/helper`
- [x] `PUT /api/users/:id/helper`
- [x] `GET /api/me/helper`
- [x] `PUT /api/me/helper`
- [x] `POST /api/helper/chat`
- [x] `POST /api/helper/action`

### integrations.ts

- [x] `GET /api/compat/steam/:appId`
- [x] `GET /api/wishlist/prices`
- [x] `PUT /api/wishlist/prices/settings`
- [x] `POST /api/wishlist/prices/check`
- [x] `PUT /api/wishlist/:id/target`
- [x] `GET /api/homeassistant`, `PUT /api/homeassistant`
- [x] `POST /api/homeassistant/test`
- [x] `GET /api/homeassistant/pcs`
- [x] `GET /api/discord`, `PUT /api/discord`
- [x] `POST /api/discord/test`

### licences.ts

- [x] `GET /api/games/:id/licences`
- [x] `GET /api/games/:id/licences/:name`
- [x] `PUT /api/games/:id/licences/:name`
- [x] `DELETE /api/games/:id/licences/:name`

### live.ts

- [x] `GET /api/events`

### media.ts

- [x] `GET /api/games/:id/manuals`
- [x] `GET /api/games/:id/manual`
- [x] `GET /api/games/:id/manuals/:index/:name`
- [x] `PUT /api/games/:id/manual`
- [x] `DELETE /api/games/:id/manual`
- [x] `GET /api/games/:id/preview`

### news.ts

- [x] `GET /api/news`
- [x] `GET /api/news/feeds`
- [x] `POST /api/news/feeds`
- [x] `DELETE /api/news/feeds/:id`

### organize.ts

- [x] `GET /api/me/marks`
- [x] `GET /api/me/tags`
- [x] `PATCH /api/me/marks/:key`
- [x] `POST /api/me/marks/bulk`
- [x] `GET /api/me/export/library.json`
- [x] `GET /api/me/export/library.csv`
- [x] `GET /api/backups`
- [x] `PUT /api/backups/settings`
- [x] `POST /api/backups`
- [x] `POST /api/backups/upload`
- [x] `GET /api/backups/:name`
- [x] `DELETE /api/backups/:name`
- [x] `POST /api/backups/:name/restore`
- [x] `DELETE /api/backups/restore`

### presence.ts

- [x] `POST /api/me/presence`
- [x] `GET /api/family/now-playing`
- [x] `POST /api/pcs/:device/message`
- [x] `POST /api/pcs/:device/close`
- [x] `POST /api/family/now-playing/:id/bonus`
- [x] `POST /api/pcs/:device/install`
- [x] `POST /api/games/:id/peer-source`
- [x] `GET /api/pcs/targets`
- [x] `GET /api/games/:id/stream-hosts`
- [x] `POST /api/games/:id/stream-pick`
- [x] `GET /api/pcs`
- [x] `POST /api/pcs/:device/wake`
- [x] `PUT /api/pcs/:device/mac`
- [x] `DELETE /api/pcs/:device`

### push.ts

- [x] `GET /api/push`
- [x] `POST /api/push/subscribe`
- [x] `POST /api/push/unsubscribe`
- [x] `POST /api/push/test`

### requests.ts

- [x] `GET /api/requests`
- [x] `POST /api/requests`
- [x] `POST /api/requests/:id/approve`
- [x] `POST /api/requests/:id/decline`
- [x] `DELETE /api/requests/:id`

### roblox.ts

- [x] `GET /api/roblox`
- [x] `POST /api/roblox/lookup`
- [x] `POST /api/roblox`
- [x] `PUT /api/roblox/:id`
- [x] `PUT /api/roblox/:id/cover`
- [x] `DELETE /api/roblox/:id/cover`
- [x] `POST /api/roblox/:id/refresh`
- [x] `DELETE /api/roblox/:id`

### saves.ts

- [x] `GET /api/saves`
- [x] `GET /api/games/:id/saves`
- [x] `POST /api/games/:id/saves`
- [x] `GET /api/games/:id/saves/:saveId`
- [x] `DELETE /api/games/:id/saves/:saveId`
- [x] `POST /api/games/:id/saves/failed`
- [x] `PUT /api/games/:id/save-path`
- [x] `GET /api/games/:id/save-path/suggest`
- [x] `GET /api/store-games/:addon/:id/save-paths`
- [x] `GET /api/store-games/:addon/:id/saves`
- [x] `POST /api/store-games/:addon/:id/saves`
- [x] `GET /api/store-games/:addon/:id/saves/:saveId`
- [x] `DELETE /api/store-games/:addon/:id/saves/:saveId`

### screenshots.ts

- [x] `POST /api/screenshots`
- [x] `GET /api/screenshots`
- [x] `GET /api/screenshots/:id/image`
- [x] `POST /api/screenshots/:id/react`
- [x] `DELETE /api/screenshots/:id`
- [x] `GET /api/family/wall`

### settings.ts

- [x] `GET /api/settings/integrations`
- [x] `PUT /api/settings/integrations` (same stored JSON, masking, environment fallback and checks; the live values feed secure cookies and the OIDC button name)
- [x] `POST /api/settings/integrations/:name/test`

### sources.ts

- [x] `GET /api/sources`
- [x] `POST /api/sources/:id/test`
- [x] `GET /api/sources/latest`
- [x] `POST /api/sources/download`
- [x] `GET /api/sources/for`

### stardewmods.ts

- [x] `GET /api/stardew-mods`
- [x] `POST /api/stardew-mods`
- [x] `GET /api/stardew-mods/:id/file`
- [x] `PATCH /api/stardew-mods/:id`
- [x] `DELETE /api/stardew-mods/:id`
- [x] `PUT /api/stardew-mods/report`
- [x] `DELETE /api/stardew-mods/pcs/:device`

### truckmodlist.ts

- [x] `GET /api/truck-mod-list`
- [x] `POST /api/truck-mod-list/import`
- [x] `POST /api/truck-mod-list/workshop`
- [x] `POST /api/truck-mod-list/check-workshop`
- [x] `PATCH /api/truck-mod-list/:id`
- [x] `DELETE /api/truck-mod-list/:id`
- [x] `GET /api/truck-load-orders`
- [x] `PUT /api/truck-load-orders`
- [x] `DELETE /api/truck-load-orders/:id`

### truckmods.ts

- [x] `GET /api/truck-mods`
- [x] `POST /api/truck-mods`
- [x] `GET /api/truck-mods/:id/file`
- [x] `PATCH /api/truck-mods/:id`
- [x] `DELETE /api/truck-mods/:id`

### users.ts

- [x] `GET /api/avatars/:seed`
- [x] `GET /api/me`
- [x] `PATCH /api/me`
- [x] `POST /api/me/password`
- [x] `GET /api/me/sso`
- [x] `POST /api/me/sso/header`
- [x] `DELETE /api/me/sso`
- [x] `GET /api/me/browser`
- [x] `GET /api/me/tokens`
- [x] `POST /api/me/tokens`
- [x] `DELETE /api/me/tokens/:id`
- [x] `GET /api/me/games`
- [x] `POST /api/me/activity`
- [x] `POST /api/users`
- [x] `PATCH /api/users/:id`
- [x] `PUT /api/users/:id/browser`
- [x] `GET /api/me/export/yamtrack.csv`
- [x] `GET /api/users`
- [x] `GET /api/users/:id/browser`
- [x] `GET /api/users/:id/merge`
- [x] `POST /api/users/:id/merge`
- [x] `DELETE /api/users/:id`

### wishlist.ts

- [x] `GET /api/wishlist`
- [x] `POST /api/wishlist`
- [x] `DELETE /api/wishlist/:id`
- [x] `POST /api/wishlist/sync`
- [x] `PUT /api/wishlist/steam`
- [x] `POST /api/wishlist/feeds`
- [x] `DELETE /api/wishlist/feeds/:id`

### workshop.ts

- [x] `GET /api/games/:id/workshop`
- [x] `PUT /api/games/:id/workshop`
- [x] `GET /api/games/:id/workshop/items`
- [x] `GET /api/store-games/steam/:appId/workshop`
- [x] `GET /api/store-games/steam/:appId/workshop/items`
