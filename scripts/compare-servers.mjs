#!/usr/bin/env node
// Runs the TS server and the Rust server side by side on copies of the same data folder and the
// same games folder, signs in as the same user on both, GETs the same routes and diffs the JSON.
//
//   node scripts/compare-servers.mjs [--ts ../lootden] [--ref origin/main] [--data <data dir>]
//                                    [--games <games dir>] [--work target/compare]
//                                    [--user <name> --password <pw>]
//                                    [--kid <name> --kid-password <pw>]
//
// With --data, --user/--password must be an admin in that folder (add a throwaway one to a copy
// rather than using a real password) and --kid, if given, a kid-mode user there; the kid routes
// only run when one signs in.
//
// Without --games it builds a small, realistic test library; without --data it seeds a fresh
// data folder through the TS server (an admin, a second adult, a kid, play activity, a token).
// --data and --games are only ever read: the servers run on copies (the games folder is used in
// place, so point --games at a copy if the servers' scans must not touch it; they only read).
// Needs Node 22+, the TS checkout's node_modules (`npm install` already done there; nothing is
// installed by this script) and cargo. The report goes to <work>/report.md; exit code 1 when
// something differs that isn't listed in KNOWN below.

import { spawn, execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { DatabaseSync } from "node:sqlite";
import zlib from "node:zlib";

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.resolve(here, "..");
const args = parseArgs(process.argv.slice(2));
const tsRepo = path.resolve(args.ts ?? path.join(repo, "..", "lootden"));
const ref = args.ref ?? "origin/main";
const work = path.resolve(args.work ?? path.join(repo, "target", "compare"));
const USER = args.user ?? "admin";
const PASSWORD = args.password ?? "compare-servers-pw";
const TS_PORT = 18091;
const RS_PORT = 18092;

/**
 * Differences we expect, with why: a JSON path pattern (`*` matches one segment) per route
 * pattern. Anything else that differs is reported as a problem.
 */
const KNOWN = [
  // Each server writes its own scan times and session use times.
  { route: "*", path: "**.lastSeen", why: "time of the request" },
  { route: "*", path: "**.lastUsedAt", why: "time of the request" },
  { route: "/api/health", path: "version", why: "the Rust server has its own version" },
  { route: "/api/health", path: "uptime", why: "time since start" },
  { route: "/api/health", path: "schemaVersion", why: "added by the Rust server" },
  // Each server ran its own scan.
  { route: "/api/library/stats", path: "lastScanAt", why: "each server's own scan" },
  { route: "/api/library/stats", path: "lastScanMs", why: "each server's own scan" },
  { route: "/api/library/stats", path: "disk.freeBytes", why: "free space changes between the two requests" },
  // The TS server checks store versions online 10 minutes after it starts (no setting turns that
  // off); the Rust server has no version check yet (PARITY: /api/games/:id/version).
  ...["storeVersion", "storeVersion.behind", "storeVersion.latest", "storeVersion.source"].map((p) => ({ route: "*", path: `**.${p}`, why: "the TS server's own version check ran during the comparison" })),
  // Same message; the operating system's reason is worded by each runtime (Node's "ENOENT: ..." vs Rust's).
  { route: "/api/downloads/folder", path: "error", why: "the OS error text comes from each runtime" },
  // A backup's time is its file's modified time, and each server's data folder is its own copy.
  { route: "/api/backups", path: "**.createdAt", why: "each copy of the data folder has its own file times" },
  // Household achievements are written down the first time someone's progress is read, so each
  // server records its own moment (the seed never reads progress).
  ...["/api/me/progress", "/api/me/celebrations", "/api/users/*/card"].map((route) => ({ route, path: "**.unlockedAt", why: "each server records the unlock when progress is first read" })),
  // Each server syncs a linked Steam wishlist and its list feeds online on its own schedule.
  ...["**.syncedAt", "**.checkedAt"].map((p) => ({ route: "/api/wishlist", path: p, why: "each server's own background wishlist sync" })),
  // The calendar feed's secret key is made the first time game nights are listed.
  { route: "/api/game-nights", path: "feed", why: "each server makes its own calendar feed key on first view" },
];

function parseArgs(list) {
  const out = {};
  for (let i = 0; i < list.length; i++) {
    const a = list[i];
    if (!a.startsWith("--")) continue;
    const key = a.slice(2);
    out[key] = list[++i];
  }
  return out;
}

function log(...m) {
  console.log("[compare]", ...m);
}

// ---- The TS server: an export of <ref>, built with the checkout's own node_modules -------------

function prepareTs() {
  const sha = execFileSync("git", ["-C", tsRepo, "rev-parse", ref], { encoding: "utf8" }).trim();
  const dir = path.join(work, "ts");
  const stamp = path.join(dir, ".ref");
  if (fs.existsSync(stamp) && fs.readFileSync(stamp, "utf8") === sha && fs.existsSync(path.join(dir, "packages/server/dist/src/index.js"))) {
    log(`TS server ${sha.slice(0, 7)} already built`);
    return { dir, sha };
  }
  log(`exporting the TS server at ${ref} (${sha.slice(0, 7)}) from ${tsRepo}`);
  fs.rmSync(dir, { recursive: true, force: true });
  fs.mkdirSync(dir, { recursive: true });
  const tar = path.join(work, "ts.tar");
  execFileSync("git", ["-C", tsRepo, "archive", "--format=tar", "-o", tar, sha, "packages/shared", "packages/server", "package.json", "tsconfig.base.json"]);
  // Relative paths: GNU tar (Git for Windows) reads "C:" as a remote host.
  execFileSync("tar", ["-xf", "ts.tar", "-C", "ts"], { cwd: work });
  fs.rmSync(tar);
  // Link the checkout's installed packages (read-only use), but our own copies of @lootden/*.
  const theirs = path.join(tsRepo, "node_modules");
  if (!fs.existsSync(theirs)) throw new Error(`${theirs} is missing: run npm install in the TS checkout first`);
  const mods = path.join(dir, "node_modules");
  fs.mkdirSync(path.join(mods, "@lootden"), { recursive: true });
  for (const name of fs.readdirSync(theirs)) {
    if (name === "@lootden" || name === ".bin") continue;
    fs.symlinkSync(path.join(theirs, name), path.join(mods, name), "junction");
  }
  for (const pkg of ["shared", "server"]) fs.symlinkSync(path.join(dir, "packages", pkg), path.join(mods, "@lootden", pkg), "junction");
  log("building the TS server (tsc)");
  execFileSync(process.execPath, [path.join(theirs, "typescript/bin/tsc"), "-b", "packages/shared", "packages/server"], { cwd: dir, stdio: "inherit" });
  fs.writeFileSync(stamp, sha);
  return { dir, sha };
}

function buildRust() {
  log("building the Rust server (cargo build -p lootden-server)");
  execFileSync("cargo", ["build", "-p", "lootden-server"], { cwd: repo, stdio: "inherit" });
  // CARGO_TARGET_DIR lets a worktree reuse another checkout's build.
  const target = process.env.CARGO_TARGET_DIR ? path.resolve(process.env.CARGO_TARGET_DIR) : path.join(repo, "target");
  const exe = path.join(target, "debug", process.platform === "win32" ? "lootden-server.exe" : "lootden-server");
  const sha = execFileSync("git", ["-C", repo, "rev-parse", "HEAD"], { encoding: "utf8" }).trim();
  return { exe, sha };
}

// ---- A realistic test library ------------------------------------------------------------------

const CRC = (() => {
  const t = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    t[n] = c >>> 0;
  }
  return t;
})();

