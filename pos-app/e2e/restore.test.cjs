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
  await c.finish();
}

test("restore a local backup, then undo it", async (t) => {
  const app = await startApp();
  t.after(() => app.stop());
  const c = await openCashier(app);
  t.after(() => c.browser.close());
  const { page } = c;
  page.on("dialog", (d) => d.accept());

  await sell(c);
  assert.strictEqual((await app.post("/api/admin/backup-now")).status, 200);
  await sell(c);
  assert.strictEqual((await app.receipts()).length, 2);

  await page.goto(app.url + "/admin#zalohy");
  await page.click("#backup-tech > summary");
  await page.click("#local-restore > summary");
  await page.click(".local-pick >> nth=0");
  const sheet = page.locator('.sheet[role="dialog"]:visible'), ok = sheet.locator('[data-act="ok"]');
  await sheet.waitFor();
  assert.match(await sheet.textContent(), /Obnovit zálohu .*\d{4}.*\d{1,2}:\d{2}/, "the date of the backup");
  assert.match(await sheet.textContent(), /Účtenek zmizí\s*1/);
  if (process.env.SHOT) await page.screenshot({ path: process.env.SHOT, fullPage: true });

  // Nothing happens without the tick, or when the answer is no.
  assert.strictEqual(await ok.isDisabled(), true);
  await sheet.locator('[data-act="cancel"]').click();
  assert.strictEqual((await app.receipts()).length, 2);
  await page.click(".local-pick >> nth=0");
  await page.check("#local-allow-loss");
  await ok.click();
  await page.waitForSelector("#local-result:has-text('Hotovo')");
  assert.strictEqual((await app.receipts()).length, 1);

  // The state from before is in the list and can be brought back.
  await page.click(".local-pick:has-text('před posledním')");
  await sheet.waitFor();
  assert.strictEqual(await page.locator("#local-allow-loss").count(), 0, "no loss, no tick");
  await ok.click();
  await page.waitForSelector("#local-result:has-text('Hotovo')");
  assert.strictEqual((await app.receipts()).length, 2);

  const bad = await app.post("/api/admin/restore-preview", { local: "../config.toml" });
  assert.strictEqual(bad.status, 400);
  assert.deepStrictEqual(c.errors, []);
});

test("cloud backup list and restore preview show server values as text, and restore is red", async (t) => {
  const app = await startApp();
  t.after(() => app.stop());
  const c = await openCashier(app);
  t.after(() => c.browser.close());
  const { page } = c;
  const hostile = '<img src="x" onerror="window.__hit = 1">';
  await page.route("**/api/admin/backups", (r) =>
    r.fulfill({ json: { backups: [{ name: `pos_playground_2026-12-23.db.zip ${hostile}`, size: 1234, uploaded_at: "2026-12-23 10:00" }] } }));
  await page.route("**/api/admin/restore-preview", (r) =>
    r.fulfill({ json: {
      mode: "playground", backup_name: `pos_${hostile}`, restore_token: "t", would_lose_sales: false,
      has_config_snapshot: false,
      snapshot: { sale_count: 3, last_receipt_no: 3, backup_created_at: "2026-12-23T10:00:00+01:00" },
      live: { sale_count: 3, last_receipt_no: 3, last_sale_ts: "2026-12-23T11:00:00+01:00" },
    } }));

  await page.goto(app.url + "/admin#zalohy");
  await page.click("#backup-tech > summary");
  await page.click("#btn-backups");
  await page.waitForSelector("#backups-list:has-text('pos_playground_2026-12-23')");
  await page.click("text=Nový počítač: obnovit data z internetu");
  await page.click("#btn-restore-preview");
  const sheet = page.locator('.sheet[role="dialog"]:visible');
  await sheet.waitFor();

  assert.strictEqual(await page.evaluate(() => document.querySelectorAll("#backups-list img, .sheet[aria-labelledby^=pos-confirm] img").length), 0);
  assert.strictEqual(await page.evaluate(() => window.__hit), undefined);
  assert.ok((await page.textContent("#backups-list")).includes('<img src="x"'));
  assert.strictEqual(
    await page.evaluate(() => getComputedStyle(document.querySelector('.sheet [data-act="ok"]')).backgroundColor),
    "rgb(161, 18, 32)",
  );
  assert.deepStrictEqual(c.errors, []);
});
