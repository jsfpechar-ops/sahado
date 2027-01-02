// Settings and first-time setup: easy to find, change and check, in Vietnamese and Czech.
const { test, before, after } = require("node:test");
const assert = require("node:assert/strict");
const { chromium } = require("playwright");
const { startApp, openCashier } = require("./helpers.cjs");

let app, browser;
before(async () => {
  app = await startApp({ scannerMode: "keyboard_wedge" });
  browser = await chromium.launch();
});
after(async () => {
  await browser?.close();
  await app?.stop();
});

// `answers`: path -> JSON that replaces the server's answer (GET only).
async function open(path, { lang = "cs", viewport = { width: 1280, height: 800 }, answers = {}, on = app } = {}) {
  const context = await browser.newContext({ viewport });
  if (lang) await context.addInitScript((l) => localStorage.getItem("pos_lang") || localStorage.setItem("pos_lang", l), lang);
  const errors = [], posts = [];
  const page = await context.newPage();
  page.setDefaultTimeout(8000);
  page.on("pageerror", (e) => errors.push(e.message));
  page.on("dialog", (d) => { errors.push(`browser window: ${d.message()}`); d.dismiss(); });
  page.on("request", (r) => { if (r.method() !== "GET") posts.push({ path: new URL(r.url()).pathname, body: r.postData() }); });
  for (const [p, json] of Object.entries(answers)) {
    await page.route((u) => u.pathname === p, (r) => (r.request().method() === "GET" ? r.fulfill({ json }) : r.fallback()));
  }
  await page.goto(on.url + path);
  await page.waitForLoadState("networkidle").catch(() => {});
  return { page, context, errors, posts, close: () => context.close() };
}
const heading = (page) => page.locator("h1:visible").allTextContents();
const READY = { complete: true, mode: "playground", real_company: true, real_cert: true, real_printer: true, cert_trust: "production", qr_ok: true, mail_ok: true, cloud_ok: true, production_blockers: [] };
const PAGES = ["nastaveni", "firma", "eet", "dph", "zbozi", "carove", "tiskarna", "qr", "ucetni", "zalohy", "technik"].map((h) => `/admin#${h}`)
  .concat(["/setup", "/setup#firma", "/setup#eet", "/setup#tiskarna"]);
const openAllFolds = (page) => page.evaluate(() => document.querySelectorAll(".sui details").forEach((d) => (d.open = true)));

test("a new register starts in Vietnamese and one tap switches to Czech", async () => {
  const s = await open("/admin#nastaveni", { lang: null });
  assert.deepEqual(await heading(s.page), ["Cài đặt"]);
  assert.deepEqual(await s.page.locator("#set-list .set-title").allTextContents(),
    ["Công ty và EET", "Hàng hóa", "Thiết bị", "Thanh toán QR", "Email kế toán", "Sao lưu"]);
  await s.page.click("[data-lang-toggle]:visible");
  assert.deepEqual(await heading(s.page), ["Nastavení"]);
  assert.deepEqual(await s.page.locator("#set-list .set-title").allTextContents(),
    ["Firma a EET", "Zboží", "Zařízení", "QR platba", "E-mail účetní", "Zálohy"]);
  await s.page.reload();
  assert.deepEqual(await heading(s.page), ["Nastavení"], "the choice is remembered");
  assert.deepEqual(s.errors, []);
  await s.close();
});

test("the overview has six pills, says what is missing and leads there", async () => {
  const s = await open("/admin#nastaveni", { answers: { "/api/setup/status": { ...READY, real_cert: false, cert_trust: "none", production_blockers: ["nahrajte EET certifikát"] } } });
  assert.equal(await s.page.locator("#set-list > a.pill").count(), 6);
  assert.match(await s.page.locator('#set-list a[href="#firma"]').textContent(), /Chybí certifikát/);
  assert.equal(await s.page.isDisabled("#btn-go-live"), true);
  assert.equal(await s.page.locator(".btn.cta:visible").count(), 1, "one main button");
  await s.page.click(".next .btn.cta");
  await s.page.waitForSelector("#btn-upload-cert:visible");
  assert.equal(await s.page.evaluate(() => location.hash), "#eet");
  await s.close();

  const broken = await open("/admin#nastaveni", { answers: { "/api/setup/status": { error: "x" }, "/api/admin/ops": {} } });
  assert.equal(await broken.page.locator("#set-list > a.pill").count(), 6, "pills stay when the state is unknown");
  assert.deepEqual(broken.errors, []);
  await broken.close();
});

test("a scanner-less shop sees no barcodes", async () => {
  const other = await startApp({ scannerMode: "none" });
  try {
    const s = await open("/admin#carove", { on: other });
    await s.page.waitForSelector("#goods-list button[data-pos]");
    assert.equal(await s.page.locator("#adm-bc-search").isVisible(), false);
    assert.equal(await s.page.getByRole("tab", { name: "Čárové kódy" }).isVisible(), false);
    assert.deepEqual(s.errors, []);
    await s.close();
  } finally {
    await other.stop();
  }
});

