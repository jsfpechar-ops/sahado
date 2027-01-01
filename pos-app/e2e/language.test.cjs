// Vietnamese is the default screen language; the flags switch it.
const test = require("node:test");
const assert = require("node:assert");
const { startApp, openCashier } = require("./helpers.cjs");

test("Vietnamese by default, Czech by flag, receipts stay Czech", async (t) => {
  const app = await startApp();
  t.after(() => app.stop());
  const c = await openCashier(app, { lang: "vi" });
  t.after(() => c.browser.close());
  const { page } = c;

  // The loading screen clears automatically as soon as config & goods load (no artificial delay).
  await page.waitForSelector("#splash", { state: "detached" });
  assert.match(await page.textContent("#btn-pay"), /THANH TOÁN/);

  await page.click('.lang-switch [data-lang="cs"]');
  assert.match(await page.textContent("#btn-pay"), /ZAPLATIT/);
  await page.click('.lang-switch [data-lang="vi"]');
  assert.match(await page.textContent("#btn-pay"), /THANH TOÁN/);

  // A sale in Vietnamese: the stored receipt is still Czech.
  await page.click('[data-k="5"]');
  await page.click("#grid button >> nth=0");
  await page.click("#btn-pay");
  await page.click("#btn-exact");
  await page.click("#pay-confirm");
  await c.shown("sale-done");
  assert.match(await app.lastText(), /Celkem/i);
  assert.match(await page.textContent("#pay-title"), /^Hóa đơn số 1/);
  assert.deepStrictEqual(c.errors, []);
});

// The sentence with the amount in it once stayed Czech: the dictionary only knew the words before the amount.
test("handing money back is Vietnamese from the first button to the last line", async (t) => {
  const app = await startApp();
  t.after(() => app.stop());
  const c = await openCashier(app, { lang: "vi" });
  t.after(() => c.browser.close());
  const { page } = c;
  await page.waitForSelector("#splash", { state: "detached" });
  const czech = async (selector) => (await page.locator(selector).allInnerTexts()).join("\n").split("\n").filter((l) => /[ěřůžťďň]/i.test(l));

  for (const [no, method, said] of [[1, "cash", /Trả lại khách 100,00 Kč tiền mặt\./], [3, "card", /Trả lại khách 100,00 Kč vào thẻ\./]]) {
    await c.add("189", 1);
    await page.click("#btn-pay");
    if (await c.visible("firm-modal")) await page.click("#firm-no");
    await c.pay(method);
    await page.click("#btn-storno");
    await page.waitForSelector("#storno-recent button");
    assert.match(await page.innerText("#storno-recent button >> nth=0"), method === "cash" ? /^số 1 · .* · Tiền mặt \(/ : /^số 3 · .* · Thẻ \(/);
    await page.click("#storno-cancel");
    await c.pickStorno(no);
    await page.click("#storno-part summary");
    await page.fill("#storno-items input", "100");
    await page.waitForFunction(() => /100,00/.test(document.getElementById("storno-confirm").textContent));
    await page.waitForSelector("#storno-confirm:enabled");
    assert.deepStrictEqual(await czech("#storno-modal label, #storno-modal summary, #storno-modal h2, #storno-modal .modal-actions"), []);
    await page.click("#storno-confirm");
    await c.shown("refund-modal");
    assert.match(await page.innerText("#refund-modal"), said);
    assert.deepStrictEqual(await czech("#refund-modal"), []);
    assert.deepStrictEqual(await czech("#toast"), []);
    await page.click("#refund-ok");
  }
  assert.deepStrictEqual(c.errors, []);
});