function crc32(buf) {
  let c = 0xffffffff;
  for (const b of buf) c = CRC[(c ^ b) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

/** A plain (stored) zip of { "path/in/zip": content }. */
function zip(files) {
  const locals = [];
  const central = [];
  let offset = 0;
  for (const [name, content] of Object.entries(files)) {
    const data = Buffer.from(content);
    const fname = Buffer.from(name);
    const crc = crc32(data);
    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(20, 4);
    local.writeUInt32LE(crc, 14);
    local.writeUInt32LE(data.length, 18);
    local.writeUInt32LE(data.length, 22);
    local.writeUInt16LE(fname.length, 26);
    locals.push(local, fname, data);
    const cen = Buffer.alloc(46);
    cen.writeUInt32LE(0x02014b50, 0);
    cen.writeUInt16LE(20, 4);
    cen.writeUInt16LE(20, 6);
    cen.writeUInt32LE(crc, 16);
    cen.writeUInt32LE(data.length, 20);
    cen.writeUInt32LE(data.length, 24);
    cen.writeUInt16LE(fname.length, 28);
    cen.writeUInt32LE(offset, 42);
    central.push(cen, fname);
    offset += 30 + fname.length + data.length;
  }
  const cdir = Buffer.concat(central);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(Object.keys(files).length, 8);
  end.writeUInt16LE(Object.keys(files).length, 10);
  end.writeUInt32LE(cdir.length, 12);
  end.writeUInt32LE(offset, 16);
  return Buffer.concat([...locals, cdir, end]);
}

/** A small solid-colour PNG, for local cover art. */
function png(w, h, [r, g, b]) {
  const chunk = (type, data) => {
    const len = Buffer.alloc(4);
    len.writeUInt32BE(data.length);
    const td = Buffer.concat([Buffer.from(type), data]);
    const crc = Buffer.alloc(4);
    crc.writeUInt32BE(crc32(td));
    return Buffer.concat([len, td, crc]);
  };
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(w, 0);
  ihdr.writeUInt32BE(h, 4);
  ihdr[8] = 8;
  ihdr[9] = 2;
  const row = Buffer.concat([Buffer.from([0]), Buffer.alloc(w * 3, Buffer.from([r, g, b]))]);
  const raw = Buffer.concat(Array.from({ length: h }, () => row));
  return Buffer.concat([Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]), chunk("IHDR", ihdr), chunk("IDAT", zlib.deflateSync(raw)), chunk("IEND", Buffer.alloc(0))]);
}

