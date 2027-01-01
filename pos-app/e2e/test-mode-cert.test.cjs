// A shop that switches back to test mode still holds its live certificate. The test server refuses
// that one, so the register signs with the public practice certificate and leaves the live one alone.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const { X509Certificate } = require("node:crypto");
const fs = require("node:fs");
const path = require("node:path");
const { APP, startApp, fakeEet, openCashier, sleep } = require("./helpers.cjs");

const signedBy = (xml) => {
  const token = xml.match(/BinarySecurityToken[^>]*>([^<]+)</)[1];
  return new X509Certificate(Buffer.from(token, "base64")).subject;
};

test("test mode with a live certificate sends under the practice certificate", async (t) => {
  const eet = await fakeEet();
  const app = await startApp({ eetUrl: eet.url, liveCert: true });
  const till = await openCashier(app);
  t.after(async () => { await till.browser.close(); await app.stop(); await eet.stop(); });

  await till.add("35");
  await till.page.click("#btn-pay");
  await till.pay("cash");
  for (let i = 0; !eet.messages.length && i < 50; i++) await sleep(100);

  const sent = eet.messages[0].body;
  assert.match(signedBy(sent), /CN=CZ00000019/);
  assert.match(sent, /eic_popl="CZ00000019"/, "the EIČ matches the certificate that signed");

  // The shop's own certificate and EIČ are still what the register holds.
  assert.equal((await app.get("/api/setup/status")).real_cert, true);
  assert.equal((await app.get("/api/admin/outbox")).cert.eic, "CZ12345678");
  assert.deepEqual(
    fs.readFileSync(path.join(app.dir, "certs", "live.p12")),
    fs.readFileSync(path.join(APP, "testdata", "renewal-old.p12")),
  );

  // And the technician's page says so.
  await till.page.goto(app.url + "/admin#technik");
  await till.page.click("summary:has-text('Odesílání účtenek')");
  await till.page.waitForSelector("#outbox:has-text('se zkušebním certifikátem')");
  assert.deepEqual(till.errors, []);
});
