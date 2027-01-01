// Movement: every button answers the finger, and the highlight slides to the new choice
// without ever getting in the way of the next tap.
const { test, before, after } = require("node:test");
const assert = require("node:assert/strict");
const { startApp, openCashier: open } = require("./helpers.cjs");

let app;
const browsers = [];
const openCashier = async (on) => {
  const c = await open(on);
  browsers.push(c.browser);
  return c;
};
before(async () => {
  app = await startApp({ scannerMode: "keyboard_wedge" });
  const { buttons } = await app.get("/api/admin/buttons");
  const names = ["Oblečení", "Boty", "Domácnost", "Jídlo"];
  const saved = await app.post("/api/admin/buttons", { buttons: buttons.map((b, i) => ({ ...b, group: names[i % 4] })) });
  assert.equal(saved.status, 200, JSON.stringify(saved));
});
after(async () => {
  await Promise.all(browsers.map((b) => b.close()));
  await app?.stop();
});

const SETTLED = 750;
const HOLD = 110; // motion.js: the pressed look stays at least this long after the finger goes down
const settled = (page) =>
  page.waitForFunction(() => !document.querySelector(".slide-hl, .slide-plate, [data-slide], [data-pressed]")).then(() => true, () => false);
const rest = (page) => page.locator(".slide-hl, .slide-plate, [data-slide], [data-pressed]").count();

test("every button, link and switch on every screen changes when it is pressed", async () => {
  const c = await openCashier(app);
  const { page } = c;
  const cdp = await c.context.newCDPSession(page);
  const dead = [], unseen = new Set(), read = new Set();
  const check = async (screen) => {
    // Everything is shown and nothing moves, so also windows and folds are read.
    await page.addStyleTag({ content: "*,*::before,*::after{transition:none!important;animation:none!important}" });
    await page.evaluate(() => {
      document.querySelectorAll("details").forEach((d) => (d.open = true));
      // On the element itself, so a refresh of the page in the background cannot hide it again.
      document.querySelectorAll(".hidden, [hidden]").forEach((e) => e.style.setProperty("display", "block", "important"));
    });
    await cdp.send("DOM.enable");
    await cdp.send("CSS.enable");
    const { root } = await cdp.send("DOM.getDocument", { depth: 0 });
    const { nodeIds } = await cdp.send("DOM.querySelectorAll", { nodeId: root.nodeId,
      selector: "button:not(:disabled), a[href], summary, select:not(:disabled), input[type=checkbox]:not(:disabled), input[type=file]" });
    await Promise.all(nodeIds.map(async (nodeId) => {
      const { object } = await cdp.send("DOM.resolveNode", { nodeId });
      const look = async () => (await cdp.send("Runtime.callFunctionOn", { objectId: object.objectId, returnByValue: true,
        functionDeclaration: "function(){const s=getComputedStyle(this);return [s.scale+s.filter, this.tagName+'#'+this.id+'.'+this.className+' in '+(this.parentElement.id||this.parentElement.className), this.getClientRects().length>0]}" })).result.value;
      const [atRest, name, drawn] = await look();
      if (!drawn) { unseen.add(name); return; } // belongs to another screen: read there
      read.add(name);
      await cdp.send("CSS.forcePseudoState", { nodeId, forcedPseudoClasses: ["active"] });
      const [pressed] = await look();
      if (atRest === pressed) dead.push(`${screen}: ${name}`);
    }));
  };
  await c.add("1000");
  await check("sales");
  for (const path of ["/admin#dnes", "/admin#zbozi", "/admin#eet", "/admin#dph", "/setup#firma"]) {
    await page.goto(app.url + path);
    await page.reload(); // a new #name alone does not load the page again
    await page.waitForLoadState("networkidle").catch(() => {});
    await check(path);
  }
  assert.deepEqual(dead, []);
  assert.deepEqual([...unseen].filter((n) => !read.has(n)), [], "never drawn on any screen, so not checked");
  assert.ok(read.size > 150, `only ${read.size} different buttons were read`);
});