function bytes(n, seed) {
  return Buffer.alloc(n, seed);
}

/** Every kind of entry the scanner tells apart, with names like real releases. */
function buildLibrary(root) {
  const put = (rel, content) => {
    const p = path.join(root, rel);
    fs.mkdirSync(path.dirname(p), { recursive: true });
    fs.writeFileSync(p, content);
  };
  // Installed-style folders.
  put("Hollow Knight/hollow_knight.exe", bytes(4096, 1));
  put("Hollow Knight/hollow_knight_Data/resources.assets", bytes(20000, 2));
  put("Hollow Knight/cover.png", png(60, 90, [40, 60, 120]));
  put("Stardew.Valley.v1.6.8-GOG/setup_stardew_valley_1.6.8_(64bit)_(73407).exe", bytes(8192, 3));
  put("Stardew.Valley.v1.6.8-GOG/setup_stardew_valley_1.6.8_(64bit)_(73407)-1.bin", bytes(30000, 4));
  put("The Witcher 3 Wild Hunt GOTY [FitGirl Repack]/setup.exe", bytes(2048, 5));
  put("The Witcher 3 Wild Hunt GOTY [FitGirl Repack]/fg-01.bin", bytes(40000, 6));
  put("The Witcher 3 Wild Hunt GOTY [FitGirl Repack]/fg-02.bin", bytes(40000, 7));
  put("The Witcher 3 Wild Hunt GOTY [FitGirl Repack]/MD5/fitgirl-bins.md5", "sums");
  put("Disco Elysium - The Final Cut/disco.part1.rar", Buffer.concat([Buffer.from("Rar!\x1a\x07\x01\x00"), bytes(5000, 8)]));
  put("Disco Elysium - The Final Cut/disco.part2.rar", Buffer.concat([Buffer.from("Rar!\x1a\x07\x01\x00"), bytes(3000, 9)]));
  // Archives at the top level, an update and a DLC beside their game.
  fs.mkdirSync(root, { recursive: true });
  fs.writeFileSync(path.join(root, "Celeste v1.4.0.0.zip"), zip({ "Celeste/Celeste.exe": bytes(3000, 10), "Celeste/Content/levels.bin": bytes(9000, 11) }));
  fs.writeFileSync(path.join(root, "Celeste Update v1.4.0.0 to v1.4.0.1.zip"), zip({ "Celeste/Celeste.exe": bytes(3100, 12) }));
  fs.writeFileSync(path.join(root, "Hades.II.v1.0-TENOKE.7z"), Buffer.concat([Buffer.from([0x37, 0x7a, 0xbc, 0xaf, 0x27, 0x1c]), bytes(7000, 13)]));
  fs.writeFileSync(path.join(root, "Hollow Knight DLC Godmaster.zip"), zip({ "Godmaster/data.bin": bytes(2000, 14) }));
  fs.writeFileSync(path.join(root, "Baldur's Gate 3 (2023).iso"), bytes(16384, 15));
  // Emulated games.
  put("Emulation/snes/Chrono Quest (USA).sfc", bytes(8192, 16));
  put("Emulation/snes/Star Pilot (Europe) (Rev 1).smc", bytes(8192, 17));
  put("Emulation/gba/Pocket Monsters Ruby (USA, Europe).gba", bytes(8192, 18));
  put("Emulation/psx/Dragon Saga (USA) (Disc 1).bin", bytes(12000, 19));
  put("Emulation/psx/Dragon Saga (USA) (Disc 1).cue", 'FILE "Dragon Saga (USA) (Disc 1).bin" BINARY\n  TRACK 01 MODE2/2352\n    INDEX 01 00:00:00\n');
  put("Emulation/n64/Kart Racer 64 (USA).z64", bytes(8192, 20));
  put("Emulation/ps2/Shadow Realm (USA).iso", bytes(16384, 21));
  // Things a scan skips.
  put(".import-123/partial.bin", bytes(100, 22));
  put("Thumbs.db", bytes(10, 23));
}

// ---- Running the servers -----------------------------------------------------------------------

function baseEnv(data, games, port) {
  const env = { ...process.env };
  for (const k of Object.keys(env)) if (k.startsWith("LOOTDEN_") || k.startsWith("GM_")) delete env[k];
  return {
    ...env,
    LOOTDEN_DATA_DIR: data,
    LOOTDEN_GAMES_DIR: games,
    LOOTDEN_PORT: String(port),
    LOOTDEN_HOST: "127.0.0.1",
    LOOTDEN_METADATA_AUTO: "false",
    LOOTDEN_SCAN_INTERVAL_MINUTES: "0",
    LOOTDEN_WATCH: "false",
    LOOTDEN_LOG_LEVEL: "warn",
    LOOTDEN_ADMIN_USERNAME: USER,
    LOOTDEN_ADMIN_PASSWORD: PASSWORD,
  };
}

