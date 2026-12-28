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

async function waitForPok(timeoutMs = 15000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const text = await app.lastText();
    if (POK.test(text)) return text;
    await new Promise((r) => setTimeout(r, 300));
  }
  return app.lastText();
}

test("official EET test server confirms a sale and its storno", async () => {
  await c.add("81,60");
  await c.page.click("#btn-pay");
  const t = await c.pay("cash");
  assert.match(t, /Evidovaná částka: 82,00 Kč/);
  assert.match(await waitForPok(), POK);
  await c.pickStorno(1);
  await c.confirmStorno();
  const stornoText = await waitForPok();
  assert.match(stornoText, /VRÁCENO:\s+-82,00[\s\S]*/);
  assert.match(stornoText, POK);
});

test("live ARES fills in the company, and says so when it does not exist", async () => {
  await c.add("12000");
  await c.page.click("#btn-pay");
  await c.shown("firm-modal");
  await c.page.click("#firm-yes");
  await c.page.fill("#buyer-ico", "27082440");
  await c.page.click("#btn-ares");
  await c.page.waitForFunction(() => document.getElementById("buyer-name").value);
  assert.equal(await c.page.inputValue("#buyer-name"), "Alza.cz a.s.");
  assert.equal(await c.page.inputValue("#buyer-dic"), "CZ27082440");

  await c.page.fill("#buyer-ico", "99999999");
  await c.page.click("#btn-ares");
  await c.page.waitForFunction(() => document.getElementById("toast").textContent.includes("neexistuje"));
  assert.equal(await c.page.inputValue("#buyer-name"), "");
  assert.equal((await fetch(app.url + "/api/ares/99999999")).status, 404);
});