test("the test receipt button shows only in test mode; real selling says how to check instead", async () => {
  const s = await open("/admin#technik");
  await openAllFolds(s.page);
  assert.equal(await s.page.locator("#btn-test").isVisible(), true);
  assert.equal(await s.page.locator("#test-live").isVisible(), false);
  await s.page.route((u) => u.pathname === "/api/config", async (r) => {
    const res = await r.fetch();
    await r.fulfill({ response: res, json: { ...(await res.json()), playground: false } });
  });
  await s.page.reload();
  await openAllFolds(s.page);
  await s.page.waitForSelector("#test-live:visible");
  assert.equal(await s.page.locator("#btn-test").isVisible(), false, "no button that does nothing");
  assert.match(await s.page.textContent("#test-live"), /čeká na odeslání: 0/);
  assert.deepEqual(s.errors, []);
  await s.close();
});

test("old bookmarks open the right place, with one heading and a way back", async () => {
  const want = {
    firma: ["Firma a EET", "#sh-ico"], eet: ["Firma a EET", "#cert-pw"], dph: ["Firma a EET", "#vat-basic"],
    zbozi: ["Zboží", '#goods-list button[data-pos="1"]'], carove: ["Zboží", "#adm-bc-search"], tiskarna: ["Zařízení", "#hw-btn-scan"],
    qr: ["QR platba", "#qr-account"], ucetni: ["E-mail účetní", "#mail-accountant"], zalohy: ["Zálohy", "#btn-backup"], technik: ["Pro technika", "#btn-self-check"],
  };
  const s = await open("/admin#nastaveni");
  for (const [hash, [title, control]] of Object.entries(want)) {
    await s.page.goto(`${app.url}/admin#${hash}`);
    await s.page.waitForSelector(`${control}:visible`);
    assert.deepEqual(await heading(s.page), [title], hash);
    assert.ok((await s.page.locator(".btn.cta:visible").count()) <= 1, `${hash}: one main button`);
    await s.page.locator(".nav:visible .nbtn").first().click();
    assert.equal(await s.page.evaluate(() => location.hash), "#nastaveni", `${hash}: back`);
  }
  await s.page.goto(app.url + "/admin");
  await s.page.waitForSelector("#z-card");
  assert.equal(await s.page.isVisible("#z-card"), true, "the daily page is still the start of /admin");
  assert.deepEqual(s.errors, []);
  await s.close();
});

test("everything works with the keyboard alone", async () => {
  const s = await open("/admin#nastaveni");
  const { page } = s;
  await page.focus('#set-list a[href="#qr"]');
  await page.keyboard.press("Shift+Tab");
  await page.keyboard.press("Tab");
  const ring = await page.evaluate(() => { const c = getComputedStyle(document.activeElement); return [document.activeElement.getAttribute("href"), c.outlineStyle, parseFloat(c.outlineWidth)]; });
  assert.deepEqual(ring, ["#qr", "solid", 4]);
  await page.keyboard.press("Enter");
  await page.waitForSelector("#qr-account:visible");
  await page.goto(app.url + "/admin#firma");
  await page.getByRole("tab", { name: "Údaje o firmě" }).focus();
  await page.keyboard.press("ArrowRight");
  assert.equal(await page.getByRole("tab", { name: "EET" }).getAttribute("aria-selected"), "true");
  assert.equal(await page.locator("#cert-pw").isVisible(), true);
  assert.deepEqual(s.errors, []);
  await s.close();
});

test("a wrong account number stays in the field with the reason under it, a right one is saved", async () => {
  const s = await open("/admin#qr");
  const { page } = s;
  await page.fill("#qr-account", "19-2000145399");
  await page.click("#btn-qr-save");
  await page.waitForSelector('#qr-account[aria-invalid="true"]');
  assert.equal(await page.inputValue("#qr-account"), "19-2000145399");
  const why = await page.getAttribute("#qr-account", "aria-describedby");
  assert.match(await page.textContent(`#${why}`), /lomítko/);
  assert.match(await page.textContent("#qr-result"), /Neuloženo/);
  await page.fill("#qr-account", "19-2000145399/0800");
  assert.equal(await page.getAttribute("#qr-account", "aria-invalid"), null, "typing clears the mistake");
  await page.click("#btn-qr-save");
  await page.waitForSelector("#qr-try:visible");
  assert.match(await page.textContent("#qr-result"), /Uloženo/);
  assert.equal((await app.get("/api/admin/shop")).bank_account, "19-2000145399/0800");
  await app.post("/api/admin/shop", { bank_account: "" });
  assert.deepEqual(s.errors, []);
  await s.close();
});

