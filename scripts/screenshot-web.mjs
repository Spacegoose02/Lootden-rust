// Screenshots of the web UI in headless Edge or Chrome, driven over the DevTools protocol
// (Node 22+, no packages). Signs in, opens each page, saves a PNG, and reports console errors.
//
//   node scripts/screenshot-web.mjs --url http://localhost:8099 --user admin --password <pw> \
//        --out docs/phase-2 [--browser "C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe"]
//
// Pages and steps are in SHOTS below; a step can run JavaScript in the page (clicks, keys)
// before the picture is taken.

import { spawn } from "node:child_process";
import { mkdirSync, writeFileSync, mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";

const arg = (name, fallback) => {
  const i = process.argv.indexOf(`--${name}`);
  return i > 0 ? process.argv[i + 1] : fallback;
};
const base = arg("url", "http://localhost:8099");
const user = arg("user", "admin");
const password = arg("password", "");
const out = arg("out", "docs/phase-2");
const only = arg("only", "");
const browser = arg("browser", process.platform === "win32" ? "C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe" : "chromium");
const width = Number(arg("width", "1400"));
const height = Number(arg("height", "900"));

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/** name, path, optional script run after load, optional theme id. */
const SHOTS = [
  { name: "web-home", path: "/" },
  { name: "web-library-grid", path: "/library", before: () => localStorage.removeItem("lootden.view.1.library") },
  { name: "web-library-compact", path: "/library", view: { mode: "compact", group: "none" } },
  { name: "web-library-covers", path: "/library", view: { mode: "covers", group: "none" } },
  { name: "web-library-list-by-genre", path: "/library", view: { mode: "list", group: "genre" } },
  { name: "web-library-filtered", path: "/library?search=a&sort=rating&controller=any" },
  { name: "web-game", path: "/games/FIRST" },
  { name: "web-game-files", path: "/games/FIRST?tab=files" },
  { name: "web-game-admin", path: "/games/FIRST?tab=admin" },
  { name: "web-settings-themes", path: "/settings/themes" },
  { name: "web-settings-library", path: "/settings/library" },
  { name: "web-settings-downloads", path: "/settings/downloads" },
  { name: "web-settings-services", path: "/settings/services" },
  { name: "web-settings-backups", path: "/settings/backups" },
  { name: "web-theme-daylight", path: "/library", theme: "daylight" },
  { name: "web-theme-laser-grid", path: "/", theme: "laser-grid" },
  { name: "web-theme-c64", path: "/library", theme: "c64" },
  { name: "web-not-yet", path: "/nowhere" },
  { name: "web-apps", path: "/apps" },
  { name: "web-settings-content", path: "/settings/content" },
  { name: "web-settings-sources", path: "/settings/sources" },
  { name: "web-settings-pcs", path: "/settings/pcs" },
  { name: "web-settings-denduty", path: "/settings/denduty" },
  { name: "web-settings-chat", path: "/settings/chat" },
  { name: "web-settings-homeassistant", path: "/settings/homeassistant" },
  { name: "web-settings-discord", path: "/settings/discord" },
  { name: "web-settings-steam", path: "/settings/steam" },
  { name: "web-settings-roblox", path: "/settings/roblox" },
  { name: "web-settings-wanted", path: "/settings/wanted" },
  { name: "web-settings-safety", path: "/settings/safety" },
  { name: "web-downloads-links", path: "/downloads?tab=links" },
  { name: "web-news", path: "/news" },
  { name: "web-profile", path: "/profile" },
  { name: "web-updates", path: "/updates" },
  { name: "web-downloads", path: "/downloads" },
  { name: "web-emulation", path: "/emulation" },
  { name: "web-emulator-setup", path: "/emulation/setup" },
  { name: "web-play-in-browser", path: "/play/ROM" },
  { name: "web-store-game", path: "/store/gog/demo?title=Portal%202" },
  { name: "web-requests", path: "/requests" },
  { name: "web-wishlist", path: "/wishlist" },
  { name: "web-game-night", path: "/game-night" },
  { name: "web-family-wall", path: "/screenshots" },
  { name: "web-library-shelves", path: "/library?tab=shelves" },
  { name: "web-library-family", path: "/library?tab=family" },
  { name: "web-library-backlog", path: "/library?tab=backlog" },
  { name: "web-library-stats", path: "/library?tab=stats" },
  { name: "web-discover", path: "/discover" },
  { name: "web-discover-free", path: "/discover?tab=free", steps: [{ wait: 8000 }] },
  { name: "web-calendar", path: "/calendar" },
  // Keyboard: three presses of the right arrow and two down from the library, with the selection box.
  // Bandit: Settings without a key (and with one, run against ANTHROPIC_BASE_URL pointing at a
  // stand-in API), and the corner chat answering on a game's page.
  { name: "web-bandit-settings", path: "/settings/helper" },
  { name: "web-bandit-chat", path: "/games/FIRST", steps: [{ click: ".bandit-fab" }, { wait: 600 }, { click: ".bandit-form textarea" }, { text: "How do I beat the Mantis Lords?" }, { click: ".bandit-form button.primary" }, { wait: 3000 }] },
  { name: "web-keyboard-nav", path: "/library", view: { mode: "grid", group: "none" }, keys: ["ArrowDown", "ArrowDown", "ArrowDown", "ArrowRight", "ArrowRight", "ArrowDown"] },
];

class Cdp {
  constructor(ws) {
    this.ws = ws;
    this.id = 0;
    this.pending = new Map();
    this.events = [];
    ws.onmessage = (m) => {
      const msg = JSON.parse(m.data);
      if (msg.id && this.pending.has(msg.id)) {
        const { resolve, reject } = this.pending.get(msg.id);
        this.pending.delete(msg.id);
        if (msg.error) reject(new Error(msg.error.message));
        else resolve(msg.result);
      } else if (msg.method) this.events.push(msg);
    };
  }
  send(method, params = {}) {
    const id = ++this.id;
    this.ws.send(JSON.stringify({ id, method, params }));
    return new Promise((resolve, reject) => this.pending.set(id, { resolve, reject }));
  }
  async eval(expression) {
    const r = await this.send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
    if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text);
    return r.result.value;
  }
}