function start(name, cmd, cmdArgs, cwd, env, port) {
  const logFile = path.join(work, `${name}.log`);
  const out = fs.openSync(logFile, "w");
  const child = spawn(cmd, cmdArgs, { cwd, env, stdio: ["ignore", out, out] });
  child.on("exit", (code) => {
    if (!child.stopping) log(`${name} server exited (${code}); see ${logFile}`);
  });
  const base = `http://127.0.0.1:${port}`;
  return {
    name,
    base,
    child,
    async ready() {
      for (let i = 0; i < 240; i++) {
        if (child.exitCode !== null) throw new Error(`${name} server stopped; see ${logFile}`);
        try {
          const r = await fetch(`${base}/api/health`);
          if (r.ok) return;
        } catch {}
        await new Promise((r) => setTimeout(r, 250));
      }
      throw new Error(`${name} server didn't start; see ${logFile}`);
    },
    stop() {
      child.stopping = true;
      child.kill();
      return new Promise((r) => (child.exitCode !== null ? r() : child.on("exit", r)));
    },
  };
}

function startTs(ts, data, games) {
  return start("ts", process.execPath, ["--disable-warning=ExperimentalWarning", "packages/server/dist/src/index.js"], ts.dir, baseEnv(data, games, TS_PORT), TS_PORT);
}

function startRust(rs, data, games) {
  return start("rust", rs.exe, [], repo, baseEnv(data, games, RS_PORT), RS_PORT);
}

async function api(base, method, route, { token, body } = {}) {
  const headers = {};
  if (token) headers.authorization = `Bearer ${token}`;
  if (body !== undefined) headers["content-type"] = "application/json";
  const r = await fetch(base + route, { method, headers, body: body === undefined ? undefined : JSON.stringify(body) });
  const buf = Buffer.from(await r.arrayBuffer());
  const type = r.headers.get("content-type") ?? "";
  let json;
  if (type.includes("json")) {
    try {
      json = JSON.parse(buf.toString("utf8"));
    } catch {}
  }
  return { status: r.status, type: type.split(";")[0], json, bytes: buf.length, sha: createHash("sha256").update(buf).digest("hex").slice(0, 16) };
}

async function signIn(base, username = USER, password = PASSWORD) {
  const login = await api(base, "POST", "/api/auth/login", { body: { username, password, client: true, device: "compare-servers" } });
  if (!login.json?.token) throw new Error(`Couldn't sign in as ${username}: ${login.status} ${JSON.stringify(login.json)}`);
  return login.json.token;
}

/** A seeding call that must work. */
async function must(base, method, route, opts) {
  const r = await api(base, method, route, opts);
  if (r.status >= 300) throw new Error(`Seeding failed: ${method} ${route} -> ${r.status} ${JSON.stringify(r.json)}`);
  return r.json;
}

/**
 * Prepares the seed data folder with the TS server and signs in there, so both copies hold the
 * same tokens. A fresh folder also gets people, activity, edits, settings, a backup and metadata.
 */
