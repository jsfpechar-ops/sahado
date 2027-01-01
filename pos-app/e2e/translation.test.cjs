// A screen in Vietnamese must not show a Czech sentence. Messages that only appear when something
// goes wrong are never seen while clicking through, so they are read straight from the code.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { chromium } = require("playwright");
const { startApp } = require("./helpers.cjs");

const SRC = path.join(__dirname, "..", "src");
const STATIC = path.join(SRC, "web", "static");
const CZECH = /[ěščřžýáíéůúťďňĚŠČŘŽÝÁÍÉŮÚŤĎŇ]/;

// Czech on purpose, or never on a screen. Add here only with a reason.
const NOT_ON_SCREEN = [
  /^hardware[\\/]mock\.rs/, /^local_trust\.rs/, /^hardware[\\/](winspool\.rs \| přístup|worker\.rs \| účtenky)$/, // tests, developers, word pieces
  /^web[\\/]mod\.rs \| (starý formát|V příloze|POS měsíční|POS testovací|Toto je testovací e-mail|POS TEST)/, // mail to the accountant, test ticket
  /^web[\\/]mod\.rs \| (ruční restart|návrat k předchozí)/, // written to the log only
  /^app\.js \| (Stornovat a vrátit 5 5|Vraťte zákazníkovi 55\.)$/, // built with the amount: language.test.cjs plays these
];

function sentences() {
  const found = new Map();
  const add = (s, file) => { s = s.replace(/\s+/g, " ").trim(); if (s.length > 1 && !found.has(s)) found.set(s, file); };
  const strip = (code) => code.replace(/\/\*[\s\S]*?\*\//g, "").replace(/^\s*\/\/.*$/gm, "").replace(/([;{}),])\s*\/\/[^"'`\n]*$/gm, "$1");
  const fromJs = (code, file) => {
    for (const m of strip(code).matchAll(/"((?:\\.|[^"\\\n])*)"|'((?:\\.|[^'\\\n])*)'|`((?:\\.|[^`\\])*)`/g)) {
      const s = (m[1] ?? m[2] ?? m[3] ?? "").replace(/\$\{[^{}]*(\{[^{}]*\})?[^{}]*\}/g, "5").replace(/\\n/g, " ").replace(/\\(["'`])/g, "$1");
      if (/[<>=]|^[#./]|^[a-z_\-]+$/.test(s)) continue;
      if (CZECH.test(s) || /^[A-Z][a-z]+( [a-z]+)+/.test(s)) add(s, file);
    }
  };
  for (const name of fs.readdirSync(STATIC)) {
    const text = () => fs.readFileSync(path.join(STATIC, name), "utf8");
    if (name.endsWith(".js") && !name.startsWith("i18n")) fromJs(text(), name);
    if (name.endsWith(".html")) for (const m of text().matchAll(/<script>([\s\S]*?)<\/script>/g)) fromJs(m[1], name);
  }
  for (const entry of fs.readdirSync(SRC, { recursive: true })) {
    // Receipts and mail to the accountant are always Czech.
    if (!entry.endsWith(".rs") || /receipt\.rs|upgrade_tests|mailer|cloud\.rs/.test(entry)) continue;
    const code = fs.readFileSync(path.join(SRC, entry), "utf8").split(/\r?\n#\[cfg\(test\)\]\s*\nmod /)[0]
      .split("\n").filter((l) => !/tracing::|^\s*\/\/|assert|\.expect\(/.test(l)).join("\n");
    for (const m of code.matchAll(/"((?:\\.|[^"\\])*)"/g)) {
      const s = m[1].replace(/\\\r?\n\s*/g, "").replace(/\{[^{}]*\}/g, "5").replace(/\\"/g, '"').replace(/\\n/g, " ");
      if (CZECH.test(s) && !/[<>=]|SELECT |INSERT /.test(s)) add(s, entry.replace(/\\/g, "/"));
    }
  }
  return found;
}

test("every message in the code has a Vietnamese text", async (t) => {
  const app = await startApp();
  const browser = await chromium.launch();
  t.after(async () => { await browser.close(); await app.stop(); });
  const page = await browser.newPage();
  await page.goto(app.url + "/admin#nastaveni");
  await page.waitForLoadState("networkidle").catch(() => {});
  const found = sentences();
  assert.ok(found.size > 600, `only ${found.size} messages were found`);
  // A word is fine if some Vietnamese text uses it; anything else is left over from Czech.
  const left = await page.evaluate(async (list) => {
    const words = (s) => s.toLowerCase().match(/\p{L}{2,}/gu) || [];
    const vi = new Set(Object.values(window.POS_VI).flatMap(words));
    for (const w of "kč eet qr dph ičo dič vat pin usb com csv ip pos ok ico dic exe ks".split(" ")) vi.add(w);
    const out = [];
    for (const s of list) {
      const el = document.createElement("div");
      el.textContent = s;
      document.body.append(el);
      await new Promise((r) => setTimeout(r, 0));
      if (words(el.textContent).some((w) => !vi.has(w))) out.push(s);
      el.remove();
    }
    return out;
  }, [...found.keys()]);
  const missing = left.map((s) => `${found.get(s)} | ${s}`).filter((line) => !NOT_ON_SCREEN.some((re) => re.test(line)));
  assert.deepEqual(missing, [], "add these to i18n-vi.js");
});