test("even the shortest tap is seen, and scrolling is not a press", async () => {
  const c = await openCashier(app);
  const { page } = c;
  const tile = page.locator("#grid button").first();
  const box = await tile.boundingBox();
  await page.mouse.move(box.x + 20, box.y + 20);
  await page.mouse.down();
  // The shade is there in the same moment, without any delay.
  assert.equal(await tile.evaluate((e) => getComputedStyle(e).filter), "brightness(0.9)");
  await page.mouse.up();
  assert.equal(await settled(page), true, "and back");

  // The shortest possible tap: the finger goes down and up within one moment, so no look can be
  // shown by the time it ends. The look must still be there at once, and last at least HOLD from the press.
  const tap = await tile.evaluate((el) => new Promise((done) => {
    const r = el.getBoundingClientRect();
    const at = { bubbles: true, cancelable: true, button: 0, pointerId: 9, pointerType: "mouse", isPrimary: true, clientX: r.left + 20, clientY: r.top + 20 };
    const downAt = performance.now();
    el.dispatchEvent(new PointerEvent("pointerdown", at));
    el.dispatchEvent(new PointerEvent("pointerup", at));
    const seen = el.hasAttribute("data-pressed");
    new MutationObserver((_, mo) => {
      if (el.hasAttribute("data-pressed")) return;
      mo.disconnect();
      done({ seen, heldMs: performance.now() - downAt });
    }).observe(el, { attributes: true, attributeFilter: ["data-pressed"] });
  }));
  assert.equal(tap.seen, true, "the shortest tap is seen");
  assert.ok(tap.heldMs >= HOLD - 5, `the look went after ${tap.heldMs} ms`);

  // A scroll is not a press: the look is taken back the moment the browser takes the finger.
  const scroll = await tile.evaluate((el) => {
    const at = { bubbles: true, cancelable: true, button: 0, pointerId: 10, pointerType: "touch", isPrimary: true };
    el.dispatchEvent(new PointerEvent("pointerdown", at));
    const during = el.hasAttribute("data-pressed");
    el.dispatchEvent(new PointerEvent("pointercancel", at));
    return [during, el.hasAttribute("data-pressed")];
  });
  assert.deepEqual(scroll, [true, false]);
  assert.deepEqual(c.errors, []);
});

// Where the highlight ends must be exactly where the chosen button is. It is measured in the same moment
// the highlight appears, because a slide lasts 460 ms and a round trip to the test can take longer than that.
const landing = (sel) => {
  window.landing = undefined;
  const el = document.querySelector(sel);
  const watch = new MutationObserver(() => {
    const hl = el.querySelector(".slide-hl");
    if (!hl || window.landing !== undefined) return;
    watch.disconnect();
    const on = el.querySelector(".on, .selected:not(.slide-hl)");
    hl.getAnimations().forEach((a) => { a.pause(); a.currentTime = 459.9; });
    // The button itself may still be springing back: its centre does not move.
    const a = hl.getBoundingClientRect(), b = on.getBoundingClientRect();
    const off = Math.max(Math.abs(a.left + a.right - b.left - b.right), Math.abs(a.top + a.bottom - b.top - b.bottom)) / 2;
    const size = Math.abs(hl.offsetWidth - on.offsetWidth);
    hl.getAnimations().forEach((x) => x.play());
    window.landing = off < 1 && size <= 1 ? "ok" : `off by ${off} px, size by ${size} px`;
  });
  watch.observe(el, { childList: true, subtree: true });
};

test("the highlight slides in goods groups, payment, discount, flags and settings", async () => {
  const c = await openCashier(app);
  const { page } = c;
  const slides = async (box, button) => {
    await page.evaluate(landing, box);
    await page.click(button);
    await page.waitForFunction(() => window.landing !== undefined);
    assert.equal(await page.evaluate(() => window.landing), "ok", `${box} -> ${button}`);
    assert.equal(await settled(page), true, `${box}: nothing is left behind`);
  };
  await slides("#groups", "#groups button:nth-child(4)");
  await slides("#groups", "#groups button:nth-child(2)");
  await slides(".lang-switch", ".lang-switch button:not(.on)");
  await slides(".lang-switch", ".lang-switch button:not(.on)");
  await c.add("1000");
  await page.click(".row-disc");
  await slides(".disc-mode", "#disc-mode-pct");
  await page.click("#disc-cancel");
  await page.click("#btn-pay");
  assert.equal(await page.locator(".checkout-methods .slide-hl").count(), 0, "a window opens at rest");
  await slides(".checkout-methods", "#pm-card");
  await slides(".checkout-methods", "#pm-cash");
  await page.goto(app.url + "/admin#firma");
  await page.waitForSelector("#firma-tabs .on");
  await slides("#firma-tabs", "#tab-dph");
  await slides("#firma-tabs", "#tab-company");
  assert.deepEqual(c.errors, []);
});

test("tapping faster than the highlight moves always ends on the last button", async () => {
  const c = await openCashier(app);
  const { page } = c;
  const tabs = await page.locator("#groups button").evaluateAll((l) => l.map((b) => b.getBoundingClientRect()).map((r) => [r.left + r.width / 2, r.top + r.height / 2]));
  for (let i = 0; i < 60; i++) {
    const n = (i * 7 + (i % 3)) % tabs.length;
    await page.mouse.click(...tabs[n]);
    if (i % 5 === 0) await page.waitForTimeout((i * 37) % 200);
    const want = await page.locator(`#groups > button:nth-child(${n + 1})`).textContent();
    assert.equal(await page.evaluate(() => state.group), want);
    assert.ok((await page.locator("#groups .slide-hl").count()) <= 1);
  }
  // The goods take a tap while the highlight is still moving.
  await page.keyboard.type("45", { delay: 110 });
  await page.mouse.click(...tabs[(await page.evaluate(() => [...document.querySelectorAll("#groups > button")].findIndex((b) => !b.classList.contains("on"))))]);
  const label = await page.locator("#grid .sku-lbl").first().textContent();
  await page.locator("#grid button").first().click({ force: true });
  assert.deepEqual(await c.cart(), [label]);
  await page.waitForTimeout(SETTLED);
  assert.equal(await rest(page), 0);
  assert.deepEqual(c.errors, []);
});

