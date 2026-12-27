// Price entry (F17) and split cash refund reconciliation (F01):
// a sign or third decimal visibly fails before adding a line, quantity × price is exact,
// cash is blocked above 270 000 Kč, and split cash refunds reconcile across UI, receipts, EET and Z-report.
const { test, before, after } = require("node:test");
const assert = require("node:assert/strict");
const { startApp, fakeEet, openCashier, sleep } = require("./helpers.cjs");

let app, eet, c;
before(async () => {
  eet = await fakeEet("ok");
  app = await startApp({ eetUrl: eet.url });
  c = await openCashier(app);
});
after(async () => { await c?.browser.close(); await app?.stop(); await eet?.stop(); });

test("F17: minus sign and third decimal visibly fail and never add a cart line", async () => {
  await c.page.keyboard.type("-12,50", { delay: 110 });
  assert.equal(await c.page.textContent("#price-display"), "-12,50");
  assert.match(await c.page.textContent("#display-line1"), /znaménko/);
  await c.page.click('#grid button[data-pos="1"]');
  assert.match(await c.page.textContent("#toast"), /znaménko/);
  assert.deepEqual(await c.cart(), [], "negative price must not become a positive line");
  await c.page.keyboard.press("Escape");

  await c.page.keyboard.type("1.005", { delay: 110 });
  assert.equal(await c.page.textContent("#price-display"), "1,005");
  assert.match(await c.page.textContent("#display-line1"), /dvě desetinná místa/);
  await c.page.click('#grid button[data-pos="1"]');
  assert.match(await c.page.textContent("#toast"), /dvě desetinná místa/);
  assert.deepEqual(await c.cart(), [], "third decimal must not silently truncate into cart");
  // Backspace fixes 1,005 -> 1,00 and lets it commit cleanly
  await c.page.keyboard.press("Backspace");
  await c.page.click('#grid button[data-pos="1"]');
  assert.deepEqual(await c.page.evaluate(() => state.cart.map((x) => x.price_czk)), ["1,00"]);
  await c.page.click("#btn-clear-cart");
  await c.page.click("#modal-yes");
});

test("F17: quantity × price is exact (including 3-decimal qty) and zero is refused", async () => {
  await c.add("1,5x9,99"); // 14,985 rounds half-up to 14,99
  await c.add("0,125x200"); // 25,00 exact
  assert.deepEqual(await c.page.evaluate(() => state.cart.map((x) => x.price_czk)), ["14,99", "25,00"]);
  await c.add("0");
  assert.match(await c.page.textContent("#toast"), /nejde použít/);
  await c.page.keyboard.press("Escape");
  assert.equal((await c.page.evaluate(() => state.cart.length)), 2);
  await c.page.click("#btn-clear-cart");
  await c.page.click("#modal-yes");
});

test("F17: amount above 99 999 999,99 Kč never becomes a line", async () => {
  await c.add("100000000");
  assert.match(await c.page.textContent("#toast"), /nad limit pokladny/);
  await c.page.keyboard.press("Escape");
  assert.deepEqual(await c.cart(), []);
});

test("F17: over 270 000 Kč cash is disabled, card is default and C does nothing", async () => {
  await c.add("150000");
  await c.add("150000");
  await c.page.click("#btn-pay");
  await c.shown("firm-modal");
  await c.page.click("#firm-no");
  await c.shown("pay-modal");
  assert.equal(await c.page.evaluate(() => state.pendingPay.method), "card");
  assert.equal(await c.page.isDisabled("#pm-cash"), true);
  assert.match(await c.page.textContent("#pm-cash-limit"), /Nad 270 000 Kč nelze platit hotově/);
  assert.equal(await c.visible("pm-cash-limit"), true);
  await c.page.keyboard.press("c");
  assert.equal(await c.page.evaluate(() => state.pendingPay.method), "card");
  await c.page.click("#pay-cancel");
  await c.page.click("#btn-clear-cart");
  await c.page.click("#modal-yes");
});

test("F01: 100.49 Kč cash sale split refund returns 51 Kč + 49 Kč across UI, receipts, EET and Z-report", async () => {
  await c.add("100,49");
  await c.page.click("#btn-pay");
  const saleReceipt = await c.pay("cash");
  assert.match(saleReceipt, /K ÚHRADĚ:\s+100,00 Kč/);
  assert.match(saleReceipt, /Evidovaná částka:\s+100,00 Kč/);

  // Refund 1: 50,50 Kč -> preview & payout must be 51,00 Kč
  await c.pickStorno(1);
  await c.page.click("#storno-part summary");
  await c.page.fill("#storno-items input", "50,50");
  await c.page.waitForFunction(() => stornoPreview && stornoPreview.received_hale === -5100);
  assert.equal(await c.page.textContent("#storno-confirm"), "Stornovat a vrátit 51,00 Kč v hotovosti");
  await c.confirmStorno();
  const r1Text = await app.lastText();
  assert.match(r1Text, /VRÁCENO:\s+-51,00 Kč/);

  // Refund 2: remaining 49,99 Kč -> preview & payout must be 49,00 Kč (not 50,00 Kč!)
  await c.pickStorno(1);
  assert.equal(await c.page.textContent("#storno-confirm"), "Stornovat a vrátit 49,00 Kč v hotovosti");
  await c.confirmStorno();
  const r2Text = await app.lastText();
  assert.match(r2Text, /VRÁCENO:\s+-49,00 Kč/);

  // Z-report drawer movement and VAT net to exactly zero
  const rep = (await app.get("/api/admin/daily-report")).report;
  assert.equal(rep.cash_net_hale, 0);
  assert.equal(rep.cash_rounding_hale, 0);
  assert.equal(rep.vat.celkem, 0);
  assert.equal(rep.vat.dph_basic, 0);
  assert.equal(rep.vat.zaklad_basic, 0);

  // EET received exact reconciled amounts asynchronously: 100.00, -51.00, -49.00
  for (let i = 0; i < 40 && eet.messages.length < 3; i++) {
    await sleep(50);
  }
  assert.deepEqual(eet.messages.map((m) => m.amount), ["100.00", "-51.00", "-49.00"]);
});