async function main() {
  mkdirSync(out, { recursive: true });
  const profile = mkdtempSync(path.join(tmpdir(), "lootden-shot-"));
  const port = 9300 + Math.floor(Math.random() * 500);
  const proc = spawn(browser, [`--headless=new`, `--remote-debugging-port=${port}`, `--user-data-dir=${profile}`, `--window-size=${width},${height}`, "--no-first-run", "--hide-scrollbars", "about:blank"], { stdio: "ignore" });
  let target;
  for (let i = 0; i < 50 && !target; i++) {
    await sleep(200);
    try {
      const list = await (await fetch(`http://127.0.0.1:${port}/json`)).json();
      target = list.find((t) => t.type === "page");
    } catch {}
  }
  if (!target) throw new Error("browser did not start");
  const ws = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((r) => (ws.onopen = r));
  const cdp = new Cdp(ws);
  await cdp.send("Page.enable");
  await cdp.send("Runtime.enable");
  await cdp.send("Log.enable");
  await cdp.send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });

  const go = async (url) => {
    await cdp.send("Page.navigate", { url });
    for (let i = 0; i < 100; i++) {
      await sleep(150);
      const ready = await cdp.eval("document.readyState").catch(() => "");
      if (ready === "complete") break;
    }
  };
  // Waits for the app to draw something other than "Loading…".
  const settle = async () => {
    for (let i = 0; i < 80; i++) {
      await sleep(250);
      const busy = await cdp
        .eval(`(() => { const m = document.querySelector('#main'); if (!m || !m.innerText.trim()) return true; return /Loading/.test(m.innerText) || !!document.querySelector('.skeleton'); })()`)
        .catch(() => true);
      if (!busy) break;
    }
    // Images and the cover fade-in.
    await sleep(1200);
  };

  // Sign in: the session cookie is set for the page's origin.
  await go(base + "/");
  const login = await cdp.eval(`fetch('/api/auth/login', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ username: ${JSON.stringify(user)}, password: ${JSON.stringify(password)} }) }).then(r => r.status)`);
  if (login !== 200) throw new Error(`sign-in answered ${login}`);
  const first = await cdp.eval(`fetch('/api/games?sort=rating&order=desc').then(r => r.json()).then(g => g[0]?.id ?? '')`);
  // An emulated game, for the in-browser player.
  const rom = await cdp.eval(`fetch('/api/games?platform=snes').then(r => r.json()).then(g => g[0]?.id ?? '')`);
  const me = await cdp.eval(`fetch('/api/me').then(r => r.json()).then(m => m.user?.id ?? m.role)`);

  const report = [];
  for (const shot of SHOTS) {
    if (only && !shot.name.includes(only)) continue;
    cdp.events.length = 0;
    await go(base + "/");
    await cdp.eval(`(() => {
      localStorage.setItem('gm-theme', ${JSON.stringify(shot.theme ?? "wavelength")});
      ${shot.view ? `localStorage.setItem('lootden.view.${me}.library', ${JSON.stringify(JSON.stringify(shot.view))});` : `localStorage.removeItem('lootden.view.${me}.library');`}
    })()`);
    await go(base + shot.path.replace("FIRST", first).replace("ROM", rom));
    await settle();
    for (const key of shot.keys ?? []) {
      const code = { ArrowDown: 40, ArrowUp: 38, ArrowLeft: 37, ArrowRight: 39 }[key] ?? 0;
      await cdp.send("Input.dispatchKeyEvent", { type: "keyDown", key, code: key, windowsVirtualKeyCode: code });
      await cdp.send("Input.dispatchKeyEvent", { type: "keyUp", key, code: key, windowsVirtualKeyCode: code });
      await sleep(250);
    }
    if (shot.keys) await sleep(600);
    // Steps: click an element (by selector), type text into the focused one, or wait.
    for (const step of shot.steps ?? []) {
      if (step.click) await cdp.eval(`document.querySelector(${JSON.stringify(step.click)})?.click(), document.querySelector(${JSON.stringify(step.click)})?.focus()`);
      if (step.text) await cdp.send("Input.insertText", { text: step.text });
      await sleep(step.wait ?? 250);
    }
    const { data } = await cdp.send("Page.captureScreenshot", { format: "png" });
    writeFileSync(path.join(out, `${shot.name}.png`), Buffer.from(data, "base64"));
    const errors = cdp.events
      .filter((e) => (e.method === "Runtime.exceptionThrown") || (e.method === "Log.entryAdded" && e.params.entry.level === "error") || (e.method === "Runtime.consoleAPICalled" && e.params.type === "error"))
      .map((e) => e.params.exceptionDetails?.exception?.description ?? e.params.entry?.text ?? e.params.args?.map((a) => a.value ?? a.description).join(" "))
      // dx's index.html imports a web font the page's policy blocks; harmless (see HANDOFF).
      .filter((t) => !/fonts\.googleapis/.test(t ?? ""));
    const focused = shot.keys ? await cdp.eval(`document.activeElement?.getAttribute('aria-label') ?? document.activeElement?.textContent?.slice(0, 40)`) : undefined;
    const title = await cdp.eval(`document.querySelector('main h1, main h2, .settings-title')?.textContent ?? ''`).catch(() => "");
    report.push({ name: shot.name, path: shot.path, title, errors, focused });
    console.log(`${shot.name}: ${title}${focused ? ` · focus on ${focused}` : ""}${errors.length ? ` · ERRORS: ${errors.join(" | ")}` : ""}`);
  }
  writeFileSync(path.join(out, "report.json"), JSON.stringify(report, null, 2));
  ws.close();
  proc.kill();
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