test("a failed save keeps everything that was typed", async () => {
  const s = await open("/admin#firma");
  const { page } = s;
  await page.route("**/api/admin/shop", (r) => (r.request().method() === "POST" ? r.fulfill({ status: 500, json: { error: "Uložení se nepovedlo." } }) : r.fallback()));
  await page.fill("#sh-name", "Moje nová firma");
  await page.fill("#sh-addr", "Nová 1, Praha");
  await page.click("#btn-shop-save");
  await page.waitForFunction(() => /nepovedlo|Neuloženo/i.test(document.getElementById("shop-result").textContent));
  assert.equal(await page.inputValue("#sh-name"), "Moje nová firma");
  assert.equal(await page.inputValue("#sh-addr"), "Nová 1, Praha");

  await page.goto(app.url + "/admin#ucetni");
  await page.route("**/api/admin/mailset", (r) => (r.request().method() === "POST" ? r.abort() : r.fallback()));
  await page.fill("#mail-accountant", "nova@example.cz");
  await page.click("#btn-mail-save");
  await page.waitForFunction(() => document.getElementById("mail-result").textContent.length > 0);
  assert.equal(await page.inputValue("#mail-accountant"), "nova@example.cz");
  assert.equal(await page.isEnabled("#btn-mail-save"), true);
  assert.deepEqual(s.errors, []);
  await s.close();
});

test("VAT, live sales and restore ask first, and saying no changes nothing", async () => {
  const s = await open("/admin#dph", { answers: { "/api/setup/status": READY } });
  const { page } = s;
  for (const p of ["vat", "modeset", "restart"]) await page.route(`**/api/admin/${p}`, (r) => (r.request().method() === "POST" ? r.fulfill({ status: 400, json: { error: "Zkouška." } }) : r.fallback()));
  const sent = (p) => s.posts.filter((x) => x.path === p).length;
  const sheet = page.locator('.sheet[role="dialog"]:visible');

  await page.fill("#vat-basic", "22");
  await page.click("#btn-vat-save");
  assert.match(await sheet.textContent(), /21 % → 22 %/);
  assert.match(await sheet.textContent(), /restart/i);
  assert.equal(await page.evaluate(() => document.activeElement.dataset.act), "cancel", "the safe answer is chosen");
  for (let i = 0; i < 3; i++) await page.keyboard.press("Tab");
  assert.equal(await page.evaluate(() => !!document.activeElement.closest(".sheet")), true, "Tab stays in the window");
  await page.keyboard.press("Escape");
  assert.equal(await sheet.count(), 0);
  assert.equal(await page.evaluate(() => document.activeElement.id), "btn-vat-save", "focus goes back");
  assert.equal(sent("/api/admin/vat"), 0);
  await page.click("#btn-vat-save");
  await sheet.locator('[data-act="ok"]').click();
  await page.waitForFunction(() => document.getElementById("vat-result").textContent.includes("Zkouška"));
  assert.equal(sent("/api/admin/vat"), 1);
  assert.equal(await page.inputValue("#vat-basic"), "22");

  await page.goto(app.url + "/admin#nastaveni");
  await page.waitForSelector("#btn-go-live:visible");
  await page.click("#btn-go-live");
  await sheet.locator('[data-act="cancel"]').click();
  assert.equal(sent("/api/admin/modeset"), 0);
  await page.click("#btn-go-live");
  await sheet.locator('[data-act="ok"]').click();
  await page.waitForFunction(() => document.getElementById("live-result").textContent.includes("Zkouška"));
  assert.deepEqual(JSON.parse(s.posts.find((x) => x.path === "/api/admin/modeset").body), { mode: "production" });
  assert.deepEqual(s.errors, []);
  await s.close();
});

test("saving one device sends only that device", async () => {
  const s = await open("/admin#tiskarna");
  const { page } = s;
  let body = null;
  await page.route("**/api/admin/hardware", (r) => {
    if (r.request().method() !== "POST") return r.fallback();
    body = r.request().postDataJSON();
    return r.fulfill({ json: { ok: true, hardware: {}, restart_required: false, note: "Uloženo." } });
  });
  await page.locator("#hw-wizard-root .it", { hasText: "Čtečka" }).getByRole("button", { name: "Nastavit" }).click();
  assert.deepEqual(await heading(page), ["Čtečka kódů"]);
  await page.selectOption("#hw-sc-mode", "keyboard_wedge");
  await page.fill("#hw-sc-test", "8594001234567");
  await page.press("#hw-sc-test", "Enter");
  assert.match(await page.textContent("#hw-sc-res"), /8594001234567/);
  await page.click("#hw-btn-save");
  await page.waitForFunction(() => document.getElementById("hw-save-res").textContent.includes("Uloženo"));
  assert.ok(Object.keys(body).length > 0 && Object.keys(body).every((k) => k.startsWith("scanner_")), JSON.stringify(Object.keys(body)));
  await page.locator(".nav:visible .nbtn").first().click();
  assert.deepEqual(await heading(page), ["Zařízení"]);
  assert.deepEqual(s.errors, []);
  await s.close();
});

test("the accountant can get reports each quarter", async () => {
  const s = await open("/admin#ucetni");
  await openAllFolds(s.page);
  await s.page.selectOption("#mail-period", "quarterly");
  await s.page.click("#btn-mail-save");
  await s.page.waitForFunction(() => document.getElementById("mail-result").textContent.includes("Uloženo"));
  assert.equal((await app.get("/api/admin/mailset")).report_period, "quarterly");
  await app.post("/api/admin/mailset", { report_period: "monthly" });
  await s.close();
});