async function prepareSeed(ts, data, games, fresh) {
  log(fresh ? "seeding a fresh data folder through the TS server" : "signing in on the copy of the data folder");
  fs.mkdirSync(data, { recursive: true });
  const downloads = path.join(work, "downloads");
  let list = [];
  const s = startTs(ts, data, games);
  try {
    await s.ready();
    const admin = await signIn(s.base);
    if (!fresh) return { admin, kid: args.kid ? await signIn(s.base, args.kid, args["kid-password"]) : undefined };
    const token = admin;
    await must(s.base, "POST", "/api/library/rescan", { token });
    await new Promise((r) => setTimeout(r, 1500));
    await must(s.base, "POST", "/api/users", { token, body: { username: "sam", password: "sam-password-1", displayName: "Sam" } });
    await must(s.base, "POST", "/api/users", { token, body: { username: "kiddo", password: "kiddo-password-1", displayName: "Kiddo", kidMode: true } });
    await must(s.base, "POST", "/api/me/tokens", { token, body: { name: "Playnite" } });
    await must(s.base, "PATCH", "/api/me", { token, body: { displayName: "Den Admin" } });
    list = (await must(s.base, "GET", "/api/games", { token })) ?? [];
    const byTitle = (t) => list.find((g) => g.title.toLowerCase().startsWith(t.toLowerCase()));
    for (const [i, g] of list.slice(0, 4).entries()) {
      await must(s.base, "POST", "/api/me/activity", { token, body: { gameId: g.id, device: "Living room PC", event: "installed", installPath: `C:/Games/${g.title}` } });
      await must(s.base, "POST", "/api/me/activity", { token, body: { gameId: g.id, device: "Living room PC", event: "played", seconds: 600 * (i + 1) } });
    }
    const hk = byTitle("Hollow Knight");
    if (hk) await must(s.base, "PATCH", `/api/games/${hk.id}`, { token, body: { title: "Hollow Knight Voidheart", controllerSupport: "full", together: ["couch"] } });
    const chrono = byTitle("Chrono Quest");
    if (chrono) await must(s.base, "PATCH", `/api/games/${chrono.id}`, { token, body: { kidSafe: true } });
    // Download tools pointing nowhere (port 9 refuses at once), and a downloads folder.
    fs.rmSync(downloads, { recursive: true, force: true });
    fs.mkdirSync(path.join(downloads, "Tunic.v1.2-GOG"), { recursive: true });
    fs.writeFileSync(path.join(downloads, "Tunic.v1.2-GOG", "tunic.exe"), bytes(3000, 30));
    fs.writeFileSync(path.join(downloads, "Outer.Wilds.part1.rar"), Buffer.concat([Buffer.from("Rar!\x1a\x07\x01\x00"), bytes(500, 31)]));
    await must(s.base, "PUT", "/api/connectors", {
      token,
      body: {
        qbittorrent: { url: "http://127.0.0.1:9", username: "admin", password: "secret", category: "games" },
        prowlarr: { url: "http://127.0.0.1:9", apiKey: "key", categories: [4000, 4050] },
        rules: { mustNotContain: ["cam"], minSeeders: 2, preferred: ["GOG"] },
        import: { mode: "copy", folder: downloads, pathMappings: [{ from: "/data/torrents", to: downloads }] },
      },
    });
    await seedFamily(s.base, token, list);
    await must(s.base, "PUT", "/api/backups/settings", { token, body: { daily: false, keep: 10 } });
    await must(s.base, "POST", "/api/backups", { token });
  } finally {
    await s.stop();
  }
  seedMetadata(data, list);
  // Sign in again on the finished seed, as the admin and the kid.
  const s2 = startTs(ts, data, games);
  try {
    await s2.ready();
    return { admin: await signIn(s2.base), kid: await signIn(s2.base, "kiddo", "kiddo-password-1") };
  } finally {
    await s2.stop();
  }
}

/** Family and social data: limits, a request, a time ask, shelves, a wish, a game night, a PC. */
async function seedFamily(base, token, list) {
  const users = (await must(base, "GET", "/api/users", { token })) ?? [];
  const kid = users.find((u) => u.username === "kiddo");
  const sam = users.find((u) => u.username === "sam");
  const kidToken = await signIn(base, "kiddo", "kiddo-password-1");
  await must(base, "PUT", "/api/family/settings", { token, body: { timeZone: "Europe/London" } });
  await must(base, "PUT", `/api/users/${kid.id}/limits`, { token, body: { dailyMinutes: 90, bedtime: "20:30" } });
  await must(base, "POST", "/api/requests", { token: kidToken, body: { title: "Celeste 2", note: "please" } });
  await must(base, "POST", "/api/time-requests", { token: kidToken, body: { minutes: 20, note: "boss fight" } });
  await must(base, "POST", "/api/shelves", { token, body: { name: "Couch games" } });
  await must(base, "POST", "/api/wishlist", { token, body: { title: "Hades II" } });
  const day = new Date(Date.now() + 3 * 86_400_000).toISOString().slice(0, 10);
  if (list[0]) await must(base, "POST", "/api/game-nights", { token, body: { date: day, time: "19:30", players: [kid.id, sam.id], gameId: list[0].id, title: "Friday fun" } });
  await must(base, "POST", "/api/me/presence", { token, body: { device: "Living room PC", playing: [] } });
}

