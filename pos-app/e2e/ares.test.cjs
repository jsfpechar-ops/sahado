// Deterministic ARES checks, no internet needed. A loopback mock answers in place of the
// public register (POS_ARES_URL), so the company dialog runs the real Rust lookup.
const { test, before, after } = require("node:test");
const assert = require("node:assert/strict");
const http = require("node:http");
const { startApp, openCashier } = require("./helpers.cjs");

const ROUTE = "/ekonomicke-subjekty-v-be/rest/ekonomicke-subjekty/";
const COMPANIES = {
  "27082440": {
    ico: "27082440",
    obchodniJmeno: "Alza.cz a.s.",
    dic: "CZ27082440",
    sidlo: { textovaAdresa: "Jankovcova 1522/53, Holešovice, 17000 Praha 7" },
    seznamRegistraci: { stavZdrojeDph: "AKTIVNI", stavZdrojeSkDph: "NEEXISTUJICI" },
  },
};

async function mockAres() {
  const seen = [];
  const server = http.createServer((req, res) => {
    if (!req.url.startsWith(ROUTE)) {
      res.writeHead(500, { "Content-Type": "text/plain" }).end("unexpected route");
      return;
    }
    const ico = req.url.slice(ROUTE.length);
    seen.push(ico);
    const company = COMPANIES[ico];
    res.writeHead(company ? 200 : 404, { "Content-Type": "application/json; charset=utf-8" });
    res.end(JSON.stringify(company || { kod: "NOT_FOUND", popis: "Subjekt nebyl nalezen" }));
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const { port } = server.address();
  return {
    url: `http://127.0.0.1:${port}${ROUTE.slice(0, -1)}`,
    seen,
    stop: () => new Promise((resolve) => server.close(resolve)),
  };
}

let ares, app, c;
before(async () => {
  ares = await mockAres();
  app = await startApp({ aresUrl: ares.url });
  c = await openCashier(app, { ares: false });
});
after(async () => {
  await c?.browser.close();
  await app?.stop();
  await ares?.stop();
});

async function openCompanyDialog(amount) {
  await c.add(amount);
  await c.page.click("#btn-pay");
  await c.shown("firm-modal");
  await c.page.click("#firm-yes");
}

test("a valid IČO fills in the company and the sale becomes a tax document", async () => {
  await openCompanyDialog("12000");
  await c.page.fill("#buyer-ico", "27082440");
  await c.page.click("#btn-ares");
  await c.page.waitForFunction(() => document.getElementById("buyer-name").value);
  assert.equal(await c.page.inputValue("#buyer-name"), "Alza.cz a.s.");
  assert.equal(await c.page.inputValue("#buyer-dic"), "CZ27082440");
  assert.equal(await c.page.inputValue("#buyer-address"), "Jankovcova 1522/53, Holešovice, 17000 Praha 7");
  assert.deepEqual(ares.seen.at(-1), "27082440");

  await c.page.click("#firm-continue");
  const receipt = await c.pay("card");
  assert.match(receipt, /DAŇOVÝ DOKLAD[\s\S]*Alza\.cz a\.s\./);
  assert.equal(await c.page.inputValue("#buyer-name"), "", "cleared for the next customer");
});

test("an unknown IČO says so in plain Czech and manual entry completes the sale", async () => {
  await openCompanyDialog("12000");
  await c.page.fill("#buyer-ico", "99999999");
  await c.page.click("#btn-ares");
  await c.page.waitForFunction(() => {
    const t = document.getElementById("toast");
    return !t.classList.contains("hidden") && t.textContent.includes("neexistuje");
  });
  const message = await c.page.textContent("#toast");
  assert.equal(message, "Firma s tímto IČO neexistuje. Zkontrolujte číslo.");
  assert.equal(await c.page.inputValue("#buyer-name"), "", "no company is invented");
  assert.deepEqual(ares.seen.at(-1), "99999999");

  await c.page.fill("#buyer-name", "Ruční firma s.r.o.");
  await c.page.fill("#buyer-address", "Testovací 1, 110 00 Praha 1");
  await c.page.click("#firm-continue");
  const receipt = await c.pay("cash");
  assert.match(receipt, /DAŇOVÝ DOKLAD[\s\S]*Ruční firma s\.r\.o\./);
});
