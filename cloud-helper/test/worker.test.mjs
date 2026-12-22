// Runs the Worker against in-memory SQLite: `npm test` (Node 22+, no packages).
import test from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { DatabaseSync } from "node:sqlite";
import worker from "../src/index.js";

function fakeEnv(extra = {}) {
  const db = new DatabaseSync(":memory:");
  db.exec(readFileSync(new URL("../schema.sql", import.meta.url), "utf8"));
  const stmt = (sql, args = []) => ({
    bind: (...a) => stmt(sql, a),
    run: async () => ({ meta: { changes: Number(db.prepare(sql).run(...args).changes) } }),
    all: async () => ({ results: db.prepare(sql).all(...args) }),
    first: async () => db.prepare(sql).get(...args) ?? null,
  });
  return { DB: { prepare: (sql) => stmt(sql) }, DEVICE_KEY: "master-secret", db, ...extra };
}

const post = (env, id, key, body) =>
  worker.fetch(
    new Request("https://w.example/api/health", {
      method: "POST",
      headers: { "X-Device-Id": id, "X-Device-Key": key, "Content-Type": "application/json" },
      body: JSON.stringify(body),
    }),
    env,
    {}
  );

const cron = async (env) => {
  const jobs = [];
  await worker.scheduled({}, env, { waitUntil: (p) => jobs.push(p) });
  await Promise.all(jobs);
};

// Collect outgoing notifications instead of calling the internet.
function captureFetch(t) {
  const sent = [];
  const original = globalThis.fetch;
  globalThis.fetch = async (url, init) => {
    sent.push({ url: String(url), body: init.body });
    return new Response("ok");
  };
  t.after(() => { globalThis.fetch = original; });
  return sent;
}

// Key a shop sends in X-Device-Key.
const keyFor = async (env, deviceId) =>
  execFileSync(process.execPath, [fileURLToPath(new URL("../device-key.mjs", import.meta.url)), deviceId], {
    env: { ...process.env, MASTER_KEY: env.DEVICE_KEY },
    encoding: "utf8",
  }).trim();

test("a shop key opens only its own shop, and the master key opens none", async () => {
  const env = fakeEnv();
  const key = await keyFor(env, "shop-01");
  assert.equal((await post(env, "shop-01", key, {})).status, 200);
  assert.equal((await post(env, "shop-02", key, {})).status, 401);
  assert.equal((await post(env, "shop-01", env.DEVICE_KEY, {})).status, 401);
});

test("rejected or certificate-blocked receipts send exactly one notification", async (t) => {
  const sent = captureFetch(t);
  const env = fakeEnv({ ALERT_WEBHOOK_URL: "https://ntfy.example/shop" });
  const key = await keyFor(env, "shop-01");
  assert.equal((await post(env, "shop-01", key, { outbox_failed: 2 })).status, 200);
  await post(env, "shop-01", key, { outbox_failed: 2 });
  assert.equal(sent.length, 1);
  assert.match(sent[0].body, /shop-01/);
  // Fixed -> acknowledged; a new problem notifies again.
  await post(env, "shop-01", key, { outbox_failed: 0, outbox_waiting_for_cert: 0 });
  await post(env, "shop-01", key, { outbox_waiting_for_cert: 1 });
  assert.equal(sent.length, 2);
});

test("a silent shop is reported by the cron job once", async (t) => {
  const sent = captureFetch(t);
  const env = fakeEnv({ ALERT_WEBHOOK_URL: "https://ntfy.example/shop" });
  env.db.exec("INSERT INTO devices VALUES ('shop-01','2020-01-01T00:00:00Z','2020-01-01T00:00:00Z')");
  await cron(env);
  await cron(env);
  const stale = sent.filter((s) => /last_seen/.test(s.body));
  assert.equal(stale.length, 1);
});

test("without a webhook nothing is sent and nothing breaks", async (t) => {
  const sent = captureFetch(t);
  const env = fakeEnv();
  const key = await keyFor(env, "shop-01");
  assert.equal((await post(env, "shop-01", key, { outbox_failed: 1 })).status, 200);
  assert.equal(sent.length, 0);
});
