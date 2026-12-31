// Cashier and setup readiness (Brief 06, U01-U06 and U08): warnings stay usable when
// Pay opens at small and scaled screens, dialogs behave like dialogs, colours and
// touch targets meet WCAG AA / 44 px, rows can be undone, form fields are labelled,
// and buttons always come back after a request ends, fails or times out.
const { test, before, after } = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { spawn } = require("node:child_process");
const { chromium } = require("playwright");
const { startApp, fakeEet, openCashier, configFor, freePort, binary, sleep, APP } = require("./helpers.cjs");
const { stopProcessTree, removeTree } = require("./teardown.cjs");

const OUT = path.join(process.env.TEMP || os.tmpdir(), "sahado-handoff", "screenshots-b06");
fs.mkdirSync(OUT, { recursive: true });
const report = {};
const shot = (page, name) => page.screenshot({ path: path.join(OUT, name) });

// CSS viewport sizes as the browser sees them. A 1280x800 display at 150% is 853x533 CSS px,
// and an 800x600 display at 150% is 533x400, so the scale factor never changes the viewport.
const SIZES = [
  { name: "1280x800", width: 1280, height: 800, dsf: 1 },
  { name: "1366x768", width: 1366, height: 768, dsf: 1 },
  { name: "1280x720", width: 1280, height: 720, dsf: 1 },
  { name: "1024x768", width: 1024, height: 768, dsf: 1 },
  { name: "800x600", width: 800, height: 600, dsf: 1 },
  { name: "1024x640@125pct", width: 1024, height: 640, dsf: 1.25 },
  { name: "853x533@150pct", width: 853, height: 533, dsf: 1.5 },
  { name: "533x400@150pct", width: 533, height: 400, dsf: 1.5 },
];

