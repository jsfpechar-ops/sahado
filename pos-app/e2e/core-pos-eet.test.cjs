// Non-negotiable core contract for every build and every release:
// No matter what changes elsewhere in the app, the compiled pos.exe MUST:
//   1. Boot cleanly and serve /api/ready + the cashier screen
//   2. Complete a cash sale, sign & send a valid EET 2.0 SOAP v4 message, and persist POK
//   3. Complete a card sale even when EET is completely offline, queueing it safely in eet_outbox
//   4. Complete a storno and send its signed negative EET 2.0 SOAP v4 message
//   5. Preserve all receipts and persisted POK codes across a full process restart
//
// Zero npm dependencies: runs in ~5s directly against the release pos.exe in CI and Release.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const { spawn } = require("node:child_process");
const fs = require("node:fs");
const http = require("node:http");
const net = require("node:net");
const os = require("node:os");
const path = require("node:path");
const { stopProcessTree, removeTree } = require("./teardown.cjs");

const APP = path.join(__dirname, "..");
const NOWHERE = "http://127.0.0.1:9/none";
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const freePort = () =>
  new Promise((resolve) => {
    const s = net.createServer().listen(0, "127.0.0.1", () => {
      const { port } = s.address();
      s.close(() => resolve(port));
    });
  });

function resolveBinary() {
  const name = process.platform === "win32" ? "pos.exe" : "pos";
  const target = process.env.CARGO_TARGET_DIR || path.join(APP, "..", "target");
  const file = process.env.POS_BIN || path.join(target, "release", name);
  if (!fs.existsSync(file)) {
    throw new Error(`${file} not found — set POS_BIN or build pos.exe first`);
  }
  return path.resolve(file);
}

function buildConfig(port, eetUrl) {
  const set = (text, key, value) => {
    const re = new RegExp(`^${key}\\s*=.*$`, "m");
    assert.match(text, re, `config.toml has no "${key}"`);
    return text.replace(re, `${key} = ${value}`);
  };
  let cfg = fs.readFileSync(path.join(APP, "config.toml"), "utf8");
  cfg = set(cfg, "port", port);
  cfg = set(cfg, "playground_url", JSON.stringify(eetUrl));
  cfg = set(cfg, "production_url", JSON.stringify(NOWHERE));
  cfg = set(cfg, "send_timeout_ms", 2000);
  cfg = set(cfg, "auto_update", "false");
  return cfg;
}

async function createMockEet() {
  const port = await freePort();
  const sockets = new Set();
  const messages = [];
  let server;
  const start = () =>
    new Promise((resolve) => {
      server = http.createServer((req, res) => {
        let body = "";
        req.on("data", (d) => (body += d));
        req.on("end", () => {
          const attr = (n) => (body.match(new RegExp(`${n}="([^"]+)"`)) || [])[1];
          const no = attr("porad_cis");
          messages.push({
            no,
            amount: attr("celk_trzba"),
            first: attr("prvni_zaslani"),
            uuid: attr("uuid_zpravy"),
            eicPopl: attr("eic_popl"),
            hasSignature: body.includes("ds:Signature") && body.includes("ds:DigestValue"),
            hasCertToken: body.includes("BinarySecurityToken"),
          });
          const pok = `POK-${no}-`.padEnd(39, "0");
          res.writeHead(200, { "Content-Type": "text/xml; charset=utf-8" });
          res.end(`<Odpoved><Potvrzeni pok="${pok}"/></Odpoved>`);
        });
      });
      server.on("connection", (c) => {
        sockets.add(c);
        c.on("close", () => sockets.delete(c));
      });
      server.listen(port, "127.0.0.1", resolve);
    });
  const stop = () =>
    new Promise((resolve) => {
      if (!server || !server.listening) return resolve();
      server.close(resolve);
      for (const c of sockets) c.destroy();
    });
  await start();
  return { url: `http://127.0.0.1:${port}/eet`, messages, start, stop };
}

async function spawnPos(dir, port) {
  const exe = path.join(dir, path.basename(resolveBinary()));
  const env = Object.fromEntries(
    Object.entries(process.env).filter(([k]) => !k.startsWith("POS_")),
  );
  const child = spawn(exe, [], { cwd: dir, stdio: "ignore", env });
  const url = `http://127.0.0.1:${port}`;
  for (let i = 0; ; i++) {
    if (await fetch(url + "/api/ready").then((r) => r.ok, () => false)) break;
    if (i > 120) {
      await stopProcessTree(child);
      throw new Error("pos.exe did not become ready within 12s");
    }
    await sleep(100);
  }
  const get = (u) => fetch(url + u).then((r) => r.json());
  const post = async (u, body = {}) => {
    const r = await fetch(url + u, {
      method: "POST",
      headers: { "X-Requested-With": "pos-ui", "Content-Type": "application/json" },
      body: JSON.stringify(body),
    });
    return { status: r.status, ...(await r.json()) };
  };
  const stop = () => stopProcessTree(child);
  return { pid: child.pid, url, get, post, stop };
}

