// Runs the Worker against in-memory SQLite: `npm test` (Node 22+, no packages).
import test from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import worker from "../src/index.js";
import { fakeBucket, fakeEnv } from "./fake-env.mjs";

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

const backup = (env, id, key, method, path, body) =>
  worker.fetch(new Request("https://w.example" + path, { method, body, headers: { "X-Device-Id": id, "X-Device-Key": key } }), env, {});

test("each shop stores and reads backups only in its own bucket", async () => {
  const env = fakeEnv({ BACKUPS_SHOP_01: fakeBucket(), BACKUPS_SHOP_02: fakeBucket() });
  const [k1, k2, k9] = [await keyFor(env, "shop-01"), await keyFor(env, "shop-02"), await keyFor(env, "shop-09")];
  const name = "shop-01_production_2026-12-22_abc123.zip";
  assert.equal((await backup(env, "shop-01", k1, "POST", `/api/backup?name=${name}&mode=production`, "secret")).status, 200);
  assert.deepEqual([env.BACKUPS_SHOP_01.m.size, env.BACKUPS_SHOP_02.m.size], [1, 0]);
  const back = await backup(env, "shop-01", k1, "GET", "/api/backup/latest?mode=production");
  assert.equal(await back.text(), "secret");
  assert.equal((await backup(env, "shop-02", k2, "GET", "/api/backup/latest?mode=production")).status, 404);
  assert.equal((await backup(env, "shop-09", k9, "POST", `/api/backup?name=${name}&mode=production`, "x")).status, 409);
});

test("the web dashboard does not exist without DASHBOARD_KEY", async () => {
  const env = fakeEnv();
  const open = (e, key) => worker.fetch(new Request("https://w.example/", { headers: { "X-Device-Key": key } }), e, {});
  assert.equal((await open(env, "master-secret")).status, 404);
  assert.equal((await open({ ...env, DASHBOARD_KEY: "d" }, "master-secret")).status, 401);
  assert.equal((await open({ ...env, DASHBOARD_KEY: "d" }, "d")).status, 200);
});

test("a yearly archive is listed, never overwritten and never the latest backup", async () => {
  const bucket = fakeBucket();
  const env = fakeEnv({ BACKUPS_SHOP_01: bucket });
  const key = await keyFor(env, "shop-01");
  const call = (method, path, body) => backup(env, "shop-01", key, method, path, body);
  const name = "archive_production_2027.db.zip";
  assert.equal((await call("POST", `/api/archive?name=${name}&mode=production`, "first")).status, 200);
  assert.equal((await call("POST", `/api/archive?name=${name}&mode=production`, "second")).status, 200);
  assert.equal(await new Response((await call("GET", `/api/archive?name=${name}`)).body).arrayBuffer().then((b) => b.byteLength), 5);
  assert.deepEqual(await (await call("GET", "/api/archives")).json(), { archives: [name] });
  assert.equal((await call("GET", "/api/backup/latest?mode=production")).status, 404);
});

const postMail = (env, id, key, body) =>
  worker.fetch(
    new Request("https://w.example/api/mail/send", {
      method: "POST",
      headers: { "X-Device-Id": id, "X-Device-Key": key, "Content-Type": "application/json" },
      body: JSON.stringify(body),
    }),
    env,
    {}
  );