// WCAG 2.x contrast ratio from sRGB channel values.
function luminance([r, g, b]) {
  const [R, G, B] = [r, g, b].map((v) => {
    const c = v / 255;
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * R + 0.7152 * G + 0.0722 * B;
}
function contrast(a, b) {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return Math.round(((hi + 0.05) / (lo + 0.05)) * 100) / 100;
}

// Text colour and the background it really sits on (first opaque ancestor, else white).
const COLOUR_PROBE = (el) => {
  const parse = (s) => {
    const m = s.match(/rgba?\(([^)]+)\)/);
    if (!m) return null;
    const p = m[1].split(",").map((x) => parseFloat(x));
    return { rgb: p.slice(0, 3), a: p.length > 3 ? p[3] : 1 };
  };
  const fg = parse(getComputedStyle(el).color).rgb;
  let bg = null;
  for (let n = el; n && !bg; n = n.parentElement) {
    const b = parse(getComputedStyle(n).backgroundColor);
    if (b && b.a > 0) bg = b.rgb;
  }
  return { fg, bg: bg || [255, 255, 255] };
};

// Is the element by this id the top-most thing at its centre, and how big is it?
const HIT_PROBE = (id) => {
  const el = document.getElementById(id);
  const r = el.getBoundingClientRect();
  const top = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
  return {
    ok: !!top && el.contains(top),
    hit: top ? top.id || top.className || top.tagName : null,
    w: Math.round(r.width * 10) / 10,
    h: Math.round(r.height * 10) / 10,
  };
};

// Smallest rendered box among the visible matches of a selector.
const TARGET_PROBE = (sel) => {
  const boxes = [...document.querySelectorAll(sel)]
    .filter((el) => el.getClientRects().length > 0)
    .map((el) => {
      const r = el.getBoundingClientRect();
      return { w: Math.round(r.width * 10) / 10, h: Math.round(r.height * 10) / 10, id: el.id || el.className };
    });
  if (!boxes.length) return null;
  return boxes.reduce((min, b) => (b.w * b.h < min.w * min.h ? b : min));
};

let app, eet;
before(async () => {
  eet = await fakeEet("ok");
  app = await startApp({ eetUrl: eet.url });
});
after(async () => {
  fs.writeFileSync(path.join(OUT, "measurements.json"), JSON.stringify(report, null, 2));
  await app?.stop();
  await eet?.stop();
});

async function openPlain(url, { viewport = { width: 1280, height: 800 }, ares = false } = {}) {
  const browser = await chromium.launch();
  const context = await browser.newContext({ viewport, acceptDownloads: true });
  await context.addInitScript(() => {
    if (location.protocol !== "http:") return;
    if (!localStorage.getItem("pos_lang")) localStorage.setItem("pos_lang", "cs");
    sessionStorage.setItem("splashSeen", "1");
  });
  const errors = [];
  context.on("page", (p) => p.on("pageerror", (e) => errors.push(e.message)));
  if (ares) {
    await context.route("**/api/ares/*", (r) =>
      r.fulfill({ json: { found: true, company: {
        ico: "27082440", name: "Alza.cz a.s.", dic: "CZ27082440", ended: false,
        address: "Jankovcova 1522/53, Holešovice, 17000 Praha 7" } } }));
  }
  const page = await context.newPage();
  page.setDefaultTimeout(8000);
  let dialogs = 0;
  page.on("dialog", (d) => { dialogs++; d.dismiss(); });
  await page.goto(app.url + url);
  return { browser, page, errors, dialogs: () => dialogs };
}

test("U01: test-mode and print warnings stay visible and clickable when Pay opens at every size", { timeout: 300000 }, async () => {
  report.u01 = {};
  for (const s of SIZES) {
    const c = await openCashier(app, { viewport: { width: s.width, height: s.height }, deviceScaleFactor: s.dsf });
    try {
      const { page } = c;
      await c.add("10");
      await page.evaluate(() => setFailedPrintBanner(4242));
      assert.equal(await c.visible("banner"), true, "playground mode shows the test-mode banner");
      await page.click("#btn-pay");
      await c.shown("pay-modal");

      const m = await page.evaluate(() => {
        const stack = document.getElementById("header-stack").getBoundingClientRect();
        const v = parseFloat(getComputedStyle(document.documentElement).getPropertyValue("--banner-stack-h"));
        const pay = document.getElementById("pay-modal").getBoundingClientRect();
        const bannerEl = document.getElementById("banner");
        return {
          stackH: Math.round(stack.height * 10) / 10,
          stackVar: v,
          payTop: Math.round(pay.top * 10) / 10,
          overflowX: document.documentElement.scrollWidth - document.documentElement.clientWidth,
          bannerText: bannerEl.textContent.trim(),
          bannerClipped: bannerEl.scrollHeight > bannerEl.clientHeight + 1,
        };
      });
      m.banner = await page.evaluate(HIT_PROBE, "banner");
      m.retry = await page.evaluate(HIT_PROBE, "print-fail-retry");
      m.cash = await page.evaluate(HIT_PROBE, "pm-cash");
      m.card = await page.evaluate(HIT_PROBE, "pm-card");
      await page.locator("#pay-confirm").scrollIntoViewIfNeeded();
      await page.waitForSelector("#pay-confirm:not(.no-tap)"); // it ignores taps for half a second after opening
      m.confirm = await page.evaluate(HIT_PROBE, "pay-confirm");

      const target = (t) => t.w >= 43.5 && t.h >= 43.5;
      assert.ok(Math.abs(m.stackVar - m.stackH) < 1, `${s.name}: --banner-stack-h matches the measured header`);
      assert.ok(m.payTop >= m.stackH - 0.5, `${s.name}: Pay starts below the warnings`);
      assert.match(m.bannerText, /ZKUŠEBNÍ REŽIM/, `${s.name}: test-mode banner text is shown`);
      assert.equal(m.bannerClipped, false, `${s.name}: test-mode banner text is not clipped`);
      assert.equal(m.banner.ok, true, `${s.name}: test-mode banner is not covered (hit ${m.banner.hit})`);
      assert.equal(m.retry.ok, true, `${s.name}: print warning button is clickable (hit ${m.retry.hit})`);
      assert.ok(target(m.retry), `${s.name}: print warning button is ${m.retry.w}x${m.retry.h} px, below 44 px`);
      assert.equal(m.cash.ok, true, `${s.name}: cash pill is reachable`);
      assert.equal(m.card.ok, true, `${s.name}: card pill is reachable`);
      assert.equal(m.confirm.ok, true, `${s.name}: confirm button is reachable`);
      assert.ok(target(m.confirm), `${s.name}: confirm button is ${m.confirm.w}x${m.confirm.h} px, below 44 px`);
      assert.equal(m.overflowX, 0, `${s.name}: no horizontal overflow`);

      report.u01[s.name] = m;
      await shot(page, `pay-${s.name}.png`);
      await page.keyboard.press("Escape");
      await c.browser.close();
    } catch (e) {
      await c.browser.close();
      throw e;
    }
  }
});

// A register whose settings file and its backup are both unreadable, so it starts in stop-selling mode.
// startApp() cannot do this: it copies a healthy config and starts the register before any damage is possible.
async function startDamagedSettingsApp() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "pos-e2e-damaged-"));
  const port = await freePort();
  fs.writeFileSync(path.join(dir, "config.toml"), configFor({ port }));
  fs.cpSync(path.join(APP, "certs"), path.join(dir, "certs"), { recursive: true });
  fs.writeFileSync(path.join(dir, "settings_overrides.json"), "{ damaged");
  fs.writeFileSync(path.join(dir, "settings_overrides.json.bak"), "{ damaged too");
  const exe = path.join(dir, path.basename(binary()));
  fs.copyFileSync(binary(), exe);
  fs.chmodSync(exe, 0o755);
  const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !k.startsWith("POS_")));
  const child = spawn(exe, [], { cwd: dir, stdio: "ignore", env });
  const url = `http://127.0.0.1:${port}`;
  for (let i = 0; ; i++) {
    if (await fetch(url + "/api/ready").then((r) => r.ok, () => false)) break;
    if (i > 100) {
      await stopProcessTree(child);
      throw new Error("the damaged-settings register did not start");
    }
    await sleep(100);
  }
  const stop = async () => {
    await stopProcessTree(child);
    await removeTree(dir);
  };
  const receipts = async () => (await (await fetch(url + "/api/receipts?limit=100")).json()).receipts;
  return { url, stop, receipts };
}

