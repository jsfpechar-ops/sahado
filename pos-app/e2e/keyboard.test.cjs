// The sale at the counter: tap the price, tap the goods, then Enter or Space to pay and confirm.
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

const tapsAllowed = (page) => page.waitForFunction(() => !document.querySelector(".no-tap"));

for (const [name, key] of [["Enter", "Enter"], ["Space", " "]]) {
  test(`price, goods, ${name} to pay, ${name} to confirm`, async () => {
    const { page } = c;
    // [what the customer gave, change]
    for (const [tap, change] of [[null, "0,00 Kč"], [".note-500", "150,00 Kč"], ["#btn-exact", "0,00 Kč"]]) {
      const before = (await app.receipts()).length;
      const sent = eet.messages.length;
      for (const k of ["3", "5", "0"]) await page.click(`.gk-keypad [data-k="${k}"]`);
      // Too early: the price has no goods yet. The key must not type the last digit again.
      await page.keyboard.press(key);
      assert.equal(await page.evaluate(() => state.price), "350");
      await page.click('#grid button[data-pos="1"]');
      assert.equal((await c.cart()).length, 1);

      await page.keyboard.press(key);
      await c.shown("pay-modal");
      if (tap) await page.click(tap);
      await page.keyboard.press(key);
      await c.shown("sale-done");
      assert.equal(await page.textContent("#done-change-val"), change, `after ${tap}`);
      assert.equal((await app.receipts()).length, before + 1);
      for (let i = 0; i < 50 && eet.messages.length === sent; i++) await page.waitForTimeout(100);
      assert.deepEqual(eet.messages.slice(sent).map((m) => m.amount), ["350.00"], "sent to EET once");

      await tapsAllowed(page);
      await page.keyboard.press(key);
      await page.waitForSelector("#pay-modal", { state: "hidden" });
      await tapsAllowed(page);
    }
  });

  test(`${name} after the sale does not press the button used before it`, async () => {
    const { page } = c;
    await c.add("20");
    await page.click("#btn-sound");
    // A focused button now keeps its own Enter and Space, so the focus leaves it before paying.
    await page.evaluate(() => document.activeElement?.blur());
    const sound = await page.getAttribute("#btn-sound", "class");
    for (const shown of ["pay-modal", "sale-done"]) { await page.keyboard.press(key); await c.shown(shown); }
    await tapsAllowed(page);
    await page.keyboard.press(key);
    await page.waitForSelector("#pay-modal", { state: "hidden" });
    await page.keyboard.press(key);
    assert.equal(await page.getAttribute("#btn-sound", "class"), sound);
    await tapsAllowed(page);
    assert.deepEqual(c.errors, [], "JavaScript errors");
  });
}

test("a focused discount % button keeps Enter and Space: its own dialog opens, Pay does not", async () => {
  const { page } = c;
  await c.add("200");
  for (const key of ["Enter", " "]) {
    await page.focus("#cart .row-disc");
    await page.keyboard.press(key);
    await c.shown("discount-modal");
    assert.equal(await c.visible("pay-modal"), false, `${key} must not open Pay`);
    await page.keyboard.press("Escape");
    await page.waitForSelector("#discount-modal", { state: "hidden" });
  }
  await page.click("#btn-clear-cart");
  await page.click("#modal-yes");
});

test("a focused Storno button keeps Enter: Storno opens, Pay does not", async () => {
  const { page } = c;
  await c.add("50");
  await page.focus("#btn-storno");
  await page.keyboard.press("Enter");
  await c.shown("storno-modal");
  assert.equal(await c.visible("pay-modal"), false, "Enter must not open Pay");
  await page.click("#storno-cancel");
  await page.waitForSelector("#storno-modal", { state: "hidden" });
  await page.click("#btn-clear-cart");
  await page.click("#modal-yes");
});

test("with nothing focused, Space on a filled cart still opens Pay", async () => {
  const { page } = c;
  await c.add("30");
  await page.evaluate(() => document.activeElement?.blur());
  await page.keyboard.press(" ");
  await c.shown("pay-modal");
  assert.equal(await page.textContent("#pay-total"), "30,00 Kč");
  await page.keyboard.press("Escape");
  await page.waitForSelector("#pay-modal", { state: "hidden" });
  await page.click("#btn-clear-cart");
  await page.click("#modal-yes");
});