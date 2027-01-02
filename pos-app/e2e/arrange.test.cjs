// Goods are arranged by hand in the settings: hold a box, move it, let go. Played with a real finger.
const { test, before, after } = require("node:test");
const assert = require("node:assert/strict");
const { chromium } = require("playwright");
const { startApp } = require("./helpers.cjs");

let app, browser;
before(async () => {
  app = await startApp();
  browser = await chromium.launch();
});
after(async () => {
  await browser?.close();
  await app?.stop();
});

const order = async () => (await app.get("/api/buttons")).map((b) => b.position);
const shown = (page) => page.locator("#goods-list .g").evaluateAll((els) => els.map((e) => Number(e.dataset.pos)));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// Every test starts from the same goods: 1-6 in Boty, 7-10 in Textil, in their first order.
// solo: box 7 is alone in a group of its own, below Boty, so moving it empties that group.
async function open({ solo = false } = {}) {
  const { buttons } = await app.get("/api/admin/buttons");
  const sorted = buttons.sort((a, b) => a.position - b.position);
  const saved = await app.post("/api/admin/buttons", { buttons: sorted.map((b, i) => ({ ...b, active: i < 10, group: solo && b.position === 7 ? "Solo" : i < 6 ? "Boty" : i < 10 ? "Textil" : "" })) });
  assert.equal(saved.status, 200);
  const all = [...sorted.slice(0, 10), ...sorted.slice(10)].map((b) => b.position);
  assert.equal((await app.post("/api/admin/buttons/order", { order: all })).status, 200);

  const context = await browser.newContext({ viewport: { width: 1280, height: 800 }, hasTouch: true });
  await context.addInitScript(() => localStorage.setItem("pos_lang", "cs"));
  const page = await context.newPage();
  page.setDefaultTimeout(8000);
  const errors = [], posts = [];
  page.on("pageerror", (e) => errors.push(e.message));
  page.on("request", (r) => { if (r.method() === "POST") posts.push(new URL(r.url()).pathname); });
  await page.goto(app.url + "/admin#zbozi");
  await page.waitForSelector("#goods-list .g");
  const cdp = await context.newCDPSession(page);
  const touch = (type, p) => cdp.send("Input.dispatchTouchEvent", { type, touchPoints: p ? [p] : [] });
  const centre = async (pos) => {
    const r = await page.locator(`#goods-list .g[data-pos="${pos}"]`).boundingBox();
    return { x: r.x + r.width / 2, y: r.y + r.height / 2 };
  };
  // Press on one box, wait `hold`, slide to the other, and (unless told not to) let go.
  const drag = async (from, to, { hold = 450, release = true } = {}) => {
    const a = await centre(from), b = typeof to === "number" ? await centre(to) : to;
    await touch("touchStart", a);
    await sleep(hold);
    for (let i = 1; i <= 12; i++) {
      await touch("touchMove", { x: a.x + ((b.x - a.x) * i) / 12, y: a.y + ((b.y - a.y) * i) / 12 });
      await sleep(16);
    }
    if (release) await touch("touchEnd");
  };
  const saidSaved = () => page.waitForFunction(() => document.getElementById("goods-result").textContent.trim() === "Uloženo.");
  const window_ = () => page.locator("#goods-modal .sheet").isVisible();
  return { page, context, errors, posts, touch, centre, drag, saidSaved, editing: window_, close: () => context.close() };
}

test("the next box can be picked up at once, even while the register is still saving", async () => {
  const s = await open();
  let release;
  const slow = new Promise((r) => (release = r));
  await s.page.route("**/api/admin/buttons/order", async (route) => { await slow; await route.continue(); });
  await s.drag(1, 3);
  await s.drag(5, 2); // no pause: the first box is still landing and its save is still on the way
  assert.deepEqual((await shown(s.page)).slice(0, 6), [5, 2, 3, 1, 4, 6]);
  await s.page.waitForFunction(() => !document.querySelector(".g.ghost")); // landed, its save waits in line
  release();
  await s.saidSaved();
  assert.deepEqual((await order()).slice(0, 6), [5, 2, 3, 1, 4, 6]);
  assert.equal(await s.page.locator(".g.ghost, .g.lifted").count(), 0);
  assert.deepEqual(s.errors, []);
  await s.close();
});

