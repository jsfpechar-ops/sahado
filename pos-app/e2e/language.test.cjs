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
  await c.shown("done-modal");
  assert.match(await app.lastText(), /Celkem/i);
  assert.match(await page.textContent("#done-title"), /^Hóa đơn số 1/);
  assert.deepStrictEqual(c.errors, []);
});