test("the backup page tells when the last good backup finished", async () => {
  await app.post("/api/admin/backup-now");
  assert.ok(!Number.isNaN(Date.parse((await app.get("/api/admin/cloud")).last_ok_backup)));
  const s = await open("/admin#zalohy");
  await s.page.waitForSelector("text=/^Dnes ve \\d{1,2}:\\d{2}$/");
  await s.close();
  const none = await open("/admin#zalohy", { answers: { "/api/admin/cloud": { enabled: false, version: "x", status: {}, last_ok_backup: null } } });
  await none.page.waitForSelector("text=Zatím žádná záloha");
  assert.deepEqual(none.errors, []);
  await none.close();
});

test("every page fits every screen, with big targets and nothing hidden behind the bottom bar", { timeout: 180000 }, async () => {
  const bad = [];
  await Promise.all([[1366, 768], [1280, 720], [1024, 768], [800, 600], [533, 400], [390, 844]].map(async ([width, height], i) => {
    const s = await open("/admin#nastaveni", { lang: i % 2 ? "cs" : "vi", viewport: { width, height } });
    for (const path of PAGES) {
      await s.page.goto(app.url + path);
      await s.page.waitForTimeout(250);
      for (const folds of [false, true]) {
        if (folds) await openAllFolds(s.page);
        await s.page.evaluate(() => scrollTo(0, document.documentElement.scrollHeight));
        await s.page.waitForTimeout(60);
        const found = await s.page.evaluate(() => {
          const out = [];
          const over = document.documentElement.scrollWidth - innerWidth;
          if (over > 0) out.push(`wider than the screen by ${over}`);
          const seen = (e) => { const r = e.getBoundingClientRect(); return r.width > 1 && r.height > 1 && getComputedStyle(e).visibility !== "hidden"; };
          for (const e of document.querySelectorAll(".sui button, .sui a, .sui summary, .sui select, .sui input:not([type=file])")) {
            if (!seen(e)) continue;
            const box = (e.type === "checkbox" && e.closest("label") ? e.closest("label") : e).getBoundingClientRect();
            if (box.height < 44 || box.width < 44) out.push(`small ${e.id || e.textContent.trim().slice(0, 30)} ${Math.round(box.width)}x${Math.round(box.height)}`);
          }
          const dock = [...document.querySelectorAll(".dock")].find(seen), main = [...document.querySelectorAll("main")].find(seen);
          if (dock && main) {
            const last = Math.max(...[...main.children].filter(seen).map((e) => e.getBoundingClientRect().bottom));
            if (last > dock.getBoundingClientRect().top + 1) out.push(`bottom bar covers ${Math.round(last - dock.getBoundingClientRect().top)} px`);
          }
          return out;
        });
        for (const f of new Set(found)) bad.push(`${width}x${height} ${path}${folds ? " (open)" : ""}: ${f}`);
      }
    }
    for (const e of s.errors) bad.push(`${width}x${height}: ${e}`);
    await s.close();
  }));
  assert.deepEqual(bad, []);
});

test("Vietnamese pages have no Czech left, and no page uses emoji", { timeout: 60000 }, async () => {
  const s = await open("/admin#nastaveni", { lang: "vi" });
  const left = new Set();
  for (const path of PAGES) {
    await s.page.goto(app.url + path);
    await s.page.waitForTimeout(350);
    await openAllFolds(s.page);
    await s.page.waitForTimeout(150);
    for (const t of await s.page.evaluate(() => {
      const out = [];
      // Technician log lines come from the server in Czech, as before.
      const own = "[data-noi18n],pre,script,style,option,#ops-statuses";
      const clean = (t) => t.replace(/MOJE daně|Čeština|IČO|DIČ|EIČ|Kč|Zapsán v živnostenském rejstříku/g, "");
      const walk = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
      for (let n; (n = walk.nextNode()); ) {
        const e = n.parentElement;
        if (!e.closest(".sui") || !n.data.trim()) continue;
        if (/[\p{Extended_Pictographic}✓▼▲★]/u.test(n.data)) out.push("emoji: " + n.data.trim());
        if (e.closest(own)) continue;
        if (/[ěščřžůňďťĚŠČŘŽŮ]/.test(clean(n.data))) out.push(n.data.trim());
      }
      for (const e of document.querySelectorAll(".sui [placeholder], .sui [aria-label]")) {
        const v = `${e.placeholder || ""} ${e.getAttribute("aria-label") || ""}`;
        if (/[ěščřžůňďťĚŠČŘŽŮ]/.test(clean(v)) && !e.closest("[data-noi18n]")) out.push(v.trim());
      }
      return out;
    })) left.add(`${path}: ${t}`);
  }
  assert.deepEqual([...left], []);
  assert.deepEqual(s.errors, []);
  await s.close();
});

