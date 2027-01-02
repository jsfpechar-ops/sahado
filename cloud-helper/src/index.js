// pos-helper — free-tier Cloudflare Worker sidecar for the local-first Czech POS.
//
// Plain ES-module JavaScript, zero dependencies. Contract matches pos-app/src/cloud.rs:
//   auth   : every /api/* request carries X-Device-Id + X-Device-Key (per-shop key derived from env.DEVICE_KEY)
//   health : POST /api/health               -> upsert health row, touch devices.last_seen, auto-ack recovered alerts
//   sales  : POST /api/sales/summary, GET /api/sales?from=&to=
//   backup : chunked, versioned restore points (see "Backup protocol" in README.md):
//            POST /api/backup/part?upload=&index=&mode=&sha256=  (one staged part, <= 50 MB)
//            POST /api/backup/commit?upload=&mode=              (JSON manifest, atomic publish)
//            GET  /api/backup/manifest?mode=                    (latest restore point)
//            GET  /api/backup/part?upload=&index=&mode=         (one part of it)
//            GET  /api/backup/latest?mode=                      (whole zip, streamed)
//            POST /api/backup?name=&mode=                       (single object, legacy register)
//            GET  /api/backups?mode=                            (list)
//   sales  : POST/GET /api/saleslog         -> one copy per sale, for restore
//   archive: POST/GET /api/archive, GET /api/archives -> yearly archives
//   mail   : POST /api/mail/send            -> relay accountant emails via Brevo or Resend (secrets stay in Cloudflare)
//   dash   : GET /                         -> read-only inline-HTML dashboard behind HTTP Basic Auth
//   cron   : scheduled() watchdog           -> alerts for stale (STALE_HOURS, default 18h) / cert_expiring / outbox_stuck
//
// Backup bodies are zipped SQLite databases, not encrypted by the register (the
// shop has no password to forget). Only the shop's device key can read them.

import { upgradeDatabase } from "./schema.js";

const JSON_CT = "application/json; charset=utf-8";
const OCTET_CT = "application/octet-stream";
const DATE_RE = /^\d{4}-\d{2}-\d{2}$/;
const SAFE_NAME_RE = /^[A-Za-z0-9._-]+$/;
const MAX_BACKUP_BYTES = 50 * 1024 * 1024;
const MAX_PART_BYTES = MAX_BACKUP_BYTES;
const MAX_PARTS = 256;
const MANIFEST_VERSION = 1;
const MODES = ["production", "playground"];
const UPLOAD_ID_RE = /^[A-Za-z0-9_-]{8,64}$/;
const SHA256_RE = /^[0-9a-f]{64}$/;
const STAGING_TTL_MS = 24 * 60 * 60 * 1000;
const BACKUPS_KEPT = 30;
const METRIC_COLUMNS = "device_id, ts, cpu_pct, ram_total_mb, ram_avail_mb, process_rss_mb, process_handles, " +
  "disk_free_mb, disk_total_mb, db_size_kb, db_wal_kb, uptime_secs, os_uptime_secs, sales_today";

// ---------- helpers ----------

function json(data, status = 200, extraHeaders = {}) {
  return new Response(JSON.stringify(data), {
    status,
    headers: { "Content-Type": JSON_CT, ...extraHeaders },
  });
}

function err(status, message) {
  return json({ error: message }, status);
}

function nowIso() {
  return new Date().toISOString();
}

