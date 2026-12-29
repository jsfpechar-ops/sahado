// Enter and Space on every button, on every screen, and a whole sale and refund without a mouse.
const { test, before, after } = require("node:test");
const assert = require("node:assert/strict");
const { startApp, fakeEet, openCashier } = require("./helpers.cjs");

let app, eet, c;
before(async () => {
  eet = await fakeEet("ok");
  app = await startApp({ eetUrl: eet.url, scannerMode: "keyboard_wedge" });
  c = await openCashier(app);
});
after(async () => { await c?.browser.close(); await app?.stop(); await eet?.stop(); });

// Tabs through everything and presses both keys on each button and link. The clicks are
// caught before they do anything, so one walk can cover the whole screen.
async function walk(page, screen, expected = {}) {
  await page.evaluate(() => {
    window.pressed = [];
    window.nameOf = (el) => (el.dataset.walk ||= `${el.id || el.className || el.tagName} "${el.textContent.trim().slice(0, 20)}" #${(window.walkNo = (window.walkNo || 0) + 1)}`);
    window.catcher = (e) => {
      const el = e.target.closest("button, a, summary");
      window.pressed.push(el ? el.id || window.nameOf(el) : e.target.tagName);
      e.preventDefault();
      e.stopImmediatePropagation();
    };
    window.addEventListener("click", window.catcher, true);
    document.activeElement?.blur();
  });
  const seen = new Set();
  const wrong = [];
  for (let i = 0; i < 250; i++) {
    await page.keyboard.press("Tab");
    const at = await page.evaluate(() => {
      const el = document.activeElement;
      if (!el || el === document.body) return null;
      return { key: window.nameOf(el), id: el.id, button: el.matches("button, a, summary") };
    });
    if (!at) { if (seen.size) break; continue; }
    if (seen.has(at.key)) break;
    seen.add(at.key);
    if (!at.button) continue;
    for (const key of ["Enter", " "]) {
      await page.evaluate(() => (window.pressed = []));
      await page.keyboard.press(key);
      const got = await page.evaluate(() => window.pressed);
      const want = expected[at.id] || at.id || at.key;
      if (got.length !== 1 || got[0] !== want) wrong.push(`${screen}: ${key === " " ? "Space" : key} on ${at.key} pressed ${JSON.stringify(got)}`);
    }
  }
  await page.evaluate(() => window.removeEventListener("click", window.catcher, true));
  assert.deepEqual(wrong, []);
  return [...seen].map((s) => s.split(" ")[0]);
}

const tapsAllowed = (page) => page.waitForFunction(() => !document.querySelector(".no-tap"));

