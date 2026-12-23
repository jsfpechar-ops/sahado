// Going back to a backup on this PC: no internet, no password.
const test = require("node:test");
const assert = require("node:assert");
const { startApp, openCashier } = require("./helpers.cjs");

async function sell(c) {
  await c.page.click('[data-k="5"]');
  await c.page.click("#grid button >> nth=0");
  await c.page.click("#btn-pay");
  await c.page.click("#btn-exact");
  await c.page.click("#pay-confirm");
  await c.shown("done-modal");
}

test("restore a local backup, then undo it", async (t) => {
  const app = await startApp();
  t.after(() => app.stop());
  const c = await openCashier(app);
  t.after(() => c.browser.close());
  const { page } = c;
  page.on("dialog", (d) => d.accept());

  await sell(c);
  await page.click("#done-modal button >> nth=-1");
  assert.strictEqual((await app.post("/api/admin/backup-now")).status, 200);
  await sell(c);
  assert.strictEqual((await app.receipts()).length, 2);

  await page.goto(app.url + "/admin#zalohy");
  await page.click("#backup-tech > summary");
  await page.click("#local-restore > summary");
  await page.click(".local-pick >> nth=0");
  await page.waitForSelector("#local-box:not(.hidden)");
  assert.match(await page.textContent("#local-text"), /Zmizí účtenek: 1/);
  if (process.env.SHOT) await page.screenshot({ path: process.env.SHOT, fullPage: true });

  // Nothing happens without the tick.
  await page.click("#btn-local-restore");
  assert.strictEqual((await app.receipts()).length, 2);
  await page.check("#local-allow-loss");
  await page.click("#btn-local-restore");
  await page.waitForSelector("#local-result:has-text('Hotovo')");
  assert.strictEqual((await app.receipts()).length, 1);

  // The state from before is in the list and can be brought back.
  await page.click(".local-pick:has-text('před posledním')");
  await page.waitForSelector("#local-box:not(.hidden)");
  await page.click("#btn-local-restore");
  await page.waitForSelector("#local-result:has-text('Hotovo')");
  assert.strictEqual((await app.receipts()).length, 2);

  const bad = await app.post("/api/admin/restore-preview", { local: "../config.toml" });
  assert.strictEqual(bad.status, 400);
  assert.deepStrictEqual(c.errors, []);
});