test("first-time setup goes step by step and never calls a test certificate done", async () => {
  const s = await open("/setup", { answers: { "/api/setup/status": { ...READY, complete: false, real_company: false, real_cert: false, real_printer: false, cert_trust: "playground", production_blockers: ["x"] } } });
  const { page } = s;
  assert.deepEqual(await heading(page), ["První nastavení"]);
  assert.equal(await page.locator(".btn.cta:visible").count(), 1);
  assert.match(await page.textContent("body"), /Krok 1 ze 3/);
  await page.locator(".btn.cta:visible").click();
  await page.waitForSelector("#sh-ico:visible");
  await page.locator(".nav:visible .nbtn").first().click();
  await page.waitForSelector(".steps:visible");
  await page.goto(app.url + "/setup#eet");
  await page.setInputFiles("#cert-file", { name: "spatny.p12", mimeType: "application/x-pkcs12", buffer: Buffer.from("nic") });
  await page.fill("#cert-pw", "abc");
  await page.click("#btn-upload-cert");
  await page.waitForFunction(() => document.getElementById("cert-result").textContent.length > 0);
  assert.equal(await page.inputValue("#cert-pw"), "abc");
  assert.match(await page.locator("body").innerText(), /spatny\.p12/);
  assert.deepEqual(s.errors, []);
  await s.close();
});

test("an unfinished order survives a reload and a trip to settings, and is never charged twice", async () => {
  const c = await openCashier(app);
  try {
    const { page } = c;
    await c.add("35", 1);
    await c.add("50", 2);
    await page.reload();
    await page.waitForFunction(() => state.cart.length === 2);
    await page.click('a[href="/admin"]');
    await page.waitForSelector("#z-card");
    await page.goBack();
    await page.waitForFunction(() => state.cart.length === 2);

    // The sale is saved, but the answer is lost and the page is reloaded: one receipt, empty order.
    const before = (await app.receipts()).length;
    let markLost;
    const lost = new Promise((resolve) => { markLost = resolve; });
    await page.route("**/api/sale", async (r) => {
      await r.fetch();
      await r.abort();
      markLost();
    });
    await page.click("#btn-pay");
    await c.shown("pay-modal");
    await page.click("#pm-card");
    await page.click("#pay-confirm");
    await lost;
    await page.unroute("**/api/sale");
    await page.reload();
    await c.shown("sale-done");
    await page.click("#done-ok");
    await page.waitForSelector("#pay-modal", { state: "hidden" });
    assert.equal((await app.receipts()).length, before + 1);
    await page.reload();
    await page.waitForSelector("#grid button");
    await page.waitForTimeout(600);
    assert.deepEqual(await c.cart(), [], "a paid order never comes back");

    // An order from another day, or with a VAT rate that no longer exists, stays away.
    await c.add("20", 1);
    for (const change of [(d) => { d.day = "Thu Jan 01 2026"; }, (d) => { d.cart[0].vat_rate = 15; }]) {
      const draft = await page.evaluate(() => localStorage.getItem("pos_draft_cart"));
      const d = JSON.parse(draft);
      change(d);
      await page.addInitScript((v) => { if (!sessionStorage.getItem("once" + v)) { sessionStorage.setItem("once" + v, "1"); localStorage.setItem("pos_draft_cart", v); } }, JSON.stringify(d));
      await page.reload();
      await page.waitForSelector("#grid button");
      await page.waitForTimeout(600);
      assert.deepEqual(await c.cart(), []);
      await c.add("20", 1);
    }
    assert.deepEqual(c.errors, []);
  } finally {
    await c.browser.close();
  }
});

test("a code that already exists is replaced only after a yes", async () => {
  const code = "8594001234567";
  await app.post("/api/admin/barcodes", { code, label: "Mýdlo", price_czk: "35,50", button_position: 1, vat_rate: 21 });
  const s = await open("/admin#carove");
  const { page } = s;
  const stored = async () => (await app.get(`/api/admin/barcodes?q=${code}`)).items.map((x) => x.label);
  await page.click("#btn-bc-add");
  await page.fill("#adm-bc-code", code);
  await page.fill("#adm-bc-label", "Šampon");
  await page.selectOption("#adm-bc-btn", { index: 1 });
  await page.click("#btn-bc-save");
  const sheet = page.locator('.sheet:has([data-act="ok"])');
  await sheet.waitFor();
  assert.match(await sheet.textContent(), /Mýdlo[\s\S]*Šampon/);
  await page.keyboard.press("Escape");
  assert.deepEqual(await stored(), ["Mýdlo"]);
  assert.equal(await page.inputValue("#adm-bc-label"), "Šampon", "Esc closes only the question");
  await page.click("#btn-bc-save");
  await sheet.locator('[data-act="ok"]').click();
  await page.waitForFunction(() => /Uloženo/.test(document.getElementById("adm-bc-msg").textContent));
  assert.deepEqual(await stored(), ["Šampon"]);
  // Changing a product never asks, and its code is fixed.
  await page.locator("#adm-bc-list .it", { hasText: "Šampon" }).getByRole("button").click();
  assert.equal(await page.evaluate(() => document.getElementById("adm-bc-code").readOnly), true);
  assert.deepEqual(s.errors, []);
  await s.close();
});

