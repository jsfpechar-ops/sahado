// Barcode catalog in the admin (F08) with 10 000 codes: the day view never asks for
// the catalog, #carove opens one page of 50 rows, and paging, search, quick edit,
// delete and export keep working on the server-side catalog.
const { test, before, after } = require("node:test");
const assert = require("node:assert/strict");
const { chromium } = require("playwright");
const { startApp, sleep } = require("./helpers.cjs");

const COUNT = 10_000;
const pad = (n, width) => String(n).padStart(width, "0");
const codeOf = (i) => `859${pad(i, 10)}`;
const labelOf = (i) => `Mýdlo ${pad(i, 5)}`;
let app, browser, page, catalogRequests, pageErrors;
const waitPage = (text) =>
  page.waitForFunction((t) => document.getElementById("adm-bc-page").textContent === t, text);

before(async () => {
  app = await startApp();
  const rows = ["code;label;vat_rate;price_czk;button_position"];
  for (let i = 1; i <= COUNT; i++) {
    rows.push(`${codeOf(i)};${labelOf(i)};21;${10 + (i % 90)},00;${(i % 8) + 1}`);
  }
  const imported = await app.post("/api/admin/barcodes/import", { csv: rows.join("\n") });
  assert.equal(imported.imported, COUNT);

  browser = await chromium.launch();
  const context = await browser.newContext({ viewport: { width: 1280, height: 900 } });
  await context.addInitScript(() => {
    if (location.protocol === "http:") localStorage.setItem("pos_lang", "cs");
  });
  page = await context.newPage();
  page.setDefaultTimeout(8000);
  catalogRequests = [];
  pageErrors = [];
  page.on("request", (r) => {
    if (r.url().includes("/api/admin/barcodes")) catalogRequests.push(r.url());
  });
  page.on("pageerror", (e) => pageErrors.push(e.message));
});
after(async () => {
  await browser?.close();
  await app?.stop();
});

test("the day view never asks for the catalog", async () => {
  await page.goto(app.url + "/admin#dnes");
  await sleep(1500);
  assert.deepEqual(catalogRequests, []);
  assert.equal(await page.locator("#adm-bc-list table").count(), 0);
});

test("#carove opens one page of 50 rows with a bounded DOM", async () => {
  const started = Date.now();
  await page.evaluate(() => {
    location.hash = "#carove";
  });
  await waitPage("1–50 z 10000");
  const ms = Date.now() - started;

  assert.equal(catalogRequests.length, 1);
  const url = new URL(catalogRequests[0]);
  assert.equal(url.searchParams.get("limit"), "50");
  assert.equal(url.searchParams.get("offset"), "0");
  assert.equal(await page.locator("#adm-bc-list tr").count(), 51, "header plus one page");
  assert.equal(await page.textContent("#adm-bc-count"), "Celkem: 10000");
  assert.equal(await page.isDisabled("#adm-bc-prev"), true);

  const nodes = await page.evaluate(() => document.querySelectorAll("#adm-bc-list *").length);
  assert.ok(nodes <= 420, `DOM nodes in the list: ${nodes}`);
  console.log(`#carove first page: ${ms} ms, ${nodes} DOM nodes in the list`);
});

test("paging moves 50 rows at a time and stops at both ends", async () => {
  await page.click("#adm-bc-next");
  await waitPage("51–100 z 10000");
  assert.equal(await page.locator("#adm-bc-list tr").count(), 51);
  assert.match(await page.textContent("#adm-bc-list"), /Mýdlo 00051/);

  await page.click("#adm-bc-prev");
  await waitPage("1–50 z 10000");
  assert.equal(await page.isDisabled("#adm-bc-prev"), true);
});

test("search filters on the server and says when nothing matches", async () => {
  await page.fill("#adm-bc-search", labelOf(42));
  await page.waitForFunction((t) => document.getElementById("adm-bc-list").textContent.includes(t), labelOf(42));
  await waitPage("1–1 z 1");

  await page.fill("#adm-bc-search", codeOf(7777));
  await page.waitForFunction((c) => document.getElementById("adm-bc-list").textContent.includes(c), codeOf(7777));
  await waitPage("1–1 z 1");

  await page.fill("#adm-bc-search", "%");
  await page.waitForFunction(() => document.getElementById("adm-bc-list").textContent === "Hledání nic nenašlo.");

  await page.fill("#adm-bc-search", "");
  await waitPage("1–50 z 10000");
});

test("quick edit changes a price on the server", async () => {
  await page.fill("#adm-bc-search", labelOf(42));
  await page.waitForFunction((t) => document.getElementById("adm-bc-list").textContent.includes(t), labelOf(42));
  await page.locator("#adm-bc-list tr", { hasText: labelOf(42) }).getByRole("button", { name: "Změnit" }).click();
  assert.equal(await page.inputValue("#adm-bc-code"), codeOf(42));

  await page.fill("#adm-bc-price", "99,50");
  await page.click("#btn-bc-save");
  await page.waitForFunction(() => document.getElementById("adm-bc-res").textContent === "✓ Uloženo.");
  const { items } = await app.get(`/api/admin/barcodes?q=${encodeURIComponent(labelOf(42))}`);
  assert.equal(items[0].price_hale, 9950);
});

test("delete removes the row and the total follows", async () => {
  await page.fill("#adm-bc-search", labelOf(43));
  await page.waitForFunction((t) => document.getElementById("adm-bc-list").textContent.includes(t), labelOf(43));
  page.once("dialog", (d) => d.accept());
  await page.locator("#adm-bc-list tr", { hasText: labelOf(43) }).getByRole("button", { name: "Smazat" }).click();
  await page.waitForFunction(() => document.getElementById("adm-bc-list").textContent === "Hledání nic nenašlo.");
  const { total } = await app.get(`/api/admin/barcodes?q=${encodeURIComponent(labelOf(43))}`);
  assert.equal(total, 0);

  await page.fill("#adm-bc-search", "");
  await page.waitForFunction(() => document.getElementById("adm-bc-count").textContent === "Celkem: 9999");
});

test("export is served whole by the server", async () => {
  const res = await page.request.get(app.url + "/api/admin/barcodes/export.csv");
  assert.equal(res.status(), 200);
  const lines = (await res.text()).split(/\r?\n/).filter(Boolean);
  assert.equal(lines.length, 1 + COUNT - 1, "header plus every remaining code");
  assert.ok(lines.some((l) => l.startsWith(codeOf(42) + ";")));
});

test("the catalog page raised no JavaScript errors", () => {
  assert.deepEqual(pageErrors, []);
});