async function sha256Hex(buf) {
  const digest = await crypto.subtle.digest("SHA-256", buf);
  return [...new Uint8Array(digest)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

// Timing-safe string comparison: hash both sides to fixed-length digests, then
// compare byte-by-byte without early exit. Length differences are masked by the hash.
async function timingSafeEqualStr(a, b) {
  const enc = new TextEncoder();
  const [ha, hb] = await Promise.all([
    crypto.subtle.digest("SHA-256", enc.encode(a)),
    crypto.subtle.digest("SHA-256", enc.encode(b)),
  ]);
  const xa = new Uint8Array(ha);
  const xb = new Uint8Array(hb);
  let diff = 0;
  for (let i = 0; i < xa.length; i++) diff |= xa[i] ^ xb[i];
  return diff === 0;
}

// Each shop has its OWN key = HMAC-SHA256(DEVICE_KEY, device id), printed by
// device-key.mjs. A leaked shop key therefore opens only that one shop.
async function deviceKeyFor(env, deviceId) {
  const enc = new TextEncoder();
  const key = await crypto.subtle.importKey(
    "raw", enc.encode(env.DEVICE_KEY), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]
  );
  const mac = await crypto.subtle.sign("HMAC", key, enc.encode(deviceId));
  return [...new Uint8Array(mac)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

// Authenticate a /api/* request. Returns { deviceId } or { response } (401/400).
async function authenticate(request, env) {
  const deviceId = request.headers.get("X-Device-Id");
  const deviceKey = request.headers.get("X-Device-Key");
  if (!deviceId || !deviceKey) {
    return { response: err(401, "missing X-Device-Id or X-Device-Key header") };
  }
  // M-8: device id must be a safe name of at most 64 chars (it lands in R2 keys
  // and D1 rows, so reject path tricks and oversized input up front).
  if (!SAFE_NAME_RE.test(deviceId) || deviceId.length > 64) {
    return { response: err(400, "invalid X-Device-Id") };
  }
  if (!env.DEVICE_KEY || !(await timingSafeEqualStr(deviceKey, await deviceKeyFor(env, deviceId)))) {
    return { response: err(401, "invalid device key") };
  }
  return { deviceId };
}

// H-12: the GET / dashboard exposes revenue and device health — fail closed.
// Accepts either X-Device-Key or HTTP Basic Auth (password = dashboard secret).
// Returns null when authenticated, otherwise a 401 Response.
async function authenticateDashboard(request, env) {
  const unauthorized = () =>
    new Response("Unauthorized", {
      status: 401,
      headers: { "WWW-Authenticate": 'Basic realm="POS Helper", charset="UTF-8"' },
    });
  // No DASHBOARD_KEY = no web page at all. The master key never opens it.
  const expected = env.DASHBOARD_KEY;
  if (!expected) {
    return err(404, "not found");
  }
  const deviceKey = request.headers.get("X-Device-Key");
  if (deviceKey && (await timingSafeEqualStr(deviceKey, expected))) {
    return null;
  }
  const authz = request.headers.get("Authorization") || "";
  if (authz.startsWith("Basic ")) {
    let decoded = "";
    try {
      decoded = atob(authz.slice("Basic ".length).trim());
    } catch {
      return unauthorized();
    }
    const idx = decoded.indexOf(":");
    const pw = idx >= 0 ? decoded.slice(idx + 1) : decoded;
    if (await timingSafeEqualStr(pw, expected)) {
      return null;
    }
  }
  return unauthorized();
}

// One open alert per (device, kind), shown on the / dashboard and auto-cleared on recovery.
async function raiseAlert(env, deviceId, kind, detail) {
  await env.DB.prepare(
    `INSERT OR IGNORE INTO alerts (device_id, kind, detail, created_at)
     SELECT ?, ?, ?, ?
     WHERE NOT EXISTS (
       SELECT 1 FROM alerts WHERE device_id = ? AND kind = ? AND acknowledged = 0
     )`
  ).bind(deviceId, kind, detail, nowIso(), deviceId, kind).run();
}

// Each shop has its OWN R2 bucket: device "shop-01" uses the binding
// BACKUPS_SHOP_01 from wrangler.toml. There is no shared fallback on purpose.
function bucketFor(env, deviceId) {
  return env["BACKUPS_" + deviceId.toUpperCase().replace(/[^A-Z0-9]/g, "_")] ?? null;
}

// First sight of a device_id: insert into devices (idempotent).
async function ensureDevice(env, deviceId) {
  const now = nowIso();
  await env.DB.prepare(
    "INSERT OR IGNORE INTO devices (device_id, created_at, last_seen) VALUES (?, ?, ?)"
  ).bind(deviceId, now, now).run();
}

// ---------- endpoint handlers ----------

function numOrNull(v) {
  return typeof v === "number" && Number.isFinite(v) ? Math.round(v) : null;
}

function floatOrNull(v) {
  return typeof v === "number" && Number.isFinite(v) ? Math.round(v * 10) / 10 : null;
}

function grafanaAuthHeader(user, apiKey) {
  return user ? `Basic ${btoa(`${user}:${apiKey}`)}` : `Bearer ${apiKey}`;
}

async function forwardLogsToLoki(env, deviceId, mode, version, events) {
  if (!env.GRAFANA_LOKI_URL || !env.GRAFANA_API_KEY || !events.length) return;
  const base = String(env.GRAFANA_LOKI_URL).replace(/\/+$/, "");
  const url = base.endsWith("/push") ? base : `${base}/loki/api/v1/push`;
  const byStream = new Map();
  for (const e of events) {
    const level = String(e.level || "warn");
    const subsystem = String(e.subsystem || "app");
    const key = `${level}\0${subsystem}`;
    let values = byStream.get(key);
    if (!values) {
      values = [];
      byStream.set(key, values);
    }
    const ms = Date.parse(e.ts);
    const ns = String(BigInt(Number.isFinite(ms) ? ms : Date.now()) * 1000000n);
    values.push([ns, `[${e.code || "EVENT"}] ${e.message || ""}`]);
  }
  const streams = [];
  for (const [key, values] of byStream) {
    const [level, subsystem] = key.split("\0");
    streams.push({
      stream: {
        app: "sahado-pos",
        device: deviceId,
        mode: mode || "unknown",
        version: version || "unknown",
        level,
        subsystem,
      },
      values,
    });
  }
  try {
    const resp = await fetch(url, {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: grafanaAuthHeader(env.GRAFANA_LOKI_USER, env.GRAFANA_API_KEY),
      },
      body: JSON.stringify({ streams }),
      signal: AbortSignal.timeout(5000),
    });
    if (!resp.ok) console.error("Grafana Loki push failed:", resp.status);
  } catch (e) {
    console.error("Grafana Loki push error:", e?.message || e);
  }
}

async function forwardMetricsToOtlp(env, deviceId, mode, version, sample) {
  if (!env.GRAFANA_OTLP_URL || !env.GRAFANA_API_KEY) return;
  const base = String(env.GRAFANA_OTLP_URL).replace(/\/+$/, "");
  const url = base.endsWith("/v1/metrics") ? base : `${base}/v1/metrics`;
  const timeUnixNano = String(BigInt(Date.now()) * 1000000n);
  const ramUsedPct =
    sample.ram_total_mb > 0 && sample.ram_avail_mb != null
      ? Math.round(((sample.ram_total_mb - sample.ram_avail_mb) / sample.ram_total_mb) * 1000) / 10
      : null;
  const diskUsedPct =
    sample.disk_total_mb > 0 && sample.disk_free_mb != null
      ? Math.round(((sample.disk_total_mb - sample.disk_free_mb) / sample.disk_total_mb) * 1000) / 10
      : null;
  const pairs = [
    ["pos_cpu_pct", sample.cpu_pct],
    ["pos_ram_total_mb", sample.ram_total_mb],
    ["pos_ram_avail_mb", sample.ram_avail_mb],
    ["pos_ram_used_pct", ramUsedPct],
    ["pos_process_rss_mb", sample.process_rss_mb],
    ["pos_process_handles", sample.process_handles],
    ["pos_disk_free_mb", sample.disk_free_mb],
    ["pos_disk_total_mb", sample.disk_total_mb],
    ["pos_disk_used_pct", diskUsedPct],
    ["pos_db_size_kb", sample.db_size_kb],
    ["pos_db_wal_kb", sample.db_wal_kb],
    ["pos_uptime_secs", sample.uptime_secs],
    ["pos_os_uptime_secs", sample.os_uptime_secs],
    ["pos_sales_today", sample.sales_today],
    ["pos_outbox_pending", sample.outbox_pending],
    ["pos_outbox_retry", sample.outbox_retry],
    ["pos_outbox_failed", sample.outbox_failed],
    ["pos_cert_days_left", sample.cert_days_left],
  ];
  const metrics = pairs
    .filter(([, v]) => typeof v === "number" && Number.isFinite(v))
    .map(([name, value]) => ({
      name,
      gauge: { dataPoints: [{ timeUnixNano, asDouble: value }] },
    }));
  if (!metrics.length) return;
  const payload = {
    resourceMetrics: [
      {
        resource: {
          attributes: [
            { key: "service.name", value: { stringValue: "sahado-pos" } },
            { key: "service.version", value: { stringValue: String(version || "unknown") } },
            { key: "device.id", value: { stringValue: deviceId } },
            { key: "deployment.environment", value: { stringValue: String(mode || "unknown") } },
          ],
        },
        scopeMetrics: [{ scope: { name: "pos-helper" }, metrics }],
      },
    ],
  };
  try {
    const resp = await fetch(url, {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        Authorization: grafanaAuthHeader(env.GRAFANA_OTLP_USER, env.GRAFANA_API_KEY),
      },
      body: JSON.stringify(payload),
      signal: AbortSignal.timeout(5000),
    });
    if (!resp.ok) console.error("Grafana OTLP push failed:", resp.status);
  } catch (e) {
    console.error("Grafana OTLP push error:", e?.message || e);
  }
}

async function handleHealth(request, env, deviceId, ctx) {
  let body;
  try {
    body = await request.json();
  } catch {
    return err(400, "invalid JSON body");
  }
  // Playground/training mode must never write metrics, health, diagnostics, logs,
  // alerts, or Grafana telemetry alongside real production shops.
  if (body.mode && body.mode !== "production") {
    return json({ ok: true, skipped: "non-production" });
  }
  await ensureDevice(env, deviceId);
  const now = nowIso();
  await env.DB.prepare(
    `INSERT INTO health
       (device_id, version, mode, outbox_pending, outbox_retry,
        outbox_waiting_for_cert, outbox_failed, last_pok, cert_days_left, ts, updated_at)
     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
     ON CONFLICT(device_id) DO UPDATE SET
       version = excluded.version, mode = excluded.mode,
       outbox_pending = excluded.outbox_pending, outbox_retry = excluded.outbox_retry,
       outbox_waiting_for_cert = excluded.outbox_waiting_for_cert,
       outbox_failed = excluded.outbox_failed,
       last_pok = excluded.last_pok, cert_days_left = excluded.cert_days_left,
       ts = excluded.ts, updated_at = excluded.updated_at`
  ).bind(
    deviceId,
    body.version ?? null,
    body.mode ?? null,
    body.outbox_pending ?? 0,
    body.outbox_retry ?? 0,
    body.outbox_waiting_for_cert ?? 0,
    body.outbox_failed ?? 0,
    body.last_pok ?? null,
    body.cert_days_left ?? null,
    typeof body.ts === "string" ? body.ts : now,
    now
  ).run();
  await env.DB.prepare("UPDATE devices SET last_seen = ? WHERE device_id = ?")
    .bind(now, deviceId).run();
  // M-9: auto-acknowledge alerts that have recovered — a healthy heartbeat
  // clears 'stale'; a drained outbox clears 'outbox_stuck'; a comfortable
  // certificate runway clears 'cert_expiring'.
  await env.DB.prepare(
    "UPDATE alerts SET acknowledged = 1 WHERE device_id = ? AND kind = 'stale' AND acknowledged = 0"
  ).bind(deviceId).run();
  if ((body.outbox_retry ?? 0) === 0 && (body.outbox_failed ?? 0) === 0) {
    await env.DB.prepare(
      "UPDATE alerts SET acknowledged = 1 WHERE device_id = ? AND kind = 'outbox_stuck' AND acknowledged = 0"
    ).bind(deviceId).run();
  }
  if (typeof body.cert_days_left === "number" && body.cert_days_left >= 14) {
    await env.DB.prepare(
      "UPDATE alerts SET acknowledged = 1 WHERE device_id = ? AND kind = 'cert_expiring' AND acknowledged = 0"
    ).bind(deviceId).run();
  }
  // Receipts the tax office rejected, or that cannot be signed, never fix
  // themselves — a person has to act.
  const failed = body.outbox_failed ?? 0;
  const waitingForCert = body.outbox_waiting_for_cert ?? 0;
  if (failed > 0 || waitingForCert > 0) {
    await raiseAlert(env, deviceId, "eet_blocked",
      `EET: ${failed} odmítnutých účtenek, ${waitingForCert} čeká na certifikát`);
  } else {
    await env.DB.prepare(
      "UPDATE alerts SET acknowledged = 1 WHERE device_id = ? AND kind = 'eet_blocked' AND acknowledged = 0"
    ).bind(deviceId).run();
  }
  // Store latest subsystem health + recent warn/error ops_events for remote
  // visibility on GET /, plus append-only 30-day history in device_events and
  // time-series RAM/perf samples in device_metrics.
  const healthLevel = ["ok", "warn", "error"].includes(body.health) ? body.health : "ok";
  const events = Array.isArray(body.recent_events) ? body.recent_events.slice(0, 25) : [];
  if (Array.isArray(body.statuses) || Array.isArray(body.recent_events) || typeof body.health === "string") {
    const statuses = Array.isArray(body.statuses) ? body.statuses.slice(0, 30) : [];
    const statusesJson = JSON.stringify(statuses).slice(0, 16000);
    const eventsJson = JSON.stringify(events).slice(0, 32000);
    try {
      await env.DB.prepare(
        `INSERT INTO device_diagnostics
           (device_id, health_level, lowspec, ram_mb, has_rollback, statuses_json, events_json, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(device_id) DO UPDATE SET
           health_level = excluded.health_level, lowspec = excluded.lowspec,
           ram_mb = excluded.ram_mb, has_rollback = excluded.has_rollback,
           statuses_json = excluded.statuses_json, events_json = excluded.events_json,
           updated_at = excluded.updated_at`
      ).bind(
        deviceId,
        healthLevel,
        body.lowspec ? 1 : 0,
        numOrNull(body.ram_mb),
        body.has_rollback ? 1 : 0,
        statusesJson,
        eventsJson,
        now
      ).run();
    } catch (_) {
      // Backwards-compatible if device_diagnostics table wasn't migrated yet.
    }
    const hwRow = statuses.find((s) => s && s.key === "hardware");
    if (hwRow && hwRow.level !== "ok") {
      await env.DB.prepare(
        `INSERT OR IGNORE INTO alerts (device_id, kind, detail, created_at)
         SELECT ?, 'hardware', ?, ?
         WHERE NOT EXISTS (
           SELECT 1 FROM alerts WHERE device_id = ? AND kind = 'hardware' AND acknowledged = 0
         )`
      ).bind(deviceId, String(hwRow.message || "hardware warning").slice(0, 300), now, deviceId).run();
    } else if (hwRow && hwRow.level === "ok") {
      await env.DB.prepare(
        "UPDATE alerts SET acknowledged = 1 WHERE device_id = ? AND kind = 'hardware' AND acknowledged = 0"
      ).bind(deviceId).run();
    }
  }

  // Append newly seen events to the 30-day device_events history table.
  const newEvents = [];
  for (const e of events) {
    if (!e || typeof e !== "object") continue;
    const evTs = String(e.ts || now).slice(0, 40);
    const evLevel = String(e.level || "warn").slice(0, 16);
    const evCode = String(e.code || "EVENT").slice(0, 64);
    const evSub = String(e.subsystem || "app").slice(0, 32);
    const evMsg = String(e.message || "").slice(0, 500);
    try {
      const res = await env.DB.prepare(
        `INSERT OR IGNORE INTO device_events
           (device_id, ts, level, code, subsystem, message, received_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)`
      ).bind(deviceId, evTs, evLevel, evCode, evSub, evMsg, now).run();
      if ((res?.meta?.changes ?? 0) > 0) {
        newEvents.push({ ts: evTs, level: evLevel, code: evCode, subsystem: evSub, message: evMsg });
      }
    } catch (_) {}
  }

  // Record a time-series PC & app metrics sample.
  const sample = {
    cpu_pct: floatOrNull(body.cpu_pct),
    ram_total_mb: numOrNull(body.ram_mb),
    ram_avail_mb: numOrNull(body.ram_avail_mb),
    process_rss_mb: numOrNull(body.process_rss_mb),
    process_handles: numOrNull(body.process_handles),
    disk_free_mb: numOrNull(body.disk_free_mb),
    disk_total_mb: numOrNull(body.disk_total_mb),
    db_size_kb: numOrNull(body.db_size_kb),
    db_wal_kb: numOrNull(body.db_wal_kb),
    uptime_secs: numOrNull(body.uptime_secs),
    os_uptime_secs: numOrNull(body.os_uptime_secs),
    sales_today: numOrNull(body.sales_today),
    outbox_pending: numOrNull(body.outbox_pending) ?? 0,
    outbox_retry: numOrNull(body.outbox_retry) ?? 0,
    outbox_failed: numOrNull(body.outbox_failed) ?? 0,
    cert_days_left: numOrNull(body.cert_days_left),
  };
  try {
    await env.DB.prepare(
      `INSERT INTO device_metrics
         (device_id, ts, cpu_pct, ram_total_mb, ram_avail_mb, process_rss_mb, process_handles,
          disk_free_mb, disk_total_mb, db_size_kb, db_wal_kb, uptime_secs, os_uptime_secs,
          sales_today, outbox_pending, outbox_retry, outbox_failed, health_level)
       VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`
    ).bind(
      deviceId,
      now,
      sample.cpu_pct,
      sample.ram_total_mb,
      sample.ram_avail_mb,
      sample.process_rss_mb,
      sample.process_handles,
      sample.disk_free_mb,
      sample.disk_total_mb,
      sample.db_size_kb,
      sample.db_wal_kb,
      sample.uptime_secs,
      sample.os_uptime_secs,
      sample.sales_today,
      sample.outbox_pending,
      sample.outbox_retry,
      sample.outbox_failed,
      healthLevel
    ).run();
  } catch (_) {}

  // Optional non-blocking forwarding to Grafana Cloud (Loki + OTLP Metrics).
  if (env.GRAFANA_API_KEY && (env.GRAFANA_LOKI_URL || env.GRAFANA_OTLP_URL)) {
    const forward = Promise.allSettled([
      forwardLogsToLoki(env, deviceId, body.mode, body.version, newEvents),
      forwardMetricsToOtlp(env, deviceId, body.mode, body.version, sample),
    ]);
    if (ctx && typeof ctx.waitUntil === "function") {
      ctx.waitUntil(forward);
    } else {
      await forward;
    }
  }
  return json({ ok: true });
}

async function handleSalesSummaryPost(request, env, deviceId) {
  let body;
  try {
    body = await request.json();
  } catch {
    return err(400, "invalid JSON body");
  }
  const date = body.date;
  if (typeof date !== "string" || !DATE_RE.test(date)) {
    return err(400, "date must be YYYY-MM-DD");
  }
  // P2-22: training/playground sales must never overwrite real production totals.
  if (body.mode && body.mode !== "production") {
    return json({ ok: true, skipped: "non-production" });
  }
  await ensureDevice(env, deviceId);
  // H-13: pos-app sends exact haléře in *_hale AND whole korunas in *_czk.
  // Prefer *_hale (converted) so old 100×-inflated payloads can't poison totals.
  const toCzk = (hale, czk) =>
    typeof hale === "number" ? Math.round(hale / 100) : (typeof czk === "number" ? Math.round(czk) : 0);
  await env.DB.prepare(
    `INSERT OR REPLACE INTO sales_summary
       (device_id, date, receipts, gross_czk, cash_czk, card_czk, storno_czk, vat_czk)
     VALUES (?, ?, ?, ?, ?, ?, ?, ?)`
  ).bind(
    deviceId, date,
    body.receipts ?? 0,
    toCzk(body.gross_hale, body.gross_czk),
    toCzk(body.cash_hale, body.cash_czk),
    toCzk(body.card_hale, body.card_czk),
    toCzk(body.storno_hale, body.storno_czk),
    toCzk(body.vat_hale, body.vat_czk)
  ).run();
  return json({ ok: true });
}

async function handleSalesGet(url, env, deviceId) {
  const from = url.searchParams.get("from");
  const to = url.searchParams.get("to");
  if (!from || !to || !DATE_RE.test(from) || !DATE_RE.test(to)) {
    return err(400, "query params from and to must be YYYY-MM-DD");
  }
  const { results } = await env.DB.prepare(
    `SELECT date, receipts, gross_czk, cash_czk, card_czk, storno_czk, vat_czk
     FROM sales_summary
     WHERE device_id = ? AND date >= ? AND date <= ?
     ORDER BY date`
  ).bind(deviceId, from, to).all();
  return json({ rows: results ?? [] });
}

// ---------- backups ----------
//
// A restore point is a zip of one SQLite file, stored as numbered parts of at most
// MAX_PART_BYTES each. Parts are staged under a fresh upload id. One D1 batch then
// publishes the restore point and drops the one it replaces. Until that batch
// commits, the previous restore point is untouched and still restorable, and the
// old objects are removed only after the new one is in place.
// Every request names its mode. The mode is never read from a name.

function parseMode(value) {
  return MODES.includes(value) ? value : null;
}

function newUploadId() {
  return [...crypto.getRandomValues(new Uint8Array(16))].map((b) => b.toString(16).padStart(2, "0")).join("");
}

const partKey = (deviceId, uploadId, index) =>
  `${deviceId}/chunks/${uploadId}/${String(index).padStart(5, "0")}`;
const objectKey = (deviceId, name) => `${deviceId}/${name}`;

// A name must start with this device and this mode, so a request cannot file a
// backup under another shop's name or under the other mode.
function nameBelongs(name, deviceId, mode) {
  return typeof name === "string" && SAFE_NAME_RE.test(name) && name.startsWith(`${deviceId}_${mode}_`);
}

async function objectExists(bucket, key) {
  const found = typeof bucket.head === "function" ? await bucket.head(key) : await bucket.get(key);
  return found !== null && found !== undefined;
}

function installIdFromBackup(row, deviceId, mode) {
  if (row.manifest_json) {
    try {
      const m = JSON.parse(row.manifest_json);
      if (typeof m.install_id === "string" && m.install_id.trim()) {
        return m.install_id.trim();
      }
    } catch (_) {}
  }
  const prefix = `${deviceId}_${mode}_`;
  let rest = typeof row.name === "string" && row.name.startsWith(prefix)
    ? row.name.slice(prefix.length)
    : "";
  rest = rest.replace(/(\.db)?\.zip$/i, "");
  const match = rest.match(/^\d{4}-\d{2}-\d{2}_([A-Za-z0-9._-]+)$/);
  return match ? match[1] : "";
}

async function latestBackup(env, deviceId, mode, installFilter = "") {
  if (installFilter) {
    const { results } = await env.DB.prepare(
      `SELECT id, name, size_bytes, sha256, format, upload_id, manifest_json, uploaded_at
       FROM backups WHERE device_id = ? AND mode = ? ORDER BY id DESC`
    ).bind(deviceId, mode).all();
    return (results ?? []).find((r) => installIdFromBackup(r, deviceId, mode) === installFilter) ?? null;
  }
  return env.DB.prepare(
    `SELECT id, name, size_bytes, sha256, format, upload_id, manifest_json, uploaded_at
     FROM backups WHERE device_id = ? AND mode = ? ORDER BY id DESC LIMIT 1`
  ).bind(deviceId, mode).first();
}

async function uploadIsCommitted(env, deviceId, uploadId) {
  const row = await env.DB.prepare("SELECT id FROM backups WHERE device_id = ? AND upload_id = ?")
    .bind(deviceId, uploadId).first();
  return row !== null && row !== undefined;
}

// Returns false when the index already holds different content.
async function stagePart(env, bucket, deviceId, uploadId, mode, index, body, sha256) {
  const existing = await env.DB.prepare(
    "SELECT mode, size_bytes, sha256 FROM backup_parts WHERE device_id = ? AND upload_id = ? AND part_index = ?"
  ).bind(deviceId, uploadId, index).first();
  if (existing && (existing.mode !== mode || existing.size_bytes !== body.byteLength || existing.sha256 !== sha256)) {
    return false;
  }
  if (!existing) {
    await env.DB.prepare(
      `INSERT INTO backup_parts (device_id, upload_id, mode, part_index, size_bytes, sha256, uploaded_at)
       VALUES (?, ?, ?, ?, ?, ?, ?)`
    ).bind(deviceId, uploadId, mode, index, body.byteLength, sha256, nowIso()).run();
  }
  // Written again even when the row exists, so a retry repairs an object lost after its row.
  await bucket.put(partKey(deviceId, uploadId, index), body);
  return true;
}

async function handleBackupPartPost(request, url, env, deviceId) {
  const bucket = bucketFor(env, deviceId);
  if (!bucket) return err(409, `no backup bucket configured for device ${deviceId}`);
  const uploadId = url.searchParams.get("upload") ?? "";
  const mode = parseMode(url.searchParams.get("mode"));
  const index = Number(url.searchParams.get("index"));
  const sha256 = url.searchParams.get("sha256") ?? "";
  if (!UPLOAD_ID_RE.test(uploadId)) return err(400, "query param upload must be a valid upload id");
  if (!mode) return err(400, "query param mode must be playground or production");
  if (!Number.isInteger(index) || index < 0 || index >= MAX_PARTS) {
    return err(400, `query param index must be 0 to ${MAX_PARTS - 1}`);
  }
  if (!SHA256_RE.test(sha256)) return err(400, "query param sha256 must be a lowercase hex SHA-256");
  const cl = request.headers.get("Content-Length");
  if (cl !== null && Number(cl) > MAX_PART_BYTES) return err(413, "backup part exceeds 50 MB limit");
  const body = await request.arrayBuffer();
  if (body.byteLength === 0) return err(400, "empty backup part");
  if (body.byteLength > MAX_PART_BYTES) return err(413, "backup part exceeds 50 MB limit");
  if ((await sha256Hex(body)) !== sha256) return err(400, "backup part does not match its sha256");
  if (await uploadIsCommitted(env, deviceId, uploadId)) return err(409, "upload already committed");
  if (!(await stagePart(env, bucket, deviceId, uploadId, mode, index, body, sha256))) {
    return err(409, "part index already staged with different content");
  }
  return json({ ok: true, index, size: body.byteLength });
}

function manifestProblem(m, deviceId, mode) {
  if (!m || typeof m !== "object") return "manifest must be a JSON object";
  if (m.format_version !== MANIFEST_VERSION) return "unsupported manifest format_version";
  if (m.mode !== mode) return "manifest mode does not match the request mode";
  if (!nameBelongs(m.name, deviceId, mode)) return "manifest name must start with this device and mode";
  if (!SHA256_RE.test(m.sha256)) return "manifest sha256 must be a lowercase hex SHA-256";
  if (!Array.isArray(m.parts) || m.parts.length < 1 || m.parts.length > MAX_PARTS) {
    return `manifest needs 1 to ${MAX_PARTS} parts`;
  }
  let total = 0;
  for (let i = 0; i < m.parts.length; i++) {
    const part = m.parts[i];
    if (part?.index !== i) return "manifest parts must be numbered 0, 1, 2 in order";
    if (!Number.isInteger(part.size) || part.size <= 0 || part.size > MAX_PART_BYTES) {
      return `part ${i} has an invalid size`;
    }
    if (!SHA256_RE.test(part.sha256)) return `part ${i} has an invalid sha256`;
    total += part.size;
  }
  if (m.total_size !== total) return "manifest total_size does not match its parts";
  return null;
}

async function removeBackup(env, bucket, deviceId, row) {
  if (row.format !== "chunked") {
    await bucket.delete(objectKey(deviceId, row.name));
    return;
  }
  const { results } = await env.DB.prepare(
    "SELECT part_index FROM backup_parts WHERE device_id = ? AND upload_id = ?"
  ).bind(deviceId, row.upload_id).all();
  for (const part of results ?? []) {
    await bucket.delete(partKey(deviceId, row.upload_id, part.part_index));
  }
  await env.DB.prepare("DELETE FROM backup_parts WHERE device_id = ? AND upload_id = ?")
    .bind(deviceId, row.upload_id).run();
}

// Keeps up to BACKUPS_KEPT restore points PER INSTALLATION of one mode, and
// NEVER deletes the last remaining backup of any installation so a replacement
// PC can never push out and erase an older PC's backups (P1-10).
async function pruneBackups(env, bucket, deviceId, mode) {
  const { results } = await env.DB.prepare(
    "SELECT id, name, format, upload_id, manifest_json FROM backups WHERE device_id = ? AND mode = ? ORDER BY id DESC"
  ).bind(deviceId, mode).all();
  const byInstall = new Map();
  for (const row of results ?? []) {
    const key = installIdFromBackup(row, deviceId, mode);
    let list = byInstall.get(key);
    if (!list) {
      list = [];
      byInstall.set(key, list);
    }
    list.push(row);
  }
  const keepPerInstall = Math.max(1, BACKUPS_KEPT);
  for (const group of byInstall.values()) {
    for (const row of group.slice(keepPerInstall)) {
      await env.DB.prepare("DELETE FROM backups WHERE id = ?").bind(row.id).run();
      await removeBackup(env, bucket, deviceId, row);
    }
  }
}

// Removes parts of uploads that never committed (interrupted transfers) after a day.
async function sweepStaging(env, bucket, deviceId) {
  const cutoff = new Date(Date.now() - STAGING_TTL_MS).toISOString();
  const { results } = await env.DB.prepare(
    `SELECT DISTINCT upload_id FROM backup_parts
     WHERE device_id = ? AND uploaded_at < ?
       AND upload_id NOT IN (SELECT upload_id FROM backups WHERE device_id = ? AND upload_id IS NOT NULL)`
  ).bind(deviceId, cutoff, deviceId).all();
  for (const { upload_id: uploadId } of results ?? []) {
    const { results: parts } = await env.DB.prepare(
      "SELECT part_index FROM backup_parts WHERE device_id = ? AND upload_id = ?"
    ).bind(deviceId, uploadId).all();
    for (const part of parts ?? []) await bucket.delete(partKey(deviceId, uploadId, part.part_index));
    await env.DB.prepare("DELETE FROM backup_parts WHERE device_id = ? AND upload_id = ?")
      .bind(deviceId, uploadId).run();
  }
}

// Publishes a staged upload as the newest restore point of its mode.
function isOlderThanExisting(incoming, existingRow) {
  if (!existingRow?.manifest_json) return false;
  let existing;
  try {
    existing = JSON.parse(existingRow.manifest_json);
  } catch {
    return false;
  }
  if (!existing || typeof existing !== "object") return false;
  const sameInstall =
    (!existing.install_id && !incoming.install_id) ||
    (existing.install_id && incoming.install_id && existing.install_id === incoming.install_id);
  if (!sameInstall) return false;
  const exCap = typeof existing.captured_at === "string" ? Date.parse(existing.captured_at) : NaN;
  const inCap = typeof incoming.captured_at === "string" ? Date.parse(incoming.captured_at) : NaN;
  if (!Number.isNaN(exCap) && !Number.isNaN(inCap) && exCap > inCap) return true;
  if (
    Number.isInteger(existing.last_receipt_no) &&
    Number.isInteger(incoming.last_receipt_no) &&
    existing.last_receipt_no > incoming.last_receipt_no
  ) {
    return true;
  }
  return false;
}

async function commitBackup(env, bucket, deviceId, uploadId, manifest) {
  const { name, mode, sha256, total_size: size, parts } = manifest;
  const committed = await env.DB.prepare(
    "SELECT name, size_bytes, sha256 FROM backups WHERE device_id = ? AND upload_id = ?"
  ).bind(deviceId, uploadId).first();
  if (committed) {
    const same = committed.name === name && committed.size_bytes === size && committed.sha256 === sha256;
    return same
      ? json({ ok: true, name, size, parts: parts.length, replay: true })
      : err(409, "upload id was committed with different content");
  }
  const { results: staged } = await env.DB.prepare(
    "SELECT part_index, size_bytes, sha256, mode FROM backup_parts WHERE device_id = ? AND upload_id = ? ORDER BY part_index"
  ).bind(deviceId, uploadId).all();
  if ((staged ?? []).length !== parts.length) return err(409, "not every part of the backup is stored");
  for (const [i, part] of parts.entries()) {
    const have = staged[i];
    if (have.part_index !== part.index || have.size_bytes !== part.size
        || have.sha256 !== part.sha256 || have.mode !== mode) {
      return err(409, `part ${part.index} does not match the stored copy`);
    }
    if (!(await objectExists(bucket, partKey(deviceId, uploadId, part.index)))) {
      return err(409, `part ${part.index} is missing from storage`);
    }
  }
  const { results: replaced } = await env.DB.prepare(
    "SELECT id, name, format, upload_id, manifest_json FROM backups WHERE device_id = ? AND name = ?"
  ).bind(deviceId, name).all();
  for (const row of replaced ?? []) {
    if (row.upload_id !== uploadId && isOlderThanExisting(manifest, row)) {
      await removeBackup(env, bucket, deviceId, { format: "chunked", upload_id: uploadId });
      return err(409, "a newer backup for this name is already stored");
    }
  }
  const installId = typeof manifest.install_id === "string" ? manifest.install_id : "";
  const capturedAt = typeof manifest.captured_at === "string" ? manifest.captured_at : null;
  const lastReceiptNo = Number.isInteger(manifest.last_receipt_no) ? manifest.last_receipt_no : null;
  // Atomic conditional publish inside a single D1 batch (no TOCTOU window
  // between the freshness check and INSERT/DELETE when two uploads overlap).
  const [insertRes] = await env.DB.batch([
    env.DB.prepare(
      `INSERT INTO backups (device_id, name, size_bytes, sha256, uploaded_at, mode, format, upload_id, manifest_json)
       SELECT ?, ?, ?, ?, ?, ?, 'chunked', ?, ?
       WHERE NOT EXISTS (
         SELECT 1 FROM backups existing
         WHERE existing.device_id = ? AND existing.name = ? AND existing.upload_id IS NOT ?
           AND COALESCE(json_extract(existing.manifest_json, '$.install_id'), '') = ?
           AND (
             (json_extract(existing.manifest_json, '$.captured_at') IS NOT NULL AND ? IS NOT NULL
              AND json_extract(existing.manifest_json, '$.captured_at') > ?)
             OR
             (json_extract(existing.manifest_json, '$.last_receipt_no') IS NOT NULL AND ? IS NOT NULL
              AND CAST(json_extract(existing.manifest_json, '$.last_receipt_no') AS INTEGER) > ?)
           )
       )`
    ).bind(
      deviceId, name, size, sha256, nowIso(), mode, uploadId, JSON.stringify(manifest),
      deviceId, name, uploadId, installId,
      capturedAt, capturedAt,
      lastReceiptNo, lastReceiptNo
    ),
    env.DB.prepare(
      `DELETE FROM backups
       WHERE device_id = ? AND name = ? AND upload_id IS NOT ?
         AND EXISTS (SELECT 1 FROM backups WHERE device_id = ? AND name = ? AND upload_id = ?)`
    ).bind(deviceId, name, uploadId, deviceId, name, uploadId),
  ]);
  if ((insertRes?.meta?.changes ?? 0) === 0) {
    await removeBackup(env, bucket, deviceId, { format: "chunked", upload_id: uploadId });
    return err(409, "a newer backup for this name is already stored");
  }
  // The new restore point is published. Cleanup failures only leave garbage that the next
  // commit or the 24 h sweep removes; they must not turn a published backup into an error.
  try {
    for (const row of replaced ?? []) {
      if (row.upload_id !== uploadId) await removeBackup(env, bucket, deviceId, row);
    }
    await env.DB.prepare(
      "UPDATE alerts SET acknowledged = 1 WHERE device_id = ? AND kind = 'backup_stale' AND acknowledged = 0"
    ).bind(deviceId).run();
    await pruneBackups(env, bucket, deviceId, mode);
    await sweepStaging(env, bucket, deviceId);
  } catch (e) {
    console.warn(`backup cleanup after commit failed: ${e?.message ?? e}`);
  }
  return json({ ok: true, name, size, parts: parts.length });
}

async function handleBackupCommitPost(request, url, env, deviceId) {
  const bucket = bucketFor(env, deviceId);
  if (!bucket) return err(409, `no backup bucket configured for device ${deviceId}`);
  const uploadId = url.searchParams.get("upload") ?? "";
  const mode = parseMode(url.searchParams.get("mode"));
  if (!UPLOAD_ID_RE.test(uploadId)) return err(400, "query param upload must be a valid upload id");
  if (!mode) return err(400, "query param mode must be playground or production");
  let manifest;
  try {
    manifest = await request.json();
  } catch {
    return err(400, "invalid manifest JSON");
  }
  const problem = manifestProblem(manifest, deviceId, mode);
  if (problem) return err(400, problem);
  return commitBackup(env, bucket, deviceId, uploadId, manifest);
}

// A single-object upload from a register built before chunking: one part, one commit.
async function handleBackupPost(request, url, env, deviceId) {
  const bucket = bucketFor(env, deviceId);
  if (!bucket) return err(409, `no backup bucket configured for device ${deviceId}`);
  const name = url.searchParams.get("name");
  const mode = parseMode(url.searchParams.get("mode"));
  if (!mode) return err(400, "query param mode must be playground or production");
  if (!nameBelongs(name, deviceId, mode)) {
    return err(400, "query param name must start with this device and mode");
  }
  const cl = request.headers.get("Content-Length");
  if (cl !== null && Number(cl) > MAX_PART_BYTES) return err(413, "backup exceeds 50 MB limit");
  const body = await request.arrayBuffer();
  if (body.byteLength === 0) return err(400, "empty backup");
  if (body.byteLength > MAX_PART_BYTES) return err(413, "backup exceeds 50 MB limit");
  const sha256 = await sha256Hex(body);
  const uploadId = newUploadId();
  if (!(await stagePart(env, bucket, deviceId, uploadId, mode, 0, body, sha256))) {
    return err(409, "part index already staged with different content");
  }
  return commitBackup(env, bucket, deviceId, uploadId, {
    format_version: MANIFEST_VERSION,
    mode,
    name,
    total_size: body.byteLength,
    sha256,
    parts: [{ index: 0, size: body.byteLength, sha256 }],
  });
}

// Streams the parts one at a time, so the Worker never holds a whole backup in memory.
function streamParts(bucket, deviceId, uploadId, parts) {
  let next = 0;
  return new ReadableStream({
    async pull(controller) {
      if (next >= parts.length) {
        controller.close();
        return;
      }
      const index = parts[next++].part_index;
      const object = await bucket.get(partKey(deviceId, uploadId, index));
      if (!object) {
        controller.error(new Error(`part ${index} missing from storage`));
        return;
      }
      controller.enqueue(new Uint8Array(await object.arrayBuffer()));
    },
  });
}

async function handleBackupLatest(url, env, deviceId) {
  const bucket = bucketFor(env, deviceId);
  if (!bucket) return err(409, `no backup bucket configured for device ${deviceId}`);
  const mode = parseMode(url.searchParams.get("mode"));
  if (!mode) return err(400, "query param mode must be playground or production");
  const installFilter = (url.searchParams.get("install") ?? "").trim();
  const row = await latestBackup(env, deviceId, mode, installFilter);
  if (!row) return err(404, `no ${mode} backups for this device`);
  const headers = { "Content-Type": OCTET_CT, "X-Backup-Name": row.name, "X-Backup-Sha256": row.sha256 };
  if (row.format !== "chunked") {
    const object = await bucket.get(objectKey(deviceId, row.name));
    if (!object) return err(404, "backup object missing in R2");
    return new Response(object.body, { status: 200, headers });
  }
  const { results } = await env.DB.prepare(
    "SELECT part_index FROM backup_parts WHERE device_id = ? AND upload_id = ? ORDER BY part_index"
  ).bind(deviceId, row.upload_id).all();
  if (!results?.length) return err(404, "backup parts missing in R2");
  return new Response(streamParts(bucket, deviceId, row.upload_id, results), {
    status: 200,
    headers: { ...headers, "Content-Length": String(row.size_bytes) },
  });
}

async function handleBackupManifest(url, env, deviceId) {
  const mode = parseMode(url.searchParams.get("mode"));
  if (!mode) return err(400, "query param mode must be playground or production");
  const installFilter = (url.searchParams.get("install") ?? "").trim();
  const row = await latestBackup(env, deviceId, mode, installFilter);
  if (!row) return err(404, `no ${mode} backups for this device`);
  if (row.format !== "chunked") {
    return json({ format: "object", name: row.name, size: row.size_bytes, sha256: row.sha256 });
  }
  return json({ format: "chunked", upload_id: row.upload_id, ...JSON.parse(row.manifest_json ?? "{}") });
}

async function handleBackupPart(url, env, deviceId) {
  const bucket = bucketFor(env, deviceId);
  if (!bucket) return err(409, `no backup bucket configured for device ${deviceId}`);
  const uploadId = url.searchParams.get("upload") ?? "";
  const mode = parseMode(url.searchParams.get("mode"));
  const index = Number(url.searchParams.get("index"));
  if (!UPLOAD_ID_RE.test(uploadId)) return err(400, "query param upload must be a valid upload id");
  if (!mode) return err(400, "query param mode must be playground or production");
  if (!Number.isInteger(index) || index < 0 || index >= MAX_PARTS) return err(400, "query param index is out of range");
  const owned = await env.DB.prepare("SELECT id FROM backups WHERE device_id = ? AND upload_id = ? AND mode = ?")
    .bind(deviceId, uploadId, mode).first();
  const part = owned
    ? await env.DB.prepare(
      "SELECT size_bytes, sha256 FROM backup_parts WHERE device_id = ? AND upload_id = ? AND part_index = ?"
    ).bind(deviceId, uploadId, index).first()
    : null;
  if (!part) return err(404, "no such backup part");
  const object = await bucket.get(partKey(deviceId, uploadId, index));
  if (!object) return err(404, "backup part missing in R2");
  return new Response(object.body, {
    status: 200,
    headers: { "Content-Type": OCTET_CT, "X-Part-Sha256": part.sha256, "X-Part-Size": String(part.size_bytes) },
  });
}

async function handleBackupsList(url, env, deviceId) {
  const mode = parseMode(url.searchParams.get("mode"));
  if (!mode) return err(400, "query param mode must be playground or production");
  const { results } = await env.DB.prepare(
    "SELECT name, size_bytes AS size, uploaded_at, manifest_json FROM backups WHERE device_id = ? AND mode = ? ORDER BY uploaded_at DESC"
  ).bind(deviceId, mode).all();
  const backups = (results ?? []).map((r) => ({
    name: r.name,
    size: r.size,
    uploaded_at: r.uploaded_at,
    install_id: installIdFromBackup(r, deviceId, mode) || undefined,
  }));
  return json({ backups });
}

// A copy of each sale, sent seconds after it is made; a restore adds them to the
// last full backup. A changed sale (tax office confirmed it) overwrites itself.
const SALE_BATCH = 20;
const SALE_PAGE = 200;

async function handleSalesLogPost(request, env, deviceId) {
  let body;
  try {
    body = await request.json();
  } catch {
    return err(400, "invalid JSON body");
  }
  const { mode, install, sales } = body;
  if (!["playground", "production"].includes(mode) || !SAFE_NAME_RE.test(install || "")) {
    return err(400, "bad mode or install");
  }
  if (!Array.isArray(sales) || sales.length > SALE_BATCH) return err(400, "bad sales");
  if (sales.some((s) => !Number.isInteger(s?.receipt_no) || typeof s.record !== "object")) {
    return err(400, "bad sale");
  }
  const now = nowIso();
  for (const sale of sales) {
    await env.DB.prepare(
      `INSERT OR REPLACE INTO sales_log (device_id, mode, install_id, receipt_no, record, uploaded_at)
       VALUES (?, ?, ?, ?, ?, ?)`
    ).bind(deviceId, mode, install, sale.receipt_no, JSON.stringify(sale.record), now).run();
  }
  // Only a copy older than BACKUPS_KEPT days AND holding a sale that the newest restore point
  // of this same installation verifiably contains is pruned. Another installation's backup,
  // an upload time, or a manifest without coverage proves nothing, so the copy is kept.
  const coverage = snapshotCoverage(await latestBackup(env, deviceId, mode, install), deviceId, mode, install);
  if (coverage) {
    const cutoff = new Date(Date.now() - BACKUPS_KEPT * 86400000).toISOString();
    await env.DB.prepare(
      `DELETE FROM sales_log
       WHERE device_id = ? AND mode = ? AND install_id = ? AND receipt_no <= ? AND uploaded_at < ?`
    ).bind(deviceId, mode, install, coverage.lastReceiptNo, cutoff).run();
  }
  return json({ ok: true, stored: sales.length });
}

// The newest sale receipt number a committed restore point holds, or null. Only a chunked
// manifest that names its install, its newest receipt and its capture time proves coverage.
function snapshotCoverage(row, deviceId, mode, install) {
  if (!row || row.format !== "chunked" || !row.manifest_json) return null;
  let manifest;
  try {
    manifest = JSON.parse(row.manifest_json);
  } catch (_) {
    return null;
  }
  const lastReceiptNo = manifest?.last_receipt_no;
  if (!Number.isSafeInteger(lastReceiptNo) || lastReceiptNo < 0) return null;
  if (typeof manifest.captured_at !== "string" || Number.isNaN(Date.parse(manifest.captured_at))) return null;
  if (installIdFromBackup(row, deviceId, mode) !== install) return null;
  return { lastReceiptNo };
}

async function handleSalesLogGet(url, env, deviceId) {
  const q = (name) => url.searchParams.get(name) || "";
  const { results } = await env.DB.prepare(
    `SELECT receipt_no, record FROM sales_log
     WHERE device_id = ? AND mode = ? AND install_id = ? AND uploaded_at >= ? AND receipt_no > ?
     ORDER BY receipt_no LIMIT ${SALE_PAGE}`
  ).bind(deviceId, q("mode"), q("install"), q("since"), Number(q("after")) || 0).all();
  const rows = results ?? [];
  return json({
    sales: rows.map((r) => JSON.parse(r.record)),
    next: rows.length === SALE_PAGE ? rows[rows.length - 1].receipt_no : null,
  });
}

// Yearly archives: kept for good, apart from the rotating backups, so they are
// never pruned and never returned as "the latest backup".
const archiveKey = (deviceId, name) => `${deviceId}/archive/${name}`;

async function handleArchivePost(request, url, env, deviceId) {
  const bucket = bucketFor(env, deviceId);
  if (!bucket) return err(409, `no backup bucket configured for device ${deviceId}`);
  const name = url.searchParams.get("name");
  const mode = parseMode(url.searchParams.get("mode"));
  if (!mode) return err(400, "query param mode must be playground or production");
  if (!name || !SAFE_NAME_RE.test(name) || !name.startsWith(`archive_${mode}_`) || !name.endsWith(".db.zip")) {
    return err(400, "bad archive name");
  }
  const body = await request.arrayBuffer();
  if (body.byteLength === 0) return err(400, "empty archive");
  if (body.byteLength > MAX_BACKUP_BYTES) return err(413, "archive exceeds 50 MB limit");
  // A year is never replaced. The same bytes again are a harmless retry; other bytes under
  // the same name are refused, so the register keeps its copy and says so.
  const key = archiveKey(deviceId, name);
  const sha256 = await sha256Hex(body);
  const stored = await bucket.head(key);
  if (stored) {
    const have = await storedArchiveDigest(bucket, key, stored);
    if (have === sha256) return json({ ok: true, name, sha256, replay: true });
    return json({ error: "archive name already stored with different content", name, sha256: have }, 409);
  }
  await bucket.put(key, body, { customMetadata: { sha256 } });
  return json({ ok: true, name, sha256 });
}

// Archives stored before digests were recorded carry no metadata, so their digest is computed
// from the stored bytes.
async function storedArchiveDigest(bucket, key, stored) {
  if (stored.customMetadata?.sha256) return stored.customMetadata.sha256;
  const object = await bucket.get(key);
  return sha256Hex(await object.arrayBuffer());
}

async function handleArchiveGet(url, env, deviceId) {
  const bucket = bucketFor(env, deviceId);
  if (!bucket) return err(409, `no backup bucket configured for device ${deviceId}`);
  const name = url.searchParams.get("name");
  if (!name || !SAFE_NAME_RE.test(name)) return err(400, "bad archive name");
  const object = await bucket.get(archiveKey(deviceId, name));
  if (!object) return err(404, "no such archive");
  return new Response(object.body, { status: 200, headers: { "Content-Type": OCTET_CT } });
}

// `digests` maps each archive whose SHA-256 was recorded to that digest. An archive without
// one is compared by its bytes instead.
async function handleArchiveList(env, deviceId) {
  const bucket = bucketFor(env, deviceId);
  if (!bucket) return err(409, `no backup bucket configured for device ${deviceId}`);
  const prefix = archiveKey(deviceId, "");
  const listed = await bucket.list({ prefix, include: ["customMetadata"] });
  const archives = [];
  const digests = {};
  for (const o of listed.objects) {
    const name = o.key.slice(prefix.length);
    archives.push(name);
    if (o.customMetadata?.sha256) digests[name] = o.customMetadata.sha256;
  }
  return json({ archives, digests });
}

const EMAIL_RE = /^[^\s@,;<>"'\r\n]+@[^\s@,;<>"'\r\n]+\.[^\s@,;<>"'\r\n]+$/;
const BASE64_RE = /^[A-Za-z0-9+/=\r\n]*$/;
const MAX_MAIL_TEXT = 200_000;
const MAX_MAIL_ATTACHMENTS = 10;
const MAX_MAIL_ATTACHMENTS_B64 = 14 * 1024 * 1024;

function parseMailFrom(raw) {
  const s = String(raw || "").trim();
  const m = s.match(/^(.+?)\s*<([^<>\s]+)>$/);
  if (m) {
    const email = m[2].trim();
    const name = m[1].trim().replace(/^["']|["']$/g, "");
    return EMAIL_RE.test(email) ? { name: name || undefined, email } : null;
  }
  return EMAIL_RE.test(s) ? { email: s } : null;
}

function isRecipientAllowed(to, env, deviceId) {
  const perDeviceKey = "MAIL_ALLOWLIST_" + deviceId.toUpperCase().replace(/[^A-Z0-9]/g, "_");
  const raw = String(env[perDeviceKey] ?? env.MAIL_ALLOWLIST ?? "").trim();
  if (!raw) return true;
  const target = to.toLowerCase();
  const entries = raw
    .split(/[,;\s]+/)
    .map((s) => s.trim().toLowerCase())
    .filter(Boolean);
  if (entries.length === 0) return true;
  return entries.some((entry) =>
    entry.startsWith("@") ? target.endsWith(entry) : target === entry
  );
}

async function handleMailSend(request, env, deviceId) {
  const mailFrom = String(env.MAIL_FROM || "").trim();
  const sender = parseMailFrom(mailFrom);
  const brevoKey = String(env.BREVO_API_KEY || "").trim();
  const resendKey = String(env.RESEND_API_KEY || "").trim();
  if (!sender || (!brevoKey && !resendKey)) {
    return err(
      503,
      "cloud email relay is not configured (set MAIL_FROM and BREVO_API_KEY or RESEND_API_KEY)"
    );
  }
  let body;
  try {
    body = await request.json();
  } catch {
    return err(400, "invalid JSON");
  }
  const to = String(body?.to || "").trim();
  if (!to || to.length > 254 || !EMAIL_RE.test(to)) {
    return err(400, "invalid recipient email");
  }
  // P1-11c: enforce recipient allowlist (when configured) and per-device daily cap.
  if (!isRecipientAllowed(to, env, deviceId)) {
    return err(403, "recipient email is not allowed for this device");
  }
  const dailyLimit = env.MAIL_DAILY_LIMIT === undefined || env.MAIL_DAILY_LIMIT === ""
    ? 20
    : Number(env.MAIL_DAILY_LIMIT);
  const day = nowIso().slice(0, 10);
  if (Number.isFinite(dailyLimit) && dailyLimit > 0) {
    const quota = await env.DB.prepare(
      "SELECT sent FROM mail_quota WHERE device_id = ? AND day = ?"
    ).bind(deviceId, day).first();
    if ((quota?.sent ?? 0) >= dailyLimit) {
      return err(429, `daily email limit (${dailyLimit}) reached for this device`);
    }
  }
  const subject = String(body?.subject || "").trim();
  if (!subject || subject.length > 200 || /[\r\n]/.test(subject)) {
    return err(400, "invalid email subject");
  }
  const text = typeof body?.text === "string" ? body.text : "";
  if (text.length > MAX_MAIL_TEXT) {
    return err(413, "email body too large");
  }
  const rawAtts = body?.attachments == null ? [] : body.attachments;
  if (!Array.isArray(rawAtts) || rawAtts.length > MAX_MAIL_ATTACHMENTS) {
    return err(400, "invalid attachments");
  }
  let totalB64 = 0;
  const attachments = [];
  for (const a of rawAtts) {
    const filename = String(a?.filename || "").trim();
    const content = typeof a?.content_base64 === "string" ? a.content_base64 : "";
    if (!filename || filename.length > 120 || !SAFE_NAME_RE.test(filename)) {
      return err(400, "invalid attachment filename");
    }
    if (!BASE64_RE.test(content)) {
      return err(400, "invalid attachment base64");
    }
    totalB64 += content.length;
    if (totalB64 > MAX_MAIL_ATTACHMENTS_B64) {
      return err(413, "attachments exceed size limit");
    }
    attachments.push({ filename, content });
  }

  let provider;
  let resp;
  if (brevoKey) {
    provider = "brevo";
    const payload = {
      sender: sender.name ? { name: sender.name, email: sender.email } : { email: sender.email },
      to: [{ email: to }],
      subject,
      textContent: text,
      headers: { "X-POS-Device-Id": deviceId },
    };
    if (attachments.length > 0) {
      payload.attachment = attachments.map((a) => ({ name: a.filename, content: a.content }));
    }
    resp = await fetch("https://api.brevo.com/v3/smtp/email", {
      method: "POST",
      headers: { "Content-Type": JSON_CT, "api-key": brevoKey, Accept: "application/json" },
      body: JSON.stringify(payload),
    });
  } else {
    provider = "resend";
    const payload = {
      from: mailFrom,
      to: [to],
      subject,
      text,
      headers: { "X-POS-Device-Id": deviceId },
    };
    if (attachments.length > 0) {
      payload.attachments = attachments.map((a) => ({ filename: a.filename, content: a.content }));
    }
    resp = await fetch("https://api.resend.com/emails", {
      method: "POST",
      headers: { "Content-Type": JSON_CT, Authorization: `Bearer ${resendKey}` },
      body: JSON.stringify(payload),
    });
  }

  if (!resp.ok) {
    const detail = (await resp.text().catch(() => "")).slice(0, 300);
    return err(502, `${provider} rejected email (${resp.status}): ${detail}`);
  }
  if (Number.isFinite(dailyLimit) && dailyLimit > 0) {
    await env.DB.prepare(
      `INSERT INTO mail_quota (device_id, day, sent) VALUES (?, ?, 1)
       ON CONFLICT(device_id, day) DO UPDATE SET sent = sent + 1`
    ).bind(deviceId, day).run();
  }
  await env.DB.prepare(
    "INSERT INTO mail_log (device_id, recipient, subject, provider, sent_at) VALUES (?, ?, ?, ?, ?)"
  ).bind(deviceId, to, subject, provider, nowIso()).run().catch(() => {});
  return json({ ok: true, provider });
}

// ---------- dashboard (GET /) ----------

function esc(s) {
  return String(s ?? "").replace(/[&<>"']/g, (c) =>
    ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
}

function formatUptime(secs) {
  if (typeof secs !== "number" || !Number.isFinite(secs) || secs < 0) return "—";
  const d = Math.floor(secs / 86400);
  const h = Math.floor((secs % 86400) / 3600);
  const m = Math.floor((secs % 3600) / 60);
  if (d > 0) return `${d}d ${h}h`;
  if (h > 0) return `${h}h ${m}m`;
  return `${m}m`;
}

const PRAGUE_FMT = new Intl.DateTimeFormat("sv-SE", {
  timeZone: "Europe/Prague",
  year: "numeric",
  month: "2-digit",
  day: "2-digit",
  hour: "2-digit",
  minute: "2-digit",
  second: "2-digit",
  hourCycle: "h23",
});

const PRAGUE_DATE_FMT = new Intl.DateTimeFormat("sv-SE", {
  timeZone: "Europe/Prague",
  year: "numeric",
  month: "2-digit",
  day: "2-digit",
});

function pragueDateYmd(ms = Date.now()) {
  if (!Number.isFinite(ms)) return "";
  return PRAGUE_DATE_FMT.format(new Date(ms));
}

function formatPragueTs(iso) {
  if (typeof iso !== "string" || !iso) return "";
  const ms = Date.parse(iso);
  if (!Number.isFinite(ms)) return iso;
  return PRAGUE_FMT.format(new Date(ms));
}

function formatAge(iso, nowMs = Date.now()) {
  if (typeof iso !== "string" || !iso) return "";
  const ms = Date.parse(iso);
  if (!Number.isFinite(ms)) return "";
  const secs = Math.floor((nowMs - ms) / 1000);
  if (secs < 60) return "just now";
  const mins = Math.floor(secs / 60);
  if (mins < 60) return `${mins}m ago`;
  const hrs = Math.floor(mins / 60);
  if (hrs < 48) return `${hrs}h ago`;
  return `${Math.floor(hrs / 24)}d ago`;
}

function formatCzk(hale) {
  if (typeof hale !== "number" || !Number.isFinite(hale)) return "—";
  return hale % 100 === 0 ? `${hale / 100} Kč` : `${(hale / 100).toFixed(2)} Kč`;
}

function formatBytes(bytes) {
  if (typeof bytes !== "number" || !Number.isFinite(bytes) || bytes < 0) return "—";
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

function parseEetReceipt(row) {
  let rec = null;
  try {
    rec = JSON.parse(row.record || "{}");
  } catch {
    rec = null;
  }
  const sale = Array.isArray(rec?.sales) && rec.sales.length > 0 ? rec.sales[0] : null;
  const outboxes = Array.isArray(rec?.eet_outbox) ? rec.eet_outbox : [];
  const outbox = outboxes.length > 0 ? outboxes[outboxes.length - 1] : null;
  const pok = String(outbox?.pok_code || sale?.pok_code || "").trim();
  const status = typeof outbox?.status === "string" && outbox.status.trim()
    ? outbox.status.trim()
    : (pok ? "sent" : "pending");
  const sentAt = typeof outbox?.sent_at === "string" ? outbox.sent_at.trim() : "";
  const saleTs = typeof sale?.ts === "string" ? sale.ts.trim() : "";
  const totalHale = typeof sale?.total_hale === "number" && Number.isFinite(sale.total_hale) ? sale.total_hale : null;
  const dph21Hale = typeof sale?.dph21_hale === "number" && Number.isFinite(sale.dph21_hale) ? sale.dph21_hale : 0;
  const dph12Hale = typeof sale?.dph12_hale === "number" && Number.isFinite(sale.dph12_hale) ? sale.dph12_hale : 0;
  const isStorno = Number(sale?.is_storno || 0) === 1;
  const isQr = Number(sale?.is_qr || 0) === 1;
  const paymentMethod = typeof sale?.payment_method === "string" ? sale.payment_method.trim() : "";
  const attempts = typeof outbox?.attempts === "number" && Number.isFinite(outbox.attempts) ? outbox.attempts : null;
  const lastError = typeof outbox?.last_error === "string" ? outbox.last_error.trim() : "";
  const resolutionNote = typeof outbox?.resolution_note === "string" ? outbox.resolution_note.trim() : "";
  return {
    device_id: row.device_id,
    mode: row.mode || "",
    receipt_no: row.receipt_no,
    uploaded_at: row.uploaded_at || "",
    sale_ts: saleTs,
    total_hale: totalHale,
    vat_hale: dph21Hale + dph12Hale,
    payment_method: paymentMethod,
    is_qr: isQr,
    is_storno: isStorno,
    status,
    sent_at: sentAt,
    pok_code: pok,
    attempts,
    last_error: lastError,
    resolution_note: resolutionNote,
  };
}

function eetReceiptStatusMeta(status) {
  switch (status) {
    case "sent": return { label: "sent (confirmed)", cls: "ok" };
    case "pending": return { label: "pending", cls: "warn" };
    case "retry": return { label: "retrying", cls: "warn" };
    case "waiting_for_cert": return { label: "waiting_for_cert", cls: "err" };
    case "failed": return { label: "failed (rejected)", cls: "err" };
    case "resolved": return { label: "resolved", cls: "muted" };
    default: return { label: status || "—", cls: "muted" };
  }
}

function formatTsCell(iso) {
  if (!iso) return '<span class="muted">—</span>';
  const formatted = formatPragueTs(iso);
  return `<span title="${esc(iso)}">${esc(formatted)}</span>`;
}

function formatTsWithAge(iso, nowMs) {
  if (!iso) return '<span class="muted">—</span>';
  const formatted = formatPragueTs(iso);
  const age = formatAge(iso, nowMs);
  return age
    ? `<span title="${esc(iso)}">${esc(formatted)}</span> <span class="muted">(${esc(age)})</span>`
    : `<span title="${esc(iso)}">${esc(formatted)}</span>`;
}

function backupLastReceipt(manifestJson) {
  if (!manifestJson) return null;
  try {
    const m = JSON.parse(manifestJson);
    return Number.isInteger(m?.last_receipt_no) ? m.last_receipt_no : null;
  } catch {
    return null;
  }
}

function renderSparkline(values, { min = 0, max = null, color = "#60a5fa", width = 140, height = 26 } = {}) {
  const pts = values.filter((v) => typeof v === "number" && Number.isFinite(v));
  if (pts.length < 2) return '<span class="muted">—</span>';
  const lo = min != null ? min : Math.min(...pts);
  const hi = Math.max(lo + 1, max != null ? max : Math.max(...pts));
  const step = width / (pts.length - 1);
  const coords = pts.map((v, i) => {
    const x = (i * step).toFixed(1);
    const y = (height - 2 - ((v - lo) / (hi - lo)) * (height - 4)).toFixed(1);
    return `${x},${y}`;
  }).join(" ");
  return `<svg width="${width}" height="${height}" viewBox="0 0 ${width} ${height}" style="vertical-align:middle">` +
    `<polyline fill="none" stroke="${color}" stroke-width="1.5" points="${coords}"/></svg>`;
}

async function handleDashboard(env, url) {
  const nowMs = Date.now();
  const todayPrague = pragueDateYmd(nowMs);
  const monthPrefix = todayPrague.slice(0, 7);
  const monthStart = `${monthPrefix}-01`;
  const filterDevice = url?.searchParams?.get("device")?.trim() || "";
  const filterLevel = url?.searchParams?.get("level")?.trim() || "";
  const filterEet = url?.searchParams?.get("eet")?.trim() || "";

  const [devices, sales, backups, alerts] = await Promise.all([
    env.DB.prepare(
      `SELECT d.device_id, d.last_seen, h.version, h.mode, h.cert_days_left,
              h.outbox_pending, h.outbox_retry, h.outbox_waiting_for_cert,
              h.outbox_failed, h.last_pok, h.updated_at AS health_updated_at
       FROM devices d LEFT JOIN health h ON h.device_id = d.device_id
       ORDER BY d.last_seen DESC`
    ).all(),
    env.DB.prepare(
      `SELECT device_id, date, receipts, gross_czk, cash_czk, card_czk, storno_czk, vat_czk
       FROM sales_summary ORDER BY date DESC, device_id LIMIT 50`
    ).all(),
    env.DB.prepare(
      `SELECT device_id, name, size_bytes, uploaded_at, mode, manifest_json
       FROM backups WHERE mode = 'production' ORDER BY uploaded_at DESC LIMIT 50`
    ).all(),
    env.DB.prepare(
      "SELECT device_id, kind, detail, created_at FROM alerts WHERE acknowledged = 0 ORDER BY created_at DESC LIMIT 50"
    ).all(),
  ]);

  let diagRows = [];
  let mtdSummaryRows = [];
  let latestBackupRows = [];
  let mailQuotaRows = [];
  let mailLogRows = [];
  let todaySalesRows = [];
  try {
    const diag = await env.DB.prepare(
      `SELECT device_id, health_level, lowspec, ram_mb, has_rollback, statuses_json, events_json, updated_at
       FROM device_diagnostics ORDER BY updated_at DESC`
    ).all();
    diagRows = diag.results ?? [];
  } catch (_) {}
  try {
    const mtd = await env.DB.prepare(
      `SELECT device_id,
              COALESCE(SUM(receipts), 0) AS receipts,
              COALESCE(SUM(gross_czk), 0) AS gross_czk,
              COALESCE(SUM(cash_czk), 0) AS cash_czk,
              COALESCE(SUM(card_czk), 0) AS card_czk,
              COALESCE(SUM(storno_czk), 0) AS storno_czk,
              COALESCE(SUM(vat_czk), 0) AS vat_czk
       FROM sales_summary
       WHERE date >= ? AND date < ?
       GROUP BY device_id`
    ).bind(monthStart, todayPrague).all();
    mtdSummaryRows = mtd.results ?? [];
  } catch (_) {}
  try {
    const lb = await env.DB.prepare(
      `SELECT b.device_id, b.name, b.size_bytes, b.uploaded_at, b.mode, b.manifest_json
       FROM backups b
       INNER JOIN (SELECT device_id, MAX(id) AS max_id FROM backups WHERE mode = 'production' GROUP BY device_id) latest
         ON latest.max_id = b.id`
    ).all();
    latestBackupRows = lb.results ?? [];
  } catch (_) {}
  try {
    const mq = await env.DB.prepare(
      "SELECT device_id, day, sent FROM mail_quota ORDER BY day DESC, device_id LIMIT 30"
    ).all();
    mailQuotaRows = mq.results ?? [];
  } catch (_) {}
  try {
    const ml = await env.DB.prepare(
      "SELECT device_id, recipient, subject, provider, sent_at FROM mail_log ORDER BY sent_at DESC LIMIT 30"
    ).all();
    mailLogRows = ml.results ?? [];
  } catch (_) {}
  try {
    // 30h lookback comfortably covers the entire Prague calendar day across DST transitions.
    const since30h = new Date(nowMs - 30 * 3600 * 1000).toISOString();
    const tsRows = await env.DB.prepare(
      `SELECT device_id, mode, receipt_no, record, uploaded_at FROM sales_log
       WHERE mode = 'production' AND uploaded_at >= ?
       ORDER BY uploaded_at DESC, receipt_no DESC LIMIT 1000`
    ).bind(since30h).all();
    todaySalesRows = (tsRows.results ?? []).map(parseEetReceipt);
  } catch (_) {}

  // Per register, not per fleet: a global row cap would cut off the newest hours of every
  // register. The chart keeps at most one sample per 5 minutes (288 in 24 h) and the latest
  // reading is queried on its own, so it is always the register's actual newest sample.
  const since24hMs = nowMs - 24 * 3600 * 1000;
  const since24h = new Date(since24hMs).toISOString();
  const METRIC_BUCKET_SECS = 300;
  const metricsByDevice = new Map();
  const eetReceiptsByDevice = new Map();
  for (const d of devices.results ?? []) {
    try {
      const series = await env.DB.prepare(
        `SELECT ${METRIC_COLUMNS} FROM device_metrics
         WHERE id IN (
           SELECT MAX(id) FROM device_metrics
           WHERE device_id = ? AND ts >= ?
           GROUP BY CAST(strftime('%s', ts) AS INTEGER) / ?
         )
         ORDER BY ts ASC`
      ).bind(d.device_id, since24h, METRIC_BUCKET_SECS).all();
      const latest = await env.DB.prepare(
        `SELECT ${METRIC_COLUMNS} FROM device_metrics
         WHERE device_id = ? AND ts >= ? ORDER BY ts DESC, id DESC LIMIT 1`
      ).bind(d.device_id, since24h).first();
      metricsByDevice.set(d.device_id, { series: series.results ?? [], latest: latest ?? null });
    } catch (_) {}
    try {
      const eetRes = await env.DB.prepare(
        `SELECT device_id, mode, receipt_no, record, uploaded_at FROM sales_log
         WHERE device_id = ? AND mode = 'production' ORDER BY uploaded_at DESC, receipt_no DESC LIMIT 50`
      ).bind(d.device_id).all();
      eetReceiptsByDevice.set(d.device_id, (eetRes.results ?? []).map(parseEetReceipt));
    } catch (_) {}
  }

  let recentEetReceipts = [];
  try {
    const eetLimit = filterEet === "unconfirmed" ? 200 : 50;
    const eetSql =
      `SELECT device_id, mode, receipt_no, record, uploaded_at FROM sales_log WHERE mode = 'production'` +
      (filterDevice ? ` AND device_id = ?` : "") +
      ` ORDER BY uploaded_at DESC, receipt_no DESC LIMIT ${eetLimit}`;
    const eetQuery = filterDevice
      ? env.DB.prepare(eetSql).bind(filterDevice)
      : env.DB.prepare(eetSql);
    const parsed = ((await eetQuery.all()).results ?? []).map(parseEetReceipt);
    recentEetReceipts = filterEet === "unconfirmed"
      ? parsed.filter((r) => r.status !== "sent" && r.status !== "resolved").slice(0, 50)
      : parsed;
  } catch (_) {}

  let historyEvents = [];
  try {
    const where = [];
    const binds = [];
    if (filterDevice) { where.push("device_id = ?"); binds.push(filterDevice); }
    if (filterLevel === "error" || filterLevel === "warn") { where.push("level = ?"); binds.push(filterLevel); }
    const sql =
      `SELECT device_id, ts, level, code, subsystem, message FROM device_events` +
      (where.length ? ` WHERE ${where.join(" AND ")}` : "") +
      ` ORDER BY ts DESC LIMIT 200`;
    const ev = await env.DB.prepare(sql).bind(...binds).all();
    historyEvents = ev.results ?? [];
  } catch (_) {}

  const diagById = new Map(diagRows.map((r) => [r.device_id, r]));
  const mtdById = new Map(mtdSummaryRows.map((r) => [r.device_id, r]));
  const latestBackupById = new Map(latestBackupRows.map((r) => [r.device_id, r]));
  const latestMailById = new Map();
  for (const m of mailQuotaRows) {
    if (!latestMailById.has(m.device_id)) latestMailById.set(m.device_id, m);
  }
  const latestMailLogById = new Map();
  for (const m of mailLogRows) {
    if (!latestMailLogById.has(m.device_id)) latestMailLogById.set(m.device_id, m);
  }

  // Live running totals for today (Prague local date) in production mode per shop.
  const todayById = new Map();
  const tsMs = (s) => {
    const t = Date.parse(s || "");
    return Number.isFinite(t) ? t : -Infinity;
  };
  for (const r of todaySalesRows) {
    const saleMs = Date.parse(r.sale_ts || r.uploaded_at || "");
    if (!Number.isFinite(saleMs) || pragueDateYmd(saleMs) !== todayPrague) continue;
    let t = todayById.get(r.device_id);
    if (!t) {
      t = {
        receipts: 0, gross_hale: 0, cash_hale: 0, card_hale: 0, qr_hale: 0,
        storno_hale: 0, vat_hale: 0, confirmed: 0, unconfirmed: 0, last_sale_ts: "",
      };
      todayById.set(r.device_id, t);
    }
    const hale = r.total_hale ?? 0;
    t.receipts += 1;
    t.gross_hale += hale;
    if (r.payment_method === "cash") t.cash_hale += hale;
    else if (r.payment_method === "card") t.card_hale += hale;
    if (r.is_qr) t.qr_hale += hale;
    if (r.is_storno) t.storno_hale += -hale;
    t.vat_hale += r.vat_hale || 0;
    if (r.status === "sent") t.confirmed += 1;
    else if (r.status !== "resolved") t.unconfirmed += 1;
    const candidateTs = r.sale_ts || r.uploaded_at;
    if (tsMs(candidateTs) > tsMs(t.last_sale_ts)) t.last_sale_ts = candidateTs;
  }

  const parseArr = (s) => { try { const v = JSON.parse(s || "[]"); return Array.isArray(v) ? v : []; } catch { return []; } };
  const lvlCls = (l) => (l === "error" ? "err" : l === "warn" ? "warn" : "ok");
  const toCzk = (hale) => Math.round((hale || 0) / 100);

  const row = (cells) => `<tr>${cells.map((c) => `<td>${esc(c)}</td>`).join("")}</tr>`;
  const statusRows = [];
  const logRows = [];
  for (const r of diagRows) {
    for (const s of parseArr(r.statuses_json)) {
      statusRows.push(
        `<tr><td>${esc(r.device_id)}</td><td>${esc(s.key)}</td>` +
        `<td class="${lvlCls(s.level)}"><b>${esc(s.level)}</b></td>` +
        `<td>${esc(s.code || "—")}</td><td>${esc(s.message)}</td><td>${formatTsCell(s.updated_at)}</td></tr>`
      );
    }
  }
  if (historyEvents.length > 0) {
    for (const e of historyEvents) {
      logRows.push(
        `<tr><td>${esc(e.device_id)}</td><td>${formatTsCell(e.ts)}</td>` +
        `<td class="${lvlCls(e.level)}"><b>${esc(e.level)}</b></td>` +
        `<td>${esc(e.code)}</td><td>${esc(e.subsystem)}</td><td>${esc(e.message)}</td></tr>`
      );
    }
  } else if (!filterDevice && !filterLevel) {
    for (const r of diagRows) {
      for (const e of parseArr(r.events_json)) {
        logRows.push(
          `<tr><td>${esc(r.device_id)}</td><td>${formatTsCell(e.ts)}</td>` +
          `<td class="${lvlCls(e.level)}"><b>${esc(e.level)}</b></td>` +
          `<td>${esc(e.code)}</td><td>${esc(e.subsystem)}</td><td>${esc(e.message)}</td></tr>`
        );
      }
    }
  }

  const deviceIds = (devices.results ?? []).map((d) => d.device_id);
  const qs = (params) => {
    const p = new URLSearchParams();
    for (const [k, v] of Object.entries(params)) if (v) p.set(k, v);
    const s = p.toString();
    return s ? `/?${s}` : "/";
  };
  const filterLinks = [
    `<a href="${esc(qs({ eet: filterEet }))}" class="${!filterDevice && !filterLevel ? "active" : ""}">All</a>`,
    `<a href="${esc(qs({ device: filterDevice, level: "error", eet: filterEet }))}" class="${filterLevel === "error" ? "active" : ""}">Errors only</a>`,
    ...deviceIds.map((id) =>
      `<a href="${esc(qs({ device: id, level: filterLevel, eet: filterEet }))}" class="${filterDevice === id ? "active" : ""}">${esc(id)}</a>`
    ),
  ].join(" ");
  const eetFilterLinks = [
    `<a href="${esc(qs({ level: filterLevel }))}" class="${!filterDevice && !filterEet ? "active" : ""}">All</a>`,
    `<a href="${esc(qs({ device: filterDevice, level: filterLevel, eet: "unconfirmed" }))}" class="${filterEet === "unconfirmed" ? "active" : ""}">Unconfirmed only</a>`,
    ...deviceIds.map((id) =>
      `<a href="${esc(qs({ device: id, level: filterLevel, eet: filterEet }))}" class="${filterDevice === id ? "active" : ""}">${esc(id)}</a>`
    ),
  ].join(" ");

  // Compute per-device EET summary once so both Shop overview and EET section stay consistent.
  const eetSummaryById = new Map();
  const eetDeviceRows = (devices.results ?? []).map((d) => {
    const dg = diagById.get(d.device_id);
    const statuses = parseArr(dg?.statuses_json);
    const byKey = (k) => statuses.find((s) => s && s.key === k) ?? null;
    const signerSt = byKey("eet_signer");
    const warningSt = byKey("eet_warning");
    const oldestSt = byKey("eet_oldest_unconfirmed");
    const failedSt = byKey("eet_failed");
    const renewalSt = byKey("eet_renewal");

    const pending = d.outbox_pending ?? 0;
    const retry = d.outbox_retry ?? 0;
    const waiting = d.outbox_waiting_for_cert ?? 0;
    const failed = d.outbox_failed ?? 0;
    const list = eetReceiptsByDevice.get(d.device_id) ?? [];
    const confirmed = list.filter((r) => r.status === "sent");
    const confirmed24h = confirmed.filter((r) => {
      const t = Date.parse(r.sent_at || r.uploaded_at);
      return Number.isFinite(t) && t >= since24hMs;
    }).length;
    const latestConfirmed = confirmed.reduce((best, r) => {
      if (!best) return r;
      const a = tsMs(r.sent_at || r.uploaded_at);
      const b = tsMs(best.sent_at || best.uploaded_at);
      return a > b ? r : best;
    }, null);

    const healthPok = typeof d.last_pok === "string" ? d.last_pok.trim() : "";
    const healthNewer = healthPok && (!latestConfirmed?.pok_code ||
      (healthPok !== latestConfirmed.pok_code && tsMs(d.health_updated_at) > tsMs(latestConfirmed.uploaded_at)));
    const effectivePok = healthNewer ? healthPok : (latestConfirmed?.pok_code || healthPok);
    const lastConfirmedAt = healthNewer ? "" : (latestConfirmed?.sent_at || latestConfirmed?.uploaded_at || "");

    let stateText = "—";
    let stateCls = "muted";
    const hasSignal = d.version != null || d.mode != null || Boolean(effectivePok) || list.length > 0;
    if (hasSignal) {
      if (failed > 0 || failedSt?.level === "error") {
        stateText = failed > 0 ? `BLOCKED (${failed} rejected)` : "BLOCKED (rejected)";
        stateCls = "err";
      } else if (waiting > 0) {
        stateText = `BLOCKED (${waiting} waiting for cert)`;
        stateCls = "err";
      } else if (signerSt?.level === "error") {
        stateText = "BLOCKED (cert error)";
        stateCls = "err";
      } else if (oldestSt?.level === "error") {
        stateText = "DELAYED (>42h unconfirmed)";
        stateCls = "err";
      } else if (retry > 0) {
        stateText = `RETRYING (${retry} retrying)`;
        stateCls = "warn";
      } else if (pending > 0) {
        stateText = `SENDING (${pending} pending)`;
        stateCls = "warn";
      } else if (warningSt?.level && warningSt.level !== "ok") {
        stateText = d.mode === "playground" ? "RECEIVING (test · warning)" : "RECEIVING (warning)";
        stateCls = "warn";
      } else if (effectivePok) {
        stateText = d.mode === "playground" ? "RECEIVING (test)" : "RECEIVING";
        stateCls = "ok";
      } else {
        stateText = d.mode === "playground" ? "READY (test · no receipts yet)" : "READY (no receipts yet)";
        stateCls = "ok";
      }
    }
    eetSummaryById.set(d.device_id, { stateText, stateCls, effectivePok, lastConfirmedAt, pending, retry, failed, waiting });

    const modeCls = d.mode === "playground" ? "warn" : "";
    const confirmedCell = list.length > 0
      ? esc(`${confirmed24h} in 24h (${confirmed.length}/${list.length} recent)`)
      : '<span class="muted">—</span>';
    const notes = [];
    if (d.cert_days_left != null) notes.push(`cert ${d.cert_days_left}d left`);
    if (signerSt?.message) notes.push(signerSt.message);
    if (renewalSt?.message && renewalSt.level !== "ok") notes.push(renewalSt.message);
    if (oldestSt?.message && oldestSt.level !== "ok") notes.push(oldestSt.message);
    if (warningSt?.message && warningSt.level !== "ok") notes.push(warningSt.message);
    const numCell = (n, cls) => n > 0 ? `<td class="${cls}"><b>${n}</b></td>` : `<td>${n}</td>`;

    return `<tr><td>${esc(d.device_id)}</td>` +
      `<td class="${modeCls}">${esc(d.mode || "—")}</td>` +
      `<td class="${stateCls}"><b>${esc(stateText)}</b></td>` +
      `<td>${confirmedCell}</td>` +
      numCell(pending, "warn") +
      numCell(retry, "warn") +
      numCell(failed, "err") +
      numCell(waiting, "err") +
      `<td>${formatTsWithAge(lastConfirmedAt, nowMs)}</td>` +
      `<td class="mono">${effectivePok ? esc(effectivePok) : '<span class="muted">—</span>'}</td>` +
      `<td>${notes.length ? esc(notes.join(" · ")) : '<span class="muted">—</span>'}</td></tr>`;
  });

  const shopOverviewRows = (devices.results ?? []).map((d) => {
    const dg = diagById.get(d.device_id);
    const lm = metricsByDevice.get(d.device_id)?.latest ?? null;
    const statuses = parseArr(dg?.statuses_json);
    const byKey = (k) => statuses.find((s) => s && s.key === k) ?? null;

    const h = dg?.health_level || "—";
    const modeCls = d.mode === "playground" ? "warn" : "";
    const rb = dg ? (dg.has_rollback ? "rollback ready" : "no rollback") : "";
    const modeVersion = [
      d.mode ? `<span class="${modeCls}"><b>${esc(d.mode)}</b></span>` : '<span class="muted">—</span>',
      d.version ? `v${esc(d.version)}` : "",
      rb ? `<span class="muted">${esc(rb)}</span>` : "",
    ].filter(Boolean).join(" · ");

    const eet = eetSummaryById.get(d.device_id) ?? { stateText: "—", stateCls: "muted" };
    const certNote = d.cert_days_left != null
      ? `<br><span class="${d.cert_days_left < 14 ? "err" : "muted"}">cert ${esc(d.cert_days_left)}d left</span>`
      : "";

    const today = todayById.get(d.device_id);
    const todayCell = today
      ? `<b>${esc(today.receipts)}</b> · ${esc(formatCzk(today.gross_hale))}` +
        `<br><span class="muted">cash ${esc(toCzk(today.cash_hale))} · card ${esc(toCzk(today.card_hale))}` +
        `${today.qr_hale ? ` (QR ${esc(toCzk(today.qr_hale))})` : ""} Kč</span>`
      : (lm?.sales_today != null
        ? `${esc(lm.sales_today)} receipts <span class="muted">(count only)</span>`
        : '<span class="muted">0 receipts</span>');

    // Hardware summary (printer, cash drawer, customer display)
    const hwEntries = [
      ["printer", byKey("hw_printer")],
      ["drawer", byKey("hw_drawer")],
      ["display", byKey("hw_pole")],
      ["hardware", byKey("hardware")],
    ].filter(([, s]) => s);
    let hwCell = '<span class="muted">—</span>';
    if (hwEntries.length > 0) {
      const bad = hwEntries.filter(([, s]) => s.level && s.level !== "ok");
      if (bad.length === 0) {
        hwCell = `<span class="ok"><b>OK</b></span> <span class="muted">(${esc(hwEntries.map(([n]) => n).join(", "))})</span>`;
      } else {
        const cls = bad.some(([, s]) => s.level === "error") ? "err" : "warn";
        hwCell = `<span class="${cls}"><b>${esc(bad.map(([n, s]) => `${n}: ${s.message || s.level}`).join(" · "))}</b></span>`;
      }
    }

    // Backups & weekly restore test
    const lb = latestBackupById.get(d.device_id);
    const backupTestSt = byKey("backup_test");
    const lastBackupSt = byKey("last_backup");
    const backupSizeSt = byKey("backup_size");
    const archiveSt = byKey("cloud_archive");
    const backupParts = [];
    if (lb) {
      const age = formatAge(lb.uploaded_at, nowMs);
      const stale = Number.isFinite(Date.parse(lb.uploaded_at)) && (nowMs - Date.parse(lb.uploaded_at)) > 36 * 3600 * 1000;
      const modeTag = lb.mode === "playground" ? " (test)" : "";
      backupParts.push(`<span class="${stale ? "warn" : ""}" title="${esc(lb.name)}">${esc(age || formatPragueTs(lb.uploaded_at))} · ${esc(formatBytes(lb.size_bytes))}${esc(modeTag)}</span>`);
    }
    if (lastBackupSt && lastBackupSt.level !== "ok") {
      backupParts.push(`<span class="${lvlCls(lastBackupSt.level)}">${esc(lastBackupSt.message)}</span>`);
    }
    if (backupTestSt) {
      backupParts.push(`<span class="${lvlCls(backupTestSt.level)}"><b>${backupTestSt.level === "ok" ? "restore OK" : "restore FAIL"}</b>${backupTestSt.level !== "ok" && backupTestSt.message ? `: ${esc(backupTestSt.message)}` : ""}</span>`);
    }
    if (backupSizeSt && backupSizeSt.level !== "ok") {
      backupParts.push(`<span class="${lvlCls(backupSizeSt.level)}">${esc(backupSizeSt.message)}</span>`);
    }
    if (archiveSt && archiveSt.level !== "ok") {
      backupParts.push(`<span class="${lvlCls(archiveSt.level)}">${esc(archiveSt.message)}</span>`);
    }
    const backupCell = backupParts.length ? backupParts.join("<br>") : '<span class="muted">—</span>';

    // Accountant email status (last_mail + mail_queue + cloud relay log/quota)
    const mailQueueSt = byKey("mail_queue");
    const lastMailSt = byKey("last_mail");
    const lastMailLog = latestMailLogById.get(d.device_id);
    const lastMailQuota = latestMailById.get(d.device_id);
    const mailParts = [];
    if (mailQueueSt && mailQueueSt.level !== "ok") {
      mailParts.push(`<span class="${lvlCls(mailQueueSt.level)}"><b>${esc(mailQueueSt.message)}</b></span>`);
    }
    if (lastMailSt) {
      const when = lastMailSt.updated_at ? ` (${formatPragueTs(lastMailSt.updated_at)})` : "";
      mailParts.push(`<span class="${lvlCls(lastMailSt.level)}">${esc(lastMailSt.message)}${esc(when)}</span>`);
    } else if (mailQueueSt && mailQueueSt.level === "ok") {
      mailParts.push(`<span class="ok">${esc(mailQueueSt.message)}</span>`);
    }
    if (lastMailLog) {
      mailParts.push(`<span class="muted">to ${esc(lastMailLog.recipient)} · ${esc(formatPragueTs(lastMailLog.sent_at))}</span>`);
    } else if (lastMailQuota) {
      mailParts.push(`<span class="muted">relay: ${esc(lastMailQuota.sent)} sent on ${esc(lastMailQuota.day)}</span>`);
    }
    const mailCell = mailParts.length ? mailParts.join("<br>") : '<span class="muted">—</span>';

    // Clock & PC health
    const clockSt = byKey("clock");
    const ramTotal = dg?.ram_mb ?? lm?.ram_total_mb;
    const ram = ramTotal
      ? (lm?.ram_avail_mb != null
        ? `${lm.ram_avail_mb} MB free / ${(ramTotal / 1024).toFixed(1)} GB${dg?.lowspec ? " (low)" : ""}`
        : `${(ramTotal / 1024).toFixed(1)} GB${dg?.lowspec ? " (low)" : ""}`)
      : "";
    const rss = lm?.process_rss_mb != null ? `RSS ${lm.process_rss_mb} MB` : "";
    const up = lm?.uptime_secs != null ? `up ${formatUptime(lm.uptime_secs)}` : "";
    const pcParts = [];
    if (clockSt && clockSt.level !== "ok") {
      pcParts.push(`<span class="${lvlCls(clockSt.level)}"><b>${esc(clockSt.message)}</b></span>`);
    }
    const pcMeta = [ram, rss, up].filter(Boolean).join(" · ");
    if (pcMeta) pcParts.push(`<span class="muted">${esc(pcMeta)}</span>`);
    const pcCell = pcParts.length ? pcParts.join("<br>") : '<span class="muted">—</span>';

    return `<tr><td><b>${esc(d.device_id)}</b></td>` +
      `<td><span class="${lvlCls(h)}"><b>${esc(h)}</b></span><br>${formatTsWithAge(d.last_seen, nowMs)}</td>` +
      `<td>${modeVersion}</td>` +
      `<td><span class="${eet.stateCls}"><b>${esc(eet.stateText)}</b></span>${certNote}</td>` +
      `<td>${todayCell}</td>` +
      `<td>${hwCell}</td>` +
      `<td>${backupCell}</td>` +
      `<td>${mailCell}</td>` +
      `<td>${pcCell}</td></tr>`;
  });

  const eetReceiptRows = recentEetReceipts.map((r) => {
    const st = eetReceiptStatusMeta(r.status);
    const receiptLabel = r.is_storno ? `#${r.receipt_no} (storno)` : `#${r.receipt_no}`;
    const payment = r.is_qr ? "QR" : (r.payment_method || "—");
    const detail = r.status === "resolved"
      ? (r.resolution_note || "resolved")
      : (r.last_error || (r.status === "pending" ? "queued to send" : ""));
    const modeCls = r.mode === "playground" ? "warn" : "";
    return `<tr><td>${esc(r.device_id)}</td>` +
      `<td class="${modeCls}">${esc(r.mode || "—")}</td>` +
      `<td>${esc(receiptLabel)}</td>` +
      `<td>${formatTsCell(r.sale_ts || r.uploaded_at)}</td>` +
      `<td>${esc(payment)}</td>` +
      `<td>${esc(formatCzk(r.total_hale))}</td>` +
      `<td class="${st.cls}"><b>${esc(st.label)}</b></td>` +
      `<td>${formatTsWithAge(r.sent_at, nowMs)}</td>` +
      `<td class="mono">${r.pok_code ? esc(r.pok_code) : '<span class="muted">—</span>'}</td>` +
      `<td>${r.attempts != null ? esc(r.attempts) : '<span class="muted">—</span>'}</td>` +
      `<td>${detail ? esc(detail) : '<span class="muted">—</span>'}</td></tr>`;
  });

  const todayAndMonthRows = deviceIds.map((id) => {
    const t = todayById.get(id);
    const m = mtdById.get(id);
    const todayReceipts = t?.receipts ?? 0;
    const todayGross = toCzk(t?.gross_hale ?? 0);
    const todayCash = toCzk(t?.cash_hale ?? 0);
    const todayCard = toCzk(t?.card_hale ?? 0);
    const todayStorno = toCzk(t?.storno_hale ?? 0);
    const todayVat = toCzk(t?.vat_hale ?? 0);
    const todayEet = t
      ? (t.unconfirmed > 0
        ? `<span class="warn"><b>${t.confirmed}/${t.receipts}</b> (${t.unconfirmed} unconfirmed)</span>`
        : `<span class="ok"><b>${t.confirmed}/${t.receipts}</b></span>`)
      : '<span class="muted">—</span>';

    const mtdReceipts = (m?.receipts ?? 0) + todayReceipts;
    const mtdGross = (m?.gross_czk ?? 0) + todayGross;
    const mtdCash = (m?.cash_czk ?? 0) + todayCash;
    const mtdCard = (m?.card_czk ?? 0) + todayCard;
    const mtdStorno = (m?.storno_czk ?? 0) + todayStorno;
    const mtdVat = (m?.vat_czk ?? 0) + todayVat;

    return `<tr><td><b>${esc(id)}</b></td>` +
      `<td>${esc(todayReceipts)}</td><td><b>${esc(todayGross)} Kč</b></td>` +
      `<td>${esc(todayCash)} Kč</td><td>${esc(todayCard)} Kč${t?.qr_hale ? ` <span class="muted">(QR ${esc(toCzk(t.qr_hale))})</span>` : ""}</td>` +
      `<td>${esc(todayStorno)} Kč</td><td>${esc(todayVat)} Kč</td>` +
      `<td>${todayEet}</td><td>${formatTsWithAge(t?.last_sale_ts || "", nowMs)}</td>` +
      `<td>${esc(mtdReceipts)}</td><td><b>${esc(mtdGross)} Kč</b></td>` +
      `<td>${esc(mtdCash)} / ${esc(mtdCard)} Kč</td><td>${esc(mtdStorno)} Kč</td><td>${esc(mtdVat)} Kč</td></tr>`;
  });

  const perfRows = deviceIds.map((id) => {
    const { series: arr = [], latest } = metricsByDevice.get(id) ?? {};
    if (!arr.length || !latest) {
      return `<tr><td>${esc(id)}</td><td colspan="9" class="muted">No performance samples in last 24h</td></tr>`;
    }
    const cpuVals = arr.map((x) => x.cpu_pct).filter((v) => typeof v === "number");
    const ramUsedPcts = arr
      .filter((x) => x.ram_total_mb > 0 && x.ram_avail_mb != null)
      .map((x) => Math.round(((x.ram_total_mb - x.ram_avail_mb) / x.ram_total_mb) * 100));
    const rssVals = arr.map((x) => x.process_rss_mb).filter((v) => typeof v === "number");
    const minAvail = arr.map((x) => x.ram_avail_mb).filter((v) => typeof v === "number");
    const maxCpu = cpuVals.length ? Math.max(...cpuVals) : null;
    const maxRss = rssVals.length ? Math.max(...rssVals) : null;
    const latestCpu = latest.cpu_pct != null ? `${latest.cpu_pct}% (max ${maxCpu}%)` : "—";
    const minAvailText = minAvail.length ? `${Math.min(...minAvail)} MB` : "—";
    const latestAvail = latest.ram_avail_mb != null ? `${latest.ram_avail_mb} MB` : "—";
    const latestRss = latest.process_rss_mb != null
      ? `${latest.process_rss_mb} MB (max ${maxRss} MB)${latest.process_handles != null ? ` · ${latest.process_handles} hdl` : ""}`
      : "—";
    const diskText = latest.disk_free_mb != null && latest.disk_total_mb > 0
      ? `${(latest.disk_free_mb / 1024).toFixed(1)} / ${(latest.disk_total_mb / 1024).toFixed(0)} GB free`
      : "—";
    const dbSize = latest.db_size_kb != null
      ? `${(latest.db_size_kb / 1024).toFixed(1)} MB${latest.db_wal_kb != null ? ` (+${latest.db_wal_kb} KB WAL)` : ""}`
      : "—";
    const uptimes = `${formatUptime(latest.uptime_secs)} / PC ${formatUptime(latest.os_uptime_secs)}`;
    const salesToday = latest.sales_today != null ? String(latest.sales_today) : "—";
    return `<tr><td>${esc(id)}</td>` +
      `<td>${esc(latestCpu)}</td>` +
      `<td>${renderSparkline(cpuVals, { min: 0, max: 100, color: "#f87171" })}</td>` +
      `<td>${esc(latestAvail)} (min ${esc(minAvailText)})</td>` +
      `<td>${renderSparkline(ramUsedPcts, { min: 0, max: 100, color: "#facc15" })}</td>` +
      `<td>${esc(latestRss)}</td>` +
      `<td>${renderSparkline(rssVals, { min: 0, color: "#60a5fa" })}</td>` +
      `<td>${esc(diskText)}</td>` +
      `<td>${esc(dbSize)}</td>` +
      `<td>${esc(uptimes)} · ${esc(salesToday)} sales</td></tr>`;
  });

  const alertRows = (alerts.results ?? []).map((a) =>
    `<tr><td>${esc(a.device_id)}</td><td class="err"><b>${esc(a.kind)}</b></td><td>${esc(a.detail)}</td><td>${formatTsWithAge(a.created_at, nowMs)}</td></tr>`
  );
  const backupRows = (backups.results ?? []).map((b) => {
    const lastNo = backupLastReceipt(b.manifest_json);
    const modeCls = b.mode === "playground" ? "warn" : "";
    return `<tr><td>${esc(b.device_id)}</td><td class="${modeCls}">${esc(b.mode || "—")}</td>` +
      `<td>${esc(b.name)}</td><td>${esc(formatBytes(b.size_bytes))}</td>` +
      `<td>${lastNo != null ? `#${esc(lastNo)}` : '<span class="muted">—</span>'}</td>` +
      `<td>${formatTsWithAge(b.uploaded_at, nowMs)}</td></tr>`;
  });

  const loggedMailDays = new Set(mailLogRows.map((m) => `${m.device_id}\0${String(m.sent_at || "").slice(0, 10)}`));
  const mailRows = [
    ...mailLogRows.map((m) =>
      `<tr><td>${esc(m.device_id)}</td><td>${formatTsWithAge(m.sent_at, nowMs)}</td>` +
      `<td>${esc(m.recipient)}</td><td>${esc(m.subject)}</td><td>${esc(m.provider)}</td></tr>`
    ),
    ...mailQuotaRows
      .filter((m) => !loggedMailDays.has(`${m.device_id}\0${m.day}`))
      .map((m) =>
        `<tr><td>${esc(m.device_id)}</td><td>${esc(m.day)}</td>` +
        `<td class="muted">— (before recipient logging)</td>` +
        `<td class="muted">${esc(m.sent)} email(s) sent</td><td class="muted">—</td></tr>`
      ),
  ];

  const grafanaNote = env.GRAFANA_API_KEY && (env.GRAFANA_LOKI_URL || env.GRAFANA_OTLP_URL)
    ? " · Grafana Cloud forwarding active"
    : "";

  const html = `<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<title>pos-helper dashboard</title>
<meta name="viewport" content="width=device-width, initial-scale=1">
<style>
 body{font-family:system-ui,sans-serif;margin:2rem;background:#0f172a;color:#e2e8f0}
 h1{font-size:1.3rem;margin-bottom:.25rem} h2{font-size:1rem;margin-bottom:.4rem;color:#93c5fd}
 table{border-collapse:collapse;margin-bottom:2rem;width:100%}
 td,th{border:1px solid #334155;padding:.35rem .5rem;font-size:.8rem;text-align:left;vertical-align:top}
 th{background:#1e293b}
 .muted{color:#64748b;font-size:.75rem}
 .mono{font-family:ui-monospace,SFMono-Regular,Menlo,monospace;font-size:.75rem;word-break:break-all}
 .ok{color:#4ade80} .warn{color:#facc15} .err{color:#f87171}
 .jump{margin:.5rem 0 1.2rem;font-size:.78rem}
 .jump a{color:#93c5fd;margin-right:.8rem;text-decoration:none}
 .jump a:hover{text-decoration:underline}
 .filters{margin:.3rem 0 .6rem;font-size:.78rem}
 .filters a{color:#93c5fd;margin-right:.6rem;text-decoration:none;padding:.15rem .4rem;border:1px solid #334155;border-radius:4px}
 .filters a.active{background:#1e293b;color:#fff;border-color:#60a5fa}
</style></head><body>
<h1>pos-helper dashboard</h1>
<p class="muted">Read-only remote ops view — production only, playground/test mode excluded (30-day D1 logs &amp; metrics${grafanaNote}). Refreshed on each load (${esc(formatPragueTs(new Date(nowMs).toISOString()))}). Times are Europe/Prague (CET/CEST).</p>
<nav class="jump">
  <a href="#overview">Shop overview</a>
  <a href="#alerts">Alerts (${alertRows.length})</a>
  <a href="#eet">EET status</a>
  <a href="#receipts">Recent EET receipts</a>
  <a href="#sales">Sales (today &amp; month)</a>
  <a href="#backups">Backups &amp; emails</a>
  <a href="#perf">Performance</a>
  <a href="#subsystems">Subsystems</a>
  <a href="#logs">Logs</a>
</nav>

<h2 id="overview">Shop overview</h2>
<table><tr><th>shop</th><th>health &amp; last seen</th><th>mode &amp; version</th><th>EET</th><th>today (live)</th><th>hardware</th><th>backups &amp; restore</th><th>accountant email</th><th>clock &amp; PC</th></tr>
${shopOverviewRows.join("\n") || '<tr><td colspan="9" class="muted">No devices yet</td></tr>'}
</table>

<h2 id="alerts">Unacknowledged alerts</h2>
<table><tr><th>device_id</th><th>kind</th><th>detail</th><th>created_at</th></tr>
${alertRows.join("\n") || '<tr><td colspan="4" class="ok">No active alerts — all shops clear</td></tr>'}
</table>

<h2 id="eet">EET sending &amp; receiving</h2>
<table><tr><th>device_id</th><th>mode</th><th>eet_status</th><th>confirmed (24h / recent)</th><th>pending</th><th>retry</th><th>failed</th><th>no cert</th><th>last_confirmed_at</th><th>last_pok</th><th>certificate &amp; notes</th></tr>
${eetDeviceRows.join("\n") || '<tr><td colspan="11" class="muted">No devices yet</td></tr>'}
</table>

<h2 id="receipts">Recent EET receipts</h2>
<div class="filters">${eetFilterLinks}</div>
<table><tr><th>device_id</th><th>mode</th><th>receipt</th><th>sale_time</th><th>payment</th><th>amount</th><th>eet_status</th><th>confirmed_at</th><th>pok_code</th><th>attempts</th><th>detail</th></tr>
${eetReceiptRows.join("\n") || '<tr><td colspan="11" class="muted">No matching EET receipts yet</td></tr>'}
</table>

<h2 id="sales">Sales — today (${esc(todayPrague)}, live) &amp; month-to-date (${esc(monthPrefix)})</h2>
<table>
<tr><th rowspan="2">shop</th><th colspan="8">Today (${esc(todayPrague)}, production live)</th><th colspan="5">Month-to-date (${esc(monthPrefix)})</th></tr>
<tr><th>receipts</th><th>gross</th><th>cash</th><th>card / QR</th><th>storno</th><th>VAT</th><th>EET confirmed</th><th>last sale</th><th>receipts</th><th>gross</th><th>cash / card</th><th>storno</th><th>VAT</th></tr>
${todayAndMonthRows.join("\n") || '<tr><td colspan="14" class="muted">No devices yet</td></tr>'}
</table>

<h2>Recent finished days (sales summaries)</h2>
<table><tr><th>device_id</th><th>date</th><th>receipts</th><th>gross_czk</th><th>cash_czk</th><th>card_czk</th><th>storno_czk</th><th>vat_czk</th></tr>
${(sales.results ?? []).map((s) => row([s.device_id, s.date, s.receipts, s.gross_czk, s.cash_czk, s.card_czk, s.storno_czk, s.vat_czk])).join("\n") || '<tr><td colspan="8" class="muted">No daily summaries yet</td></tr>'}
</table>

<h2 id="backups">Recent backups</h2>
<table><tr><th>device_id</th><th>mode</th><th>name</th><th>size</th><th>last_receipt</th><th>uploaded_at</th></tr>
${backupRows.join("\n") || '<tr><td colspan="6" class="muted">No backups yet</td></tr>'}
</table>

<h2>Recent accountant emails (cloud relay)</h2>
<table><tr><th>device_id</th><th>sent_at</th><th>recipient</th><th>subject</th><th>provider</th></tr>
${mailRows.join("\n") || '<tr><td colspan="5" class="muted">No relayed emails recorded yet</td></tr>'}
</table>

<h2 id="perf">PC &amp; app performance history (last 24h)</h2>
<table><tr><th>device_id</th><th>CPU</th><th>CPU trend</th><th>free RAM (24h min)</th><th>RAM used % trend</th><th>pos.exe RSS / handles</th><th>RSS trend</th><th>disk</th><th>DB (+WAL)</th><th>app / PC uptime · sales</th></tr>
${perfRows.join("\n") || '<tr><td colspan="10" class="muted">No devices yet</td></tr>'}
</table>

<h2 id="subsystems">Subsystem health (live snapshot)</h2>
<table><tr><th>device_id</th><th>subsystem</th><th>level</th><th>code</th><th>message</th><th>updated_at</th></tr>
${statusRows.join("\n") || '<tr><td colspan="6" class="muted">No subsystem snapshots yet</td></tr>'}
</table>

<h2 id="logs">Log history (30 days, warn &amp; error)</h2>
<div class="filters">${filterLinks}</div>
<table><tr><th>device_id</th><th>ts</th><th>level</th><th>code</th><th>subsystem</th><th>message</th></tr>
${logRows.join("\n") || '<tr><td colspan="6" class="muted">No matching warnings or errors</td></tr>'}
</table>
</body></html>`;

  return new Response(html, { status: 200, headers: { "Content-Type": "text/html; charset=utf-8" } });
}

// ---------- router ----------

// The schema is upgraded before the first request of each database in a Worker isolate
// (and before the first cron run). A database that still cannot be brought to the
// required schema answers 503 with the missing parts, instead of failing later with
// "no such column". Upgrades are retried on the next request until they succeed.
const upgradedDatabases = new WeakSet();

export function upgradeSchema(env) {
  return upgradeDatabase({
    query: async (sql) => (await env.DB.prepare(sql).all()).results ?? [],
    exec: async (statements) => {
      for (const statement of statements) await env.DB.prepare(statement).run();
    },
  });
}

async function ensureSchema(env) {
  if (!env?.DB) return "the DB binding is missing";
  if (upgradedDatabases.has(env.DB)) return null;
  try {
    await upgradeSchema(env);
    upgradedDatabases.add(env.DB);
    return null;
  } catch (e) {
    console.error("schema upgrade failed:", e?.message ?? e);
    return e?.message ?? String(e);
  }
}

export default {
  async fetch(request, env, ctx) {
    const url = new URL(request.url);
    const path = url.pathname;
    const method = request.method;

    if (method === "OPTIONS") {
      return new Response(null, { status: 204 });
    }
    const schemaProblem = await ensureSchema(env);
    if (schemaProblem) return err(503, `database schema is not ready: ${schemaProblem}`);

    if (path === "/" && method === "GET") {
      const authResp = await authenticateDashboard(request, env);
      if (authResp) return authResp;
      try {
        return await handleDashboard(env, url);
      } catch (e) {
        return err(500, `dashboard error: ${e.message}`);
      }
    }

    if (path.startsWith("/api/")) {
      const auth = await authenticate(request, env);
      if (auth.response) return auth.response;
      const deviceId = auth.deviceId;
      try {
        if (path !== "/api/health" && path !== "/api/sales/summary") {
          await ensureDevice(env, deviceId);
        }
        switch (`${method} ${path}`) {
          case "POST /api/health":
            return await handleHealth(request, env, deviceId, ctx);
          case "POST /api/sales/summary":
            return await handleSalesSummaryPost(request, env, deviceId);
          case "GET /api/sales":
            return await handleSalesGet(url, env, deviceId);
          case "POST /api/backup":
            return await handleBackupPost(request, url, env, deviceId);
          case "POST /api/backup/part":
            return await handleBackupPartPost(request, url, env, deviceId);
          case "POST /api/backup/commit":
            return await handleBackupCommitPost(request, url, env, deviceId);
          case "GET /api/backup/manifest":
            return await handleBackupManifest(url, env, deviceId);
          case "GET /api/backup/part":
            return await handleBackupPart(url, env, deviceId);
          case "GET /api/backup/latest":
            return await handleBackupLatest(url, env, deviceId);
          case "GET /api/backups":
            return await handleBackupsList(url, env, deviceId);
          case "POST /api/saleslog":
            return await handleSalesLogPost(request, env, deviceId);
          case "GET /api/saleslog":
            return await handleSalesLogGet(url, env, deviceId);
          case "POST /api/archive":
            return await handleArchivePost(request, url, env, deviceId);
          case "GET /api/archive":
            return await handleArchiveGet(url, env, deviceId);
          case "GET /api/archives":
            return await handleArchiveList(env, deviceId);
          case "POST /api/mail/send":
            return await handleMailSend(request, env, deviceId);
          default:
            return err(404, "not found");
        }
      } catch (e) {
        return err(500, `server error: ${e.message}`);
      }
    }

    return err(404, "not found");
  },

  // Watchdog cron (every 15 min per wrangler.toml). Keeps D1 writes minimal:
  // one alert per (device, kind) while it stays unacknowledged.
  async scheduled(event, env, ctx) {
    ctx.waitUntil((async () => {
      const schemaProblem = await ensureSchema(env);
      if (schemaProblem) {
        console.error("watchdog skipped:", schemaProblem);
        return;
      }
      const now = Date.now();
      const { results: rows } = await env.DB.prepare(
        `SELECT d.device_id, d.last_seen, h.cert_days_left, h.outbox_retry,
                (SELECT MAX(uploaded_at) FROM backups b WHERE b.device_id = d.device_id) AS last_backup_at
         FROM devices d LEFT JOIN health h ON h.device_id = d.device_id`
      ).all();

      const raise = (deviceId, kind, detail) => raiseAlert(env, deviceId, kind, detail);

      // M-9: shops power off the PC in the evening — 30 min was far too
      // eager. Default to 18 h (overnight shutdown must not page anyone).
      const staleHours = Math.max(1, Number(env.STALE_HOURS || 18));
      const staleMs = staleHours * 60 * 60 * 1000;
      const staleBackupHours = Math.max(1, Number(env.STALE_BACKUP_HOURS || 36));
      const staleBackupMs = staleBackupHours * 60 * 60 * 1000;
      // P2-22: skip stale/backup alarms on configured closed weekdays (default Sunday = 0,
      // set CLOSED_DAYS="" to disable) and isolate per-device errors so one failing shop
      // never stops the rest of the loop.
      const closedDays = new Set(
        String(env.CLOSED_DAYS ?? "0")
          .split(",")
          .map((s) => s.trim())
          .filter((s) => s !== "")
          .map(Number)
          .filter((n) => Number.isInteger(n) && n >= 0 && n <= 6)
      );
      const isClosedDay = closedDays.has(new Date(now).getUTCDay());

      for (const r of rows ?? []) {
        try {
          const bucket = bucketFor(env, r.device_id);
          if (bucket) await sweepStaging(env, bucket, r.device_id).catch(() => {});
          if (!isClosedDay) {
            const lastSeenMs = r.last_seen ? Date.parse(r.last_seen) : NaN;
            if (Number.isNaN(lastSeenMs) || now - lastSeenMs > staleMs) {
              await raise(r.device_id, "stale", `last_seen ${r.last_seen ?? "never"} (> ${staleHours}h ago)`);
            }
            const lastBackupMs = r.last_backup_at ? Date.parse(r.last_backup_at) : NaN;
            if (Number.isNaN(lastBackupMs) || now - lastBackupMs > staleBackupMs) {
              await raise(
                r.device_id,
                "backup_stale",
                `last_backup ${r.last_backup_at ?? "never"} (> ${staleBackupHours}h ago)`
              );
            }
          }
          if (r.cert_days_left != null && r.cert_days_left < 14) {
            await raise(r.device_id, "cert_expiring", `EET certificate expires in ${r.cert_days_left} days (<14)`);
          }
          if ((r.outbox_retry ?? 0) > 0) {
            await raise(r.device_id, "outbox_stuck", `${r.outbox_retry} receipt(s) stuck in retry outbox`);
          }
        } catch (e) {
          console.error("scheduled check failed for", r.device_id, e);
        }
      }

      // Prune 30-day log & performance metric history so D1 stays tiny; keep 400 days of mail_log.
      const cutoff30d = new Date(now - 30 * 86400 * 1000).toISOString();
      const cutoff400d = new Date(now - 400 * 86400 * 1000).toISOString();
      await env.DB.prepare("DELETE FROM device_events WHERE received_at < ?").bind(cutoff30d).run().catch(() => {});
      await env.DB.prepare("DELETE FROM device_metrics WHERE ts < ?").bind(cutoff30d).run().catch(() => {});
      await env.DB.prepare("DELETE FROM mail_log WHERE sent_at < ?").bind(cutoff400d).run().catch(() => {});
    })());
  },
};