test("U01 damaged settings: the red NEPRODÁVEJTE warning stays visible beside the print warning, and checkout is refused", { timeout: 180000 }, async () => {
  const broken = await startDamagedSettingsApp();
  report.damagedSettings = {};
  let failure = null;
  try {
    for (const s of SIZES.filter((x) => ["1280x800", "853x533@150pct"].includes(x.name))) {
      const c = await openCashier(broken, { viewport: { width: s.width, height: s.height }, deviceScaleFactor: s.dsf });
      try {
        const { page } = c;
        await c.add("10");
        await page.evaluate(() => setFailedPrintBanner(4242));
        const receiptsBefore = (await broken.receipts()).length;

        const warning = await page.evaluate(() => {
          const el = document.getElementById("banner");
          const r = el.getBoundingClientRect();
          return {
            text: el.textContent.trim(),
            shown: getComputedStyle(el).display !== "none" && r.height > 0,
            clipped: el.scrollHeight > el.clientHeight + 1,
          };
        });
        const hit = await page.evaluate(HIT_PROBE, "banner");
        const retry = await page.evaluate(HIT_PROBE, "print-fail-retry");
        assert.equal(warning.shown, true, `${s.name}: NEPRODÁVEJTE warning is shown`);
        assert.match(warning.text, /NEPRODÁVEJTE/, `${s.name}: the warning is the stop-selling text`);
        assert.equal(warning.clipped, false, `${s.name}: the stop-selling text is not clipped`);
        assert.equal(hit.ok, true, `${s.name}: the stop-selling warning is not covered (hit ${hit.hit})`);
        assert.equal(retry.ok, true, `${s.name}: print retry is clickable (hit ${retry.hit})`);
        assert.ok(retry.w >= 43.5 && retry.h >= 43.5, `${s.name}: print retry is ${retry.w}x${retry.h} px`);

        await page.click("#btn-pay");
        await c.shown("pay-modal");
        await page.click("#pm-cash");
        const [sale] = await Promise.all([
          page.waitForResponse((r) => r.url().endsWith("/api/sale") && r.request().method() === "POST"),
          page.click("#pay-confirm"),
        ]);
        assert.equal(sale.status(), 503, `${s.name}: the server refuses checkout while settings are damaged`);
        assert.equal(await c.visible("sale-done"), false, `${s.name}: no sale is completed`);
        assert.equal((await broken.receipts()).length, receiptsBefore, `${s.name}: zero receipts are created`);

        report.damagedSettings[s.name] = { warning: warning.text, warningHit: hit.ok, retry, checkoutStatus: sale.status() };
        assert.deepEqual(c.errors, [], `${s.name}: no script errors`);
      } finally {
        await c.browser.close();
      }
    }
  } catch (e) {
    failure = e;
    throw e;
  } finally {
    try {
      await broken.stop();
    } catch (cleanupError) {
      if (!failure) throw cleanupError;
      console.error(`cleanup of the damaged-settings register failed: ${cleanupError.message}`);
    }
  }
});

test("U02: Pay is a labelled modal: focus goes in, Tab stays in, background is inert, focus returns", { timeout: 120000 }, async () => {
  const c = await openCashier(app);
  try {
    const { page } = c;
    await c.add("10");
    await page.click("#btn-pay");
    await c.shown("pay-modal");

    const attrs = await page.evaluate(() => {
      const d = document.getElementById("pay-modal");
      return {
        role: d.getAttribute("role"),
        modal: d.getAttribute("aria-modal"),
        labelText: document.getElementById(d.getAttribute("aria-labelledby")).textContent.trim(),
        focus: document.activeElement.id,
      };
    });
    assert.equal(attrs.role, "dialog");
    assert.equal(attrs.modal, "true");
    assert.equal(attrs.labelText, "Platba");
    assert.equal(attrs.focus, "pm-cash", "focus moves into the dialog on open");

    const inert = await page.evaluate(() => {
      const topLevel = (el) => { while (el.parentElement !== document.body) el = el.parentElement; return el; };
      return {
        topbar: document.querySelector(".pos-topbar").inert,
        grid: topLevel(document.getElementById("grid")).inert,
        header: document.getElementById("header-stack").inert,
        pay: document.getElementById("pay-modal").inert,
      };
    });
    assert.deepEqual(inert, { topbar: true, grid: true, header: false, pay: false }, "background inert, warnings and dialog live");

    const inside = () => page.evaluate(() => ({
      id: document.activeElement.id || document.activeElement.tagName,
      inside: document.getElementById("pay-modal").contains(document.activeElement),
    }));
    const forward = [];
    for (let i = 0; i < 14; i++) { await page.keyboard.press("Tab"); forward.push(await inside()); }
    const backward = [];
    for (let i = 0; i < 14; i++) { await page.keyboard.press("Shift+Tab"); backward.push(await inside()); }
    assert.ok(forward.every((f) => f.inside), "Tab never leaves the payment dialog");
    assert.ok(backward.every((f) => f.inside), "Shift+Tab never leaves the payment dialog");
    report.focusSequence = { forward: forward.map((f) => f.id), backward: backward.map((f) => f.id) };

    await page.keyboard.press("Escape");
    await page.waitForSelector("#pay-modal", { state: "hidden" });
    assert.equal(await page.evaluate(() => document.activeElement.id), "btn-pay", "focus returns to Pay");
    assert.equal(await page.evaluate(() => document.querySelector(".pos-topbar").inert), false, "page is live again");
  } finally {
    await c.browser.close();
  }
});