/** Metadata rows as a lookup would leave them (no network needed). */
function seedMetadata(data, list) {
  const file = ["lootden.db", "game-manager.db"].map((n) => path.join(data, n)).find((p) => fs.existsSync(p));
  const db = new DatabaseSync(file);
  const rows = [
    ["Hollow Knight", "Hollow Knight", ["Platform", "Adventure"], ["Fantasy"], ["Single player"], "2017-02-24", 87.4, [{ organization: "ESRB", rating: "E10+" }, { organization: "PEGI", rating: "7" }], "full", "367520"],
    ["Stardew Valley", "Stardew Valley", ["Simulator", "Role-playing (RPG)"], ["Sandbox"], ["Single player", "Multiplayer", "Co-operative", "Split screen"], "2016-02-26", 89.1, [{ organization: "ESRB", rating: "E10+" }], "full", "413150"],
    ["The Witcher 3", "The Witcher 3: Wild Hunt", ["Role-playing (RPG)", "Adventure"], ["Action", "Fantasy", "Open world"], ["Single player"], "2015-05-19", 92.6, [{ organization: "ESRB", rating: "M" }, { organization: "PEGI", rating: "18" }], "partial", "292030"],
    ["Celeste", "Celeste", ["Platform", "Indie"], [], ["Single player"], "2018-01-25", 91, [{ organization: "ESRB", rating: "E10+" }], "full", "504230"],
    ["Chrono Quest", "Chrono Quest", ["Role-playing (RPG)"], ["Fantasy"], ["Single player"], "1995-03-11", null, [{ organization: "ESRB", rating: "E" }], null, null],
    ["Kart Racer 64", "Kart Racer 64", ["Racing"], [], ["Single player", "Multiplayer", "Split screen"], "1997-02-10", 78.2, [{ organization: "ESRB", rating: "E" }], null, null],
  ];
  const insert = db.prepare(
    "INSERT OR REPLACE INTO metadata (game_id, provider, provider_id, name, summary, cover_url, screenshots, genres, themes, game_modes, release_date, rating, age_ratings, controller_support, steam_app_id, locked, fetched_at) VALUES (?, 'igdb', ?, ?, ?, NULL, '[]', ?, ?, ?, ?, ?, ?, ?, ?, 0, '2026-12-01T10:00:00.000Z')",
  );
  for (const [i, [match, name, genres, themes, modes, date, rating, ages, controller, steam]] of rows.entries()) {
    const g = list.find((x) => x.title.toLowerCase().startsWith(match.toLowerCase()) && x.kind === "game");
    if (!g) continue;
    insert.run(g.id, String(1000 + i), name, `${name}: a summary for the comparison.`, JSON.stringify(genres), JSON.stringify(themes), JSON.stringify(modes), date, rating, JSON.stringify(ages), controller, steam);
  }
  db.close();
}

// ---- Comparing ---------------------------------------------------------------------------------

function routeMatches(pattern, route) {
  if (pattern === "*") return true;
  // A "*" segment matches any one path segment (an id).
  const a = pattern.split("/");
  const b = route.split("?")[0].split("/");
  return a.length === b.length && a.every((s, i) => s === "*" || s === b[i]);
}

function pathMatches(pattern, p) {
  if (pattern.startsWith("**.")) return p === pattern.slice(3) || p.endsWith(`.${pattern.slice(3)}`) || p.endsWith(`]${pattern.slice(3)}`);
  const a = pattern.split(".");
  const b = p.split(".");
  return a.length === b.length && a.every((s, i) => s === "*" || s === b[i]);
}

function known(route, p) {
  return KNOWN.find((k) => routeMatches(k.route, route) && pathMatches(k.path, p));
}

/** Differences between two JSON values as [path, ts, rust]. Arrays of objects with ids are matched by id. */
function diff(a, b, p = "", out = []) {
  if (JSON.stringify(a) === JSON.stringify(b)) return out;
  const isObj = (v) => v && typeof v === "object" && !Array.isArray(v);
  if (Array.isArray(a) && Array.isArray(b)) {
    const keyed = (arr) => arr.every((x) => isObj(x) && ("id" in x || "name" in x));
    if (keyed(a) && keyed(b)) {
      const key = (x) => String(x.id ?? x.name);
      const mb = new Map(b.map((x) => [key(x), x]));
      const ma = new Map(a.map((x) => [key(x), x]));
      for (const x of a) {
        const at = `${p}[${key(x)}]`;
        if (!mb.has(key(x))) out.push([at, x, undefined]);
        else diff(x, mb.get(key(x)), at, out);
      }
      for (const x of b) if (!ma.has(key(x))) out.push([`${p}[${key(x)}]`, undefined, x]);
      const order = (arr) => arr.map(key).filter((k) => ma.has(k) && mb.has(k));
      if (JSON.stringify(order(a)) !== JSON.stringify(order(b))) out.push([`${p}(order)`, order(a), order(b)]);
      return out;
    }
    const n = Math.max(a.length, b.length);
    for (let i = 0; i < n; i++) diff(a[i], b[i], `${p}[${i}]`, out);
    return out;
  }
  if (isObj(a) && isObj(b)) {
    for (const k of new Set([...Object.keys(a), ...Object.keys(b)])) {
      // A field the Rust server adds is allowed (the API may grow); a missing or changed one isn't.
      if (!(k in a)) {
        out.push([p ? `${p}.${k}` : k, "(absent)", b[k]]);
        continue;
      }
      diff(a[k], b[k], p ? `${p}.${k}` : k, out);
    }
    return out;
  }
  out.push([p || "(root)", a, b]);
  return out;
}

/**
 * Library management and Discover routes (workstream D) that answer from the database alone.
 * The calendar, Discover lists, videos rows, free games, time to beat and update notes ask the
 * internet, so they aren't compared.
 */
const LIBRARY_ROUTES = ["/api/library/refresh", "/api/library/dlc", "/api/direct", "/api/scans", "/api/videos/groups"];

