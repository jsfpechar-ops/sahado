// The shop turns the PC off every evening: a downloaded update must install in the
// morning, before the first sale, and never during the day.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const { spawn } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { APP, binary, configFor, freePort, sleep } = require("./helpers.cjs");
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
