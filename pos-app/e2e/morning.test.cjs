// The shop turns the PC off every evening: a downloaded update must install in the
// morning, before the first sale, and never during the day.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const { spawn } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { APP, binary, configFor, freePort, sleep, startApp, openCashier } = require("./helpers.cjs");
const { stopProcessTree, removeTree } = require("./teardown.cjs");

// Runs `body` in a private copy of the register and stops every process it started.
async function withRegister(body) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "pos-morning-"));
  const at = (name) => path.join(dir, name);
  const port = await freePort();
  fs.writeFileSync(at("config.toml"), configFor({ port, autoUpdate: true }));
  fs.cpSync(path.join(APP, "certs"), at("certs"), { recursive: true });
  const exe = at(path.basename(binary()));
  const staged = exe + ".new";
  fs.copyFileSync(binary(), exe);
  fs.chmodSync(exe, 0o755);
  const children = new Set();
  const download = (tag) => {
    fs.writeFileSync(staged, `new program ${tag}`);
    fs.writeFileSync(at("update_pending.json"), JSON.stringify({ version: tag.slice(1), tag, asset: "pos.exe", swapped: false }));
  };
  // Ends by itself with 42 = "installed, start me again", or keeps running = null.
  const start = async (args = ["--service"]) => {
    const child = spawn(exe, args, { cwd: dir, stdio: "ignore" });
    children.add(child);
    child.once("exit", () => children.delete(child));
    const stop = () => stopProcessTree(child);
    for (let i = 0; i < 150; i++) {
      if (await fetch(`http://127.0.0.1:${port}/api/ready`).then((r) => r.ok, () => false)) {
        return { code: null, stop };
      }
      if (child.exitCode !== null) return { code: child.exitCode, stop: async () => {} };
      await sleep(100);
    }
    throw new Error("neither running nor finished");
  };
  let failure = null;
  try {
    await body({ exe, staged, at, download, start, port });
  } catch (e) {
    failure = e;
  }
  try {
    for (const child of [...children]) await stopProcessTree(child);
    await removeTree(dir);
  } catch (cleanupError) {
    if (!failure) throw cleanupError;
    console.error(`cleanup of ${dir} failed: ${cleanupError.message}`);
  }
  if (failure) throw failure;
}

test("a waiting update installs at the morning start, once, before the first sale", () =>
  withRegister(async ({ exe, staged, at, download, start, port }) => {
    // Started by hand, without the watchdog: nobody would start it again.
    download("v99.0.0");
    let run = await start([]);
    assert.equal(run.code, null);
    await run.stop();
    assert.ok(fs.existsSync(staged));

    // Morning.
    run = await start();
    assert.equal(run.code, 42);
    assert.equal(fs.readFileSync(exe, "utf8"), "new program v99.0.0");
    assert.equal(JSON.parse(fs.readFileSync(at("update_pending.json"), "utf8")).swapped, true, "the watchdog can go back");
    fs.renameSync(exe + ".old", exe); // what the watchdog does when the new version fails

    // The same version is not tried again today: the shop has to open.
    download("v99.0.0");
    run = await start();
    assert.equal(run.code, null);
    // First sale, then a crash or restart during the day: another version has to wait.
    await fetch(`http://127.0.0.1:${port}/api/sale`, {
      method: "POST",
      headers: { "X-Requested-With": "pos-ui", "Content-Type": "application/json" },
      body: JSON.stringify({ checkout_id: "e2e-morning-sale", items: [{ position: 1, price_czk: "10" }], payment_method: "cash" }),
    });
    await run.stop();
    download("v99.1.0");
    run = await start();
    assert.equal(run.code, null, "never installs after the first sale");
    await run.stop();
  }));