/** The routes to compare as the admin: the whole list, and every game's detail, cover and first file. */
async function adminRoutes(base, token) {
  const list = [
    "/api/health",
    "/api/auth/providers",
    "/api/me",
    "/api/me/games",
    "/api/me/security",
    "/api/me/sso",
    "/api/me/tokens",
    "/api/users",
    "/api/games",
    "/api/games?search=hollow",
    "/api/games?platform=snes",
    "/api/games?sort=added&desc=true",
    "/api/games?sort=release",
    "/api/games?sort=rating&desc=true",
    "/api/games?sort=size",
    "/api/games?genre=Platform",
    "/api/games?limit=3",
    "/api/genres",
    "/api/platforms",
    "/api/library/stats",
    "/api/metadata/status",
    "/api/settings/integrations",
    "/api/backups",
    "/api/connectors",
    "/api/downloads",
    "/api/downloads/folder",
    "/api/avatars/compare",
    ...LIBRARY_ROUTES,
    ...FAMILY_ROUTES,
    "/api/family/paused",
    "/api/family/recap",
    "/api/family/achievements",
    "/api/pcs",
    "/api/pcs/targets",
    "/api/chat",
    "/api/denduty",
    "/api/news/feeds",
    ...PLAY_ROUTES,
    "/api/alerts",
    "/api/emulation/bios",
    "/api/emulation/ps2-browser",
    "/api/addons",
    "/api/store-games/custom",
    "/api/truck-mod-list",
    "/api/truck-load-orders",
    // Wishlist prices, Discord and Home Assistant (PR #17).
    "/api/wishlist/prices",
    "/api/discord",
    "/api/homeassistant",
    "/api/homeassistant/pcs",
    // Bandit, the AI helper (no key: what each switch and limit says, and the usage table).
    ...HELPER_ROUTES,
    "/api/helper/settings",
    "/api/helper/usage",
    "/api/users/999999/helper",
  ];
  const games = (await api(base, "GET", "/api/games", { token })).json ?? [];
  for (const g of games) list.push(`/api/games/${g.id}`, `/api/games/${g.id}/cover`, `/api/games/${g.id}/files/0`);
  // Emulation, saves and add-on routes per game: the first few PC games and of each emulated system.
  const pick = [...games.filter((g) => g.platform === "pc").slice(0, 3), ...[...new Map(games.filter((g) => g.platform !== "pc").map((g) => [g.platform, g])).values()].slice(0, 12)];
  for (const g of pick) for (const r of ["journal", "rom-check", "licences", "workshop", "saves"]) list.push(`/api/games/${g.id}/${r}`);
  for (const g of games.slice(0, 3)) for (const r of ["earners", "lock", "shelves", "sessions", "achievements", "stream-hosts"]) list.push(`/api/games/${g.id}/${r}`);
  const users = (await api(base, "GET", "/api/users", { token })).json ?? [];
  for (const u of users) list.push(`/api/users/${u.id}/limits`, `/api/users/${u.id}/card`, `/api/users/${u.id}/helper`);
  const backups = (await api(base, "GET", "/api/backups", { token })).json?.backups ?? [];
  for (const b of backups) list.push(`/api/backups/${encodeURIComponent(b.name)}`);
  return list;
}

/** Library extras, emulation, saves and add-ons everyone's apps ask for (no network lookups). */
const PLAY_ROUTES = [
  "/api/emulation",
  "/api/recomps",
  "/api/saves",
  "/api/store-games",
  "/api/store-games/plays",
  "/api/backlog",
  "/api/stats/library",
];

/** Bandit routes everyone's app asks for. */
const HELPER_ROUTES = ["/api/me/helper"];

/** Family and social routes everyone's apps ask for (workstream B). */
const FAMILY_ROUTES = [
  "/api/family/settings",
  "/api/me/allowance",
  "/api/me/progress",
  "/api/me/celebrations",
  "/api/me/achievements",
  "/api/me/play-history?days=7&tz=Europe/London",
  "/api/time-requests",
  "/api/shelves",
  "/api/requests",
  "/api/wishlist",
  "/api/game-nights",
  "/api/family/now-playing",
  "/api/screenshots",
  "/api/family/wall",
  "/api/chat/status",
  "/api/push",
  "/api/news",
];

/** What a kid's app asks for, and an admin-only route the kid must be refused. */
async function kidRoutes(base, token) {
  const list = ["/api/me", "/api/me/games", "/api/games", "/api/genres", "/api/platforms", "/api/library/stats", "/api/users", "/api/connectors", ...FAMILY_ROUTES, ...PLAY_ROUTES, ...HELPER_ROUTES, "/api/helper/settings", "/api/chat", "/api/pcs", "/api/alerts", "/api/emulation/bios", "/api/wishlist/prices"];
  const games = (await api(base, "GET", "/api/games", { token })).json ?? [];
  for (const g of games) list.push(`/api/games/${g.id}`, `/api/games/${g.id}/lock`, `/api/games/${g.id}/sessions`);
  return list;
}