test("Enter and Space press every button reached with Tab: main screen, payment, finished sale", async () => {
  const { page } = c;
  const empty = await walk(page, "main, empty");
  for (const id of ["btn-storno", "btn-drawer", "btn-park"]) assert.ok(empty.includes(id), `${id} was reached`);
  assert.ok(empty.length > 50, `only ${empty.length} controls`);

  await c.add("350");
  assert.ok((await walk(page, "main, goods in the cart")).includes("btn-pay"));

  await page.click("#btn-pay");
  // The method already chosen has nothing to change, so the key confirms the payment.
  const pay = await walk(page, "payment, cash", { "pm-cash": "pay-confirm" });
  for (const id of ["pay-cancel", "pm-card", "btn-exact", "btn-rcv-clear", "pay-confirm"]) assert.ok(pay.includes(id), `${id} was reached`);
  await page.click("#pm-card");
  await walk(page, "payment, card", { "pm-card": "pay-confirm" });
  await page.click("#pay-confirm");
  await c.shown("sale-done");
  await tapsAllowed(page);
  assert.equal(await page.evaluate(() => document.activeElement.id), "done-ok");
  const prints = [];
  page.on("request", (r) => { if (/\/api\/print\//.test(r.url())) prints.push(r.url()); });
  for (const key of ["Enter", " "]) {
    await page.focus("#done-print");
    await page.keyboard.press(key);
    await page.waitForFunction(() => !printInFlight);
    assert.equal(await c.visible("sale-done"), true, "printing does not close the change");
  }
  assert.equal(prints.length, 2, "both keys print");
  await page.focus("#pay-cancel");
  await page.keyboard.press(" ");
  await page.waitForSelector("#pay-modal", { state: "hidden" });
});

test("Enter and Space press every button in every window", async () => {
  const { page } = c;
  await tapsAllowed(page);
  const windows = await page.$$eval('[role="dialog"]', (els) => els.map((e) => e.id).filter((id) => id !== "pay-modal"));
  assert.ok(windows.length >= 8, String(windows));
  for (const id of windows) {
    await page.evaluate((i) => {
      const d = document.getElementById(i);
      for (const b of d.querySelectorAll("button")) { b.dataset.was = b.disabled; b.disabled = false; }
      d.classList.remove("hidden");
    }, id);
    const got = await walk(page, id);
    assert.ok(got.length, id);
    await page.evaluate((i) => {
      const d = document.getElementById(i);
      for (const b of d.querySelectorAll("button")) b.disabled = b.dataset.was === "true";
      d.classList.add("hidden");
    }, id);
  }
});

test("Enter and Space press every button in the settings", async () => {
  const p = await c.context.newPage();
  for (const view of ["", "#nastaveni", "#zbozi", "#tiskarna", "#zalohy", "#technik"]) {
    await p.goto(`${app.url}/admin${view}`);
    await p.reload();
    await p.waitForLoadState("networkidle").catch(() => {});
    assert.ok((await walk(p, `admin${view}`)).length > 2, view);
  }
  await p.close();
});

test("after tapping what the customer gave, Enter and Space confirm and do not count it twice", async () => {
  const { page } = c;
  for (const [tap, key, change] of [[".note-500", "Enter", "150,00 Kč"], [".note-500", " ", "150,00 Kč"], ["#btn-exact", "Enter", "0,00 Kč"], ["#btn-exact", " ", "0,00 Kč"]]) {
    await c.add("350");
    await page.click("#btn-pay");
    await page.click(tap);
    await page.keyboard.press(key);
    await c.shown("sale-done");
    assert.equal(await page.textContent("#done-change-val"), change, `${tap} then ${JSON.stringify(key)}`);
    await tapsAllowed(page);
    await page.keyboard.press(key);
    await page.waitForSelector("#pay-modal", { state: "hidden" });
    await tapsAllowed(page);
  }
});

test("after tapping the keypad or a button, Enter and Space do not press it again", async () => {
  const { page } = c;
  for (const key of ["Enter", " "]) {
    await page.click('.gk-keypad [data-k="5"]');
    await page.keyboard.press(key);
    assert.equal(await page.evaluate(() => state.price), "5");
    await page.click('#grid button[data-pos="1"]');
    assert.equal((await c.cart()).length, 1);
    await page.click("#btn-sound");
    const sound = await page.getAttribute("#btn-sound", "class");
    await page.keyboard.press(key);
    await c.shown("pay-modal");
    assert.equal(await page.getAttribute("#btn-sound", "class"), sound);
    await page.keyboard.press(key);
    await c.shown("sale-done");
    await tapsAllowed(page);
    await page.keyboard.press(key);
    await page.waitForSelector("#pay-modal", { state: "hidden" });
    // One press too many after the sale does nothing at all.
    await page.keyboard.press(key);
    assert.equal(await page.getAttribute("#btn-sound", "class"), sound);
    assert.deepEqual(await page.evaluate(() => openDialogs().map((d) => d.id)), []);
    await tapsAllowed(page);
  }
});

test("a sale with a discount and its refund without a mouse", async () => {
  const { page } = c;
  const tabTo = async (sel) => {
    for (let i = 0; i < 90; i++) {
      if (await page.evaluate((s) => document.activeElement.matches(s), sel)) return;
      await page.keyboard.press("Tab");
    }
    assert.fail(`${sel} not reached`);
  };
  for (const key of ["Enter", " "]) {
    const before = (await app.receipts()).length;
    await c.type("6000");
    await tabTo('#grid button[data-pos="2"]');
    await page.keyboard.press(key);
    await c.shown("modal"); // "really this much?"
    await tabTo("#modal-yes");
    await page.keyboard.press(key);
    assert.equal((await c.cart()).length, 1);
    await tabTo(".row-disc");
    await page.keyboard.press(key);
    await c.shown("discount-modal");
    await tabTo('.disc-preset[data-pct="50"]');
    await page.keyboard.press(key);
    await page.keyboard.press(key); // focus has moved to "Použít slevu"
    await page.waitForSelector("#discount-modal", { state: "hidden" });
    await tabTo("#btn-pay");
    await page.keyboard.press(key);
    await c.shown("pay-modal");
    await tabTo(".note-5000");
    await page.keyboard.press(key);
    assert.equal(await page.textContent("#change"), "2000,00 Kč");
    await tabTo("#pay-confirm");
    await page.keyboard.press(key);
    await c.shown("sale-done");
    await tapsAllowed(page);
    await page.keyboard.press(key);
    await page.waitForSelector("#pay-modal", { state: "hidden" });
    await tapsAllowed(page);
    assert.equal((await app.receipts()).length, before + 1);

    await tabTo("#btn-storno");
    await page.keyboard.press(key);
    await c.shown("storno-modal");
    await tabTo("#storno-input");
    await c.type(String((await app.receipts())[0].receipt_no));
    await page.keyboard.press("Enter");
    await c.shown("storno-preview");
    await page.waitForFunction(() => !document.getElementById("storno-confirm").disabled);
    await tabTo("#storno-confirm");
    await page.keyboard.press(key);
    await page.waitForSelector("#storno-modal", { state: "hidden" });
    await c.shown("refund-modal");
    await page.keyboard.press(key);
    await page.waitForSelector("#refund-modal", { state: "hidden" });
    assert.equal((await app.receipts()).length, before + 2);
  }
  assert.deepEqual(c.errors, [], "JavaScript errors");
});