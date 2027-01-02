// Everyday selling: scanner, payment, rounding, storno, lost connection.
const { test, before, after } = require("node:test");
const assert = require("node:assert/strict");
const { startApp, fakeEet, openCashier, holdRecoveryChecks, sleep } = require("./helpers.cjs");

let app, eet, c;
before(async () => {
  eet = await fakeEet("hang"); // the worst case: EET accepts the call, never answers
  app = await startApp({ eetUrl: eet.url, scannerMode: "keyboard_wedge" });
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
  await c.page.waitForFunction(() => state.cart.length === 1);
  assert.deepEqual(await c.cart(), ["Chleb"]);
  await c.page.click("#btn-pay");
  const text = await c.pay("cash");
  assert.match(text, /Chleb/);
  assert.match(text, /ks {2}12 %/);
  assert.doesNotMatch(text, /21 %/);
});

test("server refuses a sale when the screen showed another VAT rate", async () => {
  const r = await app.post("/api/sale", { checkout_id: "e2e-vat-mismatch", items: [{ position: 1, price_czk: "5", vat_rate: 12 }], payment_method: "cash" });
  assert.equal(r.status, 409);
});

test("scanning after a finished sale starts the next customer", async () => {
  await c.add("10");
  await c.page.click("#btn-pay");
  await c.shown("pay-modal");
  await c.page.click("#pay-confirm");
  await c.shown("sale-done");
  await c.scan("8590000000028");
  assert.equal(await c.visible("sale-done"), false);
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
  await c.page.evaluate(() => performance.clearResourceTimings());
  await c.page.click("#pay-confirm");
  const text = await c.finish();
  // Times the sale request alone: the clicks around it can take seconds on a loaded machine. A sale that
  // waited for the dead EET would take about the EET timeout (2 s), so 1.5 s still proves it does not wait.
  const sale = await c.page.evaluate(() => performance.getEntriesByType("resource").filter((e) => e.name.endsWith("/api/sale")).at(-1)?.duration);
  assert.ok(sale !== undefined && sale < 1500, `the sale request took ${sale} ms`);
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
  for (let i = 0; i < 30; i++) {
    if ((await app.get("/api/dev/hardware-preview")).drawer_kicks === kicks + 1) break;
    await sleep(50);
  }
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
  await c.page.reload(); // the next morning
  await c.page.waitForSelector("#grid button");
  await c.page.waitForTimeout(500);
  assert.deepEqual(await c.cart(), [], "a removed item never comes back");
});

test("an unfinished order always comes back after a crash", async () => {
  await c.scan("8590000000028");
  await c.page.route("**/api/sale", (r) => r.abort());
  await c.page.click("#btn-pay");
  await c.page.click("#pay-confirm");
  await c.page.waitForFunction(() => !saleInFlight);
  await c.page.unroute("**/api/sale");
  for (let i = 0; i < 4; i++) {
    await c.page.reload();
    await c.page.waitForFunction(() => state.cart.length === 1);
  }
  await c.page.click(".row-del");
});

test("the shop can split its goods into groups", async () => {
  assert.equal(await c.visible("groups"), false, "no groups at first");
  assert.equal((await c.page.$$("#grid button")).length, 30);
  const { buttons } = await app.get("/api/admin/buttons");
  const save = (group) => app.post("/api/admin/buttons", { buttons: buttons.map((b) => ({ ...b, group: group(b.position) })) });
  await save((n) => (n <= 8 ? "Oblečení" : n <= 12 ? "Boty" : ""));
  await c.page.reload();
  await c.page.waitForSelector("#grid button");
  assert.deepEqual(await c.page.$$eval("#groups button", (t) => t.map((x) => x.textContent)), ["Oblečení", "Boty", "Ostatní"]);
  assert.equal((await c.page.$$("#grid button")).length, 8);
  await c.add("70", 30);
  assert.deepEqual(await c.cart(), ["Položka 30"]);
  assert.equal(await c.page.textContent("#groups .on"), "Ostatní", "active group is retained while ringing a sale");
  await c.type("25");
  await c.page.click('#grid button[data-pos="29"]');
  assert.deepEqual(await c.cart(), ["Položka 30", "Položka 29"]);
  assert.equal(await c.page.textContent("#groups .on"), "Ostatní", "stays on Ostatní after second item");
  await c.page.click("#btn-clear-cart");
  await c.page.click("#modal-yes");
  assert.equal(await c.page.textContent("#groups .on"), "Oblečení", "resets to first group when cart is cleared");
  await save(() => "");
  await c.page.reload();
  await c.page.waitForSelector("#grid button");
});

test("a typed price without goods blocks the payment", async () => {
  await c.add("350");
  await c.type("199");
  await c.page.click("#btn-pay");
  assert.equal(await c.visible("pay-modal"), false);
  await c.page.keyboard.press("Enter");
  assert.equal(await c.visible("pay-modal"), false);
  assert.match(await c.page.textContent("#toast"), /Cena 199 Kč ještě nemá zboží/);
  await c.page.keyboard.press("Escape");
});

test("orders can be put aside, survive a restart and are never lost", async () => {
  await c.page.click("#btn-park"); // 350 from the test above
  assert.deepEqual(await c.cart(), []);
  await c.page.reload();
  await c.page.waitForSelector("#grid button");
  assert.equal(await c.page.textContent("#parked-count"), "1");
  await c.scan("8590000000028");
  await c.page.click("#btn-park"); // GoKasa way: goods on screen = put aside
  assert.equal(await c.page.textContent("#parked-count"), "2");
  await c.page.click("#btn-park"); // empty screen = show the list
  await c.page.click("#parked-list .storno-row");
  assert.deepEqual(await c.cart(), ["Položka 01"]);
  await c.page.click("#btn-pay");
  await c.pay("cash");
  await c.page.click("#btn-park");
  await c.page.click("#parked-list .storno-row");
  assert.deepEqual(await c.cart(), ["Kava"]);
  assert.equal(await c.visible("parked-count"), false);
});

test("an order put aside after a lost answer is never sold twice", async () => {
  const count = (await app.receipts()).length;
  // The sale is saved, but the answer never comes back.
  await c.page.route("**/api/sale", async (r) => { await r.fetch(); await r.abort(); });
  await c.page.route("**/api/sale/by-checkout/*", (r) => r.abort());
  await c.page.click("#btn-pay");
  await c.page.click("#pay-confirm");
  await c.page.waitForFunction(() => !saleInFlight);
  await c.page.click("#btn-park");
  await c.page.unroute("**/api/sale");
  await c.page.click("#btn-park");
  await c.page.click("#parked-list .storno-row");
  await c.page.click("#btn-pay");
  await c.page.click("#pay-confirm");
  await c.finish();
  await c.page.unroute("**/api/sale/by-checkout/*");
  assert.equal((await app.receipts()).length, count + 1);
});

test("QR payment: exact amount, own payment type, code on screen and paper", async () => {
  assert.equal(await c.visible("pm-qr"), false, "hidden until an account is saved");
  assert.equal((await app.post("/api/admin/shop", { bank_account: "19-2000145398/0800" })).status, 400, "typo in the account");
  assert.equal((await app.post("/api/admin/shop", { bank_account: "19-2000145399/0800" })).status, 200);
  await c.page.reload();
  await c.page.waitForSelector("#grid button");
  await c.scan("8590000000028");
  await c.page.click("#btn-pay");
  await c.page.click("#pm-qr");
  assert.equal(await c.page.textContent("#pay-total"), "35,40 Kč");
  await c.page.waitForFunction(() => document.getElementById("qr-code").naturalWidth > 0 && !document.getElementById("pay-confirm").disabled);
  await c.page.click("#qr-print");
  await c.page.waitForFunction(() => /QR kód se tiskne/.test(document.getElementById("toast").textContent));
  const { log_tail } = await app.get("/api/dev/hardware-preview");
  assert.match(JSON.stringify(log_tail), /Toto není účtenka[\s\S]*SPD\*1\.0\*ACC:CZ6508000000192000145399\*AM:35\.40\*CC:CZK\*X-VS:(\d+)/);
  const symbol = Number(JSON.stringify(log_tail).match(/X-VS:(\d+)/)[1]);
  assert.equal(await c.visible("pay-modal"), true, "printing the code sells nothing");
  const kicks = (await app.get("/api/dev/hardware-preview")).drawer_kicks;
  await c.page.click("#pay-confirm");
  assert.match(await c.finish(), /Způsob úhrady:\s+QR platba/);
  assert.equal((await app.get("/api/dev/hardware-preview")).drawer_kicks, kicks, "drawer stays closed");
  assert.equal((await app.get("/api/admin/daily-report")).report.qr_net_hale, 3540);
  assert.equal((await app.receipts())[0].receipt_no, symbol, "variable symbol = receipt number");
});

test("a QR refund goes by bank transfer and says where", async () => {
  const no = (await app.receipts())[0].receipt_no;
  await c.pickStorno(no);
  assert.equal(await c.page.textContent("#storno-confirm"), "Stornovat a vrátit 35,40 Kč převodem z banky");
  await c.page.fill("#storno-account", "19-2000145398/0800");
  await c.page.click("#storno-confirm");
  await c.page.waitForFunction(() => /nesouhlasí/.test(document.getElementById("toast").textContent));
  assert.equal((await app.receipts())[0].receipt_no, no, "a typo refunds nothing");
  await c.page.fill("#storno-account", "19-2000145399/0800");
  await c.confirmStorno({ keepRefundModal: true });
  await c.shown("refund-modal");
  assert.equal(await c.page.textContent("#refund-vs"), String(no + 1));
  await c.page.click("#refund-ok");
  assert.match(await app.lastText(), /Způsob úhrady:\s+Převodem na účet[\s\S]*Účet: 19-2000145399\/0800/);
});

