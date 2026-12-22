// Needs the internet. Sends sales with the PUBLIC test certificate to the tax
// office's TEST server and looks up a company in ARES. Run: npm run test:online
const { test, before, after } = require("node:test");
const assert = require("node:assert/strict");
const { startApp, openCashier, OFFICIAL_TEST_EET } = require("./helpers.cjs");

let app, c;
before(async () => {
  app = await startApp({ eetUrl: OFFICIAL_TEST_EET, eetTimeoutMs: 15000 });
  c = await openCashier(app, { ares: false });
  c.page.setDefaultTimeout(20_000);
});
after(async () => { await c?.browser.close(); await app?.stop(); });

const POK = /POK:\s+[0-9a-f]{8}-/;

test("official EET test server confirms a sale and its storno", async () => {
  await c.add("81,60");
  await c.page.click("#btn-pay");
  const t = await c.pay("cash");
  assert.match(t, /Evidovaná částka: 82,00 Kč/);
  assert.match(t, POK);
  await c.pickStorno(1);
  await c.confirmStorno();
  assert.match(await app.lastText(), /VRÁCENO:\s+-82,00[\s\S]*/);
  assert.match(await app.lastText(), POK);
});

test("ARES fills in the company, and says so when it does not exist", async () => {
  await c.page.check("#toggle-b2b");
  await c.page.fill("#buyer-ico", "27082440");
  await c.page.click("#btn-ares");
  await c.page.waitForFunction(() => document.getElementById("buyer-name").value);
  assert.equal(await c.page.inputValue("#buyer-dic"), "CZ27082440");
  assert.equal((await fetch(app.url + "/api/ares/00000000")).status, 404);
});