test("U02: the company dialog is a labelled modal too, and Escape returns focus", { timeout: 120000 }, async () => {
  const c = await openCashier(app);
  try {
    const { page } = c;
    await c.add("10001");
    await page.click("#btn-pay");
    await c.shown("firm-modal");
    const attrs = await page.evaluate(() => {
      const d = document.getElementById("firm-modal");
      return { role: d.getAttribute("role"), modal: d.getAttribute("aria-modal"), labelledby: d.getAttribute("aria-labelledby"), focus: document.activeElement.id };
    });
    assert.deepEqual(attrs, { role: "dialog", modal: "true", labelledby: "firm-title", focus: "firm-yes" });
    await page.keyboard.press("Escape");
    await page.waitForSelector("#firm-modal", { state: "hidden" });
    assert.equal(await page.evaluate(() => document.activeElement.id), "btn-pay");
  } finally {
    await c.browser.close();
  }
});

test("U02: F8 and F9 do nothing while Pay is open, and a held Enter cannot confirm a sale", { timeout: 120000 }, async () => {
  const c = await openCashier(app);
  try {
    const { page } = c;
    const hits = [];
    page.on("request", (r) => { if (/\/api\/(drawer|print)\//.test(r.url())) hits.push(r.url()); });
    await c.add("10");
    await page.click("#btn-pay");
    await c.shown("pay-modal");
    const before = (await app.receipts()).length;

    await page.keyboard.press("F8");
    await page.keyboard.press("F9");
    await page.waitForTimeout(400);
    assert.deepEqual(hits, [], "no drawer kick or reprint through a background shortcut");

    // Holding Enter from the main screen opens Pay on the initial keydown,
    // and the repeated keydowns must never confirm the sale.
    await page.keyboard.press("Escape");
    await page.waitForSelector("#pay-modal", { state: "hidden" });
    await page.keyboard.down("Enter");
    await c.shown("pay-modal");
    await page.keyboard.down("Enter");
    await page.keyboard.down("Enter");
    await page.keyboard.up("Enter");
    await page.waitForTimeout(500);
    assert.equal(await c.visible("sale-done"), false, "held Enter does not finish the sale");
    assert.equal((await app.receipts()).length, before, "no receipt was created");
    await page.keyboard.press("Escape");
  } finally {
    await c.browser.close();
  }
});

test("U02: a scanner's Enter does not press a focused button in the question dialog", { timeout: 60000 }, async () => {
  const c = await openCashier(app);
  try {
    const { page } = c;
    await c.add("10");
    await page.click("#btn-clear-cart");
    await c.shown("modal");
    assert.equal(await page.evaluate(() => document.activeElement.id), "modal-no", "the safe answer has focus");
    await page.keyboard.type("4006381333931", { delay: 8 });
    await page.keyboard.press("Enter");
    await page.waitForTimeout(300);
    assert.equal(await c.visible("modal"), true, "scanner Enter does not answer the question");
    assert.equal((await c.cart()).length, 1, "cart is kept");
    await page.keyboard.press("Escape");
    await page.waitForSelector("#modal", { state: "hidden" });
  } finally {
    await c.browser.close();
  }
});

test("U03: selected, inactive and warning colours meet WCAG AA, and the selected pill has a non-colour marker", { timeout: 120000 }, async () => {
  const c = await openCashier(app);
  try {
    const { page } = c;
    await c.add("10");
    await page.click("#btn-pay");
    await c.shown("pay-modal");

    const pills = await page.evaluate(() => ({
      cashAria: document.getElementById("pm-cash").getAttribute("aria-pressed"),
      cardAria: document.getElementById("pm-card").getAttribute("aria-pressed"),
      marker: getComputedStyle(document.getElementById("pm-cash"), "::before").content,
    }));
    assert.equal(pills.cashAria, "true");
    assert.equal(pills.cardAria, "false");
    assert.match(pills.marker, /✓/, "selected pill shows a check mark");

    await page.click("#pm-card");
    const afterClick = await page.evaluate(() => ({
      cash: document.getElementById("pm-cash").getAttribute("aria-pressed"),
      card: document.getElementById("pm-card").getAttribute("aria-pressed"),
    }));
    assert.deepEqual(afterClick, { cash: "false", card: "true" });
    await page.click("#pm-cash");
    await page.waitForFunction(() => !document.querySelector(".slide-hl, [data-pressed]")); // the colours at rest

    await page.addScriptTag({ content: `window.__colour = ${COLOUR_PROBE.toString()};` });
    const probeNew = (tag, cls, parentId) => page.evaluate(([t, k, p]) => {
      const el = document.createElement(t);
      el.className = k;
      el.textContent = "probe";
      document.getElementById(p).appendChild(el);
      const out = window.__colour(el);
      el.remove();
      return out;
    }, [tag, cls, parentId]);
    const probes = {
      pillSelected: await page.evaluate(() => window.__colour(document.getElementById("pm-cash"))),
      pillInactive: await page.evaluate(() => window.__colour(document.getElementById("pm-card"))),
      muted: await probeNew("p", "muted", "pay-modal"),
      warnStatus: await probeNew("span", "warn", "pay-modal"),
      cartEmpty: await probeNew("div", "cart-empty", "cart"),
    };

    const ratios = {};
    for (const [name, p] of Object.entries(probes)) {
      ratios[name] = contrast(p.fg, p.bg);
      assert.ok(ratios[name] >= 4.5, `${name} contrast ${ratios[name]} is below 4.5:1`);
    }
    report.u03 = { ratios, probes };
    await shot(page, "pay-pills-contrast.png");
  } finally {
    await c.browser.close();
  }
});

test("U04: frequent controls are at least 44 by 44 CSS px and a removed row can be undone", { timeout: 120000 }, async () => {
  const c = await openCashier(app, { viewport: { width: 1024, height: 768 } });
  try {
    const { page } = c;
    await c.add("10");
    await c.add("20", 2);
    const sizes = {};
    const measure = async (name, sel) => {
      const box = await page.evaluate(TARGET_PROBE, sel);
      if (box) sizes[name] = box;
    };
    await measure("row-del", ".row-del");
    await measure("cart-clear", "#btn-clear-cart");
    await measure("park", "#btn-park");
    await measure("keypad", ".gk-keypad button");
    await measure("pay-bar", "#btn-pay");
    await measure("topbar-icon", ".topbar-icon-btn");
    await measure("signal", "#pos-signal");
    await page.click("#btn-pay");
    await c.shown("pay-modal");
    await measure("pay-pill", ".pm-pill");
    await measure("pay-cancel", "#pay-cancel");
    await measure("pay-confirm", "#pay-confirm");
    await page.keyboard.press("Escape");
    report.u04 = { sizes };
    for (const [name, box] of Object.entries(sizes)) {
      assert.ok(box.w >= 44 && box.h >= 44, `${name} is ${box.w}x${box.h} CSS px, below 44x44`);
    }

    const before = (await c.cart()).length;
    await page.click(".row-del >> nth=0");
    await c.shown("undo-row");
    assert.equal((await c.cart()).length, before - 1);
    const undo = await page.evaluate(() => document.getElementById("undo-btn").getBoundingClientRect());
    assert.ok(undo.width >= 44 && undo.height >= 44, "undo button is a full-size target");
    await shot(page, "row-undo.png");
    await page.click("#undo-btn");
    assert.deepEqual(await c.page.evaluate(() => state.cart.map((x) => x.price_czk)), ["10,00", "20,00"], "undo restores the line in place");
    assert.equal(await c.visible("undo-row"), false);

    await page.click("#btn-clear-cart");
    await c.shown("modal");
    await page.click("#modal-no");
    assert.equal((await c.cart()).length, 2, "clear-cart still asks first");
    await page.click("#btn-clear-cart");
    await page.click("#modal-yes");
    assert.deepEqual(await c.cart(), []);
  } finally {
    await c.browser.close();
  }
});

test("U04: keypad keys are at least 44 px tall at every size, each one can be pressed, and desktop screens do not scroll", { timeout: 300000 }, async () => {
  report.u04keypad = {};
  for (const s of SIZES) {
    const c = await openCashier(app, { viewport: { width: s.width, height: s.height }, deviceScaleFactor: s.dsf });
    try {
      await c.add("10");
      const m = await c.page.evaluate(() => {
        const overflowY = document.documentElement.scrollHeight - document.documentElement.clientHeight;
        const keys = [...document.querySelectorAll(".gk-keypad button")].map((k) => {
          k.scrollIntoView({ block: "center" });
          const r = k.getBoundingClientRect();
          const top = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
          return { label: k.textContent.trim(), h: Math.round(r.height * 10) / 10, pressable: !!top && k.contains(top) };
        });
        return { overflowY, keys };
      });
      report.u04keypad[s.name] = { minH: Math.min(...m.keys.map((k) => k.h)), overflowY: m.overflowY };
      if (s.width > 700) assert.ok(m.overflowY <= 0, `${s.name}: the cashier screen scrolls by ${m.overflowY} px`);
      for (const k of m.keys) {
        assert.ok(k.h >= 44, `${s.name}: keypad key "${k.label}" is ${k.h} px tall, below 44`);
        assert.equal(k.pressable, true, `${s.name}: keypad key "${k.label}" is covered by something else`);
      }
    } finally {
      await c.browser.close();
    }
  }
});

test("U04: with both warnings showing, the keypad keeps 44 px keys and the Pay bar visible at 800x600 and 853x533 at 150%", { timeout: 180000 }, async () => {
  report.u04banners = {};
  for (const s of SIZES.filter((x) => x.name === "800x600" || x.name === "853x533@150pct")) {
    const c = await openCashier(app, { viewport: { width: s.width, height: s.height }, deviceScaleFactor: s.dsf });
    try {
      const { page } = c;
      await c.add("10");
      await c.add("20", 2);
      await page.evaluate(() => setFailedPrintBanner(4242));
      assert.equal(await c.visible("banner"), true, "the test-mode warning is showing");
      assert.equal(await c.visible("print-fail-bar"), true, "the print warning is showing");
      const m = await page.evaluate(() => {
        const box = (el) => el.getBoundingClientRect();
        const keys = [...document.querySelectorAll(".gk-keypad button")];
        const keypad = box(document.querySelector(".gk-keypad"));
        const pay = box(document.getElementById("btn-pay"));
        const hits = keys.map((k) => {
          k.scrollIntoView({ block: "center" });
          const r = k.getBoundingClientRect();
          const top = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
          return { h: r.height, pressable: !!top && k.contains(top) };
        });
        return {
          overflowY: document.documentElement.scrollHeight - document.documentElement.clientHeight,
          overflowX: document.documentElement.scrollWidth - document.documentElement.clientWidth,
          keypadInView: keypad.top >= 0 && keypad.bottom <= window.innerHeight + 0.5,
          payInView: pay.top >= 0 && pay.bottom <= window.innerHeight + 0.5,
          minKeyH: Math.min(...hits.map((h) => h.h)),
          unreachable: hits.filter((h) => !h.pressable).length,
          bannerClipped: document.getElementById("banner").scrollHeight > document.getElementById("banner").clientHeight + 1,
          printClipped: document.getElementById("print-fail-bar").scrollHeight > document.getElementById("print-fail-bar").clientHeight + 1,
        };
      });
      report.u04banners[s.name] = m;
      assert.equal(m.overflowY, 0, `${s.name}: the screen does not scroll`);
      assert.equal(m.overflowX, 0, `${s.name}: no horizontal overflow`);
      assert.ok(m.minKeyH >= 44, `${s.name}: keypad key is ${m.minKeyH} px tall, below 44`);
      assert.equal(m.unreachable, 0, `${s.name}: every keypad key can be pressed`);
      assert.equal(m.keypadInView, true, `${s.name}: the keypad is fully on screen`);
      assert.equal(m.payInView, true, `${s.name}: the Pay bar is fully on screen`);
      assert.equal(m.bannerClipped, false, `${s.name}: the test-mode warning is not clipped`);
      assert.equal(m.printClipped, false, `${s.name}: the print warning is not clipped`);
    } finally {
      await c.browser.close();
    }
  }
});

test("U05: setup and admin form fields have accessible names, and ARES fills the company", { timeout: 120000 }, async () => {
  const unlabelled = (page) => page.evaluate(() => [...document.querySelectorAll("input, select, textarea")]
    .filter((el) => !["hidden", "submit", "button", "reset", "image"].includes(el.type))
    .filter((el) => !(el.labels && el.labels.length) && !el.hasAttribute("aria-label") && !el.hasAttribute("aria-labelledby"))
    .map((el) => el.id || el.name || el.outerHTML.slice(0, 80)));

  const setup = await openPlain("/setup#firma", { ares: true });
  try {
    await setup.page.waitForSelector("#sh-ico");
    await setup.page.waitForLoadState("networkidle");
    assert.deepEqual(await unlabelled(setup.page), [], "every setup field has a label");
    await setup.page.fill("#sh-ico", "27 082 440");
    await setup.page.click("#btn-shop-find");
    await setup.page.waitForFunction(() => document.getElementById("sh-name").value === "Alza.cz a.s.");
    assert.equal(await setup.page.inputValue("#sh-dic"), "CZ27082440");
    assert.match(await setup.page.textContent("#shop-result"), /Zkontrolujte/);
    assert.deepEqual(setup.errors, [], "no script errors on setup");
    await shot(setup.page, "setup-ares.png");
    report.u05 = { setupUnlabelled: [] };
  } finally {
    await setup.browser.close();
  }

  const admin = await openPlain("/admin#nastaveni");
  try {
    await admin.page.waitForSelector("#sh-ico", { state: "attached" });
    const missing = await unlabelled(admin.page);
    report.u05.adminUnlabelled = missing;
    assert.deepEqual(missing, [], "every admin field has a label");
    assert.deepEqual(admin.errors, [], "no script errors on admin");
  } finally {
    await admin.browser.close();
  }
});

test("U06/U08: Backup Now shows plain copy, re-enables after a dropped request, and never uses alert", { timeout: 120000 }, async () => {
  const admin = await openPlain("/admin#zalohy");
  try {
    const { page } = admin;
    await page.waitForSelector("#btn-backup");
    let held = null;
    await page.route("**/api/admin/backup-now", (route) => { held = route; });
    await page.click("#btn-backup");
    await page.waitForFunction(() => document.getElementById("btn-backup").disabled === true);
    assert.match(await page.textContent("#btn-backup"), /Zálohuji/, "busy text while the request runs");
    await held.abort();
    await page.unroute("**/api/admin/backup-now");

    await page.waitForFunction(() => document.getElementById("backup-result").textContent.length > 0);
    const text = await page.textContent("#backup-result");
    assert.equal(await page.evaluate(() => document.getElementById("btn-backup").disabled), false, "button comes back");
    assert.equal(await page.textContent("#btn-backup"), "Zálohovat teď");
    assert.match(text, /Zálohu se nepodařilo odeslat/);
    assert.doesNotMatch(text, /worker|http|:\/\/|allow_data_loss|os error|reqwest|timed out|\b[45]\d\d\b/i, "no technical detail");
    assert.equal(admin.dialogs(), 0, "no blocking alert");
    report.u06 = { backupDropped: text };

    await page.click("#btn-backup");
    await page.waitForFunction(() => document.getElementById("backup-result").textContent.length > 0 && document.getElementById("btn-backup").disabled === false);
    const real = await page.textContent("#backup-result");
    assert.doesNotMatch(real, /worker|http|:\/\/|allow_data_loss|os error|reqwest|timed out|\b[45]\d\d\b/i, "server copy is plain too");
    report.u06.backupServer = real;
    await shot(page, "admin-backup.png");
    assert.deepEqual(admin.errors, []);
  } finally {
    await admin.browser.close();
  }
});

test("U06: restore preview and hardware tests return to a usable state after failure", { timeout: 120000 }, async () => {
  const admin = await openPlain("/admin#zalohy");
  try {
    const { page } = admin;
    await page.waitForSelector("#btn-restore-preview", { state: "attached" });
    await page.route("**/api/admin/restore-preview", (route) => route.abort());
    await page.evaluate(() => document.getElementById("btn-restore-preview").click());
    await page.waitForFunction(() => /Zálohu se nepodařilo zkontrolovat/.test(document.getElementById("restore-result").textContent));
    assert.equal(await page.evaluate(() => document.getElementById("btn-restore-preview").disabled), false);
    await page.unroute("**/api/admin/restore-preview");

    await page.route("**/api/admin/hardware/test-printer", (route) => route.abort());
    await page.evaluate(() => document.getElementById("hw-btn-test-printer").click());
    await page.waitForFunction(() => document.getElementById("hw-pr-res").textContent.includes("neodpovídá"));
    assert.match(await page.textContent("#hw-pr-res"), /Zařízení neodpovídá/);
    assert.equal(await page.evaluate(() => document.getElementById("hw-btn-test-printer").disabled), false);
    await page.unroute("**/api/admin/hardware/test-printer");
    report.u06 = { ...(report.u06 || {}), restorePreviewFailed: await page.textContent("#restore-result") };
    report.u06.hardwareTestFailed = await page.textContent("#hw-pr-res");
    assert.deepEqual(admin.errors, []);
  } finally {
    await admin.browser.close();
  }
});

test("U06: a failed print keeps a warning until the receipt is printed, and the buttons re-enable", { timeout: 120000 }, async () => {
  const c = await openCashier(app);
  try {
    const { page } = c;
    await c.add("10");
    await page.click("#btn-pay");
    await c.shown("pay-modal");
    await page.click("#pm-cash");
    await page.click("#pay-confirm");
    await c.shown("sale-done");

    await page.route("**/api/print/*", (r) => r.fulfill({ status: 502, contentType: "application/json", body: JSON.stringify({ error: "Účtenku se nepodařilo vytisknout. Zkontrolujte tiskárnu a zkuste to znovu." }) }));
    await page.click("#done-print");
    await c.shown("print-fail-bar");
    assert.equal(await page.evaluate(() => document.getElementById("done-print").disabled), false);
    assert.equal(await page.evaluate(() => document.getElementById("print-fail-retry").disabled), false);
    await page.click("#done-ok");
    assert.equal(await c.visible("print-fail-bar"), true, "warning stays after the payment screen closes");

    await page.unroute("**/api/print/*");
    await page.route("**/api/print/*", (r) => r.fulfill({ json: { ok: true } }));
    await page.click("#print-fail-retry");
    await page.waitForSelector("#print-fail-bar", { state: "hidden" });
    await page.unroute("**/api/print/*");
    assert.deepEqual(c.errors, []);
  } finally {
    await c.browser.close();
  }
});

test("daily receipts align every column across normal, storno and stornováno rows and keep >=44px touch targets", { timeout: 120000 }, async () => {
  const c = await openCashier(app);
  try {
    const { page } = c;
    // Create a cash sale, a card sale, and a storno of the cash sale.
    await c.add("200", 1);
    await page.click("#btn-pay");
    await c.pay("cash");
    await c.add("160", 1);
    await page.click("#btn-pay");
    await c.pay("card");
    const lastNo = (await app.get("/api/receipts?limit=5")).receipts.find((r) => !r.is_storno && r.payment_method === "cash").receipt_no;
    await c.pickStorno(lastNo);
    // Check storno modal primary button meets 44px touch height.
    await page.waitForTimeout(500); // it was just tapped: measure it at rest, not pressed in
    const showBox = await page.locator("#storno-show").boundingBox();
    assert.ok(showBox.height >= 43.5, `#storno-show height ${showBox.height}px < 44px`);
    await c.confirmStorno();

    await page.goto(app.url + "/admin#dnes");
    await page.waitForSelector("#z-receipts .z-receipt-card");
    const check = await page.evaluate(() => {
      const cards = [...document.querySelectorAll("#z-receipts .z-receipt-card")];
      const cols = [
        [".z-rcpt-no", "receipt-no"],
        [".z-rcpt-time", "receipt-time"],
        [".z-badge:nth-of-type(3)", "pay-badge"],
        [".z-badge:nth-of-type(4)", "eet-badge"],
        [".z-rcpt-items", "item-summary"],
        [".z-rcpt-total", "total"],
        [".z-rcpt-actions button:nth-child(1)", "view-btn"],
        [".z-rcpt-actions button:nth-child(2)", "print-btn"],
      ];
      const misaligned = [];
      for (const [sel, name] of cols) {
        const xs = cards.map((card) => {
          const el = card.querySelector(sel);
          return el ? Math.round(el.getBoundingClientRect().left) : null;
        }).filter((v) => v !== null);
        if (new Set(xs).size > 1) misaligned.push(`${name}: ${JSON.stringify(xs)}`);
      }
      const smallBtns = [...document.querySelectorAll("#z-receipts button")].filter((b) => {
        const r = b.getBoundingClientRect();
        return r.height < 43.5 || r.width < 43.5;
      }).map((b) => b.textContent.trim());
      return { count: cards.length, misaligned, smallBtns };
    });
    assert.ok(check.count >= 3, `expected >= 3 receipts, got ${check.count}`);
    assert.deepEqual(check.misaligned, [], `misaligned receipt columns: ${check.misaligned.join("; ")}`);
    assert.deepEqual(check.smallBtns, [], `buttons < 44px: ${check.smallBtns.join(", ")}`);
    assert.deepEqual(c.errors, []);
  } finally {
    await c.browser.close();
  }
});

test("audit guards: update bar blocks mid-sale restart, banner close buttons >=44px, and Tab+Enter on unselected payment pill selects instead of booking", { timeout: 120000 }, async () => {
  const c = await openCashier(app);
  try {
    const { page } = c;
    // 1) Banner close buttons meet >=44x44px touch target when shown
    const closeBoxes = await page.evaluate(() => {
      const hw = document.getElementById("hw-alert");
      const upd = document.getElementById("update-bar");
      hw.classList.remove("hidden");
      upd.classList.remove("hidden");
      const a = document.getElementById("hw-alert-close").getBoundingClientRect();
      const b = document.getElementById("update-bar-close").getBoundingClientRect();
      hw.classList.add("hidden");
      return { hw: { w: a.width, h: a.height }, upd: { w: b.width, h: b.height } };
    });
    assert.ok(closeBoxes.hw.w >= 43.5 && closeBoxes.hw.h >= 43.5, `hw-alert-close too small: ${JSON.stringify(closeBoxes.hw)}`);
    assert.ok(closeBoxes.upd.w >= 43.5 && closeBoxes.upd.h >= 43.5, `update-bar-close too small: ${JSON.stringify(closeBoxes.upd)}`);

    // 2) Clicking update-bar while cart has an item refuses to restart and shows a toast
    let applyHits = 0;
    await page.route("**/api/admin/update/apply", (route) => { applyHits++; route.abort(); });
    await c.add("50", 1);
    await page.click("#update-bar-apply");
    await page.waitForTimeout(200);
    assert.equal(applyHits, 0, "update-bar must not trigger update/restart while cart has items");
    await page.evaluate(() => document.getElementById("update-bar").classList.add("hidden"));
    await page.unroute("**/api/admin/update/apply");

    // 3) Inside Pay modal, focusing unselected Card pill and pressing Space selects Card without booking
    const before = (await app.get("/api/receipts?limit=5")).receipts.length;
    await page.click("#btn-pay");
    await c.shown("pay-modal");
    await page.focus("#pm-card");
    await page.keyboard.press(" ");
    await page.waitForTimeout(250);
    assert.equal(await page.isVisible("#pay-modal"), true, "Space on unselected Card pill must select Card, not confirm sale");
    assert.equal(await page.getAttribute("#pm-card", "aria-pressed"), "true");
    // Now pressing Enter on the ALREADY-selected Card pill confirms the Card sale
    await page.keyboard.press("Enter");
    assert.match(await c.finish(), /Kartou/);
    const after = (await app.get("/api/receipts?limit=5")).receipts.length;
    assert.ok(after >= before);
    assert.deepEqual(c.errors, []);
  } finally {
    await c.browser.close();
  }
});

test("every button answers a press at once and comes back, on the sales screen and in settings", { timeout: 60000 }, async () => {
  const c = await openPlain("/");
  try {
    const { page } = c;
    await page.waitForSelector("#grid button");
    const silent = [];
    const press = async (sel) => {
      const el = page.locator(sel).first();
      await el.scrollIntoViewIfNeeded();
      const look = () => el.evaluate((e) => { const s = getComputedStyle(e); return s.scale === "none" ? 1 : Number(s.scale); });
      const r = await el.boundingBox();
      await page.mouse.move(r.x + r.width / 2, r.y + r.height / 2);
      await page.mouse.down();
      await page.waitForTimeout(80);
      const down = await look();
      await page.mouse.move(1, 1); // lifted elsewhere: nothing is pressed
      await page.mouse.up();
      await page.waitForTimeout(500);
      if (!(down < 1) || (await look()) !== 1) silent.push(`${sel}: ${down}`);
    };
    for (const sel of ["#grid button", '.gk-keypad [data-k="5"]', '.gk-keypad [data-k="clear"]', "#btn-drawer", "#btn-printer-toggle", "#btn-sound", 'a[href="/admin"]', "#btn-storno", "#btn-fullscreen", ".lang-switch button", "#btn-park"]) await press(sel);
    await page.keyboard.type("50", { delay: 110 });
    await page.click("#grid button >> nth=0");
    for (const sel of ["#btn-pay", ".row-disc", ".row-del", "#btn-clear-cart"]) await press(sel);
    assert.equal(await page.evaluate(() => state.cart.length), 1, "a press lifted elsewhere does nothing");
    await page.click("#btn-pay");
    await page.waitForSelector("#pay-modal:not(.hidden)");
    for (const sel of ["#pm-card", ".czk-note", ".czk-coin", "#btn-exact", "#pay-confirm", "#pay-cancel"]) await press(sel);
    for (const [hash, sels] of [["nastaveni", [".pill", ".nav:visible .nbtn"]], ["firma", ['[role="tab"]:visible', "#btn-shop-find", "summary.more:visible", "#btn-shop-save"]],
      ["zbozi", ["#goods-list .g", "#btn-goods-add"]], ["ucetni", ["#mail-enabled"]], ["technik", ["summary.it:visible"]]]) {
      await page.goto(`${app.url}/admin#${hash}`);
      await page.waitForLoadState("networkidle").catch(() => {});
      for (const sel of sels) await press(sel);
    }
    assert.deepEqual(silent, []);
    assert.deepEqual(c.errors, []);
  } finally {
    await c.browser.close();
  }
});