test("after the payment the same screen shows the change until Hotovo, and a double tap does not close it", async () => {
  const { page } = c;
  await c.add("350");
  await page.click("#btn-pay");
  await page.click(".note-500");
  // Try both the moment the finished screen appears, so that a slow machine cannot miss the pause.
  await page.evaluate(() => {
    new MutationObserver((_, watch) => {
      watch.disconnect();
      const ok = document.getElementById("done-ok");
      const box = ok.getBoundingClientRect();
      window.tapHitsDone = document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2) === ok;
      ok.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
    }).observe(document.getElementById("sale-done"), { attributes: true });
  });
  await page.click("#pay-confirm");
  await page.waitForFunction(() => window.tapHitsDone !== undefined);
  assert.equal(await page.evaluate(() => window.tapHitsDone), false, "a second tap is too early to be meant");
  assert.equal(await c.visible("sale-done"), true, "and so is a second Enter");
  assert.equal(await page.textContent("#done-total"), "350,00 Kč");
  assert.match(await page.textContent("#done-change"), /150,00 Kč/);
  assert.equal(await c.visible("pay-form"), false, "nothing left to confirm");
  const no = (await app.receipts())[0].receipt_no;
  assert.match(await page.textContent("#pay-title"), new RegExp(`č\\. ${no} `));
  assert.match(await page.textContent("#pay-receipt-footer"), /Přijato:500,00 Kč[\s\S]*Vrátit:150,00 Kč/, "the preview stays");
  assert.equal((await page.$$("#pay-receipt-items .pr-item")).length, 1);

  // F9 prints, and the Enter after it finishes instead of printing again.
  const prints = [];
  page.on("request", (r) => { if (/\/api\/print\//.test(r.url())) prints.push(r.url()); });
  await page.waitForFunction(() => !document.getElementById("pay-modal").classList.contains("no-tap"));
  await page.keyboard.press("F9");
  await page.waitForFunction(() => !printInFlight);
  await page.keyboard.press("Enter");
  await page.waitForSelector("#pay-modal", { state: "hidden" });
  assert.equal(prints.length, 1);
  assert.match(prints[0], new RegExp(`/${no}$`));

  // The next customer starts with a clean payment screen.
  await c.add("20");
  await page.click("#btn-pay");
  assert.equal(await page.textContent("#pay-title"), "Platba");
  assert.equal(await c.visible("sale-done"), false);
  assert.equal(await page.textContent("#pay-total"), "20,00 Kč");
  await page.click("#pay-cancel");
  await page.click(".row-del");
});

test("a payment cannot be changed or closed while it is being saved", async () => {
  const { page } = c;
  await c.add("40");
  let release;
  const held = new Promise((r) => (release = r));
  await page.route("**/api/sale", async (r) => { await held; await r.continue(); });
  await page.click("#btn-pay");
  await page.click("#pay-confirm");
  await page.waitForFunction(() => saleInFlight);
  for (const key of ["k", "Escape", "Enter"]) await page.keyboard.press(key);
  assert.equal(await c.visible("pay-modal"), true);
  assert.equal(await page.evaluate(() => state.pendingPay.method), "cash");
  release();
  assert.match(await c.finish(), /Hotově/);
  await page.unroute("**/api/sale");
});
test("an unknown barcode needs a category, because of VAT", async () => {
  await c.scan("8594001234567");
  await c.shown("barcode-modal");
  await c.page.fill("#bc-label", "Mydlo");
  await c.page.fill("#bc-price", "25");
  await c.page.click("#bc-save-add");
  assert.equal(await c.visible("barcode-modal"), true);
  await c.page.selectOption("#bc-button", { index: 1 });
  await c.page.click("#bc-save-add");
  await c.page.waitForFunction(() => state.cart.length === 1);
  await c.page.click(".row-del");
});

test("settings protect the shop from mistakes", async () => {
  const pw = await app.post("/api/admin/settings", { eic: "CZ00000019", evidencni_jednotka: "181", pokladni_zarizeni: "P", cert_password: "spatne" });
  assert.equal(pw.status, 400, "wrong certificate password");
  assert.equal((await app.post("/api/admin/modeset", { mode: "production" })).status, 400, "real mode with test data");
  const a = await c.context.newPage();
  await a.goto(app.url + "/admin");
  await a.waitForSelector("#z-receipts button");
  assert.equal(await a.isVisible("#ops-card"), false, "everyday page has no technical parts");
  await a.click("#z-receipts button:text-is('Storno') >> nth=0");
  await a.waitForSelector("#storno-preview:not(.hidden)");
  assert.equal(await a.isVisible("#storno-modal"), true, "cancelling always shows the receipt first");
  await a.goto(app.url + "/admin#nastaveni");
  await a.waitForSelector(".set-row");
  assert.equal(await a.isDisabled("#btn-go-live"), true, "real selling is locked with test data");
  await a.click('.set-row[href="#zbozi"]');
  await a.click('#goods-list button[data-pos="1"]');
  await a.fill("#g-label", "Trička");
  await a.selectOption("#g-group", "+");
  await a.fill("#g-group-new", "Oblečení");
  await a.click("#g-save");
  await a.waitForSelector("#goods-modal .sheet", { state: "hidden" });
  assert.equal((await app.get("/api/buttons"))[0].label, "Trička");
  assert.equal((await app.get("/api/buttons"))[0].group, "Oblečení");
  await a.close();
  for (const url of ["/setup", "/admin", "/admin#nastaveni", "/admin#zbozi", "/admin#carove", "/admin#tiskarna", "/admin#zalohy", "/admin#technik"]) {
    const p = await c.context.newPage();
    await p.goto(app.url + url);
    await p.waitForTimeout(500);
    await p.close();
  }
  assert.deepEqual(c.errors, [], "JavaScript errors");
});

test("v0.4.2: Card + Enter, Space through checkout, per-item RP, and monthly summary", async () => {
  // Set a 2,00 Kč recycling fee on button 1 (Trička)
  const btns = (await app.get("/api/admin/buttons")).buttons;
  const b1 = btns.find((b) => b.position === 1);
  assert.equal(
    (await app.post("/api/admin/buttons", { buttons: [{ ...b1, recycling_fee_hale: 200 }] })).status,
    200
  );
  await c.page.reload();
  await c.page.waitForSelector("#grid .sku-tile");

  // 1) Add item -> Space opens Pay -> click Card -> Enter confirms -> Space finishes
  await c.add("17", 1);
  await c.page.keyboard.press(" ");
  await c.shown("pay-modal");
  await c.page.click("#pm-card");
  await c.page.keyboard.press("Enter");
  await c.shown("sale-done");
  assert.equal(await c.visible("done-change"), false, "a card sale has no change");
  const cardReceipt = await app.lastText();
  assert.match(cardReceipt, /Cena včetně recykl\. příspěvku\s+2,00 Kč s DPH/);
  assert.match(cardReceipt, /Kartou/);
  await c.page.waitForFunction(() => !document.getElementById("pay-modal").classList.contains("no-tap"));
  await c.page.keyboard.press(" ");
  await c.page.waitForSelector("#pay-modal", { state: "hidden" });

  // 2) Add item -> Space opens Pay -> Space confirms Cash -> Enter finishes
  await c.add("20", 1);
  await c.page.keyboard.press(" ");
  await c.shown("pay-modal");
  await c.page.keyboard.press(" ");
  await c.shown("sale-done");
  await c.page.waitForFunction(() => !document.getElementById("pay-modal").classList.contains("no-tap"));
  await c.page.keyboard.press("Enter");
  await c.page.waitForSelector("#pay-modal", { state: "hidden" });

  // 3) Monthly summary endpoint returns MĚSÍČNÍ UZÁVĚRKA for this month
  const ym = (await app.receipts())[0].ts.slice(0, 7);
  const monthly = await app.get(`/api/admin/monthly-report/${ym}`);
  assert.match(monthly.text, /MĚSÍČNÍ UZÁVĚRKA/);
  assert.match(monthly.text, new RegExp(`Období: ${ym}`));
  assert.ok(monthly.report.sale_count >= 2);
  assert.deepEqual(c.errors, [], "JavaScript errors");
});

test("unified add-ons: deposit (extra) and recycling fee (included) highlight in POS and receipt", async () => {
  const depRes = await app.post("/api/admin/addons", {
    name: "Záloha láhev",
    price_czk: "3",
    vat_rate: 0,
    included_in_price: false,
  });
  assert.equal(depRes.status, 200);
  const depId = depRes.addon.id;

  const rpRes = await app.post("/api/admin/addons", {
    name: "Recyklační příspěvek",
    price_czk: "4",
    vat_rate: 21,
    included_in_price: true,
  });
  assert.equal(rpRes.status, 200);
  const rpId = rpRes.addon.id;

  const btns = (await app.get("/api/admin/buttons")).buttons;
  const b2 = btns.find((b) => b.position === 2);
  const b3 = btns.find((b) => b.position === 3);
  assert.equal(
    (await app.post("/api/admin/buttons", {
      buttons: [
        { ...b2, recycling_fee_hale: 0, addon_id: depId },
        { ...b3, recycling_fee_hale: 0, addon_id: rpId },
      ],
    })).status,
    200
  );

  await c.page.reload();
  await c.page.waitForSelector("#grid button");

  // 25 Kč + 3 Kč extra deposit = 28 Kč
  await c.add("25", 2);
  // 100 Kč with 4 Kč included recycling fee -> 96 Kč + 4 Kč = 100 Kč
  await c.add("100", 3);

  const addonRows = await c.page.locator("#cart .row.is-addon").count();
  assert.equal(addonRows, 2, "both chained add-ons highlighted in POS cart");
  const totalText = await c.page.locator("#pay-bar-total").textContent();
  assert.match(totalText, /128,00/);
  assert.equal(await c.page.textContent("#item-count"), "2 kusy", "add-ons are not counted as pieces");

  // A scanned piece on position 2 brings its own deposit, which must not count either.
  assert.equal((await app.post("/api/admin/barcodes", { code: "8594001112223", label: "Pivo 0,5l", price_czk: "25", button_position: 2, vat_rate: b2.vat_rate })).status, 200);
  await c.scan("8594001112223");
  assert.equal(await c.page.textContent("#item-count"), "3 kusy");
  const lastProductRow = () => c.page.locator("#cart .row:not(.is-addon)").last();
  await lastProductRow().locator(".row-qty-pill").click();
  await c.shown("qty-modal");
  await c.page.fill("#qty-value", "3");
  await c.page.click("#qty-apply");
  assert.equal(await c.page.textContent("#item-count"), "5 kusů");
  assert.deepEqual(await c.page.evaluate(() => state.cart.filter((r) => r.is_addon).map((r) => r.qty)), [1, 1, 3], "deposit follows its piece");

  await lastProductRow().locator(".row-del").click();
  assert.equal(await c.page.textContent("#item-count"), "2 kusy");
  await c.page.click("#undo-btn");
  assert.equal(await c.page.textContent("#item-count"), "5 kusů");
  await lastProductRow().locator(".row-del").click();
  assert.equal(await c.page.textContent("#item-count"), "2 kusy");

  await c.page.locator("#cart .row:not(.is-addon) .row-del").nth(1).click();
  assert.equal(await c.page.locator("#cart .row.is-addon").count(), 1);
  assert.equal(await c.page.textContent("#item-count"), "1 kus");
  await c.page.click("#undo-btn");
  assert.equal(await c.page.locator("#cart .row.is-addon").count(), 2);
  assert.equal(await c.page.textContent("#item-count"), "2 kusy");

  await c.page.click("#btn-pay");
  await c.shown("pay-modal");
  const previewAddons = await c.page.locator("#pay-receipt-items .pr-item.is-addon").count();
  assert.equal(previewAddons, 2, "both chained add-ons highlighted in checkout receipt preview");

  const rcpt = await c.pay("cash");
  assert.match(rcpt, /\+ Záloha láhev/);
  assert.match(rcpt, /\+ Recyklační příspěvek/);
  assert.match(rcpt, /96,00 Kč/);
  assert.match(rcpt, /128,00 Kč/);

  await fetch(`${app.url}/api/admin/addons/${depId}`, { method: "DELETE", headers: { "X-Requested-With": "pos-ui" } });
  await fetch(`${app.url}/api/admin/addons/${rpId}`, { method: "DELETE", headers: { "X-Requested-With": "pos-ui" } });
  assert.deepEqual(c.errors, [], "JavaScript errors");
});

test("v0.4.4: per-item discount presets, clear, and custom Kč off on a scanned item", async () => {
  await app.post("/api/admin/barcodes", {
    code: "8594000000444",
    label: "Hrnek",
    vat_rate: 21,
    price_czk: "200",
    button_position: 2,
  });
  await c.scan("8594000000444");
  assert.deepEqual(await c.cart(), ["Hrnek"]);

  // 1) Modal starts in Kč mode by default; preset -20 % -> 160,00 Kč
  await c.page.click(".row-disc");
  await c.shown("discount-modal");
  assert.equal(await c.page.getAttribute("#disc-mode-czk", "aria-pressed"), "true");
  assert.equal(await c.page.getAttribute("#disc-mode-pct", "aria-pressed"), "false");
  await c.page.click('.disc-preset[data-pct="20"]');
  assert.match(await c.page.textContent("#disc-preview"), /160,00 Kč/);
  await c.page.click("#disc-apply");
  await c.page.waitForSelector("#discount-modal", { state: "hidden" });
  assert.deepEqual(await c.cart(), ["Hrnek"]);
  assert.equal(await c.page.textContent(".row-disc-tag"), "-20 %");
  assert.equal(await c.page.textContent(".row-price-orig"), "200,00 Kč");
  assert.equal(await c.page.textContent(".row-price-new"), "160,00 Kč");
  assert.equal(await c.page.textContent("#display-line2"), "160,00 Kč");

  // 2) Switching preset to -50 % computes off original 200 Kč (100,00 Kč), never compounding
  await c.page.click(".row-disc");
  await c.shown("discount-modal");
  await c.page.click('.disc-preset[data-pct="50"]');
  assert.match(await c.page.textContent("#disc-preview"), /100,00 Kč/);
  await c.page.click("#disc-apply");
  await c.page.waitForSelector("#discount-modal", { state: "hidden" });
  assert.equal(await c.page.textContent(".row-disc-tag"), "-50 %");
  assert.equal(await c.page.textContent(".row-price-orig"), "200,00 Kč");
  assert.equal(await c.page.textContent(".row-price-new"), "100,00 Kč");
  assert.equal(await c.page.textContent("#display-line2"), "100,00 Kč");

  // 3) Clear discount restores original 200,00 Kč and label (no strikethrough price)
  await c.page.click(".row-disc");
  await c.shown("discount-modal");
  await c.page.click("#disc-clear");
  await c.page.waitForSelector("#discount-modal", { state: "hidden" });
  assert.deepEqual(await c.cart(), ["Hrnek"]);
  assert.equal(await c.page.locator(".row-disc-tag").count(), 0);
  assert.equal(await c.page.locator(".row-price-orig").count(), 0);
  assert.equal(await c.page.textContent("#display-line2"), "200,00 Kč");

  // 4) Custom -50 Kč off using the on-screen touch keypad (starts in Kč mode); rejecting >= 200 Kč off
  await c.page.click(".row-disc");
  await c.shown("discount-modal");
  assert.equal(await c.page.getAttribute("#disc-mode-czk", "aria-pressed"), "true");
  await c.page.click('[data-dk="2"]');
  await c.page.click('[data-dk="0"]');
  await c.page.click('[data-dk="0"]');
  assert.equal(await c.page.isDisabled("#disc-apply"), true);
  await c.page.click('[data-dk="back"]');
  await c.page.click('[data-dk="back"]');
  await c.page.click('[data-dk="back"]');
  await c.page.click('[data-dk="5"]');
  await c.page.click('[data-dk="0"]');
  assert.match(await c.page.textContent("#disc-preview"), /150,00 Kč/);
  await c.page.click("#disc-apply");
  await c.page.waitForSelector("#discount-modal", { state: "hidden" });
  assert.deepEqual(await c.cart(), ["Hrnek"]);
  assert.equal(await c.page.textContent(".row-disc-tag"), "-50 Kč");
  assert.equal(await c.page.textContent(".row-price-orig"), "200,00 Kč");
  assert.equal(await c.page.textContent(".row-price-new"), "150,00 Kč");

  // 5) Complete sale -> receipt shows original price, clean Sleva line, Celkem sleva, and post-discount total + VAT
  await c.page.click("#btn-pay");
  const receipt = await c.pay("cash");
  assert.match(receipt, /Hrnek/);
  assert.match(receipt, /200,00 Kč/);
  assert.match(receipt, /Sleva\s+-50,00 Kč/);
  assert.match(receipt, /Celkem sleva:\s+-50,00 Kč/);
  assert.match(receipt, /Celkem za položky:\s+150,00 Kč/);
  assert.match(receipt, /21 %\s+123,97\s+26,03\s+150,00/);
  assert.doesNotMatch(receipt, /Hrnek \(sleva/);
  assert.deepEqual(c.errors, [], "JavaScript errors");
});

test("automatic daily Z-report toggle, inline owner email, and hour picker persist and validate", async () => {
  const a = await c.context.newPage();
  try {
    await a.goto(`${app.url}/admin#dnes`);
    await a.waitForSelector("#z-auto-card #z-auto-enabled");
    await a.waitForFunction(() => document.getElementById("z-auto-hour")?.disabled === true);
    assert.equal(await a.isChecked("#z-auto-enabled"), false);
    assert.equal(await a.isDisabled("#z-auto-hour"), true);
    assert.equal(await a.isVisible("#z-auto-owner-wrap"), false);

    // Automation card sits at the bottom of /admin#dnes (below receipts & monthly card)
    const order = await a.evaluate(() => {
      const z = document.getElementById("z-card").getBoundingClientRect().top;
      const auto = document.getElementById("z-auto-card").getBoundingClientRect().top;
      return { z, auto };
    });
    assert.ok(order.auto > order.z, `expected #z-auto-card below #z-card (${order.auto} <= ${order.z})`);

    await a.check("#z-auto-enabled");
    await a.waitForFunction(() => document.getElementById("z-auto-status").textContent.includes("20:00"));
    assert.equal(await a.isDisabled("#z-auto-hour"), false);

    await a.selectOption("#z-auto-hour", "21");
    await a.waitForFunction(() => document.getElementById("z-auto-status").textContent.includes("21:00"));

    await a.check("#z-auto-monthly");
    await a.check("#z-auto-email");
    await a.waitForSelector("#z-auto-owner-email", { state: "visible" });
    await a.fill("#z-auto-owner-email", "majitel@example.cz");
    // The checkbox saves above may still be in flight; only the save that carries the address is the one to wait for.
    const [saveResp] = await Promise.all([
      a.waitForResponse((r) => r.url().endsWith("/api/admin/daily-report/auto") && r.request().method() === "POST" && (r.request().postData() || "").includes("majitel@example.cz")),
      a.click("#z-auto-owner-save"),
    ]);
    assert.equal(saveResp.status(), 200);
    await a.waitForFunction(() => document.getElementById("z-auto-status").textContent !== "ukládám…");

    // Reload and verify all 3 toggles, hour, and inline owner email persisted
    await a.reload();
    await a.waitForSelector("#z-auto-enabled");
    await a.waitForFunction(() => document.getElementById("z-auto-owner-email").value === "majitel@example.cz");
    assert.equal(await a.isChecked("#z-auto-enabled"), true);
    assert.equal(await a.isChecked("#z-auto-monthly"), true);
    assert.equal(await a.isChecked("#z-auto-email"), true);
    assert.equal(await a.inputValue("#z-auto-hour"), "21");
    assert.equal(await a.inputValue("#z-auto-owner-email"), "majitel@example.cz");

    // Invalid hour, invalid email, and overlong footer rejected by API
    const badHour = await fetch(`${app.url}/api/admin/daily-report/auto`, {
      method: "POST",
      headers: { "Content-Type": "application/json", "X-Requested-With": "pos-ui" },
      body: JSON.stringify({ enabled: true, hour: 24 }),
    });
    assert.equal(badHour.status, 400);

    const badMail = await fetch(`${app.url}/api/admin/daily-report/auto`, {
      method: "POST",
      headers: { "Content-Type": "application/json", "X-Requested-With": "pos-ui" },
      body: JSON.stringify({ enabled: true, hour: 21, daily_email: true, owner_email: "not-an-email" }),
    });
    assert.equal(badMail.status, 400);

    const badFooter = await fetch(`${app.url}/api/admin/shop`, {
      method: "POST",
      headers: { "Content-Type": "application/json", "X-Requested-With": "pos-ui" },
      body: JSON.stringify({ receipt_footer: "a".repeat(501) }),
    });
    assert.equal(badFooter.status, 400);

    // Disable all cleanly
    await a.uncheck("#z-auto-enabled");
    await a.uncheck("#z-auto-email");
    await a.uncheck("#z-auto-monthly");
    await a.waitForFunction(() => document.getElementById("z-auto-status").textContent.includes("Vypnuto"));
    assert.equal(await a.isDisabled("#z-auto-hour"), true);
    assert.equal(await a.isVisible("#z-auto-owner-wrap"), false);
  } finally {
    await a.close();
  }
});

test("a refund and a sale whose answer got lost are finished by themselves, once", async () => {
  await c.add("100");
  const before = (await app.receipts()).length;
  const lose = async (r) => { await r.fetch(); await r.abort(); };
  await c.page.route("**/api/sale", lose);
  await c.page.click("#btn-pay");
  await c.shown("pay-modal");
  await c.page.click("#pay-confirm");
  const text = await c.finish(); // nobody presses anything again
  await c.page.unroute("**/api/sale");
  assert.match(text, /100,00/);
  assert.equal((await app.receipts()).length, before + 1);
  assert.deepEqual(await c.cart(), []);

  const receiptNo = (await app.receipts())[0].receipt_no;
  await c.pickStorno(receiptNo);
  await c.page.route("**/api/storno", lose);
  await c.page.click("#storno-confirm");
  await c.shown("refund-modal");
  await c.page.unroute("**/api/storno");
  assert.match(await c.page.textContent("#refund-amount"), /100,00 Kč/);
  assert.equal(await c.visible("storno-modal"), false);
  await c.page.click("#refund-ok");
  assert.equal((await app.receipts()).filter((r) => r.storno_of === receiptNo).length, 1);
});

test("a refund can be typed entirely on the screen keypad: receipt number and amount", async () => {
  await c.add("100");
  await c.page.click("#btn-pay");
  await c.pay("cash");
  const receiptNo = (await app.receipts())[0].receipt_no;
  const pad = c.page.locator("#storno-keypad");
  const press = async (keys) => { for (const k of keys) await pad.locator(`[data-sk="${k}"]`).click(); };
  const size = c.page.viewportSize();

  await c.page.click("#btn-storno");
  await c.shown("storno-modal");
  assert.equal(await pad.isVisible(), true, "on a wide screen the keypad is there from the start");
  const inColumn = () => c.page.evaluate(() => {
    const p = document.getElementById("storno-keypad").getBoundingClientRect();
    const main = document.querySelector(".storno-main").getBoundingClientRect();
    return p.left >= main.right;
  });
  assert.equal(await inColumn(), true, "beside the receipts, not under them");
  await c.page.click("#storno-input");
  await c.page.setViewportSize({ width: 800, height: 600 });
  assert.equal(await c.page.evaluate(() => {
    const show = document.getElementById("storno-show").getBoundingClientRect();
    return show.bottom <= document.querySelector("#storno-modal .modal-actions").getBoundingClientRect().top;
  }), true, "a long list of receipts leaves the next button in view on a small screen");
  assert.equal(await pad.locator('[data-sk=","]').isVisible(), false, "a receipt number has no comma");
  await press(String(receiptNo));
  assert.equal(await c.page.inputValue("#storno-input"), String(receiptNo));
  await c.page.click("#storno-show");
  await c.shown("storno-preview");
  assert.equal(await pad.locator('[data-sk="1"]').isDisabled(), true, "nothing to type for a whole refund");
  assert.equal(await c.page.evaluate(() => {
    const why = document.getElementById("storno-reason").getBoundingClientRect();
    return why.bottom <= document.querySelector("#storno-modal .modal-actions").getBoundingClientRect().top;
  }), true, "the reason stays in view under the paper");

  await c.page.click("#storno-part summary");
  await c.page.waitForFunction(() => document.activeElement === document.querySelector("#storno-items input"));
  assert.equal(await inColumn(), true);
  assert.equal(await c.page.evaluate(() => {
    const row = document.querySelector("#storno-items .refund-row");
    const unit = document.createRange();
    unit.selectNodeContents(row.lastChild); // the "Kč" after the field
    return unit.getBoundingClientRect().top < row.querySelector("input").getBoundingClientRect().bottom;
  }), true, "Kč stays beside its field");
  await press(["4", "0", ",", "5", "5", "9", "back"]); // the third decimal is not taken
  assert.equal(await c.page.inputValue("#storno-items input"), "40,5");
  await c.page.waitForFunction(() => stornoPreview && stornoPreview.received_hale === -4100);
  await c.page.locator("#storno-items button").click(); // the whole line
  await press(["7"]); // the first key replaces it
  assert.equal(await c.page.inputValue("#storno-items input"), "7");
  await c.page.click("#storno-part summary");
  await c.page.waitForFunction(() => document.querySelector('#storno-keypad [data-sk="1"]').disabled);
  await c.page.click("#storno-cancel");

  // A narrow screen has one column: the keypad opens under the field that was tapped.
  await c.page.setViewportSize({ width: 390, height: 800 });
  await c.page.click("#btn-storno");
  assert.equal(await pad.isVisible(), false);
  await c.page.click("#storno-input");
  await press(String(receiptNo));
  assert.equal(await c.page.inputValue("#storno-input"), String(receiptNo));
  await c.page.click("#storno-cancel");
  await c.page.setViewportSize(size);
});

test("P0: lost refund response locks edits and renders payout from saved server result", async () => {
  await c.add("100");
  await c.page.click("#btn-pay");
  await c.pay("cash");
  const receiptNo = (await app.receipts())[0].receipt_no;

  await c.pickStorno(receiptNo);
  await c.page.click("#storno-part summary");
  await c.page.fill("#storno-items input", "40");
  await c.page.waitForFunction(() => stornoPreview && stornoPreview.received_hale === -4000);

  // Server commits the refund, but the HTTP reply is dropped before the browser receives it.
  await c.page.route("**/api/storno", async (r) => { await r.fetch(); await r.abort(); });
  await c.page.route("**/api/sale/by-checkout/*", (r) => r.abort());
  const recovery = await holdRecoveryChecks(c.page);
  await c.page.click("#storno-confirm");
  await c.page.waitForFunction(() => !stornoInFlight);

  // Refund inputs must now be locked so the cashier cannot mutate the submitted refund.
  assert.equal(await c.page.isDisabled("#storno-items input"), true, "submitted refund amount must be locked");
  assert.equal(await c.page.isDisabled("#storno-reason"), true, "submitted refund reason must be locked");

  // Retry succeeds via idempotent replay and renders the server's saved payout (40,00 Kč).
  await c.page.unroute("**/api/storno");
  await c.page.unroute("**/api/sale/by-checkout/*");
  await c.page.click("#storno-confirm");
  await recovery.release();
  await c.page.waitForSelector("#storno-modal", { state: "hidden" });
  await c.shown("refund-modal");
  assert.match(await c.page.textContent("#refund-amount"), /40,00 Kč/);
  await c.page.click("#refund-ok");
  const toastText = await c.page.textContent("#toast");
  assert.match(toastText, /40,00 Kč/);
  const stornos = (await app.receipts()).filter((r) => r.storno_of === receiptNo);
  assert.equal(stornos.length, 1, "refund must be recorded exactly once");
});

test("P0: concurrent QR reservations allocate distinct variable symbols", async () => {
  const [r1, r2] = await Promise.all([
    app.post("/api/qr-payment/reserve", { amount_hale: 2500 }),
    app.post("/api/qr-payment/reserve", { amount_hale: 2500 }),
  ]);
  assert.equal(r1.status, 200);
  assert.equal(r2.status, 200);
  assert.ok(Number.isInteger(r1.vs) && r1.vs > 0);
  assert.notEqual(r1.vs, r2.vs, "two QR reservations must never collide");
});

test("goods buttons grow past 60 while keeping healthy caps of 8 groups and 15 items per group", async () => {
  // Seed a full 15-item group spanning positions 51..=65 (past the old 60-button ceiling).
  const batch = [];
  for (let pos = 51; pos <= 65; pos++) {
    batch.push({
      position: pos,
      label: `Novinka ${pos}`,
      vat_rate: 21,
      typical_max_czk: 5000,
      active: true,
      group: "Novinky",
    });
  }
  const ok15 = await app.post("/api/admin/buttons", { buttons: batch });
  assert.equal(ok15.status, 200);

  // A 16th active item in the same group is refused.
  const bad16 = await app.post("/api/admin/buttons", {
    buttons: [{ position: 66, label: "Navíc 66", vat_rate: 21, typical_max_czk: 5000, active: true, group: "Novinky" }],
  });
  assert.equal(bad16.status, 400);

  // Adding a button beyond 60 in /admin#zbozi via "Přidat zboží" works and is sellable on the register.
  const a = await c.context.newPage();
  try {
    await a.goto(`${app.url}/admin#zbozi`);
    await a.waitForSelector("#goods-list button[data-pos]");
    await a.click("#btn-goods-add");
    await a.waitForSelector("#goods-modal .sheet");
    await a.fill("#g-label", "Extra 66");
    await a.click("#g-save");
    await a.waitForSelector("#goods-modal .sheet", { state: "hidden" });
    const all = (await app.get("/api/admin/buttons")).buttons;
    const extra = all.find((b) => b.label === "Extra 66");
    assert.ok(extra && extra.position >= 66, `expected new button at pos >= 66, got ${JSON.stringify(extra)}`);
  } finally {
    await a.close();
  }

  // Reload cashier and sell position 65 from the new "Novinky" group.
  await c.page.reload();
  await c.page.waitForSelector("#groups button");
  await c.page.click('#groups button:has-text("Novinky")');
  await c.page.waitForSelector('#grid .sku-tile[data-pos="65"]');
  await c.page.keyboard.type("45");
  await c.page.click('#grid .sku-tile[data-pos="65"]');
  assert.deepEqual(await c.cart(), ["Novinka 65"]);
  await c.page.click("#btn-pay");
  const receipt = await c.pay("cash");
  assert.match(receipt, /Novinka 65/);
  assert.deepEqual(c.errors, [], "JavaScript errors");
});

test("receipt preview VAT table uses the Rust quote and matches booked ledger VAT to the haléř", async () => {
  await c.add("1", 1);
  await c.add("1", 1);
  await c.add("1", 1);
  await c.page.click("#btn-pay");
  await c.shown("pay-modal");
  await c.page.waitForFunction(() => document.querySelectorAll(".pr-vat-tbl tr").length >= 2);
  const cells = await c.page.$$eval(".pr-vat-tbl tr:nth-child(2) td", (tds) => tds.map((t) => t.textContent));
  assert.deepEqual(cells, ["21%", "2,49", "0,51", "3,00"]);
  const receipt = await c.pay("cash");
  assert.match(receipt, /21 %\s+2,49\s+0,51\s+3,00/);
  assert.deepEqual(c.errors, [], "JavaScript errors");
});

test("default scanner_mode=none hides scanner prompts/controls while manual keypad shortcuts still work", async () => {
  const noScanApp = await startApp({ eetUrl: eet.url });
  const nc = await openCashier(noScanApp);
  try {
    const emptyText = await nc.page.textContent(".cart-empty");
    assert.equal(emptyText, "Napište cenu a klikněte na zboží");
    assert.doesNotMatch(emptyText, /čtečkou/i);
    assert.equal(await nc.page.textContent("#item-count"), "0 kusů");

    const adminPage = await nc.context.newPage();
    try {
      await adminPage.goto(`${noScanApp.url}/admin#nastaveni`);
      await adminPage.waitForSelector("#set-list .set-row");
      const titles = await adminPage.$$eval("#set-list .set-title", (els) => els.map((e) => e.textContent));
      assert.equal(titles.length, 6);
      assert.ok(!titles.includes("Čárové kódy"), `Expected Čárové kódy hidden when scanner_mode=none, got ${JSON.stringify(titles)}`);

      await adminPage.goto(`${noScanApp.url}/admin#tiskarna`);
      await adminPage.waitForFunction(() => document.getElementById("hw-sc-mode")?.value === "none");
      assert.equal(await adminPage.inputValue("#hw-sc-mode"), "none");
      const testWrapHidden = await adminPage.$eval("#hw-sc-test-wrap", (el) => el.hidden);
      assert.equal(testWrapHidden, true, "scanner test box must be hidden when scanner_mode=none");
    } finally {
      await adminPage.close();
    }

    await nc.page.keyboard.type("45", { delay: 10 });
    await nc.page.click('#grid .sku-tile[data-pos="1"]');
    assert.deepEqual(await nc.cart(), ["Položka 01"]);
    assert.equal(await nc.page.textContent("#item-count"), "1 kus");
    assert.equal(await nc.page.locator(".row-qty-pill").count(), 0);
    assert.equal(await nc.page.locator(".row-qty-static").count(), 0);
    assert.equal(await nc.page.locator(".has-unit-pill").count(), 0);
    await nc.page.keyboard.press("Enter");
    await nc.shown("pay-modal");
    await nc.page.keyboard.press("k");
    assert.equal(await nc.page.evaluate(() => state.pendingPay.method), "card");
    await nc.page.keyboard.press("Enter");
    await nc.finish();
    assert.equal((await noScanApp.receipts()).length, 1);
    assert.deepEqual(nc.errors, [], "JavaScript errors");
  } finally {
    await nc.browser.close();
    await noScanApp.stop();
  }
});

test("switching payment method after a lost checkout answer never books a double sale (P1-1)", async () => {
  await c.add("50", 2);
  const before = (await app.receipts()).length;
  const recovery = await holdRecoveryChecks(c.page);

  // Simulate a lost response: let the POST /api/sale reach the server and commit,
  // but abort the browser response so the cashier never sees the confirmation.
  let droppedOnce = false;
  await c.page.route("**/api/sale", async (route) => {
    if (!droppedOnce && route.request().method() === "POST") {
      droppedOnce = true;
      await fetch(route.request().url(), {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          "X-Requested-With": "pos-ui",
        },
        body: route.request().postData(),
      });
      await route.abort("failed");
      return;
    }
    await route.continue();
  });

  try {
    // First attempt: cash (response lost after server committed).
    await c.page.click("#btn-pay");
    await c.shown("pay-modal");
    await c.page.click("#pay-confirm");
    await c.page.waitForFunction(() => !saleInFlight);

    // Second attempt: cashier switches to CARD for the same cart.
    await c.page.click("#btn-pay");
    await c.shown("pay-modal");
    await c.page.keyboard.press("k");
    assert.equal(await c.page.evaluate(() => state.pendingPay.method), "card");
    await c.page.waitForSelector("#pay-confirm:not(.no-tap)");
    await c.page.click("#pay-confirm");
    await c.finish();
  } finally {
    await c.page.unroute("**/api/sale");
    await recovery.release();
  }

  const after = (await app.receipts()).length;
  assert.equal(after - before, 1, "must book exactly 1 receipt, not 2");
});

test("double-tapping save on an unknown barcode adds the item only once (P1-2)", async () => {
  // Slow down POST /api/admin/barcodes slightly so a double-tap lands mid-flight.
  await c.page.route("**/api/admin/barcodes", async (route) => {
    if (route.request().method() === "POST") {
      await new Promise((r) => setTimeout(r, 150));
    }
    await route.continue();
  });

  await c.scan("8590000123456");
  await c.shown("barcode-modal");
  await c.page.fill("#bc-label", "Rohlík");
  await c.page.fill("#bc-price", "35");
  await c.page.selectOption("#bc-button", { index: 1 });

  // Fire two rapid clicks on #bc-save-add.
  await c.page.evaluate(() => {
    const btn = document.getElementById("bc-save-add");
    btn.click();
    btn.click();
  });
  await c.page.waitForSelector("#barcode-modal", { state: "hidden" });
  await c.page.unroute("**/api/admin/barcodes");

  assert.deepEqual(await c.cart(), ["Rohlík"], "cart must contain only one row, not two");
  assert.equal(await c.page.evaluate(() => cartTotalHale()), 3500);
  await c.page.click(".row-del");
});

test("an enabled customer display needs a port before it is saved or tested", async () => {
  const saved = (await app.get("/api/admin/hardware")).hardware;
  const sent = [];
  const a = await c.context.newPage();
  a.on("request", (r) => {
    if (r.method() === "POST") sent.push(new URL(r.url()).pathname);
  });
  try {
    await a.goto(`${app.url}/admin#tiskarna`);
    await a.waitForSelector("#hw-po-port", { state: "attached" });
    await a.waitForFunction((v) => document.getElementById("hw-po-port").value === v, saved.pole_port);
    await a.evaluate(() => { document.getElementById("hw-po-port").value = ""; });
    await a.locator("#hw-wizard-root .it", { hasText: "Displej" }).getByRole("button", { name: "Nastavit" }).click();

    await a.click("#hw-btn-test-pole");
    await a.waitForSelector("#hw-po-pick-err");
    assert.equal(await a.textContent("#hw-po-pick-err"), "Vyberte, kam je displej připojený.");
    assert.equal(await a.getAttribute("#hw-po-pick", "aria-invalid"), "true");
    assert.equal(await a.getAttribute("#hw-po-pick", "aria-describedby"), "hw-po-pick-err");
    assert.equal(await a.evaluate(() => document.activeElement.id), "hw-po-pick");

    await a.click("#hw-btn-cycle-pole");
    await a.click("#hw-btn-save");
    await a.waitForFunction(() => document.getElementById("hw-save-res").textContent === "Vyberte, kam je displej připojený.");
    assert.deepEqual(sent.filter((p) => p.startsWith("/api/admin/hardware") && !p.endsWith("/scan")), [], "no request reaches the server");
    assert.deepEqual((await app.get("/api/admin/hardware")).hardware, saved, "nothing saved");

    const save = await app.post("/api/admin/hardware", { pole_transport: "serial", pole_port: "" });
    assert.equal(save.status, 400);
    assert.equal(save.error, "Vyberte, kam je displej připojený.");
    const probe = await app.post("/api/admin/hardware/test-pole", { pole_transport: "serial", pole_port: "  " });
    assert.equal(probe.status, 400);
    assert.equal(probe.error, "Vyberte, kam je displej připojený.");

    await a.click("#hw-panel-pole details > summary");
    await a.fill("#hw-po-port", "COM5");
    await a.waitForSelector("#hw-po-pick-err", { state: "detached" });
    assert.equal(await a.getAttribute("#hw-po-pick", "aria-invalid"), null);
    assert.equal(await a.getAttribute("#hw-po-pick", "aria-describedby"), null);
  } finally {
    await a.close();
  }
});

test("choosing Ne, nemáme saves with an empty display port", async () => {
  const other = await startApp({ eetUrl: eet.url });
  const oc = await openCashier(other);
  try {
    const a = await oc.context.newPage();
    await a.goto(`${other.url}/admin#tiskarna`);
    await a.waitForFunction(() => document.getElementById("hw-po-port")?.value === "COM4");
    await a.evaluate(() => { document.getElementById("hw-po-port").value = ""; });
    await a.locator("#hw-wizard-root .it", { hasText: "Displej" }).getByRole("button", { name: "Nastavit" }).click();
    await a.selectOption("#hw-po-transport", "none");
    await a.click("#hw-btn-save");
    await a.waitForFunction(() => document.getElementById("hw-save-res").textContent.startsWith("Uloženo"));
    assert.equal((await other.get("/api/admin/hardware")).hardware.pole_transport, "none");
    assert.deepEqual(oc.errors, [], "JavaScript errors");
  } finally {
    await oc.browser.close();
    await other.stop();
  }
});

const poleLines = async () => (await app.get("/api/dev/hardware-preview")).pole_display;
async function waitPoleLines(lines) {
  let now = null;
  for (let i = 0; i < 60; i++) {
    now = await poleLines();
    if (JSON.stringify(now) === JSON.stringify(lines)) return;
    await sleep(50);
  }
  assert.deepEqual(now, lines);
}

for (const [price, rounded, cancel, method, charged] of [
  ["100,49", "100,00", "button", "card", "100,49"],
  ["100,49", "100,00", "escape", "cash", "100,00"],
  ["100,50", "101,00", "button", "cash", "101,00"],
  ["100,50", "101,00", "escape", "card", "100,50"],
]) {
  test(`cancelled cash payment of ${price} puts the cart total back on the display (${cancel}, then ${method})`, async () => {
    await c.add(price);
    await c.page.click("#btn-pay");
    await c.shown("pay-modal");
    await waitPoleLines(["Celkem:", `${rounded} Kč`]);
    if (cancel === "button") await c.page.click("#pay-cancel");
    else await c.page.keyboard.press("Escape");
    await c.page.waitForSelector("#pay-modal", { state: "hidden" });
    await waitPoleLines(["Celkem", `${price} Kč`]);

    await c.page.click("#btn-pay");
    await c.shown("pay-modal");
    const text = await c.pay(method);
    assert.match(text, new RegExp(`K ÚHRADĚ:\\s+${charged}`));
    assert.deepEqual(c.errors, [], "JavaScript errors");
  });
}

test("a finished sale keeps its paid total on the display while the receipt is open", async () => {
  await c.add("100,49");
  await c.page.click("#btn-pay");
  await c.shown("pay-modal");
  await c.page.click("#pay-confirm");
  await c.shown("sale-done");
  await sleep(500);
  const [receipt, paid] = await poleLines();
  assert.match(receipt, /^Účtenka \d+$/);
  assert.equal(paid, "100,00 Kč");
  await c.page.click("#done-ok");
  await c.page.waitForSelector("#pay-modal", { state: "hidden" });
});

test("a sale that fails leaves the cart total on the display", async () => {
  await c.add("100,49");
  await c.page.route("**/api/sale", (r) => r.abort());
  await c.page.click("#btn-pay");
  await c.page.click("#pay-confirm");
  await c.page.waitForFunction(() => !saleInFlight);
  await c.page.waitForSelector("#pay-modal", { state: "hidden" });
  await waitPoleLines(["Celkem", "100,49 Kč"]);
  await c.page.unroute("**/api/sale");
  await c.page.click(".row-del");
});

test("a cashier tab opened before a change shows the newly saved idle text", async () => {
  try {
    await app.post("/api/admin/hardware", { pole_idle_line1: "Dobrý den", pole_idle_line2: "Děkujeme" });
    await waitPoleLines(["Dobrý den", "Děkujeme"]);
    await c.add("10");
    await c.page.click(".row-del");
    await waitPoleLines(["Dobrý den", "Děkujeme"]);
  } finally {
    await app.post("/api/admin/hardware", { pole_idle_line1: "", pole_idle_line2: "" });
  }
});

test("the display API takes a line pair or an idle request and refuses an empty body", async () => {
  const post = (body) => fetch(`${app.url}/api/display`, {
    method: "POST",
    headers: { "Content-Type": "application/json", "X-Requested-With": "pos-ui" },
    body: JSON.stringify(body),
  });
  try {
    await app.post("/api/admin/hardware", { pole_idle_line1: "Klid", pole_idle_line2: "Hotovo" });
    assert.equal((await post({ line1: "Test A", line2: "Test B" })).status, 200);
    await waitPoleLines(["Test A", "Test B"]);
    const empty = (await post({})).status;
    assert.ok(empty >= 400 && empty < 500, `empty body answered ${empty}`);
    assert.equal((await post({ idle: true })).status, 200);
    await waitPoleLines(["Klid", "Hotovo"]);
  } finally {
    await app.post("/api/admin/hardware", { pole_idle_line1: "", pole_idle_line2: "" });
  }
});

test("self-signed matching-CN certificate is rejected in setup and preserves the active signer", async () => {
  const path = require("node:path");
  const selfSignedP12 = path.resolve(__dirname, "..", "testdata", "modern-pbes2.p12");
  const setup = await c.context.newPage();
  await setup.goto(app.url + "/setup#eet");
  await setup.locator("#cert-file").setInputFiles(selfSignedP12);
  await setup.locator("summary", { hasText: "EIČ" }).click();
  await setup.locator("#s-eic").fill("CZ00000019");
  await setup.locator("#cert-pw").fill("aaaa1111");
  const respPromise = setup.waitForResponse(
    (r) => r.url().endsWith("/api/admin/cert") && r.request().method() === "POST"
  );
  await setup.locator("#btn-upload-cert").click();
  const resp = await respPromise;
  assert.equal(resp.status(), 400, "self-signed certificate must be rejected with HTTP 400");
  await setup.waitForFunction(() =>
    document.getElementById("cert-result").textContent.includes("Certifikát nejde použít")
  );
  const st = await app.get("/api/setup/status");
  assert.equal(st.real_cert, false, "self-signed cert must never be reported as real_cert=true");
  assert.equal(st.signer_loaded, true, "previous working Playground signer must be preserved");
  assert.equal(st.cert_trust, "playground");
  assert.equal((await app.post("/api/admin/modeset", { mode: "production", mock_hardware: false })).status, 400);
  await setup.close();
  assert.deepEqual(c.errors, [], "JavaScript errors");
});

test("eight goods groups all fit, each in its own colour", async () => {
  const other = await startApp({ eetUrl: eet.url });
  const oc = await openCashier(other, { viewport: { width: 1280, height: 800 } });
  try {
    const { page } = oc;
    const groups = ["Oblečení", "Boty", "Doplňky", "Hračky", "Potraviny", "Nápoje", "Drogerie", "Ostatní zboží"];
    const all = (await other.get("/api/admin/buttons")).buttons;
    const saved = await other.post("/api/admin/buttons", { buttons: all.slice(0, 10).map((b, i) => ({
      ...b, group: groups[Math.max(0, i - 2)], active: true })) });
    assert.equal(saved.status, 200, saved.error);
    await page.reload();
    await page.waitForSelector("#groups button");
    for (const [width, height] of [[1280, 800], [1366, 768], [1024, 768], [800, 600], [390, 844]]) {
      await page.setViewportSize({ width, height });
      const seen = await page.evaluate(() => {
        const buttons = [...document.querySelectorAll("#groups button")];
        return {
          colours: new Set(buttons.map((b) => getComputedStyle(b).backgroundColor)).size,
          cut: buttons.filter((b) => b.scrollWidth > b.clientWidth + 1).map((b) => b.textContent),
          small: buttons.filter((b) => b.offsetHeight < 44).length,
        };
      });
      assert.deepEqual(seen, { colours: 8, cut: [], small: 0 }, `${width}x${height}`);
    }
    assert.deepEqual(oc.errors, [], "JavaScript errors");
  } finally {
    await oc.browser.close();
    await other.stop();
  }
});

test("tapping a goods group presses in, switches at once and never delays or loses a sale", async () => {
  const other = await startApp({ eetUrl: eet.url });
  const oc = await openCashier(other, { viewport: { width: 1280, height: 800 } });
  try {
    const { page } = oc;
    const names = ["Oblečení", "Boty", "Hračky"];
    const all = (await other.get("/api/admin/buttons")).buttons;
    assert.equal((await other.post("/api/admin/buttons", { buttons: all.slice(0, 30).map((b, i) => ({ ...b, group: names[Math.floor(i / 10)], active: true })) })).status, 200);
    await page.reload();
    await page.waitForSelector("#groups button");
    const tab = (n) => page.locator(`#groups button[data-group="${n}"]`);
    const scale = () => tab("Boty").evaluate((e) => Number(getComputedStyle(e).scale) || 1);
    const box = await tab("Boty").boundingBox();
    await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
    await page.mouse.down();
    await page.waitForTimeout(120);
    assert.ok((await scale()) < 0.97, "pressed in");
    assert.equal(await page.textContent("#groups .on"), "Oblečení", "nothing changes until the finger is lifted");
    await page.mouse.up();
    assert.equal(await page.textContent("#groups .on"), "Boty");
    assert.equal(await tab("Boty").getAttribute("aria-pressed"), "true");
    await page.waitForTimeout(500);
    assert.equal(await scale(), 1, "comes back");

    // The goods of the new group work in the very same moment.
    await page.keyboard.type("45", { delay: 110 });
    await page.evaluate(() => {
      document.querySelector('#groups button[data-group="Hračky"]').click();
      document.querySelector('#grid button[data-pos="21"]').click();
    });
    assert.equal((await oc.cart()).length, 1);

    // Very fast tapping ends on the last group, with its goods only and one of each.
    await page.evaluate(() => { for (let i = 0; i < 60; i++) document.querySelectorAll("#groups button")[i % 3].click(); });
    assert.equal(await page.textContent("#groups .on"), "Hračky");
    assert.deepEqual(await page.$$eval("#grid button", (b) => b.map((x) => Number(x.dataset.pos))), [21, 22, 23, 24, 25, 26, 27, 28, 29, 30]);
    assert.equal(await page.locator("#groups .on").count(), 1);

    // What is seen can be touched: every visible product answers at its own middle, after every switch and sale.
    const deaf = () => page.evaluate(() => {
      const grid = document.getElementById("grid").getBoundingClientRect();
      return [...document.querySelectorAll("#grid button")].filter((b) => {
        const r = b.getBoundingClientRect(), x = r.x + r.width / 2, y = r.y + r.height / 2;
        return y < grid.bottom && y > grid.top && document.elementFromPoint(x, y)?.closest("button") !== b;
      }).length;
    });
    for (let i = 0; i < 90; i++) {
      await page.mouse.click(...(await tab(names[i % 3]).evaluate((e) => { const r = e.getBoundingClientRect(); return [r.x + r.width / 2, r.y + r.height / 2]; })));
      if (i % 5 === 0) await page.waitForTimeout(170);
      assert.equal(await deaf(), 0, `switch ${i}`);
      if (i % 15 === 14) {
        await page.click("#btn-pay");
        await oc.pay("cash");
        // Half a second after a sale taps are ignored on purpose, so a double tap on "Hotovo" sells nothing.
        await page.waitForFunction(() => !document.querySelector(".no-tap"));
        assert.equal(await deaf(), 0, `after sale ${i}`);
        await page.reload();
        await page.waitForSelector("#grid button");
        assert.equal(await deaf(), 0, `after reload ${i}`);
        await oc.add("45", 1);
      }
    }

    // A focused group button keeps its own Enter: it does not open Pay.
    await tab("Boty").click();
    await page.keyboard.press("Enter");
    assert.equal(await oc.visible("pay-modal"), false, "Enter on a focused group must not open Pay");
    assert.equal(await page.textContent("#groups .on"), "Boty");
    // Enter still pays once the focus is off the buttons.
    await page.evaluate(() => document.activeElement?.blur());
    await page.keyboard.press("Enter");
    await oc.shown("pay-modal");
    await page.keyboard.press("Escape");

    // The next group always starts at the top.
    await page.setViewportSize({ width: 800, height: 480 });
    await page.evaluate(() => { document.getElementById("grid").scrollTop = 9999; });
    await tab("Oblečení").click();
    assert.equal(await page.evaluate(() => document.getElementById("grid").scrollTop), 0);
    assert.deepEqual(oc.errors, [], "JavaScript errors");
  } finally {
    await oc.browser.close();
    await other.stop();
  }
});

test("scanned goods waiting for a price are never dropped in silence, and × works from any keyboard", async () => {
  const other = await startApp({ eetUrl: eet.url, scannerMode: "keyboard_wedge" });
  const oc = await openCashier(other, { viewport: { width: 853, height: 533 } });
  try {
    const { page } = oc;
    assert.equal((await other.post("/api/admin/barcodes", { code: "8594001234567", label: "Mýdlo", price_czk: null, button_position: 1, vat_rate: 21 })).status, 200);
    await oc.scan("8594001234567");
    await oc.type("30");
    await page.click('#grid button[data-pos="2"]');
    assert.equal((await oc.cart()).length, 1);
    await page.waitForFunction(() => /NEBYLO přidáno: Mýdlo/.test(document.querySelector(".toast")?.textContent || ""));
    // The scanned goods themselves take the price as before, without a warning.
    await page.waitForTimeout(400);
    await oc.scan("8594001234567");
    await oc.type("30");
    await page.click('#grid button[data-pos="1"]');
    assert.deepEqual((await oc.cart()).at(-1), "Mýdlo");
    // Czech keyboards write × with AltGr, which the browser reports as Ctrl+Alt.
    await oc.type("2");
    await page.evaluate(() => document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "×", ctrlKey: true, altKey: true, bubbles: true, cancelable: true })));
    await oc.type("25");
    await page.click('#grid button[data-pos="3"]');
    assert.equal(await page.evaluate(() => state.cart.at(-1).price_czk), "50,00");
    assert.deepEqual(oc.errors, [], "JavaScript errors");
  } finally {
    await oc.browser.close();
    await other.stop();
  }
});