test("nonsense in VAT and a wrong certificate file get a plain answer", async () => {
  const s = await open("/admin#dph");
  const { page } = s;
  for (const bad of ["", "abc", "21,5", "0", "-3", "120"]) {
    await page.fill("#vat-basic", bad);
    await page.click("#btn-vat-save");
    assert.equal(await page.locator('.sheet[role="dialog"]:visible').count(), 0, bad);
    assert.match(await page.textContent("#vat-basic-err"), /celé číslo/);
    assert.equal(await page.inputValue("#vat-basic"), bad);
  }
  await page.fill("#vat-basic", await page.inputValue("#vat-reduced"));
  await page.click("#btn-vat-save");
  assert.match(await page.textContent("#vat-reduced-err"), /stejné/);
  for (const url of ["/admin#eet", "/setup#eet"]) {
    await page.goto(app.url + url);
    await page.waitForLoadState("networkidle").catch(() => {});
    await page.setInputFiles("#cert-file", { name: "fotka.p12", mimeType: "application/x-pkcs12", buffer: Buffer.from("tohle není certifikát") });
    await page.fill("#cert-pw", "abc");
    await page.click("#btn-upload-cert");
    await page.waitForFunction(() => /není soubor certifikátu|nejde použít/.test(document.getElementById("cert-result").textContent));
    assert.doesNotMatch(await page.textContent("#cert-result"), /ASN|DER|tag|expected/i, url);
  }
  assert.deepEqual(s.errors, []);
  await s.close();
});

test("an unsaved device says so, each device saves alone, and a refused restart is told", async () => {
  const other = await startApp();
  const s = await open("/admin#tiskarna", { on: other });
  try {
    const { page } = s;
    const row = (name) => page.locator("#hw-wizard-root .it", { hasText: name });
    const back = () => page.locator(".nav:visible .nbtn").first().click();
    await row("Pokladní zásuvka").getByRole("button", { name: "Nastavit" }).click();
    await page.selectOption("#hw-dr-mode", "none");
    await back();
    assert.match(await row("Pokladní zásuvka").textContent(), /Změna není uložená/);
    assert.doesNotMatch(await row("Tiskárna").textContent(), /není uložená/);
    assert.notEqual((await other.get("/api/admin/hardware")).hardware.drawer_mode, "none");
    await row("Pokladní zásuvka").getByRole("button", { name: "Nastavit" }).click();
    await page.click("#hw-btn-save");
    await page.waitForFunction(() => document.getElementById("hw-save-res").textContent.includes("Uloženo"));
    await back();
    assert.match(await row("Pokladní zásuvka").textContent(), /Nemáte/);
    await row("Displej").getByRole("button", { name: "Nastavit" }).click();
    await page.selectOption("#hw-po-transport", "none");
    await page.click("#hw-btn-save");
    await page.waitForFunction(() => document.getElementById("hw-save-res").textContent.includes("Uloženo"));
    const hw = (await other.get("/api/admin/hardware")).hardware;
    assert.deepEqual([hw.drawer_mode, hw.pole_transport], ["none", "none"]);

    await page.goto(other.url + "/admin#technik");
    await page.route("**/api/admin/restart", (r) => r.fulfill({ status: 500, json: { error: "x" } }));
    await openAllFolds(page);
    await page.click("#btn-restart");
    await page.locator('.sheet:visible [data-act="ok"]').click();
    await page.waitForFunction(() => /nepovedl/.test(document.getElementById("ops-action-res").textContent));
    assert.equal(await page.isEnabled("#btn-restart"), true);

    await page.goto(other.url + "/admin#eet");
    await page.setInputFiles("#cert-file", { name: "a.p12", mimeType: "application/x-pkcs12", buffer: Buffer.from("x") });
    await page.click("#btn-upload-cert");
    assert.match(await page.textContent("#cert-pw-err"), /Napište heslo/);
    assert.deepEqual(s.errors, []);
  } finally {
    await s.close();
    await other.stop();
  }
});

test("a discount and company details survive a trip to settings, and the full shop name can be read", async () => {
  const c = await openCashier(app);
  try {
    const { page } = c;
    await c.add("15000", 1); // company details belong to orders over 10 000 Kč
    await page.click(".cart .row .row-disc");
    await page.click('.disc-preset[data-pct="20"]');
    await page.click("#disc-apply");
    await page.evaluate(() => { setBuyer({ buyer_name: "Firma s.r.o.", buyer_ico: "27082440" }); renderCart(); });
    const seen = () => page.evaluate(() => [state.cart[0].price_czk, state.cart[0].discount.discHale, cartTotalHale(), getBuyer().buyer_name]);
    const before = await seen();
    await page.reload();
    await page.waitForFunction(() => state.cart.length === 1);
    assert.deepEqual(await seen(), before);
    assert.equal(before[3], "Firma s.r.o.");
    assert.equal(await page.getAttribute("#shop-name", "title"), (await app.get("/api/admin/shop")).name);
    await page.click("#btn-clear-cart");
    await page.click("#modal-yes");
    assert.deepEqual(c.errors, []);
  } finally {
    await c.browser.close();
  }
});