test("mail relay returns 503 when unconfigured, validates input, and relays via Brevo or Resend", async (t) => {
  const calls = [];
  const original = globalThis.fetch;
  globalThis.fetch = async (url, init) => {
    calls.push({ url: String(url), headers: init.headers, body: JSON.parse(init.body) });
    return new Response(JSON.stringify({ id: "ok" }), { status: 201 });
  };
  t.after(() => { globalThis.fetch = original; });

  const base = fakeEnv();
  const key = await keyFor(base, "shop-01");
  const sample = {
    to: "ucetni@example.cz",
    subject: "Podklady 2026-11",
    text: "Subjekt: Obchod",
    attachments: [{ filename: "report.csv", content_base64: Buffer.from("a;b\n").toString("base64") }],
  };

  // Unconfigured -> 503
  assert.equal((await postMail(base, "shop-01", key, sample)).status, 503);

  // Brevo relay (supports verified single sender like @seznam.cz)
  const brevoEnv = fakeEnv({ MAIL_FROM: "SAHADO POS <pokladna@seznam.cz>", BREVO_API_KEY: "xkeysib-test" });
  assert.equal((await postMail(brevoEnv, "shop-01", key, { ...sample, to: "not-an-email" })).status, 400);
  assert.equal((await postMail(brevoEnv, "shop-01", key, { ...sample, subject: "bad\nheader" })).status, 400);
  assert.equal((await postMail(brevoEnv, "shop-01", key, { ...sample, attachments: [{ filename: "../evil", content_base64: "" }] })).status, 400);

  const r1 = await postMail(brevoEnv, "shop-01", key, sample);
  assert.equal(r1.status, 200);
  assert.deepEqual(await r1.json(), { ok: true, provider: "brevo" });
  assert.equal(calls.length, 1);
  assert.equal(calls[0].url, "https://api.brevo.com/v3/smtp/email");
  assert.equal(calls[0].headers["api-key"], "xkeysib-test");
  assert.deepEqual(calls[0].body.sender, { name: "SAHADO POS", email: "pokladna@seznam.cz" });
  assert.deepEqual(calls[0].body.to, [{ email: "ucetni@example.cz" }]);
  assert.equal(calls[0].body.attachment[0].name, "report.csv");

  // Resend relay
  const resendEnv = fakeEnv({ MAIL_FROM: "SAHADO POS <pokladna@sahado.cz>", RESEND_API_KEY: "re_test" });
  const r2 = await postMail(resendEnv, "shop-01", key, sample);
  assert.equal(r2.status, 200);
  assert.deepEqual(await r2.json(), { ok: true, provider: "resend" });
  assert.equal(calls.length, 2);
  assert.equal(calls[1].url, "https://api.resend.com/emails");
  assert.equal(calls[1].headers.Authorization, "Bearer re_test");
  assert.equal(calls[1].body.from, "SAHADO POS <pokladna@sahado.cz>");
  assert.deepEqual(calls[1].body.to, ["ucetni@example.cz"]);
  assert.equal(calls[1].body.attachments[0].filename, "report.csv");
});

test("failed webhook alert is retried until delivery succeeds (P1-11b)", async (t) => {
  let attempts = 0;
  let webhookUp = false;
  const original = globalThis.fetch;
  globalThis.fetch = async () => {
    attempts++;
    return new Response(webhookUp ? "ok" : "err", { status: webhookUp ? 200 : 500 });
  };
  t.after(() => { globalThis.fetch = original; });

  const env = fakeEnv({ ALERT_WEBHOOK_URL: "https://ntfy.example/pos" });
  env.db.prepare("INSERT INTO devices (device_id, created_at, last_seen) VALUES ('shop-01', '2020-01-01T00:00:00Z', '2020-01-01T00:00:00Z')").run();

  // First cron: webhook down (500) -> notified stays 0.
  const jobs1 = [];
  await worker.scheduled({}, env, { waitUntil: (p) => jobs1.push(p) });
  await Promise.all(jobs1);
  assert.ok(attempts >= 1);
  assert.equal(Number(env.db.prepare("SELECT COUNT(*) AS n FROM alerts WHERE notified = 0").get().n) > 0, true);

  // Second cron: webhook back up (200) -> retried and marked notified = 1.
  webhookUp = true;
  const beforeSecond = attempts;
  const jobs2 = [];
  await worker.scheduled({}, env, { waitUntil: (p) => jobs2.push(p) });
  await Promise.all(jobs2);
  assert.ok(attempts > beforeSecond, "failed webhook must be retried on next cron");
  assert.equal(Number(env.db.prepare("SELECT COUNT(*) AS n FROM alerts WHERE notified = 0").get().n), 0);

  // Third cron: already notified -> no further webhook calls.
  const afterSecond = attempts;
  const jobs3 = [];
  await worker.scheduled({}, env, { waitUntil: (p) => jobs3.push(p) });
  await Promise.all(jobs3);
  assert.equal(attempts, afterSecond, "notified alert must not spam on later runs");
});

