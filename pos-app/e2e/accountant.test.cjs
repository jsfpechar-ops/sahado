// The accountant's acceptance scenario T1-T8 (22 Dec 2026), done by a cashier in
// the browser: documents, limits, refunds, offline queue and the accounting CSV.
const { test, before, after } = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const { startApp, fakeEet, openCashier, sleep } = require("./helpers.cjs");

let app, eet, c, admin;
before(async () => {
  eet = await fakeEet();
  app = await startApp({ eetUrl: eet.url });
  // The scenario needs one item with the reduced rate.
  const { buttons } = await app.get("/api/admin/buttons");
  await app.post("/api/admin/buttons", { buttons: [{ ...buttons[20], vat_rate: 12 }] });
  c = await openCashier(app);
});
after(async () => { await c?.browser.close(); await app?.stop(); await eet?.stop(); });

const report = async () => (await app.get("/api/admin/daily-report")).report;

async function downloadCsv(button) {
  if (!admin) { admin = await c.context.newPage(); await admin.goto(app.url + "/admin"); }
  await admin.selectOption("#resend-ym", (await report()).date.slice(0, 7));
  const [d] = await Promise.all([admin.waitForEvent("download"), admin.click(button)]);
  const [head, ...rows] = fs.readFileSync(await d.path(), "utf8").replace(/^\uFEFF/, "").trim().split("\r\n");
  const keys = head.split(",");
  return rows.map((r) => {
    const cells = [...r.matchAll(/"((?:[^"]|"")*)"|([^,]+)/g)].map((m) => m[1] ?? m[2]);
    return Object.fromEntries(keys.map((k, i) => [k, cells[i]]));
  });
}
const sum = (rows, section, key) =>
  (rows.filter((r) => r.Oddil_KH === section).reduce((s, r) => s + Math.round(Number(r[key]) * 100), 0) / 100).toFixed(2);

test("T1 small cash purchase, rounded down", async () => {
  await c.add("15,40", 21);
  await c.add("20", 1);
  await c.page.click("#btn-pay");
  const t = await c.pay("cash");
  assert.match(t, /ZJEDNODUŠENÝ DAŇOVÝ DOKLAD/);
  assert.match(t, /hotovost\):\s+-0,40[\s\S]*K ÚHRADĚ:\s+35,00/);
  assert.match(t, /Zaokrouhlení \(mimo DPH\)/);
  // EET runs asynchronously in the background worker so checkout never waits for it.
  for (let i = 0; i < 40; i++) {
    if (/POK:\s+POK-1-/.test(await app.lastText())) break;
    await sleep(100);
  }
  assert.match(await app.lastText(), /POK:\s+POK-1-/);
});

test("T2 rounded up, T3 card exact", async () => {
  await c.add("89,60");
  await c.page.click("#btn-pay");
  assert.match(await c.pay("cash"), /hotovost\):\s+0,40[\s\S]*K ÚHRADĚ:\s+90,00/);
  await c.add("149,30");
  await c.page.click("#btn-pay");
  const t = await c.pay("card");
  assert.match(t, /K ÚHRADĚ:\s+149,30/);
  assert.doesNotMatch(t, /Zaokr/);
});

test("T4 over 10 000 Kč without a buyer is not a tax document", async () => {
  await c.add("12490,40");
  await c.page.click("#btn-pay");
  await c.shown("firm-modal");
  assert.equal(await c.visible("pay-modal"), false);
  await c.page.click("#firm-no");
  const t = await c.pay("cash");
  assert.match(t, /DOKLAD O PRODEJI\s+\(Neslouží jako daňový doklad\)/);
  assert.match(t, /K ÚHRADĚ:\s+12490,00/);
  assert.doesNotMatch(t, /REKAPITULACE/);
});

test("T5 over 10 000 Kč for a company needs its name and address", async () => {
  await c.add("15125");
  await c.page.click("#btn-pay");
  await c.page.click("#firm-yes");
  await c.page.click("#firm-continue");
  assert.equal(await c.visible("pay-modal"), false, "blocked without a buyer");
  await c.page.fill("#buyer-ico", "27082440");
  await c.page.click("#btn-ares");
  await c.page.waitForFunction(() => document.getElementById("buyer-name").value);
  await c.page.click("#firm-continue");
  const t = await c.pay("card");
  assert.match(t, /\n\s+DAŇOVÝ DOKLAD\n[\s\S]*Alza\.cz a\.s\.[\s\S]*x 12500,00 Kč bez DPH/);
  assert.equal(await c.page.inputValue("#buyer-name"), "", "cleared for the next customer");
  const r = await app.post("/api/sale", { checkout_id: "e2e-ico-only", items: [{ position: 1, price_czk: "12100" }], payment_method: "card", buyer_ico: "27082440" });
  assert.equal(r.status, 400, "IČO alone is not enough");
  assert.equal((await report()).cash_rounding_hale, -40);
});