test("renaming a group keeps the other changes in the goods window", async () => {
  const other = await startApp({ scannerMode: "keyboard_wedge" });
  try {
    const s = await open("/admin#zbozi", { on: other });
    const { page } = s;
    const at = (list, position) => list.find((b) => b.position === position);
    const { buttons } = await other.get("/api/admin/buttons");
    const goods = buttons.filter((b) => b.active)[0];
    assert.equal((await other.post("/api/admin/buttons", { buttons: [{ ...goods, group: "Pečivo" }] })).status, 200);
    await page.reload();
    await page.click(`#goods-list button[data-pos="${goods.position}"]`);
    await page.fill("#g-label", "Chleb");
    await page.click('#g-vat button[data-rate="12"]');
    await page.click("#goods-modal summary.more");
    await page.click("#g-rename-open");
    await page.fill("#g-rename-input", "Pekárna");
    await page.click("#g-rename-save");
    await page.waitForFunction(() => /přejmenovaná/.test(document.getElementById("g-rename-say").textContent));
    assert.equal(at((await other.get("/api/admin/buttons")).buttons, goods.position).group, "Pekárna");
    assert.equal(await page.inputValue("#g-label"), "Chleb", "nothing typed is lost");
    assert.equal(await page.inputValue("#g-group"), "Pekárna");
    await page.click("#g-save");
    await page.waitForSelector("#goods-modal", { state: "hidden" });
    const saved = at((await other.get("/api/admin/buttons")).buttons, goods.position);
    assert.deepEqual([saved.label, saved.vat_rate, saved.group], ["Chleb", 12, "Pekárna"]);

    // Back in the browser closes the window together with its page.
    await page.evaluate(() => { location.hash = "nastaveni"; });
    await page.evaluate(() => { location.hash = "zbozi"; });
    await page.click(`#goods-list button[data-pos="${goods.position}"]`);
    await page.goBack();
    await page.waitForSelector("#goods-modal", { state: "hidden" });
    assert.deepEqual(s.errors, []);
    await s.close();
  } finally { await other.stop(); }
});

test("devices: a search changes nothing by itself and a good test does not hide that a device is not saved", async () => {
  const other = await startApp({ scannerMode: "none" });
  try {
    const { presets } = await other.get("/api/admin/hardware");
    const usb = { serial_number: null, usb_vid: 1659, usb_pid: 8963, usb_location: "1-2" };
    const scan = { platform: "windows", presets, windows_printers: [], serial_ports: [
      { ...usb, port_name: "COM4", display_label: "COM4 displej", suggested_role: "pole" },
      { ...usb, usb_vid: 1, port_name: "COM7", display_label: "COM7 čtečka", suggested_role: "scanner" }] };
    const s = await open("/admin#tiskarna", { on: other });
    const { page } = s;
    await page.route("**/api/admin/hardware/scan", (r) => r.fulfill({ json: scan }));
    await page.route("**/api/admin/hardware/test-printer", (r) => r.fulfill({ json: { ok: true } }));
    const states = () => page.locator('[id^="hw-state-"]').allTextContents();
    await page.reload();
    await page.waitForTimeout(700);
    await page.click("#hw-row-open-drawer");
    await page.click("#hw-back");
    assert.ok(!(await states()).join().includes("není uložená"), `nobody changed anything: ${await states()}`);

    scan.serial_ports = [];
    scan.windows_printers = [{ name: "EPSON TM-T20III", likely_pos: true, is_offline: false }];
    await page.click("#hw-btn-scan");
    await page.click("#hw-btn-test-printer");
    await page.waitForTimeout(300);
    await page.click("#hw-back");
    const printer = await page.locator("#hw-state-printer").textContent();
    assert.match(printer, /Vyjel papír\?/);
    assert.match(printer, /Změna není uložená/);
    assert.deepEqual(s.errors, []);
    await s.close();
  } finally { await other.stop(); }
});

test("a display without a port does not block saving another device", async () => {
  const other = await startApp({ scannerMode: "none", polePort: "" });
  try {
    const { hardware } = await other.get("/api/admin/hardware");
    assert.deepEqual([hardware.pole_transport, hardware.pole_port], ["serial", ""]);
    const saved = await other.post("/api/admin/hardware", { scanner_mode: "keyboard_wedge" });
    assert.equal(saved.status, 200, JSON.stringify(saved));
    assert.equal((await other.post("/api/admin/hardware", { pole_transport: "serial", pole_port: "" })).status, 400, "the display itself needs one");
  } finally { await other.stop(); }
});

test("an unfinished order with scanned goods comes back, and one that cannot says so", async () => {
  const c = await openCashier(app);
  try {
    const { page } = c;
    assert.deepEqual((await app.get("/api/config")).vat_rates, [21, 12, 0]);
    const reload = async (vat) => {
      await c.add("50");
      await page.evaluate((v) => {
        const d = JSON.parse(localStorage.getItem("pos_draft_cart"));
        d.cart = [{ ...d.cart[0], barcode: "8590000000017", vat_rate: v }];
        const text = JSON.stringify(d);
        addEventListener("pagehide", () => localStorage.setItem("pos_draft_cart", text));
      }, vat);
      await page.reload();
      await page.waitForSelector("#grid button");
      await page.waitForTimeout(300);
      return { cart: (await c.cart()).length, toast: await page.textContent("#toast") };
    };
    assert.deepEqual(await reload(12), { cart: 1, toast: "Nedokončený nákup je zpátky." });
    assert.deepEqual(await reload(17), { cart: 0, toast: "Nedokončený nákup nejde obnovit. Zadejte ho znovu." });
    assert.deepEqual(c.errors, []);
  } finally { await c.browser.close(); }
});

