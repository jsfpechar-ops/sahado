// Emergency page on a damaged register: the installed port is used when config.toml
// is unreadable, a failed or delayed restore re-enables the button, and the newest
// good backup is restored. Every test works on its own copy in a temporary folder.
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { spawn } = require("node:child_process");
const { chromium } = require("playwright");
const { APP, binary, configFor, freePort, sleep } = require("./helpers.cjs");

function folder() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "pos-recovery-"));
  fs.cpSync(path.join(APP, "certs"), path.join(dir, "certs"), { recursive: true });
  const exe = path.join(dir, path.basename(binary()));
  fs.copyFileSync(binary(), exe);
  fs.chmodSync(exe, 0o755);
  return { dir, exe };
}

function start(f) {
  const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !k.startsWith("POS_")));
  const child = spawn(f.exe, [], { cwd: f.dir, stdio: "ignore", env });
  const exited = new Promise((resolve) => child.once("exit", (code) => resolve(code)));
  return { exited, stop: () => { child.kill(); return exited; } };
}

async function waitForJson(url, predicate) {
  for (let i = 0; i < 150; i++) {
    const body = await fetch(url).then((r) => r.json(), () => null);
    if (body && predicate(body)) return body;
    await sleep(100);
  }
  throw new Error(`no answer from ${url}`);
}

const isRecovery = (body) => body.recovery === true;
const isHealthy = (body) => body.ok === true;

// A normal start, one local backup, then a clean stop.
async function healthyRegisterWithBackup(f, port) {
  fs.writeFileSync(path.join(f.dir, "config.toml"), configFor({ port }));
  const run = start(f);
  await waitForJson(`http://127.0.0.1:${port}/api/ready`, isHealthy);
  const r = await fetch(`http://127.0.0.1:${port}/api/admin/backup-now`, {
    method: "POST",
    headers: { "X-Requested-With": "pos-ui" },
  });
  assert.equal(r.status, 200);
  await run.stop();
}

test("damaged config.toml without a port line still opens the emergency page on the installed port", async (t) => {
  const f = folder();
  const port = await freePort();
  await healthyRegisterWithBackup(f, port);
  assert.equal(fs.readFileSync(path.join(f.dir, "last_listen_port"), "utf8").trim(), String(port));

  fs.writeFileSync(path.join(f.dir, "config.toml"), "[server\nthis = is not toml\n");
  const run = start(f);
  t.after(() => run.stop());
  await waitForJson(`http://127.0.0.1:${port}/api/ready`, isRecovery);

  const page = await fetch(`http://127.0.0.1:${port}/recovery`);
  assert.equal(page.status, 200);
  assert.match(await page.text(), /Pokladnu se nepodařilo spustit/);
  await run.stop();
  fs.rmSync(f.dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
});

test("failed, delayed and retried restores keep Restore usable; the newest good backup is restored", async (t) => {
  const f = folder();
  const port = await freePort();
  await healthyRegisterWithBackup(f, port);

  // A newer copy that is damaged, and the live database itself damaged.
  const backups = path.join(f.dir, "backups");
  const goodName = fs.readdirSync(backups).find((n) => n.startsWith("pos_playground_") && n.endsWith(".db.zip"));
  assert.ok(goodName, "the healthy start must write a daily ZIP backup");
  fs.writeFileSync(path.join(backups, "pos_playground_2999-01-01.db.zip"), "PK damaged copy");
  const db = path.join(f.dir, "pos_playground.db");
  fs.writeFileSync(db, "garbage garbage garbage");
  // Windows may hold the files for a moment after the register stops; retries need `recursive`.
  for (const ext of ["-wal", "-shm"]) fs.rmSync(db + ext, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });

  const run = start(f);
  t.after(() => run.stop());
  await waitForJson(`http://127.0.0.1:${port}/api/ready`, isRecovery);

  const browser = await chromium.launch();
  t.after(() => browser.close());
  const page = await browser.newPage();
  const errors = [];
  page.on("pageerror", (e) => errors.push(e.message));
  await page.goto(`http://127.0.0.1:${port}/recovery`);
  const button = page.locator("#b");
  const message = page.locator("#m");
  await button.waitFor();
  const shown = await page.textContent("body");
  assert.match(shown, new RegExp(goodName.replace(/\./g, "\\.")), "the newest good backup is offered");
  assert.doesNotMatch(shown, /2999-01-01/, "the damaged newer copy is never offered");

  // Cancelling the confirmation changes nothing.
  page.once("dialog", (d) => d.dismiss());
  await button.click();
  await sleep(300);
  assert.equal(await button.isEnabled(), true);
  assert.equal(await message.textContent(), "");

  // The server refuses: Restore comes back with a plain next step.
  page.on("dialog", (d) => d.accept());
  await page.route("**/recovery/restore", (r) =>
    r.fulfill({ status: 500, contentType: "application/json", body: '{"error":"test"}' }));
  await button.click();
  await page.waitForFunction(() => document.getElementById("m").textContent.includes("Obnovu se nepodařilo"));
  assert.equal(await button.isEnabled(), true, "Restore is enabled after a refused restore");

  // Slow answer: Restore stays busy until the request ends with a transport error.
  await page.unroute("**/recovery/restore");
  await page.route("**/recovery/restore", async (r) => {
    await sleep(1500);
    await r.abort("failed");
  });
  await button.click();
  await sleep(300);
  assert.equal(await button.isDisabled(), true, "Restore is busy while the request is pending");
  await page.waitForFunction(() => document.getElementById("m").textContent.includes("Obnovu se nepodařilo"));
  assert.equal(await button.isEnabled(), true, "Restore is enabled after a transport error");

  // Retry against the real endpoint: the register restores and restarts (exit 42).
  await page.unroute("**/recovery/restore");
  await button.click();
  assert.equal(await run.exited, 42, "a successful restore ends with the restart code");
  assert.match(fs.readFileSync(db).subarray(0, 15).toString("latin1"), /^SQLite format 3/);
  assert.ok(fs.readdirSync(f.dir).some((n) => n.startsWith("pos_playground.db.damaged-")), "damaged DB is kept");
  assert.equal(fs.existsSync(path.join(backups, "pos_recovery_check.tmp")), false, "no scratch file is left");
  assert.deepEqual(errors, []);
  fs.rmSync(f.dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
});
