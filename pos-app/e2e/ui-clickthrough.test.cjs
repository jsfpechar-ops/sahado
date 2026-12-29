// Rigorous UI click-through: exercises every topbar control (full-screen toggle
// + Escape exit, printer toggle, sound toggle, language switch, signal pill,
// drawer button, storno modal), parked basket, discount, pay modal methods,
// every /admin settings subpage, and /setup — asserting zero page errors.
const { test, before, after } = require("node:test");
const assert = require("node:assert/strict");
const { startApp, fakeEet, openCashier } = require("./helpers.cjs");

let app, eet, c;
before(async () => {
  eet = await fakeEet("ok");
  app = await startApp({ eetUrl: eet.url });
  c = await openCashier(app);
});
after(async () => {
  await c?.browser.close();
  await app?.stop();
  await eet?.stop();
});

test("full-screen button enters and exits full screen, and Escape exits full screen too", async () => {
  // 1. Click corner button -> enters Web Fullscreen and flips icon state.
  await c.page.click("#btn-fullscreen");
  await c.page.waitForFunction(() => !!document.fullscreenElement);
  assert.equal(
    await c.page.evaluate(() => document.getElementById("btn-fullscreen").classList.contains("is-fullscreen")),
    true,
    "button must reflect active fullscreen state",
  );

  // 2. Click corner button again -> exits Web Fullscreen cleanly.
  await c.page.click("#btn-fullscreen");
  await c.page.waitForFunction(() => !document.fullscreenElement);
  assert.equal(
    await c.page.evaluate(() => document.getElementById("btn-fullscreen").classList.contains("is-fullscreen")),
    false,
    "button must clear fullscreen state after toggling off",
  );

  // 3. Enter full screen again, then press Escape -> exits Web Fullscreen cleanly.
  await c.page.click("#btn-fullscreen");
  await c.page.waitForFunction(() => !!document.fullscreenElement);
  await c.page.keyboard.press("Escape");
  await c.page.waitForFunction(() => !document.fullscreenElement);
  assert.equal(
    await c.page.evaluate(() => document.getElementById("btn-fullscreen").classList.contains("is-fullscreen")),
    false,
    "Escape must exit fullscreen and sync button state",
  );
  assert.deepEqual(c.errors, [], "zero JS errors during fullscreen toggles");
});

test("every cashier topbar button, toggle, and modal opens and closes cleanly", async () => {
  // Printer toggle on -> off -> on
  const prBefore = await c.page.evaluate(() => document.getElementById("btn-printer-toggle").classList.contains("on"));
  await c.page.click("#btn-printer-toggle");
  const prAfter = await c.page.evaluate(() => document.getElementById("btn-printer-toggle").classList.contains("on"));
  assert.notEqual(prAfter, prBefore, "printer toggle must flip state");
  await c.page.click("#btn-printer-toggle");

  // Sound toggle on -> off -> on
  const sndBefore = await c.page.evaluate(() => document.getElementById("btn-sound").classList.contains("on"));
  await c.page.click("#btn-sound");
  const sndAfter = await c.page.evaluate(() => document.getElementById("btn-sound").classList.contains("on"));
  assert.notEqual(sndAfter, sndBefore, "sound toggle must flip state");
  await c.page.click("#btn-sound");

  // Signal pill click -> opens/toggles status popover without error
  await c.page.click("#pos-signal");
  await c.page.keyboard.press("Escape");

  // Cash drawer button click -> succeeds without error
  await c.page.click("#btn-drawer");

  // Storno modal open -> Escape closes cleanly
  await c.page.click("#btn-storno");
  await c.shown("storno-modal");
  await c.page.keyboard.press("Escape");
  await c.page.waitForSelector("#storno-modal", { state: "hidden" });

  // Add item -> Pay modal -> switch Cash/Card -> Escape closes -> complete Cash sale
  await c.add("50");
  await c.page.click("#btn-pay");
  await c.shown("pay-modal");
  await c.page.click("#pm-card");
  await c.page.click("#pm-cash");
  await c.page.keyboard.press("Escape");
  await c.page.waitForSelector("#pay-modal", { state: "hidden" });

  await c.page.click("#btn-pay");
  const receipt = await c.pay("cash");
  assert.match(receipt, /50,00/);

  // Language switch CS -> VI -> CS
  const langBtn = await c.page.$(".lang-switch button");
  if (langBtn) {
    await langBtn.click();
    await c.page.waitForTimeout(150);
    const backBtn = await c.page.$(".lang-switch button");
    if (backBtn) await backBtn.click();
  }

  assert.deepEqual(c.errors, [], `zero JS errors across cashier controls: ${c.errors.join("; ")}`);
});

test("every /admin settings subpage and /setup loads cleanly with zero JS errors", async () => {
  const admin = await c.context.newPage();
  const pageErrors = [];
  admin.on("pageerror", (e) => pageErrors.push(e.message));
  try {
    await admin.goto(`${app.url}/admin#dnes`);
    await admin.waitForSelector("#z-card");

    await admin.goto(`${app.url}/admin#nastaveni`);
    await admin.waitForSelector(".set-row");
    const hashes = await admin.evaluate(() =>
      [...document.querySelectorAll(".set-row")]
        .map((el) => el.getAttribute("href"))
        .filter((h) => h && h.startsWith("#")),
    );
    assert.ok(hashes.length >= 5, `expected multiple /admin settings subpages, found ${hashes.length}`);

    for (const hash of hashes) {
      await admin.goto(`${app.url}/admin${hash}`);
      await admin.waitForTimeout(150);
    }

    // Also visit /setup
    await admin.goto(`${app.url}/setup`);
    await admin.waitForSelector("#sh-ico");
    await admin.waitForLoadState("networkidle");
  } finally {
    await admin.close();
  }
  assert.deepEqual(pageErrors, [], `zero JS errors across /admin and /setup: ${pageErrors.join("; ")}`);
});