test("scanner_mode enables počet kusů, scan merge, N×+scan, and row stepper", async () => {
  const other = await startApp({ eetUrl: eet.url, scannerMode: "keyboard_wedge" });
  const oc = await openCashier(other);
  try {
    const { page } = oc;
    assert.equal((await other.post("/api/admin/barcodes", {
      code: "8594009990001",
      label: "Pilsner 0,5l",
      price_czk: "35,00",
      button_position: 1,
      vat_rate: 21,
    })).status, 200);
    assert.equal(await page.textContent("#item-count"), "0 kusů");

    // Repeated scans of the same fixed-price SKU merge onto one row and count pieces.
    await oc.scan("8594009990001");
    await oc.scan("8594009990001");
    assert.deepEqual(await oc.cart(), ["Pilsner 0,5l"]);
    assert.equal(await page.textContent(".row-qty-pill .row-unit-num"), "2");
    assert.equal(await page.textContent(".row-qty-pill .row-unit-pill"), "ks");
    assert.equal(await page.textContent("#item-count"), "2 kusy");
    assert.equal(await page.textContent("#display-line2"), "70,00 Kč");

    // Typing N× then scanning adds N pieces at once.
    await oc.type("3*");
    await oc.scan("8594009990001");
    assert.deepEqual(await oc.cart(), ["Pilsner 0,5l"]);
    assert.equal(await page.textContent(".row-qty-pill .row-unit-num"), "5");
    assert.equal(await page.textContent("#item-count"), "5 kusů");
    assert.equal(await page.textContent("#display-line2"), "175,00 Kč");

    // Tapping the ks pill opens the quantity modal; HID scan while open is blocked; stepping down to 4 prints "4 ks x 35,00".
    await page.click(".row-qty-pill");
    await oc.shown("qty-modal");
    await page.click("#qty-minus");
    assert.equal(await page.inputValue("#qty-value"), "4");
    await oc.scan("8594009990001");
    assert.equal(await page.inputValue("#qty-value"), "4");
    await page.waitForFunction(() => /Zboží NEBYLO přidáno/.test(document.querySelector(".toast")?.textContent || ""));
    await page.click("#qty-apply");
    await page.waitForSelector("#qty-modal", { state: "hidden" });
    assert.equal(await page.textContent(".row-qty-pill .row-unit-num"), "4");
    assert.equal(await page.textContent("#item-count"), "4 kusy");
    assert.equal(await page.textContent("#display-line2"), "140,00 Kč");

    // Typing N× + scanning a price-prompted barcode keeps the scanned SKU selected.
    assert.equal((await other.post("/api/admin/barcodes", {
      code: "8594009990009",
      label: "Tisk bez ceny",
      price_czk: null,
      button_position: 2,
      vat_rate: 12,
    })).status, 200);
    await oc.type("2*");
    await oc.scan("8594009990009");
    await oc.type("30");
    await page.keyboard.press("Enter");
    assert.deepEqual(await oc.cart(), ["Pilsner 0,5l", "Tisk bez ceny (2 × 30 Kč)"]);
    assert.equal(await page.textContent("#item-count"), "6 kusů");
    assert.equal(await page.textContent("#display-line2"), "200,00 Kč");

    await page.click("#btn-pay");
    await oc.shown("pay-modal");
    await page.click("#pay-confirm");
    await oc.finish();
    const receipt = await other.lastText();
    assert.match(receipt, /4 ks\s+21 %.*140,00/);
    assert.match(receipt, /Tisk bez ceny/);
    assert.deepEqual(oc.errors, [], "JavaScript errors");
  } finally {
    await oc.browser.close();
    await other.stop();
  }
});