test("morning update warns the cashier with a cancelable countdown, calm restart screen, and post-update toast", async () => {
  const app = await startApp({ scannerMode: "keyboard_wedge" });
  try {
    for (const lang of ["vi", "cs"]) {
      const c = await openCashier(app, { lang });
      const { page } = c;
      try {
        // 1. Fresh load stores version without showing an update toast; an older stored version shows it once.
        await page.evaluate(() => {
          localStorage.setItem("pos_last_seen_version", "0.5.0");
          sessionStorage.setItem("splashSeen", "1");
        });
        await page.reload();
        await page.waitForSelector("#grid button");
        await page.waitForFunction(() => !document.getElementById("toast").classList.contains("hidden"));
        const toastText = await page.locator("#toast").textContent();
        if (lang === "cs") {
          assert.match(toastText, /Pokladna byla aktualizována na verzi v\d+\.\d+\.\d+\./);
        } else {
          assert.match(toastText, /Máy tính tiền đã được cập nhật lên phiên bản v\d+\.\d+\.\d+\./);
        }
        // Reload again: toast must not repeat for the same version.
        await page.reload();
        await page.waitForSelector("#grid button");
        await page.waitForTimeout(400);
        assert.equal(await c.visible("toast"), false, "post-update toast should only appear once per version");

        // 2. Active countdown shows modal with safe focus on postpone, and clicking postpone calls backend.
        let pending = { tag: "v99.2.0", seconds_left: 25 };
        let postponeHits = 0;
        await page.route("**/api/admin/ops", async (route) => {
          const resp = await route.fetch();
          const data = await resp.json();
          data.staged_version = "v99.2.0";
          data.pending_auto_update = pending;
          await route.fulfill({ response: resp, json: data });
        });
        await page.route("**/api/admin/update/postpone", async (route) => {
          postponeHits++;
          pending = null;
          await route.continue();
        });
        await page.evaluate(() => checkOpsHealth());
        await c.shown("auto-update-modal");
        await page.waitForTimeout(600);
        const body = await page.locator("#auto-upd-body").textContent();
        assert.match(body, /v99\.2\.0/);
        const focusedId = await page.evaluate(() => document.activeElement?.id);
        assert.equal(focusedId, "auto-upd-postpone", "safe postpone button must get default focus");
        await page.click("#auto-upd-postpone");
        await page.waitForFunction(() => document.getElementById("auto-update-modal").classList.contains("hidden"));
        assert.equal(postponeHits, 1, "clicking postpone must notify backend");
        assert.equal(await c.visible("update-bar"), true, "top update bar stays available after postpone");

        // 3. When cashier is ringing up an item, a new pending countdown postpones automatically without popping up.
        await c.add("50", 1);
        pending = { tag: "v99.3.0", seconds_left: 25 };
        await page.evaluate(() => checkOpsHealth());
        await page.waitForTimeout(300);
        assert.equal(await c.visible("auto-update-modal"), false, "must never interrupt an open cart");
        assert.equal(postponeHits, 2, "busy register must auto-postpone on backend");
        await page.unroute("**/api/admin/ops");
        await page.unroute("**/api/admin/update/postpone");

        // 4. Countdown reaching 0 shows calm restarting screen (never red error) and reloads on new version.
        await page.evaluate(() => { state.cart = []; renderCart(); });
        let opsOffline = false;
        let readyStep = 0;
        await page.route("**/api/admin/ops", async (route) => {
          if (opsOffline) { await route.abort(); return; }
          const resp = await route.fetch();
          const data = await resp.json();
          data.staged_version = "v99.4.0";
          data.pending_auto_update = { tag: "v99.4.0", seconds_left: 1 };
          await route.fulfill({ response: resp, json: data });
        });
        await page.route("**/api/ready", async (route) => {
          readyStep++;
          if (readyStep === 1) { await route.abort(); return; }
          await route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ ok: true, db: "ok", version: "99.4.0" }) });
        });
        const reloaded = page.waitForNavigation({ waitUntil: "domcontentloaded" });
        await page.evaluate(() => checkOpsHealth());
        await c.shown("auto-update-modal");
        await page.waitForFunction(() => document.getElementById("auto-upd-actions").classList.contains("hidden"), null, { timeout: 5000 });
        opsOffline = true;
        await page.evaluate(() => checkOpsHealth());
        const pillClass = await page.locator("#pos-signal").getAttribute("class");
        assert.doesNotMatch(pillClass || "", /\berr\b/, "signal pill must stay calm while updating");
        await reloaded;
        await page.unroute("**/api/admin/ops");
        await page.unroute("**/api/ready");
      } finally {
        await c.browser.close();
      }
    }
  } finally {
    await app.stop();
  }
});