test("mail relay enforces recipient allowlist and per-device daily cap (P1-11c)", async (t) => {
  const original = globalThis.fetch;
  globalThis.fetch = async () => new Response(JSON.stringify({ id: "ok" }), { status: 201 });
  t.after(() => { globalThis.fetch = original; });

  const env = fakeEnv({
    MAIL_FROM: "SAHADO POS <pokladna@seznam.cz>",
    BREVO_API_KEY: "xkeysib-test",
    MAIL_ALLOWLIST: "ucetni@example.cz,@trusted.cz",
    MAIL_DAILY_LIMIT: "2",
  });
  const key = await keyFor(env, "shop-01");
  const msg = (to) => ({ to, subject: "Test", text: "Hi" });

  assert.equal((await postMail(env, "shop-01", key, msg("stranger@evil.com"))).status, 403);
  assert.equal((await postMail(env, "shop-01", key, msg("ucetni@example.cz"))).status, 200);
  assert.equal((await postMail(env, "shop-01", key, msg("boss@trusted.cz"))).status, 200);
  assert.equal((await postMail(env, "shop-01", key, msg("ucetni@example.cz"))).status, 429);
});

test("health heartbeat appends deduplicated 30-day events, records RAM/perf metrics, and renders dashboard", async () => {
  const env = fakeEnv({ DASHBOARD_KEY: "dash-pass" });
  const key = await keyFor(env, "shop-01");
  const ev1 = { ts: "2026-12-28T09:00:00Z", level: "error", code: "EET_FAIL", subsystem: "eet", message: "timeout" };
  const ev2 = { ts: "2026-12-28T09:05:00Z", level: "warn", code: "PRINTER_OFF", subsystem: "hardware", message: "paper out" };
  const post = (body) => worker.fetch(new Request("https://worker.test/api/health", {
    method: "POST",
    headers: { "X-Device-Id": "shop-01", "X-Device-Key": key, "Content-Type": "application/json" },
    body: JSON.stringify(body),
  }), env);

  // Send two heartbeats with overlapping recent_events: ev1 must be stored once, metrics twice.
  assert.equal((await post({
    version: "0.4.4", mode: "production", health: "warn",
    cpu_pct: 14.5, ram_mb: 8192, ram_avail_mb: 3200, process_rss_mb: 42, process_handles: 310,
    disk_free_mb: 45056, disk_total_mb: 122880, db_size_kb: 2048, db_wal_kb: 128,
    uptime_secs: 7200, os_uptime_secs: 86400, sales_today: 19,
    recent_events: [ev1],
  })).status, 200);
  assert.equal((await post({
    version: "0.4.4", mode: "production", health: "warn",
    cpu_pct: 28.0, ram_mb: 8192, ram_avail_mb: 3000, process_rss_mb: 48, process_handles: 325,
    disk_free_mb: 45000, disk_total_mb: 122880, db_size_kb: 2100, db_wal_kb: 256,
    uptime_secs: 7500, os_uptime_secs: 86700, sales_today: 24,
    recent_events: [ev1, ev2],
  })).status, 200);

  assert.equal(Number(env.db.prepare("SELECT COUNT(*) AS n FROM device_events").get().n), 2);
  assert.equal(Number(env.db.prepare("SELECT COUNT(*) AS n FROM device_metrics").get().n), 2);

  // Dashboard renders CPU/RAM/RSS/handles/disk/DB+WAL/uptime/sales + sparklines and supports level filtering.
  const dashResp = await worker.fetch(new Request("https://worker.test/?device=shop-01&level=error", {
    headers: { Authorization: "Basic " + btoa("admin:dash-pass") },
  }), env);
  assert.equal(dashResp.status, 200);
  const html = await dashResp.text();
  assert.ok(html.includes("28%"), "dashboard shows CPU %");
  assert.ok(html.includes("48 MB"), "dashboard shows pos.exe RSS");
  assert.ok(html.includes("325 hdl"), "dashboard shows handle count");
  assert.ok(html.includes("3000 MB"), "dashboard shows available RAM");
  assert.ok(html.includes("120 GB free"), "dashboard shows disk space");
  assert.ok(html.includes("+256 KB WAL"), "dashboard shows SQLite WAL size");
  assert.ok(html.includes("24 sales"), "dashboard shows today's sales count");
  assert.ok(html.includes("<svg"), "dashboard renders inline SVG sparkline");
  assert.ok(html.includes("EET_FAIL"), "error filter includes error event");
  assert.ok(!html.includes("PRINTER_OFF"), "error filter excludes warn event");

  // Cron prunes device_events and device_metrics older than 30 days.
  env.db.prepare(
    "INSERT INTO device_events (device_id, ts, level, code, subsystem, message, received_at) VALUES ('shop-01', '2020-01-01T00:00:00Z', 'warn', 'OLD', 'app', 'old', '2020-01-01T00:00:00Z')"
  ).run();
  env.db.prepare(
    "INSERT INTO device_metrics (device_id, ts, ram_total_mb) VALUES ('shop-01', '2020-01-01T00:00:00Z', 4096)"
  ).run();
  const jobs = [];
  await worker.scheduled({}, env, { waitUntil: (p) => jobs.push(p) });
  await Promise.all(jobs);
  assert.equal(Number(env.db.prepare("SELECT COUNT(*) AS n FROM device_events WHERE code = 'OLD'").get().n), 0);
  assert.equal(Number(env.db.prepare("SELECT COUNT(*) AS n FROM device_metrics WHERE ts = '2020-01-01T00:00:00Z'").get().n), 0);
});