// A shop of its own, so tests with add-ons, a bank account or held answers never share settings.
async function freshShop(setup, run) {
  const shop = await startApp({ eetUrl: eet.url, scannerMode: "keyboard_wedge" });
  try {
    await setup?.(shop);
    const cashier = await openCashier(shop);
    try {
      await run(cashier, shop);
      assert.deepEqual(cashier.errors, [], "JavaScript errors");
    } finally {
      await cashier.browser.close();
    }
  } finally {
    await shop.stop();
  }
}

async function setDeposit(shop, position) {
  const dep = await shop.post("/api/admin/addons", { name: "Záloha láhev", price_czk: "3", vat_rate: 0, included_in_price: false });
  assert.equal(dep.status, 200);
  const b = (await shop.get("/api/admin/buttons")).buttons.find((x) => x.position === position);
  assert.equal((await shop.post("/api/admin/buttons", { buttons: [{ ...b, recycling_fee_hale: 0, addon_id: dep.addon.id }] })).status, 200);
}

const cartRows = (page) => page.evaluate(() => state.cart.map((r) => ({ addon: !!r.is_addon, qty: r.qty || 1 })));

test("a deposit leaves the cart only with its product, and Undo brings both back", async () => {
  await freshShop((shop) => setDeposit(shop, 2), async (c) => {
    const { page } = c;
    await c.add("25", 2);
    assert.equal(await page.locator("#cart .row.is-addon").count(), 1);
    assert.equal(await page.locator("#cart .row.is-addon .row-del").count(), 0, "a deposit has no ✕ of its own");
    assert.equal(await page.locator("#cart .row.is-addon .row-qty-pill").count(), 0, "a deposit has no quantity of its own");
    await page.locator("#cart .row.is-addon .row-qty-static").click();
    assert.equal(await c.visible("qty-modal"), false, "tapping a deposit's quantity opens nothing");
    assert.deepEqual(await cartRows(page), [{ addon: false, qty: 1 }, { addon: true, qty: 1 }]);

    await page.locator("#cart .row:not(.is-addon) .row-del").click();
    assert.deepEqual(await cartRows(page), []);
    await page.click("#undo-btn");
    assert.deepEqual(await cartRows(page), [{ addon: false, qty: 1 }, { addon: true, qty: 1 }]);
  });
});

