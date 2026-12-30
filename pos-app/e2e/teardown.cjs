// Stopping a register and removing its folder. No npm dependencies: core-pos-eet.test.cjs
// runs without node_modules and uses this too.
const { spawnSync } = require("node:child_process");
const fs = require("node:fs");

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// Resolves when the process has exited. Windows: the whole tree goes, because Core's
// children (the ops worker, PowerShell probes) keep the folder busy after Core is gone.
function stopProcessTree(child) {
  if (child.exitCode !== null || child.signalCode !== null) return Promise.resolve();
  const gone = new Promise((r) => child.once("exit", r));
  if (process.platform === "win32") {
    if (spawnSync("taskkill", ["/PID", String(child.pid), "/T", "/F"], { stdio: "ignore" }).status !== 0) child.kill();
  } else {
    child.kill();
  }
  return gone;
}

// Windows refuses to delete a folder that a dying process still uses and rmSync does not
// retry that, so keep trying for a slow CI machine; a folder still busy after 30 s is an error.
async function removeTree(target) {
  const until = Date.now() + 30_000;
  for (;;) {
    try {
      fs.rmSync(target, { recursive: true, force: true });
      return;
    } catch (e) {
      if (!["EBUSY", "EPERM"].includes(e.code) || Date.now() > until) throw e;
      await sleep(200);
    }
  }
}

module.exports = { stopProcessTree, removeTree };