test("T6 full storno of T4 turns the rounding around", async () => {
  await c.pickStorno(4);
  await c.confirmStorno();
  assert.match(await app.lastText(), /STORNO DOKLADU O PRODEJI[\s\S]*K dokladu č\.: 4[\s\S]*hotovost\):\s+0,40[\s\S]*VRÁCENO:\s+-12490,00/);
});

test("a partial refund starts empty and counts only what is picked", async () => {
  await c.pickStorno(1); // 15,40 + 20,00
  assert.equal(await c.page.textContent("#storno-confirm"), "Stornovat a vrátit 35,00 Kč v hotovosti");
  await c.page.click("#storno-part summary");
  await c.page.waitForFunction(() => document.getElementById("storno-confirm").disabled);
  await c.page.click("#storno-items .refund-row:nth-child(2) button");
  await c.page.waitForFunction(() => stornoPreview !== null);
  assert.equal(await c.page.textContent("#storno-confirm"), "Stornovat a vrátit 20,00 Kč v hotovosti");
  await c.page.keyboard.press("Escape");
  assert.equal(await c.visible("storno-modal"), false);
  assert.equal((await app.receipts()).length, 6, "nothing was cancelled");
});

test("T7 partial refund offline is sent later, exactly once", async () => {
  await eet.stop();
  await c.pickStorno(5);
  await c.page.click("#storno-part summary");
  await c.page.fill("#storno-items input", "99999");
  assert.equal(await c.page.isDisabled("#storno-confirm"), true, "more than was paid");
  await c.page.fill("#storno-items input", "1210");
  await c.confirmStorno();
  assert.match(await app.lastText(), /\n\s+OPRAVNÝ DAŇOVÝ DOKLAD\n[\s\S]*K dokladu č\.: 5[\s\S]*bude doplněn/);
  await eet.start();
  for (let i = 0; i < 60; i++) {
    const o = await app.get("/api/admin/outbox");
    if (o.pending + o.retry === 0) break;
    await sleep(2000);
  }
  assert.match(await app.lastText(), /POK:\s+POK-7-/);
  await sleep(6000); // would reveal a second send
  assert.deepEqual(eet.messages.map((m) => m.amount), ["35.00", "90.00", "149.30", "12490.00", "15125.00", "-12490.00", "-1210.00"]);
});

test("control totals: drawer, cards, A.4, A.5, EET", async () => {
  const r = await report();
  assert.equal(r.cash_net_hale + r.cash_rounding_hale, 12_500);
  assert.equal(r.card_net_hale, 1_406_430);
  const rows = await downloadCsv("#btn-ucetni");
  assert.deepEqual(["Zaklad_DPH_21", "DPH_21", "Trzba_celkem_s_DPH"].map((k) => sum(rows, "A4", k)), ["12500.00", "2625.00", "15125.00"]);
  assert.deepEqual(["Zaklad_DPH_21", "DPH_21", "Zaklad_DPH_12", "DPH_12", "Trzba_celkem_s_DPH"].map((k) => sum(rows, "A5", k)),
    ["-786.03", "-165.07", "13.75", "1.65", "-935.70"]);
  assert.equal(rows.length, 3, "A.5 per day and payment method, A.4 singly");
  assert.equal((await downloadCsv("#btn-ucetni-detail")).length, 7);
});

test("T8 refund over 10 000 Kč belongs to A.4", async () => {
  await c.pickStorno(5);
  await c.page.click("#storno-part summary");
  await c.page.fill("#storno-items input", "12100");
  await c.confirmStorno();
  const t8 = (await downloadCsv("#btn-ucetni")).at(-1);
  assert.deepEqual([t8.Puvodni_doklad, t8.Oddil_KH, t8.Trzba_celkem_s_DPH], ["5", "A4", "-12100.00"]);
});

test("the 10 000 Kč limit is checked before rounding", async () => {
  await c.add("10000,01");
  await c.page.click("#btn-pay");
  await c.shown("firm-modal");
  await c.page.click("#firm-no");
  assert.equal(await c.page.textContent("#pay-total"), "10000,00 Kč");
  await c.page.click("#pay-cancel");
  await c.page.click("#btn-clear-cart");
  assert.equal((await c.cart()).length, 1, "asks before deleting the whole purchase");
  await c.page.click("#modal-yes");
  await c.add("10000");
  await c.page.click("#btn-pay");
  await c.shown("pay-modal");
  assert.equal(await c.visible("firm-modal"), false);
  assert.deepEqual(c.errors, [], "JavaScript errors");
});