test("2 scans + deposit + 1 more = 3 products and 3 deposits (84 Kč), and +/- keeps each deposit in step", async () => {
  const code = "8594001112223";
  await freshShop(async (shop) => {
    await setDeposit(shop, 1);
    const vat = (await shop.get("/api/admin/buttons")).buttons.find((x) => x.position === 1).vat_rate;
    assert.equal((await shop.post("/api/admin/barcodes", { code, label: "Pivo 0,5l", price_czk: "25", button_position: 1, vat_rate: vat })).status, 200);
  }, async (c) => {
    const { page } = c;
    await c.scan(code);
    await c.scan(code);
    assert.deepEqual(await cartRows(page), [{ addon: false, qty: 2 }, { addon: true, qty: 2 }], "the second scan merges, deposit included");

    await c.add("25", 1);
    assert.deepEqual(await cartRows(page), [
      { addon: false, qty: 2 }, { addon: true, qty: 2 },
      { addon: false, qty: 1 }, { addon: true, qty: 1 },
    ]);
    assert.equal(await page.textContent("#item-count"), "3 kusy");
    assert.match(await page.textContent("#pay-bar-total"), /84,00/);

    await page.locator("#cart .row:not(.is-addon) .row-qty-pill").first().click();
    await c.shown("qty-modal");
    await page.click("#qty-plus");
    await page.click("#qty-apply");
    assert.deepEqual(await cartRows(page), [
      { addon: false, qty: 3 }, { addon: true, qty: 3 },
      { addon: false, qty: 1 }, { addon: true, qty: 1 },
    ]);
    assert.match(await page.textContent("#pay-bar-total"), /112,00/);

    await page.locator("#cart .row:not(.is-addon) .row-qty-pill").first().click();
    await c.shown("qty-modal");
    await page.click("#qty-minus");
    await page.click("#qty-minus");
    await page.click("#qty-apply");
    assert.deepEqual(await cartRows(page), [
      { addon: false, qty: 1 }, { addon: true, qty: 1 },
      { addon: false, qty: 1 }, { addon: true, qty: 1 },
    ]);
    assert.match(await page.textContent("#pay-bar-total"), /56,00/);
    assert.equal(await page.textContent("#item-count"), "2 kusy");
  });
});