test("a held box moves, the others make room, and the register shows the new order", async () => {
  const s = await open();
  await s.drag(1, 3, { release: false });
  assert.equal(await s.page.locator(".g.ghost").count(), 1, "the held box floats");
  assert.deepEqual((await shown(s.page)).slice(0, 4), [2, 3, 1, 4], "the others have already made room");
  await s.touch("touchEnd");
  await s.saidSaved();
  assert.equal(await s.page.locator(".g.ghost, .g.lifted").count(), 0);
  assert.equal(await s.editing(), false, "letting go is not a tap");
  assert.deepEqual((await order()).slice(0, 4), [2, 3, 1, 4]);
  await s.page.reload();
  await s.page.waitForSelector("#goods-list .g");
  assert.deepEqual((await shown(s.page)).slice(0, 4), [2, 3, 1, 4]);
  await s.page.goto(app.url + "/");
  await s.page.waitForSelector("#grid button");
  assert.deepEqual(await s.page.locator("#grid button").evaluateAll((els) => els.slice(0, 4).map((e) => Number(e.dataset.pos))), [2, 3, 1, 4]);
  assert.deepEqual(s.errors, []);
  await s.close();
});

test("a tap still opens the goods and a swipe only scrolls", async () => {
  const s = await open();
  const a = await s.centre(2);
  await s.touch("touchStart", a);
  await s.touch("touchEnd");
  await s.page.waitForSelector("#goods-modal .sheet");
  await s.page.click("#g-cancel");
  await s.drag(8, { x: a.x, y: a.y - 100 }, { hold: 0 });
  await s.page.waitForTimeout(400);
  assert.equal(await s.editing(), false);
  assert.equal(await s.page.locator(".g.ghost").count(), 0);
  assert.deepEqual(s.posts, [], "nothing was saved");
  assert.deepEqual(s.errors, []);
  await s.close();
});

test("a box can go into another group", async () => {
  const s = await open();
  await s.drag(2, 8);
  await s.saidSaved();
  const goods = await app.get("/api/buttons");
  assert.equal(goods.find((b) => b.position === 2).group, "Textil");
  assert.deepEqual(goods.map((b) => b.position).slice(0, 10), [1, 3, 4, 5, 6, 7, 2, 8, 9, 10]);
  assert.deepEqual(s.errors, []);
  await s.close();
});

test("a move that is broken off or not saved puts the box back", async () => {
  const s = await open();
  await s.drag(1, 4, { release: false });
  await s.page.keyboard.press("Escape");
  await s.page.waitForSelector(".g.ghost", { state: "detached" });
  await s.touch("touchEnd");
  assert.deepEqual((await shown(s.page)).slice(0, 4), [1, 2, 3, 4]);
  assert.deepEqual(s.posts, []);

  await s.page.route("**/api/admin/buttons/order", (r) => r.abort());
  await s.drag(1, 3);
  await s.page.waitForFunction(() => document.getElementById("goods-result").textContent.includes("Pokladna neodpovídá."));
  assert.deepEqual((await shown(s.page)).slice(0, 4), [1, 2, 3, 4], "the screen shows what is really saved");
  assert.equal(await s.editing(), false);
  assert.deepEqual(s.errors, []);
  await s.close();
});

test("moving a box changes nothing but its place", async () => {
  const s = await open();
  const before = (await app.get("/api/admin/buttons")).buttons.find((b) => b.position === 1);
  await s.drag(1, 5);
  await s.saidSaved();
  assert.deepEqual((await app.get("/api/admin/buttons")).buttons.find((b) => b.position === 1), before);
  await s.close();
});

const groupShown = (page, name) => page.locator(`#goods-list .goods[data-group="${name}"] .g`).evaluateAll((els) => els.map((e) => Number(e.dataset.pos)));
const within = (promise, what) => Promise.race([promise, sleep(8000).then(() => assert.fail(`timed out: ${what}`))]);
const untilOrder = async (expected) => {
  for (let i = 0; i < 160; i++) {
    if (JSON.stringify((await order()).slice(0, expected.length)) === JSON.stringify(expected)) return;
    await sleep(50);
  }
  assert.fail(`the register never saved ${expected}`);
};