test("a mistyped e-mail address is refused, shown at its field, and nothing is saved", async () => {
  const s = await open("/admin#ucetni");
  const { page } = s;
  await page.waitForLoadState("networkidle");
  const before = await app.get("/api/admin/mailset");
  for (const [id, wrong] of [["mail-accountant", "ahoj-neni-email"], ["mail-owner", "majitel@seznam"], ["mail-user", "jana seznam.cz"]]) {
    await openAllFolds(page);
    const good = await page.inputValue("#" + id);
    await page.fill("#" + id, wrong);
    await page.evaluate(() => document.querySelectorAll(".sui details").forEach((d) => (d.open = false)));
    await page.click("#btn-mail-save");
    await page.waitForSelector(`#${id}-err:visible`);
    assert.match(await page.textContent("#mail-result"), /Neuloženo/);
    assert.equal(await page.evaluate(() => document.activeElement.id), id);
    assert.deepEqual(await app.get("/api/admin/mailset"), before, wrong);
    await page.fill("#" + id, good);
  }
  await page.fill("#mail-accountant", "ucetni@example.cz");
  await page.click("#btn-mail-save");
  await page.waitForFunction(() => /^Uloženo/.test(document.getElementById("mail-result").textContent));
  assert.equal(await page.locator('[id$="-err"]:visible').count(), 0);
  assert.equal((await app.get("/api/admin/mailset")).accountant_email, "ucetni@example.cz");
  await app.post("/api/admin/mailset", { accountant_email: before.accountant_email });
  assert.deepEqual(s.errors, []);
  await s.close();
});

test("add-ons are fully Vietnamese, in the list and where they are chosen", async () => {
  const other = await startApp({ scannerMode: "keyboard_wedge" });
  try {
    for (const [name, inc] of [["Coc A", false], ["Phi B", true]]) {
      assert.equal((await other.post("/api/admin/addons", { name, price_czk: "3", vat_rate: 21, included_in_price: inc })).status, 200);
    }
    const s = await open("/admin#priplatky", { on: other, lang: "vi" });
    await s.page.waitForSelector("#addons-list .btn");
    assert.deepEqual(await s.page.locator("#addons-list .it .cap").allTextContents(),
      ["3,00 Kč · VAT 21 % · cộng thêm vào giá", "3,00 Kč · VAT 21 % · đã gồm trong giá hàng"]);
    await s.page.goto(other.url + "/admin#zbozi");
    await s.page.click('#goods-list button[data-pos="1"]');
    const options = await s.page.locator("#g-addon option").allTextContents();
    assert.ok(options.includes("Coc A (+3,00 Kč, VAT 21 %)"), options.join("; "));
    assert.ok(options.includes("Phi B (3,00 Kč đã gồm trong giá, VAT 21 %)"), options.join("; "));
    assert.deepEqual(s.errors, []);
    await s.close();
  } finally { await other.stop(); }
});

test("long goods names stay inside the page, and a shop without DIČ sees no VAT before paying", async () => {
  const other = await startApp({ scannerMode: "none" });
  try {
    const { buttons } = await other.get("/api/admin/buttons");
    await other.post("/api/admin/buttons", { buttons: buttons.slice(0, 4).map((b) => ({ ...b, label: "Bunda zimní s kapucí a kožíškem velká" })) });
    for (const width of [1280, 1024, 800, 390]) {
      const s = await open("/admin#zbozi", { on: other, viewport: { width, height: 800 } });
      await s.page.waitForSelector("#goods-list button[data-pos]");
      const out = await s.page.evaluate(() => {
        const edge = document.getElementById("goods-list").getBoundingClientRect().right;
        return [...document.querySelectorAll("#goods-list .g")].filter((g) => g.getBoundingClientRect().right > edge + 1).length;
      });
      assert.equal(out, 0, `${width}: goods stick out of the page`);
      await s.close();
    }
    for (const [dic, rows] of [["", 0], ["CZ12345679", 1]]) {
      assert.equal((await other.post("/api/admin/shop", { name: "Obchod", address: "Hlavní 1, 110 00 Praha", ico: "12345679", dic })).status, 200);
      const c = await openCashier(other);
      await c.add("121");
      await c.page.click("#btn-pay");
      await c.shown("pay-modal");
      await c.page.waitForTimeout(500);
      assert.equal(await c.page.locator(".pr-vat-tbl").count(), rows, `DIČ "${dic}"`);
      assert.equal(/DPH/.test(await c.page.textContent("#pay-receipt-items")), rows === 1);
      await c.browser.close();
    }
  } finally { await other.stop(); }
});
