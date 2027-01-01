// Starts a private copy of the register in a temporary folder for every test
// file. It NEVER talks to the real EET: production_url always points nowhere.
const { chromium } = require("playwright");
const { spawn } = require("node:child_process");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const http = require("node:http");
const net = require("node:net");
const os = require("node:os");
const path = require("node:path");
const { stopProcessTree, removeTree } = require("./teardown.cjs");

const APP = path.join(__dirname, "..");
const OFFICIAL_TEST_EET = "https://pg.trzbyeet.gov.cz/eet/services/EETServiceSOAP/v4";
const NOWHERE = "http://127.0.0.1:9/none";
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const freePort = () =>
  new Promise((resolve) => {
    const s = net.createServer().listen(0, "127.0.0.1", () => {
      const { port } = s.address();
      s.close(() => resolve(port));
    });
  });

function binary() {
  const name = process.platform === "win32" ? "pos.exe" : "pos";
  const target = process.env.CARGO_TARGET_DIR || path.join(APP, "..", "target");
  const file = process.env.POS_BIN || path.join(target, "debug", name);
  if (!fs.existsSync(file)) throw new Error(`${file} not found - run "cargo build -p pos" first`);
  return file;
}

// The shop's config.toml, but with EET addresses that cannot reach the real EET.
function configFor({ port, eetUrl = NOWHERE, eetTimeoutMs = 2000, autoUpdate = false, scannerMode, polePort, liveCert }) {
  const set = (text, key, value) => {
    const re = new RegExp(`^${key}\\s*=.*$`, "m");
    assert.match(text, re, `config.toml has no "${key}"`);
    return text.replace(re, `${key} = ${value}`);
  };
  let cfg = fs.readFileSync(path.join(APP, "config.toml"), "utf8");
  cfg = set(cfg, "port", port);
  cfg = set(cfg, "playground_url", JSON.stringify(eetUrl));
  cfg = set(cfg, "production_url", JSON.stringify(NOWHERE));
  cfg = set(cfg, "send_timeout_ms", eetTimeoutMs);
  if (scannerMode !== undefined) cfg = set(cfg, "scanner_mode", JSON.stringify(scannerMode));
  if (polePort !== undefined) cfg = set(cfg, "pole_port", JSON.stringify(polePort));
  if (liveCert) {
    cfg = set(cfg, "eic", JSON.stringify("CZ12345678"));
    cfg = set(cfg, "cert_path", JSON.stringify("certs/live.p12"));
    cfg = set(cfg, "cert_password", JSON.stringify("oldPass1"));
  }
  return set(cfg, "auto_update", String(autoUpdate));
}

// liveCert: the register holds a certificate it takes for a real one (a throwaway test CA, which
// the program trusts only while production_url points to this computer).
async function startApp({ eetUrl = NOWHERE, eetTimeoutMs = 2000, aresUrl, scannerMode, polePort, liveCert } = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "pos-e2e-"));
  const port = await freePort();
  fs.writeFileSync(path.join(dir, "config.toml"), configFor({ port, eetUrl, eetTimeoutMs, scannerMode, polePort, liveCert }));
  fs.cpSync(path.join(APP, "certs"), path.join(dir, "certs"), { recursive: true });
  const exe = path.join(dir, path.basename(binary()));
  fs.copyFileSync(binary(), exe);
  fs.chmodSync(exe, 0o755);
  const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !k.startsWith("POS_")));
  if (aresUrl) env.POS_ARES_URL = aresUrl;
  if (liveCert) {
    fs.copyFileSync(path.join(APP, "testdata", "renewal-old.p12"), path.join(dir, "certs", "live.p12"));
    env.POS_TEST_EET_PROD_CA_PEM = path.join(APP, "testdata", "renewal-ca.pem");
  }
  const child = spawn(exe, [], { cwd: dir, stdio: "ignore", env });
  const url = `http://127.0.0.1:${port}`;
  const get = (u) => fetch(url + u).then((r) => r.json());
  const post = async (u, body = {}) => {
    const r = await fetch(url + u, {
      method: "POST",
      headers: { "X-Requested-With": "pos-ui", "Content-Type": "application/json" },
      body: JSON.stringify(body),
    });
    return { status: r.status, ...(await r.json()) };
  };
  for (let i = 0; ; i++) {
    if (await fetch(url + "/api/ready").then((r) => r.ok, () => false)) break;
    if (i > 100) throw new Error("the register did not start");
    await sleep(100);
  }
  const stop = async () => {
    await stopProcessTree(child);
    await removeTree(dir);
  };
  const receipts = async () => (await get("/api/receipts?limit=100")).receipts;
  const lastText = async () => (await get(`/api/receipts/${(await receipts())[0].receipt_no}`)).text;
  return { url, dir, get, post, stop, receipts, lastText };
}

// Stand-in for the EET server: "ok" confirms, "hang" never answers, stop() = offline.
async function fakeEet(mode = "ok") {
  const port = await freePort();
  const sockets = new Set();
  const messages = [];
  let server;
  const start = () =>
    new Promise((resolve) => {
      server = http.createServer((req, res) => {
        if (req.method !== "POST") return res.end(); // a port probe of the machine, not a receipt
        let body = "";
        req.on("data", (d) => (body += d));
        req.on("end", () => {
          const attr = (n) => (body.match(new RegExp(`${n}="([^"]+)"`)) || [])[1];
          messages.push({ no: attr("porad_cis"), amount: attr("celk_trzba"), body });
          if (mode === "hang") return;
          res.end(`<Odpoved><Potvrzeni pok="${`POK-${attr("porad_cis")}-`.padEnd(39, "0")}"/></Odpoved>`);
        });
      });
      server.on("connection", (c) => { sockets.add(c); c.on("close", () => sockets.delete(c)); });
      server.listen(port, "127.0.0.1", resolve);
    });
  const stop = () =>
    new Promise((resolve) => {
      if (!server.listening) return resolve();
      server.close(resolve);
      for (const c of sockets) c.destroy();
    });
  await start();
  return { url: `http://127.0.0.1:${port}/eet`, messages, start, stop };
}

