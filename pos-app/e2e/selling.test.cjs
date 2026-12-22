// Everyday selling: scanner, payment, rounding, storno, lost connection.
const { test, before, after } = require("node:test");
const assert = require("node:assert/strict");
const { startApp, fakeEet, openCashier } = require("./helpers.cjs");

let app, eet, c;
before(async () => {
  eet = await fakeEet("hang"); // the worst case: EET accepts the call, never answers
  app = await startApp({ eetUrl: eet.url });
  for (const [code, label, price] of [["8590000000011", "Chleb", ""], ["8590000000028", "Kava", "35,40"], ["KC90000028", "Kod s K", "10"]]) {
    await app.post("/api/admin/barcodes", { code, label, vat_rate: 12, price_czk: price, button_position: 1 });
  }
  c = await openCashier(app);
});
after(async () => { await c?.browser.close(); await app?.stop(); await eet?.stop(); });

test("scanned item without a price keeps its own name and VAT rate", async () => {
  await c.scan("8590000000011");
  await c.type("56");
  await c.page.keyboard.press("Enter");
  assert.deepEqual(await c.cart(), ["Chleb"]);
  await c.page.click("#btn-pay");
  const text = await c.pay("cash");
  assert.match(text, /Chleb/);
  assert.match(text, /ks {2}12 %/);
  assert.doesNotMatch(text, /21 %/);
});

test("server refuses a sale when the screen showed another VAT rate", async () => {
  const r = await app.post("/api/sale", { items: [{ position: 1, price_czk: "5", vat_rate: 12 }], payment_method: "cash" });
  assert.equal(r.status, 409);
});

test("scanning after a finished sale starts the next customer", async () => {
  await c.add("10");
  await c.page.click("#btn-pay");
  await c.shown("pay-modal");
  await c.page.click("#pay-confirm");
  await c.shown("done-modal");
  await c.scan("8590000000028");
  assert.equal(await c.visible("done-modal"), false);
  assert.deepEqual(await c.cart(), ["Kava"]);
});

test("scanning or holding Enter never confirms a payment", async () => {
  const count = (await app.receipts()).length;
  await c.page.click("#btn-pay");
  await c.shown("pay-modal");
  await c.scan("KC90000028"); // contains K = shortcut for card
  assert.equal(await c.visible("pay-modal"), true);
  assert.equal(await c.page.evaluate(() => state.pendingPay.method), "cash");
  await c.page.keyboard.press("Escape");
  for (let i = 0; i < 12; i++) { await c.page.keyboard.down("Enter"); await c.page.waitForTimeout(30); }
  await c.page.keyboard.up("Enter");
  assert.equal(await c.visible("pay-modal"), true);
  assert.equal((await app.receipts()).length, count);
});

test("cash is rounded, card is exact, and a dead EET does not slow the queue", async () => {
  assert.equal(await c.page.textContent("#pay-total"), "35,00 Kč");
  await c.page.click("#pm-card");
  assert.equal(await c.page.textContent("#pay-total"), "35,40 Kč");
  await c.page.click("#pm-cash");
  const start = Date.now();
  await c.page.click("#pay-confirm");
  const text = await c.finish();
  assert.ok(Date.now() - start < 1500, `took ${Date.now() - start} ms`);
  assert.match(text, /Zaokrouhlení \(hotovost\):\s+-0,40/);
  assert.match(text, /K ÚHRADĚ:\s+35,00/);
});

test("storno shows the receipt first, then opens the drawer", async () => {
  const no = (await app.receipts())[0].receipt_no;
  await c.page.click("#btn-storno");
  assert.equal(await c.page.isDisabled("#storno-confirm"), true);
  await c.page.click("#storno-cancel");
  await c.pickStorno(no);
  assert.equal(await c.page.textContent("#storno-confirm"), "Stornovat a vrátit 35,00 Kč v hotovosti");
  await c.page.selectOption("#storno-reason", "Reklamace");
  const kicks = (await app.get("/api/dev/hardware-preview")).drawer_kicks;
  await c.confirmStorno();
  assert.equal((await app.get("/api/dev/hardware-preview")).drawer_kicks, kicks + 1);
  assert.match(await app.lastText(), /STORNO - OPRAVNÝ[\s\S]*Důvod: Reklamace/);
});

test("an item removed after a failed sale stays removed", async () => {
  await c.scan("8590000000028");
  await c.page.route("**/api/sale", (r) => r.abort());
  await c.page.click("#btn-pay");
  await c.page.click("#pay-confirm");
  await c.page.click(".row-del");
  await c.page.waitForTimeout(12_000); // the reconnect check runs every 10 s
  assert.deepEqual(await c.cart(), []);
  await c.page.unroute("**/api/sale");
});

test("settings protect the shop from mistakes", async () => {
  const pw = await app.post("/api/admin/settings", { eic: "CZ00000019", evidencni_jednotka: "181", pokladni_zarizeni: "P", cert_password: "spatne" });
  assert.equal(pw.status, 400, "wrong certificate password");
  assert.equal((await app.post("/api/admin/modeset", { mode: "production" })).status, 400, "real mode with test data");
  for (const url of ["/setup", "/admin"]) {
    const p = await c.context.newPage();
    await p.goto(app.url + url);
    await p.waitForTimeout(500);
    await p.close();
  }
  assert.deepEqual(c.errors, [], "JavaScript errors");
});