test("optional Grafana Cloud forwarding sends deduplicated logs to Loki and metrics to OTLP without breaking health", async (t) => {
  const calls = [];
  const original = globalThis.fetch;
  globalThis.fetch = async (url, init) => {
    calls.push({ url: String(url), auth: init.headers.Authorization, body: JSON.parse(init.body) });
    return new Response(null, { status: 204 });
  };
  t.after(() => { globalThis.fetch = original; });

  const env = fakeEnv({
    GRAFANA_API_KEY: "glc_test_token",
    GRAFANA_LOKI_URL: "https://logs-prod.grafana.net",
    GRAFANA_LOKI_USER: "12345",
    GRAFANA_OTLP_URL: "https://otlp-gateway.grafana.net/otlp",
    GRAFANA_OTLP_USER: "67890",
  });
  const key = await keyFor(env, "shop-01");
  const ev = { ts: "2026-12-28T10:00:00Z", level: "error", code: "DB_WARN", subsystem: "db", message: "slow query" };
  const send = () => worker.fetch(new Request("https://worker.test/api/health", {
    method: "POST",
    headers: { "X-Device-Id": "shop-01", "X-Device-Key": key, "Content-Type": "application/json" },
    body: JSON.stringify({
      version: "0.4.4", mode: "production", health: "ok",
      cpu_pct: 12.3, ram_mb: 8192, ram_avail_mb: 4096, process_rss_mb: 35, process_handles: 280,
      disk_free_mb: 51200, disk_total_mb: 102400, db_size_kb: 1024, db_wal_kb: 64,
      uptime_secs: 600, os_uptime_secs: 43200, sales_today: 7,
      recent_events: [ev],
    }),
  }), env);

  // First heartbeat forwards both Loki log and OTLP metrics.
  assert.equal((await send()).status, 200);
  const loki1 = calls.filter((c) => c.url.endsWith("/loki/api/v1/push"));
  const otlp1 = calls.filter((c) => c.url.endsWith("/v1/metrics"));
  assert.equal(loki1.length, 1);
  assert.equal(otlp1.length, 1);
  assert.equal(loki1[0].body.streams[0].stream.device, "shop-01");
  const names = new Set(otlp1[0].body.resourceMetrics[0].scopeMetrics[0].metrics.map((m) => m.name));
  for (const want of ["pos_cpu_pct", "pos_ram_used_pct", "pos_process_rss_mb", "pos_process_handles", "pos_disk_free_mb", "pos_disk_used_pct", "pos_db_wal_kb", "pos_os_uptime_secs", "pos_sales_today"]) {
    assert.ok(names.has(want), `missing OTLP metric ${want}`);
  }

  // Second heartbeat with the same event forwards metrics again, but does NOT re-send the already-seen log.
  calls.length = 0;
  assert.equal((await send()).status, 200);
  assert.equal(calls.filter((c) => c.url.endsWith("/loki/api/v1/push")).length, 0);
  assert.equal(calls.filter((c) => c.url.endsWith("/v1/metrics")).length, 1);

  // Even if Grafana throws a network error, /api/health still returns 200.
  globalThis.fetch = async () => { throw new Error("grafana unreachable"); };
  assert.equal((await send()).status, 200);
});
