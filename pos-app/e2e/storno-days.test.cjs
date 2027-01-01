// A customer comes back days later: the cashier picks the day and sees every receipt of it.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const path = require("node:path");
const { DatabaseSync } = require("node:sqlite");
const { startApp, openCashier } = require("./helpers.cjs");

// The register's calendar is Prague's.
const dayAgo = (n) => new Date(Date.parse(new Intl.DateTimeFormat("en-CA", { timeZone: "Europe/Prague" }).format(new Date())) - n * 86400000)
  .toISOString().slice(0, 10);
const shown = (day) => day.split("-").reverse().join(".");

test("the storno window offers every day with sales and all receipts of that day", async (t) => {
  const app = await startApp();
  t.after(() => app.stop());
  for (let i = 1; i <= 16; i++) {
    const r = await app.post("/api/sale", { checkout_id: `e2e-days-${i}`, items: [{ position: 1, price_czk: String(100 + i) }], payment_method: "cash" });
    assert.equal(r.status, 200, JSON.stringify(r));
  }
  // Receipt 1 is from five days ago, receipt 2 from yesterday, the other 14 from today.
  const db = new DatabaseSync(path.join(app.dir, "pos_playground.db"));
  db.exec("PRAGMA busy_timeout = 5000"); // the register writes to it too
  const move = db.prepare("UPDATE sales SET ts = ? || substr(ts, 11) WHERE receipt_no = ?");
  move.run(dayAgo(5), 1);
  move.run(dayAgo(1), 2);
  db.close();

  const c = await openCashier(app, { lang: "vi" });
  t.after(() => c.browser.close());
  const { page } = c;
  await page.waitForSelector("#splash", { state: "detached" });
  await page.click("#btn-storno");
  await page.waitForSelector("#storno-recent button");

  const weekday = ["Chủ nhật", "Thứ Hai", "Thứ Ba", "Thứ Tư", "Thứ Năm", "Thứ Sáu", "Thứ Bảy"][new Date(dayAgo(5)).getUTCDay()];
  assert.deepEqual(await page.locator("#storno-day option").allTextContents(),
    [`Hôm nay · ${shown(dayAgo(0))}`, `Hôm qua · ${shown(dayAgo(1))}`, `${weekday} · ${shown(dayAgo(5))}`]);
  assert.equal(await page.locator("#storno-recent button").count(), 14, "the whole day, not only the newest few");
  assert.ok(await page.locator("#storno-recent").evaluate((el) => el.scrollHeight > el.clientHeight), "a long day scrolls");

  await page.selectOption("#storno-day", dayAgo(1));
  await page.waitForFunction(() => document.querySelectorAll("#storno-recent button").length === 1);
  assert.match(await page.innerText("#storno-recent button"), /^số 2 · /);

  await page.selectOption("#storno-day", dayAgo(5));
  await page.waitForFunction(() => /^số 1 /.test(document.querySelector("#storno-recent button")?.innerText));
  await page.click("#storno-recent button");
  await c.shown("storno-preview");
  assert.equal(await page.inputValue("#storno-input"), "1");
  assert.equal(await page.isVisible("#storno-day"), false, "the chosen receipt takes the place of the list");
  assert.deepEqual(c.errors, []);
});