test("with movement switched off in Windows nothing slides, but the press is still seen", async () => {
  const c = await openCashier(app);
  const { page } = c;
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.click("#groups button:nth-child(3)");
  assert.equal(await page.locator(".slide-hl").count(), 0);
  const b = await page.locator("#groups button").first().boundingBox();
  await page.mouse.move(b.x + 20, b.y + 20);
  await page.mouse.down();
  const look = await page.locator("#groups button").first().evaluate((e) => [getComputedStyle(e).scale, getComputedStyle(e).filter]);
  assert.deepEqual(look, ["none", "brightness(0.9)"]);
  await page.mouse.up();
});

test("a browser that cannot animate still sells", async () => {
  const c = await openCashier(app);
  const { page } = c;
  await page.evaluate(() => { Element.prototype.animate = () => { throw new Error("no animations here"); }; });
  await page.click("#groups button:nth-child(3)");
  await page.click("#groups button:nth-child(1)");
  assert.equal(await page.locator(".slide-hl, .slide-plate").count(), 0);
  await c.add("1000");
  await page.click("#btn-pay");
  await page.click("#pm-card");
  assert.equal(await page.evaluate(() => getComputedStyle(document.getElementById("pm-card")).backgroundColor), "rgb(22, 101, 52)");
  await page.click("#pm-cash");
  await c.pay("cash");
  assert.deepEqual(c.errors, []);
});

test("a tap on the very edge of a button counts once, and one that ends elsewhere does not", async () => {
  const c = await openCashier(app);
  const { page } = c;
  await page.evaluate(() => {
    window.clicked = [];
    document.addEventListener("click", (e) => { clicked.push(e.target.closest("button, a, label")?.id || e.target.className); }, true);
  });
  // `to`: where the finger leaves, from the left edge of the button.
  const press = async (sel, from, to = from) => {
    const b = await page.locator(sel).boundingBox();
    await page.evaluate(() => { clicked.length = 0; });
    await page.mouse.move(b.x + from, b.y + b.height / 2);
    await page.mouse.down();
    await page.waitForTimeout(90);
    await page.mouse.move(b.x + to, b.y + b.height / 2);
    await page.mouse.up();
    await page.waitForTimeout(500);
    return page.evaluate(() => clicked.slice());
  };
  for (let i = 0; i < 2; i++) await c.add("1000");
  await press("#groups > button:nth-child(2)", 1);
  assert.equal(await page.evaluate(() => document.querySelector("#groups > button:nth-child(2)").classList.contains("on")), true);
  await press("#btn-pay", 1);
  await c.shown("pay-modal");
  assert.deepEqual(await press("#pm-card", 1), ["pm-card"]);
  assert.equal(await page.getAttribute("#pm-card", "aria-pressed"), "true");
  assert.deepEqual(await press("#pm-cash", 1), ["pm-cash"]);
  assert.notDeepEqual(await press("#pm-card", 20, -30), ["pm-card"], "the finger left the button");
  assert.equal(await page.getAttribute("#pm-cash", "aria-pressed"), "true");
  const before = (await app.receipts()).length;
  await press("#pay-confirm", 1);
  await c.finish();
  assert.equal((await app.receipts()).length, before + 1, "one tap, one receipt");
  assert.deepEqual(c.errors, []);
});

test("a double tap on Pay never confirms the payment, at any screen size", async () => {
  for (const viewport of [{ width: 800, height: 600 }, { width: 1024, height: 600 }, { width: 1024, height: 768 }, { width: 1280, height: 720 }, { width: 1366, height: 768 }]) {
    const c = await open(app, { viewport });
    browsers.push(c.browser);
    const { page } = c;
    await c.add("50");
    const before = (await app.receipts()).length;
    const b = await page.locator("#btn-pay").boundingBox();
    await page.mouse.dblclick(b.x + b.width / 2, b.y + b.height / 2, { delay: 40 });
    await page.waitForTimeout(400);
    const size = `${viewport.width}x${viewport.height}`;
    assert.equal(await c.visible("pay-modal"), true, size);
    assert.equal((await app.receipts()).length, before, `${size}: nothing was sold`);
    await page.click("#pm-card"); // the cashier still chooses
    await page.click("#pay-confirm");
    await c.finish();
    const sold = await app.receipts();
    assert.deepEqual([sold.length, sold[0].payment_method], [before + 1, "card"], size);
    assert.deepEqual(c.errors, []);
    await c.browser.close();
  }
});
