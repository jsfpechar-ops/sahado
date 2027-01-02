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

test("F17: invalid sign placement and third decimal visibly fail and never add a cart line", async () => {
  await c.page.keyboard.type("+12,50", { delay: 110 });
  assert.equal(await c.page.textContent("#price-display"), "+12,50");
  assert.match(await c.page.textContent("#display-line1"), /znaménko/);
  await c.page.click('#grid button[data-pos="1"]');
  assert.match(await c.page.textContent("#toast"), /znaménko/);
  assert.deepEqual(await c.cart(), [], "plus sign must not add a cart line");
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

test("Unified minus key: inline Kč discount (200-100), mixed exchange (+300 -100) + Storno, zero-total block, and standalone no-receipt return (-100)", async () => {
  // 1. Inline Kč discount: 200 - 100 -> real discount on cart & receipt (booked as normal sale, NOT return)
  for (const k of ["2", "0", "0", "-"]) await c.page.click(`.gk-keypad button[data-k="${k}"]`);
  assert.equal(await c.page.textContent("#price-display"), "200-");
  assert.match(await c.page.textContent("#display-line1"), /slevu v Kč/);
  for (const k of ["2", "0", "0"]) await c.page.click(`.gk-keypad button[data-k="${k}"]`);
  await c.page.click('#grid button[data-pos="1"]');
  assert.match(await c.page.textContent("#toast"), /menší než cena/);
  assert.deepEqual(await c.cart(), []);
  await c.page.click('.gk-keypad button[data-k="clear"]');

  for (const k of ["2", "0", "0", "-", "1", "0", "0"]) await c.page.click(`.gk-keypad button[data-k="${k}"]`);
  assert.equal(await c.page.textContent("#price-display"), "200-100 = 100,00");
  assert.match(await c.page.textContent("#display-line1"), /Sleva 100,00 Kč/);
  await c.page.click('#grid button[data-pos="1"]');
  const discCart = await c.page.evaluate(() => state.cart.map((x) => ({ price: x.price_czk, orig: x.orig_price_czk, disc: x.discount?.discHale })));
  assert.deepEqual(discCart, [{ price: "100,00", orig: "200,00", disc: 10000 }]);
  await c.page.click("#btn-pay");
  await c.shown("pay-modal");
  await c.page.waitForSelector("#pay-confirm:not(.no-tap)");
  await c.page.click("#pay-confirm");
  await c.shown("sale-done");
  await c.page.waitForSelector("#pay-modal:not(.no-tap)");
  await c.page.click("#done-ok");
  const discSlip = await app.lastText();
  assert.match(discSlip, /Sleva\s+-100,00 Kč/);
  assert.match(discSlip, /Celkem sleva:\s+-100,00 Kč/);
  assert.match(discSlip, /K ÚHRADĚ:\s+100,00 Kč/);
  assert.doesNotMatch(discSlip, /POTVRZENÍ O VRÁCENÍ/);

  // 2. Zero-total swap (+100 and -100 = 0,00 Kč) is refused cleanly at checkout
  await c.add("100");
  await c.page.click('.gk-keypad button[data-k="-"]');
  for (const k of ["1", "0", "0"]) await c.page.click(`.gk-keypad button[data-k="${k}"]`);
  await c.page.click('#grid button[data-pos="1"]');
  assert.equal(await c.page.textContent("#display-line2"), "0,00 Kč");
  await c.page.click("#btn-pay");
  assert.match(await c.page.textContent("#toast"), /0,00 Kč/);
  assert.equal(await c.visible("pay-modal"), false);

  // 3. Mixed net-positive cart (+300 and -100 = +200) sells normally and can later be fully storno'd
  await c.page.click("#btn-clear-cart");
  await c.page.click("#modal-yes");
  await c.add("300");
  await c.page.click('.gk-keypad button[data-k="-"]');
  for (const k of ["1", "0", "0"]) await c.page.click(`.gk-keypad button[data-k="${k}"]`);
  await c.page.click('#grid button[data-pos="1"]');
  assert.deepEqual(await c.page.evaluate(() => state.cart.map((x) => x.price_czk)), ["300,00", "-100,00"]);
  assert.equal(await c.page.textContent("#display-line2"), "200,00 Kč");
  const aligned = await c.page.evaluate(() => [...document.querySelectorAll("#cart .row")].map((r) => ({
    priceRight: Math.round(r.querySelector(".row-price").getBoundingClientRect().right),
    delLeft: Math.round(r.querySelector(".row-del").getBoundingClientRect().left),
  })));
  assert.equal(aligned[0].priceRight, aligned[1].priceRight, "positive and negative prices must align");
  assert.equal(aligned[0].delLeft, aligned[1].delLeft, "positive and negative delete buttons must align");
  await c.page.click("#btn-pay");
  await c.shown("pay-modal");
  await c.page.waitForSelector("#pay-confirm:not(.no-tap)");
  await c.page.click("#pay-confirm");
  await c.shown("sale-done");
  await c.page.waitForSelector("#pay-modal:not(.no-tap)");
  await c.page.click("#done-ok");
  const mixedReceiptNo = (await app.receipts())[0].receipt_no;

  // Full Storno of the mixed +200 Kč receipt reverses both lines cleanly (-200,00 Kč)
  await c.page.click("#btn-storno");
  await c.shown("storno-modal");
  await c.page.fill("#storno-input", String(mixedReceiptNo));
  await c.page.click("#storno-show");
  await c.shown("storno-preview");
  await c.page.waitForFunction(() => !document.getElementById("storno-confirm").disabled);
  assert.match(await c.page.textContent("#storno-confirm"), /200,00 Kč/);
  await c.page.click("#storno-confirm");
  await c.shown("refund-modal");
  await c.page.click("#refund-ok");

  // 4. Standalone walk-in no-receipt return (-100) through normal checkout
  await c.page.click('.gk-keypad button[data-k="-"]');
  assert.equal(await c.page.textContent("#price-display"), "-");
  assert.match(await c.page.textContent("#display-line1"), /Vrácení/);
  for (const k of ["1", "0", "0"]) await c.page.click(`.gk-keypad button[data-k="${k}"]`);
  assert.equal(await c.page.textContent("#price-display"), "-100");
  await c.page.click('#grid button[data-pos="1"]');
  assert.deepEqual(await c.page.evaluate(() => state.cart.map((x) => x.price_czk)), ["-100,00"]);

  // Exceeding 10 000 Kč without receipt is blocked and points to Storno účtenky
  await c.page.keyboard.type("-10000", { delay: 40 });
  await c.page.click('#grid button[data-pos="1"]');
  assert.match(await c.page.textContent("#toast"), /10 000 Kč.*Storno/);
  assert.equal((await c.page.evaluate(() => state.cart.length)), 1);
  await c.page.keyboard.press("Escape");

  // Checkout uses standard #pay-modal with QR & cash tender pad hidden
  await c.page.click("#btn-pay");
  await c.shown("pay-modal");
  assert.equal(await c.visible("cash-pad"), false);
  assert.equal(await c.visible("pm-qr"), false);
  assert.equal(await c.page.textContent("#pay-total"), "-100,00 Kč");
  await c.page.waitForSelector("#pay-confirm:not(.no-tap)");
  await c.page.click("#pay-confirm");
  await c.shown("sale-done");
  assert.equal(await c.page.textContent("#done-total"), "-100,00 Kč");
  assert.equal(await c.visible("done-change"), false);
  await c.page.waitForSelector("#pay-modal:not(.no-tap)");
  await c.page.click("#done-ok");

  // 5. Printed slip is POTVRZENÍ O VRÁCENÍ ZBOŽÍ (never § 45 OPRAVNÝ DAŇOVÝ DOKLAD)
  const slip = await app.lastText();
  assert.match(slip, /POTVRZENÍ O VRÁCENÍ ZBOŽÍ/);
  assert.doesNotMatch(slip, /OPRAVNÝ DAŇOVÝ DOKLAD/);
  assert.doesNotMatch(slip, /K dokladu č\./);
  assert.match(slip, /Datum vrácení:/);
  assert.match(slip, /Důvod: Vrácení zboží/);
  assert.match(slip, /VRÁCENO:\s+-100,00 Kč/);
  assert.match(slip, /REKAPITULACE DPH:/);

  // 6. EET received negative sale (-100.00) and Z-report breaks out ONLY the standalone return (not the discount!)
  for (let i = 0; i < 40 && eet.messages.length < 7; i++) await sleep(50);
  assert.equal(eet.messages[6].amount, "-100.00");
  const z = await app.get("/api/admin/daily-report");
  assert.equal(z.report.unlinked_return_count, 1);
  assert.equal(z.report.unlinked_return_hale, -10000);
  assert.match(z.text, /bez účtenky: 1 \(-100,00 Kč\)/);

  // 7. /admin#dnes shows TRẢ HÀNG (...) in Vietnamese and VRÁCENÍ (...) in Czech (never STORNO č. ?)
  const admPage = await c.browser.newPage();
  try {
    await admPage.goto(app.url + "/admin#dnes");
    await admPage.waitForSelector(".z-receipt-card");
    const viText = await admPage.textContent(".z-receipt-list");
    assert.match(viText, /TRẢ HÀNG \(/);
    assert.doesNotMatch(viText, /\?/);
    await admPage.click('.lang-switch button[data-lang="cs"]');
    await admPage.waitForTimeout(200);
    const csText = await admPage.textContent(".z-receipt-list");
    assert.match(csText, /VRÁCENÍ \(/);
    assert.doesNotMatch(csText, /STORNO č\. \?/);
  } finally {
    await admPage.close();
  }
});

test("closing the partial-refund section keeps the typed amount; clearing it restores the full refund", async () => {
  const { page } = c;
  await c.add("100");
  await page.click("#btn-pay");
  await c.pay("cash");
  const no = (await app.receipts())[0].receipt_no;

  await c.pickStorno(no);
  await page.click("#storno-part summary");
  await page.fill("#storno-items input", "20");
  await page.waitForFunction(() => stornoPreview && stornoPreview.received_hale === -2000);
  assert.equal(await page.textContent("#storno-confirm"), "Stornovat a vrátit 20,00 Kč v hotovosti");

  await page.click("#storno-part summary");
  await page.waitForTimeout(300);
  assert.equal(await page.textContent("#storno-confirm"), "Stornovat a vrátit 20,00 Kč v hotovosti", "collapsing must not restore the full refund");
  assert.deepEqual(await page.evaluate(() => stornoParts().map((p) => p.amount_hale)), [2000]);
  await c.confirmStorno();
  assert.match(await app.lastText(), /VRÁCENO:\s+-20,00 Kč/);

  await c.pickStorno(no);
  await page.click("#storno-part summary");
  await page.fill("#storno-items input", "30");
  await page.waitForFunction(() => stornoPreview && stornoPreview.received_hale === -3000);
  await page.fill("#storno-items input", "");
  await page.click("#storno-part summary");
  await page.waitForFunction(() => stornoPreview && stornoPreview.received_hale === -8000);
  assert.equal(await page.textContent("#storno-confirm"), "Stornovat a vrátit 80,00 Kč v hotovosti");
  await page.click("#storno-cancel");
  await page.waitForSelector("#storno-modal", { state: "hidden" });
});

test("a no-receipt return says it is a payout before and after confirmation", async () => {
  const { page } = c;
  await page.click('.gk-keypad button[data-k="-"]');
  for (const k of ["1", "0", "0"]) await page.click(`.gk-keypad button[data-k="${k}"]`);
  await page.click('#grid button[data-pos="1"]');
  await page.click("#btn-pay");
  await c.shown("pay-modal");
  assert.equal(await page.textContent("#pay-title"), "Vrácení peněz");
  assert.equal(await page.textContent("#pay-total"), "-100,00 Kč");
  assert.equal(await page.textContent("#pay-confirm"), "Vrátit 100,00 Kč v hotovosti");
  await page.click("#pm-card");
  assert.equal(await page.textContent("#pay-confirm"), "Vrátit 100,00 Kč na kartu");
  await page.click("#pm-cash");
  assert.equal(await page.textContent("#pay-confirm"), "Vrátit 100,00 Kč v hotovosti");
  await page.waitForSelector("#pay-confirm:not(.no-tap)");
  await page.click("#pay-confirm");
  await c.shown("sale-done");
  assert.equal(await page.textContent("#done-total"), "-100,00 Kč");
  assert.equal(await c.visible("done-change"), false);
  assert.equal(await page.textContent("#done-payout"), "Vraťte zákazníkovi 100,00 Kč v hotovosti.");
  assert.equal(await c.visible("done-payout"), true);
  await page.waitForSelector("#pay-modal:not(.no-tap)");
  await page.click("#done-ok");
  assert.equal(await c.visible("done-payout"), false);
});

test("the no-receipt return reads as a payout in Vietnamese, with no Czech word left", async () => {
  const veet = await fakeEet("ok");
  const vapp = await startApp({ eetUrl: veet.url });
  const v = await openCashier(vapp, { lang: "vi" });
  try {
    const { page } = v;
    await page.click('.gk-keypad button[data-k="-"]');
    for (const k of ["1", "0", "0"]) await page.click(`.gk-keypad button[data-k="${k}"]`);
    await page.click('#grid button[data-pos="1"]');
    await page.click("#btn-pay");
    await v.shown("pay-modal");
    assert.equal(await page.textContent("#pay-title"), "Hoàn tiền");
    assert.equal(await page.textContent("#pay-confirm"), "Trả lại 100,00 Kč bằng tiền mặt");
    await page.click("#pm-card");
    assert.equal(await page.textContent("#pay-confirm"), "Trả lại 100,00 Kč vào thẻ");
    await page.click("#pm-cash");
    await page.waitForSelector("#pay-confirm:not(.no-tap)");
    await page.click("#pay-confirm");
    await v.shown("sale-done");
    const payout = await page.textContent("#done-payout");
    assert.equal(payout, "Trả lại khách 100,00 Kč tiền mặt.");
    assert.doesNotMatch(payout.replace(/Kč/g, ""), /[ěščřžůťďňĚŠČŘŽŮŤĎŇ]/, "Czech-only letters");
    await page.waitForSelector("#pay-modal:not(.no-tap)");
    await page.click("#done-ok");
  } finally {
    await v.browser.close();
    await vapp.stop();
    await veet.stop();
  }
});