// A cashier in front of the screen. `errors` collects JavaScript errors.
async function openCashier(app, { ares = true, lang = "cs", viewport = { width: 1280, height: 720 }, deviceScaleFactor = 1 } = {}) {
  const browser = await chromium.launch();
  const context = await browser.newContext({ viewport, deviceScaleFactor, acceptDownloads: true });
  // The tests read the Czech texts and do not wait for the loading screen.
  await context.addInitScript((lang) => {
    if (location.protocol !== "http:") return; // blank pages have no storage
    if (!localStorage.getItem("pos_lang")) localStorage.setItem("pos_lang", lang);
    if (lang === "cs") sessionStorage.setItem("splashSeen", "1");
  }, lang);
  const errors = [];
  context.on("page", (p) => p.on("pageerror", (e) => errors.push(e.message)));
  if (ares) {
    // Fixed answer, so the tests do not depend on the internet.
    await context.route("**/api/ares/*", (r) =>
      r.fulfill({ json: { found: true, company: {
        ico: "27082440", name: "Alza.cz a.s.", dic: "CZ27082440", ended: false,
        address: "Jankovcova 1522/53, Holešovice, 17000 Praha 7" } } }));
  }
  const page = await context.newPage();
  page.setDefaultTimeout(8000);
  await page.goto(app.url);
  await page.waitForSelector("#grid button");
  // The grid can appear before the config: a scan before that is ignored as "scanner off".
  await page.waitForFunction(() => !!state.config);
  const visible = (id) => page.evaluate((i) => !document.getElementById(i).classList.contains("hidden"), id);
  const shown = (id) => page.waitForSelector(`#${id}:not(.hidden)`);
  return {
    browser, context, page, errors, visible, shown,
    // A scanner types very fast and ends with Enter; a person types slowly.
    scan: async (code) => {
      // A scan that is refused at once never asks for a barcode, so waiting for one only costs the timeout.
      const target = `/api/barcode/${encodeURIComponent(String(code).trim())}`;
      const lookup = page.waitForResponse((r) => r.url().endsWith(target), { timeout: 1000 }).catch(() => null);
      // A scanner sends its keys as one burst. Sent one round trip at a time, a busy machine can
      // stall between two keys, and the register then takes the burst for typing and drops a character.
      await page.evaluate((keys) => {
        const targetEl = document.activeElement || document.body;
        for (const key of [...keys, "Enter"]) {
          targetEl.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
        }
      }, code);
      const answer = await lookup;
      if (answer) await answer.finished();
      // The page reads the answer and draws the cart a moment after the response ends.
      await page.evaluate(() => new Promise((done) => setTimeout(done, 0)));
    },
    type: async (text) => {
      await page.keyboard.type(text, { delay: 110 });
      await page.waitForTimeout(120);
    },
    async add(price, position = 1) {
      await this.type(price);
      const group = await page.evaluate((n) => state.buttons.find((b) => b.position === n).group, position);
      if (await visible("groups")) await page.click(`#groups button[data-group="${group}"]`);
      await page.click(`#grid button[data-pos="${position}"]`);
      if (await visible("modal")) await page.click("#modal-yes"); // "really this much?"
    },
    async pay(method) {
      await shown("pay-modal");
      await page.click(`#pm-${method}`);
      await page.click("#pay-confirm");
      return this.finish();
    },
    async finish() {
      await shown("sale-done");
      const text = await app.lastText();
      await page.click("#done-ok");
      await page.waitForSelector("#pay-modal", { state: "hidden" });
      return text;
    },
    async pickStorno(receiptNo) {
      await page.click("#btn-storno");
      await page.fill("#storno-input", String(receiptNo));
      await page.click("#storno-show");
      await shown("storno-preview");
      await page.waitForFunction((n) => stornoReceiptNo === n, receiptNo);
      await page.waitForFunction(() => stornoPreview !== null);
    },
    async confirmStorno({ keepRefundModal = false } = {}) {
      await page.click("#storno-confirm");
      await page.waitForSelector("#storno-modal", { state: "hidden" });
      if (!keepRefundModal && (await visible("refund-modal"))) {
        await page.click("#refund-ok");
        await page.waitForSelector("#refund-modal", { state: "hidden" });
      }
    },
    cart: () => page.evaluate(() => state.cart.map((x) => x.label)),
  };
}

// The register looks for lost answers every 10 s and retries 2 s after one. A check that finds
// a saved sale clears the cart on screen, so a test that loses an answer holds the checks from
// before the loss until its own steps are done.
async function holdRecoveryChecks(page) {
  await page.evaluate(() => {
    window.realRecoveryCheck = window.reconcilePendingCheckout;
    window.reconcilePendingCheckout = async () => {};
  });
  return {
    release: () => page.evaluate(() => { window.reconcilePendingCheckout = window.realRecoveryCheck; }),
  };
}

module.exports = { APP, binary, configFor, freePort, startApp, fakeEet, openCashier, holdRecoveryChecks, sleep, OFFICIAL_TEST_EET };
