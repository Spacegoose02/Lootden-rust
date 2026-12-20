// Writes the TS app's constant tables (PLATFORMS, EMULATORS, RECOMPS, ...) as JSON into
// crates/lootden-shared/data/, so the Rust server serves exactly the same lists.
//
//   node scripts/export-shared-data.mjs [path to the TS checkout, default ../lootden]
//
// Reads packages/shared/src from origin/main (git archive, so the checkout is never touched),
// bundles it with esbuild (fetched by npx into a temp folder) and imports the result.
import { execFileSync } from "node:child_process";
import { mkdtempSync, mkdirSync, writeFileSync, rmSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const TABLES = ["PLATFORMS", "EMULATORS", "RECOMPS", "ARCADE_GAMES", "RETROARCH_CORES"];

const repo = path.resolve(fileURLToPath(new URL("..", import.meta.url)));
const ts = path.resolve(process.argv[2] ?? path.join(repo, "..", "lootden"));
const work = mkdtempSync(path.join(os.tmpdir(), "lootden-shared-"));
try {
  const tar = path.join(work, "shared.tar");
  execFileSync("git", ["-C", ts, "archive", "-o", tar, "origin/main", "packages/shared/src"]);
  execFileSync("tar", ["-xf", tar, "-C", work]);
  const out = path.join(work, "shared.mjs");
  execFileSync("npx", ["--yes", "esbuild@0.24", path.join(work, "packages/shared/src/index.ts"), "--bundle", "--format=esm", "--platform=node", `--outfile=${out}`], {
    stdio: "inherit",
    shell: process.platform === "win32",
  });
  const shared = await import(pathToFileURL(out).href);
  const dir = path.join(repo, "crates", "lootden-shared", "data");
  mkdirSync(dir, { recursive: true });
  for (const name of TABLES) {
    if (shared[name] === undefined) throw new Error(`${name} is not exported by packages/shared`);
    writeFileSync(path.join(dir, `${name.toLowerCase().replace(/_/g, "-")}.json`), JSON.stringify(shared[name], null, 2) + "\n");
    console.log(`wrote ${name}`);
  }
} finally {
  rmSync(work, { recursive: true, force: true });
}