test("a deposit pair that no longer matches blocks Pay, and a sale when it breaks behind the Pay screen", async () => {
  await freshShop((shop) => setDeposit(shop, 2), async (c) => {
    const { page } = c;
    await c.add("25", 2);
    await page.evaluate(() => { state.cart = state.cart.filter((r) => !r.is_addon); });
    await page.click("#btn-pay");
    await page.waitForFunction(() => /Příplatek nesedí/.test(document.getElementById("toast")?.textContent || ""));
    assert.equal(await c.visible("pay-modal"), false);
  });

  await freshShop((shop) => setDeposit(shop, 2), async (c, shop) => {
    const { page } = c;
    await c.add("25", 2);
    await page.click("#btn-pay");
    await c.shown("pay-modal");
    await page.evaluate(() => { state.cart = state.cart.filter((r) => !r.is_addon); });
    const before = (await shop.receipts()).length;
    await page.click("#pay-confirm");
    await page.waitForFunction(() => /Příplatek nesedí/.test(document.getElementById("toast")?.textContent || ""));
    assert.equal((await shop.receipts()).length, before, "nothing is booked");
  });
});

test("a barcode answer that arrives after Pay opens changes neither the cart nor the sale", async () => {
  await freshShop((shop) => shop.post("/api/admin/barcodes", { code: "8590000000028", label: "Kava", vat_rate: 12, price_czk: "35,40", button_position: 1 }), async (c, shop) => {
    const { page } = c;
    await c.add("10");
    const cartBefore = await c.cart();
    let release;
    const held = new Promise((r) => (release = r));
    await page.route(/\/api\/barcode\//, async (r) => { await held; await r.continue(); });
    await c.scan("8590000000028");
    await page.click("#btn-pay");
    await c.shown("pay-modal");
    assert.equal(await page.textContent("#pay-total"), "10,00 Kč");

    release();
    await page.waitForFunction(() => /Platba probíhá/.test(document.getElementById("toast")?.textContent || ""));
    await page.unroute(/\/api\/barcode\//);
    assert.deepEqual(await c.cart(), cartBefore);
    assert.equal(await page.textContent("#pay-total"), "10,00 Kč");

    assert.match(await c.pay("cash"), /K ÚHRADĚ:\s+10,00/);
    assert.equal((await shop.receipts()).length, 1);
  });
});

test("a sale whose cart changed behind the Pay screen is not booked at the old amount", async () => {
  await freshShop(null, async (c, shop) => {
    const { page } = c;
    await c.add("10");
    await page.click("#btn-pay");
    await c.shown("pay-modal");
    await page.evaluate(() => { state.cart.push({ ...state.cart[0], label: "Pojistka", price_czk: "5,00" }); });
    await page.click("#pay-confirm");
    await page.waitForFunction(() => /Částka se změnila/.test(document.getElementById("toast")?.textContent || ""));
    assert.equal((await shop.receipts()).length, 0);
    assert.equal(await page.textContent("#pay-total"), "15,00 Kč");

    await page.click("#pay-confirm");
    assert.match(await c.finish(), /K ÚHRADĚ:\s+15,00/);
  });
});

const withBankAccount = async (shop) => {
  assert.equal((await shop.post("/api/admin/shop", { bank_account: "19-2000145399/0800" })).status, 200);
};

test("QR confirm stays off until the code picture has loaded", async () => {
  await freshShop(withBankAccount, async (c) => {
    const { page } = c;
    await c.add("35");
    let release;
    const held = new Promise((r) => (release = r));
    await page.route(/\/api\/qr-payment\?/, async (r) => { await held; await r.continue(); });
    await page.click("#btn-pay");
    await c.shown("pay-modal");
    await page.click("#pm-qr");
    await page.waitForFunction(() => state.pendingPay.qrNo);
    assert.equal(await page.isDisabled("#pay-confirm"), true, "no confirm while the picture is pending");
    assert.equal(await page.textContent("#qr-status"), "Načítám QR kód…");

    release();
    await page.waitForFunction(() => !document.getElementById("pay-confirm").disabled);
    assert.equal(await page.evaluate(() => document.getElementById("qr-code").naturalWidth > 0), true);
    assert.equal(await c.visible("qr-status"), false);
    await page.unroute(/\/api\/qr-payment\?/);
  });
});

test("a QR code that fails to load says so and retries the same reservation", async () => {
  await freshShop(withBankAccount, async (c) => {
    const { page } = c;
    await c.add("35");
    let broken = true;
    await page.route(/\/api\/qr-payment\?/, (r) => (broken ? r.fulfill({ status: 500, body: "chyba" }) : r.continue()));
    await page.click("#btn-pay");
    await c.shown("pay-modal");
    await page.click("#pm-qr");
    await c.shown("qr-retry");
    assert.equal(await page.isDisabled("#pay-confirm"), true, "no confirm for a code that is not on screen");
    assert.equal(await page.textContent("#qr-status"), "QR kód se nepodařilo načíst");
    const reserved = await page.evaluate(() => state.pendingPay.qrNo);

    broken = false;
    await page.click("#qr-retry");
    await page.waitForFunction(() => !document.getElementById("pay-confirm").disabled);
    assert.equal(await c.visible("qr-retry"), false);
    assert.equal(await page.evaluate(() => state.pendingPay.qrNo), reserved, "the same variable symbol");
    await page.unroute(/\/api\/qr-payment\?/);
  });
});

test("a failed QR picture is fetched again after Card and back to QR for the same total", async () => {
  await freshShop(withBankAccount, async (c) => {
    const { page } = c;
    await c.add("35");
    let broken = true;
    let requests = 0;
    await page.route(/\/api\/qr-payment\?/, (r) => {
      requests++;
      return broken ? r.fulfill({ status: 503, body: "" }) : r.continue();
    });
    await page.click("#btn-pay");
    await c.shown("pay-modal");
    await page.click("#pm-qr");
    await c.shown("qr-retry");
    assert.equal(requests, 1);
    assert.equal(await page.isDisabled("#pay-confirm"), true);

    broken = false;
    await page.click("#pm-card");
    await page.click("#pm-qr");
    for (let i = 0; i < 100 && requests < 2; i++) await sleep(50);
    assert.equal(requests, 2, "the picture was asked for again");
    await page.waitForFunction(() => !document.getElementById("pay-confirm").disabled);
    assert.equal(await page.evaluate(() => document.getElementById("qr-code").naturalWidth > 0), true);
    assert.equal(await c.visible("qr-retry"), false);
    await page.unroute(/\/api\/qr-payment\?/);
  });
});

// Barcodes for the quantity-race tests: two priced goods, one sold without a price.
const RACE_A = { code: "8594003412101", label: "Pivo A", price: "25" };
const RACE_B = { code: "8594003412102", label: "Kofola B", price: "10" };
const RACE_U = { code: "8594003412103", label: "Tisk bez ceny", price: null };

async function raceShop(run) {
  const eetOk = await fakeEet();
  const shop = await startApp({ eetUrl: eetOk.url, scannerMode: "keyboard_wedge" });
  try {
    const vat = (await shop.get("/api/admin/buttons")).buttons.find((x) => x.position === 1).vat_rate;
    for (const item of [RACE_A, RACE_B, RACE_U]) {
      const res = await shop.post("/api/admin/barcodes", { code: item.code, label: item.label, price_czk: item.price, vat_rate: vat, button_position: 1 });
      assert.equal(res.status, 200);
    }
    const cashier = await openCashier(shop);
    try {
      await run(cashier, shop, eetOk);
      assert.deepEqual(cashier.errors, [], "JavaScript errors");
    } finally {
      await cashier.browser.close();
    }
  } finally {
    await shop.stop();
    await eetOk.stop();
  }
}

// The browser holds the lookup of one barcode until release(), so its answer comes back late.
async function holdLookup(page, code) {
  let arrive;
  let release;
  const arrived = new Promise((r) => (arrive = r));
  const held = new Promise((r) => (release = r));
  await page.route(`**/api/barcode/${code}`, async (route) => {
    arrive();
    await held;
    await route.continue();
  });
  return { arrived, release };
}

const cartQty = (page) => page.evaluate(() => Object.fromEntries(state.cart.map((r) => [r.barcode, r.qty || 1])));
const cartHas = (page, code) => page.waitForFunction((c) => state.cart.some((r) => r.barcode === c), code);
const toastHas = (page, text) => page.waitForFunction((t) => (document.getElementById("toast")?.textContent || "").includes(t), text);

// Types the code like a scanner but does not wait for its lookup, so the test decides when the answer arrives.
async function scanNow(page, code) {
  await page.keyboard.type(code, { delay: 0 });
  await page.keyboard.press("Enter");
}

async function bookCardAndCheck(c, shop, eetOk) {
  const { page } = c;
  await page.click("#btn-pay");
  await c.shown("pay-modal");
  await page.click("#pm-card");
  assert.equal(await page.textContent("#pay-total"), "85,00 Kč");
  await page.click("#pay-confirm");
  assert.match(await c.finish(), /85,00/);
  assert.equal((await shop.receipts())[0].total_hale, 8500);
  for (let i = 0; i < 50 && !eetOk.messages.length; i++) await sleep(100);
  assert.deepEqual(eetOk.messages.map((m) => m.amount), ["85.00"]);
}

async function overlappingScans(c, shop, eetOk, { inOrder }) {
  const { page } = c;
  const slowA = await holdLookup(page, RACE_A.code);
  try {
    await c.type("3*");
    assert.match(await page.textContent("#price-display"), /3\s*×/);
    await scanNow(page, RACE_A.code);
    await slowA.arrived;
    if (inOrder) {
      slowA.release();
      await cartHas(page, RACE_A.code);
      await c.scan(RACE_B.code);
    } else {
      await c.scan(RACE_B.code);
      slowA.release();
      await cartHas(page, RACE_A.code);
    }
  } finally {
    slowA.release();
  }
  assert.deepEqual(await cartQty(page), { [RACE_A.code]: 3, [RACE_B.code]: 1 });
  await bookCardAndCheck(c, shop, eetOk);
}

test("P1: 3× typed before two overlapping scans stays with the first scan when its answer comes back last", async () => {
  await raceShop((c, shop, eetOk) => overlappingScans(c, shop, eetOk, { inOrder: false }));
});

test("P1: 3× typed before two overlapping scans books 85 Kč when the answers come back in order", async () => {
  await raceShop((c, shop, eetOk) => overlappingScans(c, shop, eetOk, { inOrder: true }));
});

test("P1: a failed lookup (network error) does not pass its 3× on to the next scan", async () => {
  await raceShop(async (c) => {
    const { page } = c;
    await c.type("3*");
    await page.route(`**/api/barcode/${RACE_A.code}`, (route) => route.abort());
    await c.scan(RACE_A.code);
    await toastHas(page, "Zboží se nenačetlo");
    await page.unroute(`**/api/barcode/${RACE_A.code}`);
    await c.scan(RACE_B.code);
    assert.deepEqual(await cartQty(page), { [RACE_B.code]: 1 });
  });
});

test("P1: a lookup answered with an HTTP error does not open the register dialog or pass on its 3×", async () => {
  await raceShop(async (c) => {
    const { page } = c;
    await c.type("3*");
    await page.route(`**/api/barcode/${RACE_A.code}`, (route) => route.fulfill({ status: 500, json: { error: "boom" } }));
    await c.scan(RACE_A.code);
    await toastHas(page, "Zboží se nenačetlo");
    assert.equal(await c.visible("barcode-modal"), false);
    await page.unroute(`**/api/barcode/${RACE_A.code}`);
    await c.scan(RACE_B.code);
    assert.deepEqual(await cartQty(page), { [RACE_B.code]: 1 });
  });
});

test("P1: an unknown barcode cancelled from its dialog does not pass its 3× on to the next scan", async () => {
  await raceShop(async (c) => {
    const { page } = c;
    await c.type("3*");
    await c.scan("8594003499999");
    await c.shown("barcode-modal");
    await page.click("#bc-cancel");
    await page.waitForSelector("#barcode-modal", { state: "hidden" });
    await c.scan(RACE_B.code);
    assert.deepEqual(await cartQty(page), { [RACE_B.code]: 1 });
  });
});

test("P1: an unknown barcode saved with 3× is added three times, and the next scan is one piece", async () => {
  await raceShop(async (c) => {
    const { page } = c;
    const code = "8594003499998";
    await c.type("3*");
    await c.scan(code);
    await c.shown("barcode-modal");
    await page.fill("#bc-label", "Novinka");
    await page.fill("#bc-price", "5");
    const button = await page.$eval("#bc-button", (s) => [...s.options].find((o) => o.value)?.value);
    await page.selectOption("#bc-button", button);
    await page.click("#bc-save-add");
    await page.waitForSelector("#barcode-modal", { state: "hidden" });
    await c.scan(RACE_B.code);
    assert.deepEqual(await cartQty(page), { [code]: 3, [RACE_B.code]: 1 });
  });
});

test("P1: a lookup still in flight when Pay opens and is cancelled is dropped, and the next scan is one piece", async () => {
  await raceShop(async (c) => {
    const { page } = c;
    await c.scan(RACE_B.code);
    await c.type("3*");
    const slowA = await holdLookup(page, RACE_A.code);
    try {
      await scanNow(page, RACE_A.code);
      await slowA.arrived;
      await page.click("#btn-pay");
      await c.shown("pay-modal");
      await page.click("#pay-cancel");
      await page.waitForSelector("#pay-modal", { state: "hidden" });
    } finally {
      slowA.release();
    }
    await toastHas(page, "NEBYLO přidáno");
    assert.deepEqual(await cartQty(page), { [RACE_B.code]: 1 });
    await c.scan(RACE_B.code);
    assert.deepEqual(await cartQty(page), { [RACE_B.code]: 2 });
  });
});

test("P1: a scan refused while Pay is open leaves the next 2× scan at two pieces", async () => {
  await raceShop(async (c) => {
    const { page } = c;
    await c.scan(RACE_B.code);
    await page.click("#btn-pay");
    await c.shown("pay-modal");
    await c.scan(RACE_A.code);
    await toastHas(page, "NEBYLO přidáno");
    await page.click("#pay-cancel");
    await page.waitForSelector("#pay-modal", { state: "hidden" });
    await c.type("2*");
    await c.scan(RACE_A.code);
    assert.deepEqual(await cartQty(page), { [RACE_B.code]: 1, [RACE_A.code]: 2 });
  });
});

test("P1: 3× typed before an unpriced scan is the quantity of the price typed next, and the scan after it is one piece", async () => {
  await raceShop(async (c) => {
    const { page } = c;
    await c.type("3*");
    await c.scan(RACE_U.code);
    assert.match(await page.textContent("#price-display"), /^3\s*×$/);
    await c.type("25");
    await page.keyboard.press("Enter");
    await c.scan(RACE_B.code);
    assert.deepEqual(await cartQty(page), { [RACE_U.code]: 3, [RACE_B.code]: 1 });
  });
});

test("P1: a plain price typed before an unpriced scan sells that scan at the price at once", async () => {
  await raceShop(async (c) => {
    const { page } = c;
    await c.type("50");
    await c.scan(RACE_U.code);
    assert.deepEqual(await cartQty(page), { [RACE_U.code]: 1 });
    assert.equal(await page.textContent("#price-display"), "0,00");
    assert.match(await page.textContent("#pay-bar-total"), /50,00/);
  });
});

test("an add-on changed in the settings during an order: the message says what to do, and it works", async () => {
  const own = await startApp({ scannerMode: "none" });
  const d = await openCashier(own);
  try {
    const { page } = d;
    const addon = (b) => own.post("/api/admin/addons", { vat_rate: 0, ...b });
    const link = (id) => own.get("/api/admin/buttons").then(({ buttons }) => own.post("/api/admin/buttons", { buttons: [{ ...buttons[0], addon_id: id }] }));
    const first = (await addon({ name: "Záloha láhev", price_czk: "3" })).addon;
    await link(first.id);
    await page.reload();
    await page.waitForSelector("#grid button");
    await page.waitForFunction(() => state.config);
    const changes = [
      [() => addon({ id: first.id, name: "Záloha láhev", price_czk: "4" }), 2900],
      [() => fetch(`${own.url}/api/admin/addons/${first.id}`, { method: "DELETE", headers: { "X-Requested-With": "pos-ui" } }), 2500],
      [async () => link((await addon({ name: "Nová záloha", price_czk: "5" })).addon.id), 3000],
    ];
    for (const [change, total] of changes) {
      await d.add("25");
      await change();
      const before = (await own.receipts()).length;
      await page.click("#btn-pay");
      await page.waitForSelector("#pay-confirm:not(.no-tap)");
      await page.click("#pay-confirm");
      await page.waitForFunction(() => /Odeberte zboží křížkem a přidejte ho znovu/.test(document.getElementById("toast").textContent));
      assert.equal((await own.receipts()).length, before, "nothing was sold");
      await page.waitForFunction(() => !saleInFlight);
      if (await d.visible("pay-modal")) await page.click("#pay-cancel");
      await page.click(".row-del");
      assert.deepEqual(await d.cart(), []);
      await d.add("25");
      assert.equal(await page.evaluate(() => cartTotalHale()), total);
      await page.click("#btn-pay");
      await d.pay("card");
      assert.equal((await own.receipts())[0].total_hale ?? total, total);
      await page.evaluate(() => { document.getElementById("toast").textContent = ""; });
    }

    // The list of add-ons does not load: saving another change keeps the add-on.
    const linked = (await own.get("/api/admin/buttons")).buttons[0].addon_id;
    assert.ok(linked);
    await page.route("**/api/admin/addons", (r) => r.fulfill({ status: 500, json: { error: "x" } }));
    await page.goto(own.url + "/admin#zbozi");
    await page.click('#goods-list button[data-pos="1"]');
    await page.fill("#g-label", "Nový název");
    await page.click("#g-save");
    await page.waitForFunction(() => /Uloženo/.test(document.getElementById("goods-result").textContent));
    const saved = (await own.get("/api/admin/buttons")).buttons[0];
    assert.deepEqual([saved.label, saved.addon_id], ["Nový název", linked]);
    assert.deepEqual(d.errors, []);
  } finally {
    await d.browser.close();
    await own.stop();
  }
});

test("a storno keeps the VAT status of the receipt it corrects, whatever the shop is today", async () => {
  const own = await startApp({ scannerMode: "none" });
  const d = await openCashier(own);
  try {
    const shop = async (dic) => assert.equal((await own.post("/api/admin/shop", { name: "Obchod", address: "Hlavní 1, 110 00 Praha", ico: "12345679", dic })).status, 200);
    const sell = async () => { await d.add("121"); await d.page.click("#btn-pay"); await d.pay("cash"); return (await own.receipts())[0].receipt_no; };
    const storno = async (no) => { await d.pickStorno(no); await d.confirmStorno(); return own.lastText(); };
    await shop("CZ12345679");
    const asPayer = await sell();
    await shop("");
    const asNonPayer = await sell();
    const late = await storno(asPayer);
    assert.match(late, /OPRAVNÝ DAŇOVÝ DOKLAD/);
    assert.match(late, /DIČ: CZ12345679/);
    assert.match(late, /REKAPITULACE DPH/);
    await shop("CZ12345679");
    const early = await storno(asNonPayer);
    assert.match(early, /STORNO DOKLADU O PRODEJI/);
    assert.match(early, /Neplátce DPH/);
    assert.doesNotMatch(early, /DAŇOVÝ|REKAPITULACE/);
    assert.match(await own.get(`/api/receipts/${asPayer}`).then((r) => r.text), /DAŇOVÝ DOKLAD/);
    assert.deepEqual(d.errors, []);
  } finally { await d.browser.close(); await own.stop(); }
});

test("labels of goods with an add-on cover neither the name nor the VAT rate, at any screen size", async () => {
  const own = await startApp({ scannerMode: "none" });
  try {
    const { buttons } = await own.get("/api/admin/buttons");
    const ids = [];
    for (const [price_czk, inc] of [["4", true], ["12,50", false]]) {
      ids.push((await own.post("/api/admin/addons", { name: "Recyklační příspěvek", price_czk, vat_rate: 21, included_in_price: inc })).addon.id);
    }
    const names = ["Láhev sirup malinový", "Baterie AA", "Rychlovarná konvice", "Chléb"];
    await own.post("/api/admin/buttons", { buttons: names.map((label, i) => ({ ...buttons[i], label, addon_id: ids[i % 2] })) });
    for (const viewport of [{ width: 1280, height: 800 }, { width: 1024, height: 768 }, { width: 800, height: 600 }]) {
      for (const lang of ["cs", "vi"]) {
        const d = await openCashier(own, { viewport, lang });
        const bad = await d.page.evaluate(() => [...document.querySelectorAll("#grid .sku-tile:has(.sku-addon)")].flatMap((tile) => {
          const text = document.createRange();
          text.selectNodeContents(tile.querySelector(".sku-lbl"));
          const box = (e) => e.getBoundingClientRect(), name = [...text.getClientRects()];
          const hit = (a, b) => a.left < b.right - 1 && b.left < a.right - 1 && a.top < b.bottom - 3 && b.top < a.bottom - 3;
          const addon = box(tile.querySelector(".sku-addon")), vat = box(tile.querySelector(".sku-vat"));
          const out = [];
          if (hit(addon, vat)) out.push("add-on over VAT");
          if (name.some((r) => hit(r, addon) || hit(r, vat))) out.push("label over name");
          if (addon.left < box(tile).left || vat.right > box(tile).right) out.push("label outside");
          return out.map((o) => `${tile.textContent}: ${o}`);
        }));
        assert.deepEqual(bad, [], `${viewport.width} ${lang}`);
        await d.browser.close();
      }
    }
  } finally { await own.stop(); }
});

test("cash payment combines coins and banknotes, lets staff type any amount on keypad or keyboard, and disables Confirm while short", async () => {
  const { page } = c;
  await c.add("520");
  await page.click("#btn-pay");
  await c.shown("pay-modal");
  await page.waitForSelector("#pay-confirm:not(.no-tap)");

  // Default: exact amount is prefilled and Confirm is enabled (green).
  assert.equal(await page.inputValue("#received"), "520,00");
  assert.equal(await page.isDisabled("#pay-confirm"), false);

  // Tapping 500 is below 520: Confirm becomes disabled (grey), then tapping 50 combines to 550 and re-enables Confirm.
  await page.click(".note-500");
  assert.equal(await page.inputValue("#received"), "500,00");
  assert.equal(await page.isDisabled("#pay-confirm"), true);
  assert.equal(await page.textContent("#change-lbl"), "JEŠTĚ CHYBÍ");
  assert.equal(await page.textContent("#change"), "20,00 Kč");

  await page.click(".coin-bi"); // 50 Kč
  assert.equal(await page.inputValue("#received"), "550,00");
  assert.equal(await page.textContent("#received-parts"), "500 + 50");
  assert.equal(await page.isDisabled("#pay-confirm"), false);
  assert.equal(await page.textContent("#change-lbl"), "VRÁTIT");
  assert.equal(await page.textContent("#change"), "30,00 Kč");

  // Clear resets to 0 and disables Confirm; tapping 200 twice + 200 again shows 3×200.
  await page.click("#btn-rcv-clear");
  assert.equal(await page.inputValue("#received"), "0,00");
  assert.equal(await page.isDisabled("#pay-confirm"), true);
  await page.click(".note-200");
  await page.click(".note-200");
  await page.click(".note-200");
  assert.equal(await page.inputValue("#received"), "600,00");
  assert.equal(await page.textContent("#received-parts"), "3×200");
  assert.equal(await page.textContent("#change"), "80,00 Kč");

  // Tapping the received field opens the on-screen number keypad so touchscreens can type any custom amount.
  await page.click("#received");
  assert.equal(await c.visible("cash-keypad"), true);
  assert.equal(await c.visible("cash-denominations"), false);
  for (const k of ["5", "4", "5"]) await page.click(`#cash-keypad button[data-ck="${k}"]`);
  assert.equal(await page.inputValue("#received"), "545");
  assert.equal(await page.isDisabled("#pay-confirm"), false);
  assert.equal(await page.textContent("#change"), "25,00 Kč");
  await page.click('#cash-keypad button[data-ck="back"]');
  assert.equal(await page.inputValue("#received"), "54");
  assert.equal(await page.isDisabled("#pay-confirm"), true);

  // Toggling back to banknotes keeps the typed 54 Kč and lets a 500 banknote add onto it (554 Kč).
  await page.click("#btn-rcv-keypad");
  assert.equal(await c.visible("cash-denominations"), true);
  await page.click(".note-500");
  assert.equal(await page.inputValue("#received"), "554,00");
  assert.equal(await page.isDisabled("#pay-confirm"), false);
  assert.equal(await page.textContent("#change"), "34,00 Kč");

  // Physical keyboard digits also enter a custom amount directly and Enter confirms with the exact change.
  await page.keyboard.type("600", { delay: 110 });
  assert.equal(await page.inputValue("#received"), "600");
  assert.equal(await page.textContent("#change"), "80,00 Kč");
  await page.keyboard.press("Enter");
  await c.shown("sale-done");
  assert.equal(await page.textContent("#done-change-val"), "80,00 Kč");
  await page.waitForSelector("#pay-modal:not(.no-tap)");
  await page.click("#done-ok");
  await page.waitForSelector("#pay-modal", { state: "hidden" });
});