test("core POS + EET contract holds end-to-end on the compiled binary", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "pos-core-contract-"));
  const eet = await createMockEet();
  let app;
  let failure = null;
  try {
    const port = await freePort();
    fs.writeFileSync(path.join(dir, "config.toml"), buildConfig(port, eet.url));
    fs.cpSync(path.join(APP, "certs"), path.join(dir, "certs"), { recursive: true });
    const bin = resolveBinary();
    const exe = path.join(dir, path.basename(bin));
    fs.copyFileSync(bin, exe);
    fs.chmodSync(exe, 0o755);

    app = await spawnPos(dir, port);

    // 1. Readiness & cashier HTML
    const ready = await app.get("/api/ready");
    assert.equal(ready.ok, true, "register must report ok=true on /api/ready");
    const html = await fetch(app.url + "/").then((r) => r.text());
    assert.match(html, /id="grid"/, "cashier page must render the item grid");

    // 2. Online cash sale -> signed EET 2.0 SOAP v4 -> persisted POK
    const sale1 = await app.post("/api/sale", {
      checkout_id: "core-sale-1",
      items: [{ position: 1, price_czk: "100", vat_rate: 21 }],
      payment_method: "cash",
    });
    assert.equal(sale1.status, 200, `online cash sale failed: ${JSON.stringify(sale1)}`);
    assert.equal(sale1.receipt_no, 1);

    let msg1;
    for (let i = 0; i < 40; i++) {
      msg1 = eet.messages.find((m) => m.no === "1");
      if (msg1) break;
      await sleep(100);
    }
    assert.ok(msg1, "EET mock must receive receipt #1");
    assert.equal(msg1.amount, "100.00");
    assert.equal(msg1.first, "true");
    assert.ok(msg1.uuid && msg1.uuid.length >= 32, "EET message must carry uuid_zpravy");
    assert.ok(msg1.eicPopl && msg1.eicPopl.startsWith("CZ"), "EET v4 message must carry eic_popl");
    assert.equal(msg1.hasSignature, true, "EET v4 message must carry XMLDSig signature");
    assert.equal(msg1.hasCertToken, true, "EET v4 message must carry WS-Security BinarySecurityToken");

    let r1;
    for (let i = 0; i < 40; i++) {
      const list = (await app.get("/api/receipts?limit=10")).receipts;
      r1 = list.find((x) => x.receipt_no === 1);
      if (r1 && r1.pok_code) break;
      await sleep(100);
    }
    assert.ok(r1 && r1.pok_code && r1.pok_code.startsWith("POK-1-"), `POK not persisted on receipt #1: ${JSON.stringify(r1)}`);

    // 3. Offline EET resilience: sale MUST succeed and queue in eet_outbox
    await eet.stop();
    const sale2 = await app.post("/api/sale", {
      checkout_id: "core-sale-2",
      items: [{ position: 1, price_czk: "45,50", vat_rate: 21 }],
      payment_method: "card",
    });
    assert.equal(sale2.status, 200, `offline card sale failed: ${JSON.stringify(sale2)}`);
    assert.equal(sale2.receipt_no, 2);

    const outbox = await app.get("/api/admin/outbox");
    assert.equal(outbox.failed, 0, "offline sale must not be marked permanently failed");
    assert.ok(
      (outbox.pending || 0) + (outbox.retry || 0) >= 1,
      `offline sale must stay queued in eet_outbox: ${JSON.stringify(outbox)}`,
    );

    // 4. Storno + signed negative EET v4 message
    await eet.start();
    const preview = await app.post("/api/storno/preview", { receipt_no: 1 });
    assert.equal(preview.status, 200, `storno preview failed: ${JSON.stringify(preview)}`);
    const storno = await app.post("/api/storno", {
      receipt_no: 1,
      checkout_id: "core-storno-1",
      expected_received_hale: preview.received_hale,
    });
    assert.equal(storno.status, 200, `storno failed: ${JSON.stringify(storno)}`);
    assert.equal(storno.receipt_no, 3);

    let msg3;
    for (let i = 0; i < 40; i++) {
      msg3 = eet.messages.find((m) => m.no === "3");
      if (msg3) break;
      await sleep(100);
    }
    assert.ok(msg3, "EET mock must receive storno receipt #3");
    assert.equal(msg3.amount, "-100.00");
    assert.equal(msg3.hasSignature, true);

    let r3;
    for (let i = 0; i < 40; i++) {
      const list = (await app.get("/api/receipts?limit=10")).receipts;
      r3 = list.find((x) => x.receipt_no === 3);
      if (r3 && r3.pok_code) break;
      await sleep(100);
    }
    assert.ok(r3 && r3.pok_code && r3.pok_code.startsWith("POK-3-"), `POK not persisted on storno #3: ${JSON.stringify(r3)}`);

    // 5. Hard OS-level process isolation proof:
    //    Kill the isolated --ops-worker child OS process and verify Core POS + EET
    //    keeps selling and sending EET immediately without downtime, then respawns ops.
    let opsPid = 0;
    for (let i = 0; i < 40; i++) {
      const st = await app.get("/api/ready");
      if (st.ops_worker_pid && st.ops_worker_pid > 0) {
        opsPid = st.ops_worker_pid;
        break;
      }
      await sleep(100);
    }
    assert.ok(opsPid > 0, "Core must spawn an isolated --ops-worker child OS process");
    assert.notEqual(opsPid, app.pid, "--ops-worker must run in a separate OS PID from Core");

    process.kill(opsPid, "SIGKILL");

    const sale4 = await app.post("/api/sale", {
      checkout_id: "core-sale-after-ops-crash",
      items: [{ position: 1, price_czk: "200", vat_rate: 21 }],
      payment_method: "cash",
    });
    assert.equal(sale4.status, 200, `Core checkout must survive ops crash: ${JSON.stringify(sale4)}`);
    assert.equal(sale4.receipt_no, 4);

    let msg4;
    for (let i = 0; i < 40; i++) {
      msg4 = eet.messages.find((m) => m.no === "4");
      if (msg4) break;
      await sleep(100);
    }
    assert.ok(msg4, "Core EET outbox must keep sending after ops crash");
    assert.equal(msg4.amount, "200.00");
    assert.equal(msg4.hasSignature, true);

    let r4;
    for (let i = 0; i < 40; i++) {
      const list = (await app.get("/api/receipts?limit=10")).receipts;
      r4 = list.find((x) => x.receipt_no === 4);
      if (r4 && r4.pok_code) break;
      await sleep(100);
    }
    assert.ok(r4 && r4.pok_code && r4.pok_code.startsWith("POK-4-"), `POK not persisted on #4 after ops crash: ${JSON.stringify(r4)}`);

    let respawnedPid = 0;
    let restarts = 0;
    for (let i = 0; i < 100; i++) {
      const st = await app.get("/api/ready");
      if (st.ops_worker_restarts >= 1 && st.ops_worker_pid > 0 && st.ops_worker_pid !== opsPid) {
        respawnedPid = st.ops_worker_pid;
        restarts = st.ops_worker_restarts;
        break;
      }
      await sleep(100);
    }
    assert.ok(restarts >= 1 && respawnedPid > 0 && respawnedPid !== opsPid, `Core supervisor must respawn --ops-worker after crash (restarts=${restarts}, newPid=${respawnedPid}, oldPid=${opsPid})`);

    // 6. Full restart durability on the same DB directory
    await app.stop();
    app = await spawnPos(dir, port);
    const afterRestart = (await app.get("/api/receipts?limit=10")).receipts;
    assert.equal(afterRestart.length, 4, "all 4 receipts must survive restart");
    const persisted1 = afterRestart.find((x) => x.receipt_no === 1);
    const persisted3 = afterRestart.find((x) => x.receipt_no === 3);
    const persisted4 = afterRestart.find((x) => x.receipt_no === 4);
    assert.ok(persisted1 && persisted1.pok_code.startsWith("POK-1-"));
    assert.ok(persisted3 && persisted3.pok_code.startsWith("POK-3-"));
    assert.ok(persisted4 && persisted4.pok_code.startsWith("POK-4-"));
  } catch (e) {
    failure = e;
    throw e;
  } finally {
    await app?.stop();
    await eet.stop();
    try {
      await removeTree(dir);
    } catch (cleanupError) {
      if (!failure) throw cleanupError;
      console.error(`cleanup of ${dir} failed: ${cleanupError.message}`);
    }
  }
});