test("a swapped pair does not flip back when the finger trembles in the gap between them", async () => {
  const s = await open();
  const t1 = await s.page.locator('#goods-list .g[data-pos="1"]').boundingBox();
  const t2 = await s.page.locator('#goods-list .g[data-pos="2"]').boundingBox();
  const a = await s.centre(1), b = await s.centre(2);
  const gapX = (t1.x + t1.width + t2.x) / 2;
  await s.touch("touchStart", a);
  await sleep(450);
  for (let i = 1; i <= 12; i++) {
    await s.touch("touchMove", { x: a.x + ((b.x - a.x) * i) / 12, y: a.y });
    await sleep(16);
  }
  assert.deepEqual((await shown(s.page)).slice(0, 4), [2, 1, 3, 4], "the pair swapped");
  for (let i = 0; i < 10; i++) {
    await s.touch("touchMove", { x: i % 2 ? gapX + 3 : gapX - 3, y: a.y });
    await sleep(16);
    assert.deepEqual((await shown(s.page)).slice(0, 4), [2, 1, 3, 4], `the pair flipped back on trembling ${i}`);
  }
  await s.touch("touchEnd");
  await s.saidSaved();
  assert.deepEqual((await order()).slice(0, 4), [2, 1, 3, 4]);
  assert.equal(await s.editing(), false);
  assert.deepEqual(s.errors, []);
  await s.close();
});

test("a mouse drag lifts at once, the ghost follows the pointer, and the new order is saved", async () => {
  const s = await open();
  const a = await s.centre(1), c = await s.centre(3);
  await s.page.mouse.move(a.x, a.y);
  await s.page.mouse.down();
  await s.page.mouse.move(a.x + 20, a.y, { steps: 2 });
  await s.page.waitForSelector(".g.ghost");
  await s.page.mouse.move(c.x, c.y, { steps: 12 });
  const ghost = await s.page.locator(".g.ghost").boundingBox();
  const centre = { x: ghost.x + ghost.width / 2, y: ghost.y + ghost.height / 2 };
  assert.ok(Math.abs(centre.x - c.x) < 2 && Math.abs(centre.y - c.y) < 2, `the ghost is at ${centre.x}, ${centre.y}, the pointer at ${c.x}, ${c.y}`);
  assert.deepEqual((await shown(s.page)).slice(0, 6), [2, 3, 1, 4, 5, 6]);
  await s.page.mouse.up();
  await s.saidSaved();
  assert.equal(await s.page.locator(".g.ghost, .g.lifted").count(), 0);
  assert.equal(await s.editing(), false, "letting go is not a click");
  assert.deepEqual((await order()).slice(0, 6), [2, 3, 1, 4, 5, 6]);
  assert.deepEqual(s.errors, []);
  await s.close();
});

test("a second drop made while the register reloads its goods is not undone by that reload", async () => {
  const s = await open({ solo: true });
  let release, reloading;
  const slow = new Promise((r) => (release = r));
  const reloadStarted = new Promise((r) => (reloading = r));
  await s.page.route("**/api/admin/buttons", async (route) => {
    const stale = await route.fetch();
    reloading();
    await slow;
    await route.fulfill({ response: stale });
  });
  await s.drag(7, 3);
  await within(reloadStarted, "the emptied group never reloaded");
  await s.page.waitForFunction(() => !document.querySelector(".g.ghost"));
  const firstMove = await groupShown(s.page, "Boty");
  await s.drag(2, 4);
  await s.page.waitForFunction(() => !document.querySelector(".g.ghost"));
  const before = await groupShown(s.page, "Boty");
  assert.notDeepEqual(before, firstMove, "the second drop did not move anything");
  release();
  await s.saidSaved();
  assert.deepEqual(await groupShown(s.page, "Boty"), before, "the second drop snapped back");
  const serverBoty = (await app.get("/api/buttons")).filter((b) => b.group === "Boty").map((b) => b.position);
  assert.deepEqual(serverBoty, before);
  assert.equal((await app.get("/api/buttons")).find((b) => b.position === 7).group, "Boty");
  assert.deepEqual(s.errors, []);
  await s.close();
});

test("a normal drop keeps the boxes on screen: no rebuild of the list", async () => {
  const s = await open();
  await s.page.evaluate(() => document.querySelectorAll("#goods-list .g").forEach((el) => { el.dataset.kept = "1"; }));
  await s.drag(1, 3);
  await untilOrder([2, 3, 1, 4, 5, 6]);
  await s.drag(5, 2);
  await untilOrder([5, 2, 3, 1, 4, 6]);
  assert.deepEqual((await shown(s.page)).slice(0, 6), [5, 2, 3, 1, 4, 6]);
  assert.deepEqual((await order()).slice(0, 6), [5, 2, 3, 1, 4, 6]);
  assert.equal(await s.page.locator("#goods-list .g:not([data-kept])").count(), 0, "the list was drawn anew");
  assert.deepEqual(s.errors, []);
  await s.close();
});