const show = (v) => {
  const s = v === undefined ? "(missing)" : JSON.stringify(v);
  return s.length > 160 ? `${s.slice(0, 157)}...` : s;
};

async function compare(tsS, rsS, who, token, list, result) {
  log(`comparing ${list.length} requests as ${who}`);
  for (const [n, route] of list.entries()) {
    if (n && n % 500 === 0) log(`${who}: ${n} of ${list.length}`);
    const [a, b] = [await api(tsS.base, "GET", route, { token }), await api(rsS.base, "GET", route, { token })];
    const found = [];
    if (a.status !== b.status) found.push(["(status)", a.status, b.status]);
    if (a.json !== undefined || b.json !== undefined) diff(a.json, b.json, "", found);
    else if (a.status === 200 && (a.sha !== b.sha || a.type !== b.type)) found.push(["(body)", `${a.type} ${a.bytes} B ${a.sha}`, `${b.type} ${b.bytes} B ${b.sha}`]);
    const label = `${who} ${route}`;
    result.routes.push(label);
    const problems = found.filter(([p]) => !known(route, p));
    if (!found.length) result.same.push(label);
    else if (!problems.length) result.expectedOnly.push(label);
    for (const [p, x, y] of found) {
      const k = known(route, p);
      (k ? result.expected : result.problems).push({ route: label, path: p, ts: x, rust: y, why: k?.why });
    }
  }
}

function report(result, ts, rs, dataNote, gamesNote) {
  const failing = new Set(result.problems.map((p) => p.route));
  const lines = [
    "# TS vs Rust server comparison",
    "",
    `- TS server: ${ref} (${ts.sha.slice(0, 7)}); Rust server: ${rs.sha.slice(0, 7)}`,
    `- Data: ${dataNote}; games: ${gamesNote}`,
    `- Requests: ${result.routes.length}; identical: ${result.same.length}; expected differences only: ${result.expectedOnly.length}; with problems: ${failing.size}`,
    "",
    "## Problems",
    "",
  ];
  if (!result.problems.length) lines.push("None.");
  for (const p of result.problems) lines.push(`- \`${p.route}\` \`${p.path}\`: TS ${show(p.ts)}, Rust ${show(p.rust)}`);
  lines.push("", "## Expected differences", "");
  if (!result.expected.length) lines.push("None.");
  for (const p of result.expected) lines.push(`- \`${p.route}\` \`${p.path}\` (${p.why}): TS ${show(p.ts)}, Rust ${show(p.rust)}`);
  lines.push("", "## Identical", "", ...result.same.map((r) => `- \`${r}\``), "");
  return lines.join("\n");
}

async function main() {
  fs.mkdirSync(work, { recursive: true });
  const ts = prepareTs();
  const rs = buildRust();
  const games = args.games ? path.resolve(args.games) : path.join(work, "games");
  if (!args.games) {
    fs.rmSync(games, { recursive: true, force: true });
    buildLibrary(games);
    log(`built a test library in ${games}`);
  }
  const seed = path.join(work, "data-seed");
  fs.rmSync(seed, { recursive: true, force: true });
  if (args.data) fs.cpSync(path.resolve(args.data), seed, { recursive: true });
  const tokens = await prepareSeed(ts, seed, games, !args.data);
  const token = tokens.admin;
  const [dataTs, dataRs] = [path.join(work, "data-ts"), path.join(work, "data-rust")];
  for (const d of [dataTs, dataRs]) {
    fs.rmSync(d, { recursive: true, force: true });
    fs.cpSync(seed, d, { recursive: true });
  }
  const tsS = startTs(ts, dataTs, games);
  const rsS = startRust(rs, dataRs, games);
  try {
    await Promise.all([tsS.ready(), rsS.ready()]);
    // Both scan on start; scan again so both see the same folder state.
    await api(tsS.base, "POST", "/api/library/rescan", { token });
    await api(rsS.base, "POST", "/api/library/rescan", { token });
    await new Promise((r) => setTimeout(r, 1500));
    const result = { routes: [], same: [], expectedOnly: [], expected: [], problems: [] };
    await compare(tsS, rsS, "admin", token, await adminRoutes(tsS.base, token), result);
    if (tokens.kid) await compare(tsS, rsS, "kid", tokens.kid, await kidRoutes(tsS.base, tokens.kid), result);
    const text = report(result, ts, rs, args.data ? `copy of ${args.data}` : "seeded by the TS server", args.games ? games : "built test library");
    fs.writeFileSync(path.join(work, "report.md"), text);
    console.log(text);
    process.exitCode = result.problems.length ? 1 : 0;
  } finally {
    await Promise.all([tsS.stop(), rsS.stop()]);
  }
}

main().catch((e) => {
  console.error(e);
  process.exitCode = 2;
});
