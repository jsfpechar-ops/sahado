// pos-helper — free-tier Cloudflare Worker sidecar for the local-first Czech POS.
//
// Plain ES-module JavaScript, zero dependencies. Contract matches pos-app/src/cloud.rs:
//   auth   : every /api/* request carries X-Device-Id + X-Device-Key (per-shop key derived from env.DEVICE_KEY)
//   health : POST /api/health               -> upsert health row, touch devices.last_seen, auto-ack recovered alerts
//   sales  : POST /api/sales/summary, GET /api/sales?from=&to=
//   backup : POST /api/backup?name= (50 MB cap, keeps the newest 30 days per device),
//            GET /api/backup/latest (D1 lookup), GET /api/backups
//   sales  : POST/GET /api/saleslog         -> one copy per sale, for restore
//   dash   : GET /                         -> read-only inline-HTML dashboard behind HTTP Basic Auth
//   cron   : scheduled() watchdog           -> alerts for stale (STALE_HOURS, default 18h) / cert_expiring / outbox_stuck
//
// Backup bodies are zipped SQLite databases, not encrypted by the register (the
// shop has no password to forget). Only the shop's device key can read them.

const JSON_CT = "application/json; charset=utf-8";
const OCTET_CT = "application/octet-stream";
const DATE_RE = /^\d{4}-\d{2}-\d{2}$/;
const SAFE_NAME_RE = /^[A-Za-z0-9._-]+$/;
const MAX_BACKUP_BYTES = 50 * 1024 * 1024;
const BACKUPS_KEPT = 30;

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

// Alert kinds worth waking a person for. Others stay on the dashboard only.
const NOTIFY_KINDS = new Set(["stale", "backup_stale", "cert_expiring", "eet_blocked"]);

// Send one message to ALERT_WEBHOOK_URL (ntfy.sh topic, Slack or Discord webhook).
// Never throws: a broken webhook must not break health pings.
async function notify(env, text) {
  if (!env.ALERT_WEBHOOK_URL) return;
  const plain = env.ALERT_WEBHOOK_URL.includes("ntfy");
  try {
    await fetch(env.ALERT_WEBHOOK_URL, {
      method: "POST",
      headers: { "Content-Type": plain ? "text/plain; charset=utf-8" : JSON_CT },
      body: plain ? text : JSON.stringify({ text, content: text }),
    });
  } catch (_) {}
}

// One open alert per (device, kind). Notifies only when the alert is NEW.
async function raiseAlert(env, deviceId, kind, detail) {
  const res = await env.DB.prepare(
    `INSERT OR IGNORE INTO alerts (device_id, kind, detail, created_at)
     SELECT ?, ?, ?, ?
     WHERE NOT EXISTS (
       SELECT 1 FROM alerts WHERE device_id = ? AND kind = ? AND acknowledged = 0
     )`
  ).bind(deviceId, kind, detail, nowIso(), deviceId, kind).run();
  if ((res?.meta?.changes ?? 0) > 0 && NOTIFY_KINDS.has(kind)) {
    await notify(env, `Pokladna ${deviceId}: ${detail}`);
  }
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

async function handleHealth(request, env, deviceId) {
  let body;
  try {
    body = await request.json();
  } catch {
    return err(400, "invalid JSON body");
  }
  const now = nowIso();
  await env.DB.prepare(
    `INSERT INTO health
       (device_id, version, mode, outbox_pending, outbox_retry,
        outbox_waiting_for_cert, last_pok, cert_days_left, ts, updated_at)
     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
     ON CONFLICT(device_id) DO UPDATE SET
       version = excluded.version, mode = excluded.mode,
       outbox_pending = excluded.outbox_pending, outbox_retry = excluded.outbox_retry,
       outbox_waiting_for_cert = excluded.outbox_waiting_for_cert,
       last_pok = excluded.last_pok, cert_days_left = excluded.cert_days_left,
       ts = excluded.ts, updated_at = excluded.updated_at`
  ).bind(
    deviceId,
    body.version ?? null,
    body.mode ?? null,
    body.outbox_pending ?? 0,
    body.outbox_retry ?? 0,
    body.outbox_waiting_for_cert ?? 0,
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
  // visibility on GET / (no separate Grafana stack needed). Silently skipped if
  // an existing D1 database hasn't applied the new table yet.
  if (Array.isArray(body.statuses) || Array.isArray(body.recent_events) || typeof body.health === "string") {
    const healthLevel = ["ok", "warn", "error"].includes(body.health) ? body.health : "ok";
    const statuses = Array.isArray(body.statuses) ? body.statuses.slice(0, 30) : [];
    const events = Array.isArray(body.recent_events) ? body.recent_events.slice(0, 25) : [];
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
        typeof body.ram_mb === "number" ? Math.round(body.ram_mb) : null,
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

function modeFilterSql(mode) {
  if (mode === "playground") {
    return " AND name LIKE '%\\_playground\\_%' ESCAPE '\\'";
  }
  if (mode === "production") {
    return " AND name NOT LIKE '%\\_playground\\_%' ESCAPE '\\'";
  }
  return "";
}

async function handleBackupPost(request, url, env, deviceId) {
  const bucket = bucketFor(env, deviceId);
  if (!bucket) return err(409, `no backup bucket configured for device ${deviceId}`);
  const name = url.searchParams.get("name");
  if (!name || !SAFE_NAME_RE.test(name)) {
    return err(400, "query param name must be a non-empty object name ([A-Za-z0-9._-]+)");
  }
  // L-5: reject oversized backups BEFORE buffering the body into memory.
  const cl = request.headers.get("Content-Length");
  if (cl !== null && Number(cl) > MAX_BACKUP_BYTES) {
    return err(413, "backup exceeds 50 MB limit");
  }
  const body = await request.arrayBuffer();
  if (body.byteLength === 0) {
    return err(400, "empty backup");
  }
  if (body.byteLength > MAX_BACKUP_BYTES) {
    return err(413, "backup exceeds 50 MB limit");
  }
  const sha256 = await sha256Hex(body);
  const key = `${deviceId}/${name}`;
  await bucket.put(key, body);
  // A later upload of the same day replaces the earlier one.
  await env.DB.prepare("DELETE FROM backups WHERE device_id = ? AND name = ?").bind(deviceId, name).run();
  await env.DB.prepare(
    "INSERT INTO backups (device_id, name, size_bytes, sha256, uploaded_at) VALUES (?, ?, ?, ?, ?)"
  ).bind(deviceId, name, body.byteLength, sha256, nowIso()).run();
  // Auto-acknowledge any stale backup alert once a fresh backup lands.
  await env.DB.prepare(
    "UPDATE alerts SET acknowledged = 1 WHERE device_id = ? AND kind = 'backup_stale' AND acknowledged = 0"
  ).bind(deviceId).run();
  // Prune per mode bucket (playground vs production) so playground tests never
  // evict production snapshots from the 60-backup retention window.
  const isPlayground = name.includes("_playground_");
  const modeSql = modeFilterSql(isPlayground ? "playground" : "production");
  const { results: rows } = await env.DB.prepare(
    `SELECT id, name FROM backups WHERE device_id = ?${modeSql} ORDER BY id DESC`
  ).bind(deviceId).all();
  const all = rows ?? [];
  const kept = all.slice(0, BACKUPS_KEPT);
  const stale = all.slice(BACKUPS_KEPT);
  const keptNames = new Set(kept.map((r) => r.name));
  for (const row of stale) {
    if (!keptNames.has(row.name)) {
      await bucket.delete(`${deviceId}/${row.name}`);
    }
    await env.DB.prepare("DELETE FROM backups WHERE id = ?").bind(row.id).run();
  }
  return json({ ok: true, name, size: body.byteLength });
}

async function handleBackupLatest(url, env, deviceId) {
  const bucket = bucketFor(env, deviceId);
  if (!bucket) return err(409, `no backup bucket configured for device ${deviceId}`);
  const mode = url.searchParams.get("mode");
  if (mode && mode !== "playground" && mode !== "production") {
    return err(400, "query param mode must be playground or production");
  }
  const modeSql = modeFilterSql(mode);
  // H-14: ask D1 (paginated, authoritative) instead of an unpaginated R2 list.
  const row = await env.DB.prepare(
    `SELECT name, sha256 FROM backups WHERE device_id = ?${modeSql} ORDER BY id DESC LIMIT 1`
  ).bind(deviceId).first();
  if (!row) {
    return err(404, mode ? `no ${mode} backups for this device` : "no backups for this device");
  }
  const object = await bucket.get(`${deviceId}/${row.name}`);
  if (!object) {
    return err(404, "backup object missing in R2");
  }
  return new Response(object.body, {
    status: 200,
    headers: {
      "Content-Type": OCTET_CT,
      "X-Backup-Name": row.name,
      "X-Backup-Sha256": row.sha256,
    },
  });
}

async function handleBackupsList(url, env, deviceId) {
  const mode = url.searchParams.get("mode");
  if (mode && mode !== "playground" && mode !== "production") {
    return err(400, "query param mode must be playground or production");
  }
  const modeSql = modeFilterSql(mode);
  const { results } = await env.DB.prepare(
    `SELECT name, size_bytes AS size, uploaded_at FROM backups WHERE device_id = ?${modeSql} ORDER BY uploaded_at DESC`
  ).bind(deviceId).all();
  return json({ backups: results ?? [] });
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
  // The full backups cover anything this old.
  const cutoff = new Date(Date.now() - BACKUPS_KEPT * 86400000).toISOString();
  await env.DB.prepare("DELETE FROM sales_log WHERE device_id = ? AND uploaded_at < ?").bind(deviceId, cutoff).run();
  return json({ ok: true, stored: sales.length });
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
  if (!name || !SAFE_NAME_RE.test(name)) return err(400, "bad archive name");
  const body = await request.arrayBuffer();
  if (body.byteLength === 0) return err(400, "empty archive");
  if (body.byteLength > MAX_BACKUP_BYTES) return err(413, "archive exceeds 50 MB limit");
  // The first upload wins: a stored year can never be replaced.
  if (!(await bucket.get(archiveKey(deviceId, name)))) await bucket.put(archiveKey(deviceId, name), body);
  return json({ ok: true, name });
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

async function handleArchiveList(env, deviceId) {
  const bucket = bucketFor(env, deviceId);
  if (!bucket) return err(409, `no backup bucket configured for device ${deviceId}`);
  const prefix = archiveKey(deviceId, "");
  const listed = await bucket.list({ prefix });
  return json({ archives: listed.objects.map((o) => o.key.slice(prefix.length)) });
}

// ---------- dashboard (GET /) ----------

function esc(s) {
  return String(s ?? "").replace(/[&<>"']/g, (c) =>
    ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
}

async function handleDashboard(env) {
  const [devices, sales, backups, alerts] = await Promise.all([
    env.DB.prepare(
      `SELECT d.device_id, d.last_seen, h.version, h.mode, h.cert_days_left,
              h.outbox_pending, h.outbox_retry, h.outbox_waiting_for_cert
       FROM devices d LEFT JOIN health h ON h.device_id = d.device_id
       ORDER BY d.last_seen DESC`
    ).all(),
    env.DB.prepare(
      `SELECT device_id, date, receipts, gross_czk, cash_czk, card_czk, storno_czk, vat_czk
       FROM sales_summary ORDER BY date DESC, device_id LIMIT 50`
    ).all(),
    env.DB.prepare(
      "SELECT device_id, name, size_bytes, uploaded_at FROM backups ORDER BY uploaded_at DESC LIMIT 50"
    ).all(),
    env.DB.prepare(
      "SELECT device_id, kind, detail, created_at FROM alerts WHERE acknowledged = 0 ORDER BY created_at DESC LIMIT 50"
    ).all(),
  ]);
  let diagRows = [];
  try {
    const diag = await env.DB.prepare(
      `SELECT device_id, health_level, lowspec, ram_mb, has_rollback, statuses_json, events_json, updated_at
       FROM device_diagnostics ORDER BY updated_at DESC`
    ).all();
    diagRows = diag.results ?? [];
  } catch (_) {}
  const diagById = new Map(diagRows.map((r) => [r.device_id, r]));
  const parseArr = (s) => { try { const v = JSON.parse(s || "[]"); return Array.isArray(v) ? v : []; } catch { return []; } };
  const lvlCls = (l) => (l === "error" ? "err" : l === "warn" ? "warn" : "ok");

  const row = (cells) => `<tr>${cells.map((c) => `<td>${esc(c)}</td>`).join("")}</tr>`;
  const statusRows = [];
  const logRows = [];
  for (const r of diagRows) {
    for (const s of parseArr(r.statuses_json)) {
      statusRows.push(
        `<tr><td>${esc(r.device_id)}</td><td>${esc(s.key)}</td>` +
        `<td class="${lvlCls(s.level)}"><b>${esc(s.level)}</b></td>` +
        `<td>${esc(s.code || "—")}</td><td>${esc(s.message)}</td><td>${esc(s.updated_at)}</td></tr>`
      );
    }
    for (const e of parseArr(r.events_json)) {
      logRows.push(
        `<tr><td>${esc(r.device_id)}</td><td>${esc(e.ts)}</td>` +
        `<td class="${lvlCls(e.level)}"><b>${esc(e.level)}</b></td>` +
        `<td>${esc(e.code)}</td><td>${esc(e.subsystem)}</td><td>${esc(e.message)}</td></tr>`
      );
    }
  }

  const html = `<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<title>pos-helper dashboard</title>
<meta name="viewport" content="width=device-width, initial-scale=1">
<style>
 body{font-family:system-ui,sans-serif;margin:2rem;background:#0f172a;color:#e2e8f0}
 h1{font-size:1.3rem} h2{font-size:1rem;margin-bottom:.4rem;color:#93c5fd}
 table{border-collapse:collapse;margin-bottom:2rem;width:100%}
 td,th{border:1px solid #334155;padding:.3rem .5rem;font-size:.8rem;text-align:left}
 th{background:#1e293b}
 .muted{color:#64748b;font-size:.75rem}
 .ok{color:#4ade80} .warn{color:#facc15} .err{color:#f87171}
</style></head><body>
<h1>pos-helper dashboard</h1>
<p class="muted">Read-only remote ops view (no Grafana needed). Refreshed on each load. Times are UTC ISO-8601.</p>

<h2>Devices</h2>
<table><tr><th>device_id</th><th>health</th><th>last_seen</th><th>version</th><th>mode</th>
<th>ram / lowspec</th><th>rollback</th><th>cert_days_left</th><th>outbox_pending</th><th>outbox_retry</th><th>waiting_for_cert</th></tr>
${(devices.results ?? []).map((d) => {
  const dg = diagById.get(d.device_id);
  const h = dg?.health_level || "—";
  const ram = dg?.ram_mb ? `${(dg.ram_mb / 1024).toFixed(1)} GB${dg.lowspec ? " (low)" : ""}` : "—";
  const rb = dg ? (dg.has_rollback ? "yes" : "no") : "—";
  return `<tr><td>${esc(d.device_id)}</td><td class="${lvlCls(h)}"><b>${esc(h)}</b></td>` +
    [d.last_seen, d.version, d.mode, ram, rb, d.cert_days_left, d.outbox_pending, d.outbox_retry, d.outbox_waiting_for_cert]
      .map((c) => `<td>${esc(c)}</td>`).join("") + `</tr>`;
}).join("\n")}
</table>

<h2>Subsystem health (live snapshot)</h2>
<table><tr><th>device_id</th><th>subsystem</th><th>level</th><th>code</th><th>message</th><th>updated_at</th></tr>
${statusRows.join("\n") || '<tr><td colspan="6" class="muted">No subsystem snapshots yet</td></tr>'}
</table>

<h2>Recent warnings &amp; errors (remote logs)</h2>
<table><tr><th>device_id</th><th>ts</th><th>level</th><th>code</th><th>subsystem</th><th>message</th></tr>
${logRows.join("\n") || '<tr><td colspan="6" class="muted">No recent warnings or errors</td></tr>'}
</table>

<h2>Unacknowledged alerts</h2>
<table><tr><th>device_id</th><th>kind</th><th>detail</th><th>created_at</th></tr>
${(alerts.results ?? []).map((a) => row([a.device_id, a.kind, a.detail, a.created_at])).join("\n")}
</table>

<h2>Recent sales summaries</h2>
<table><tr><th>device_id</th><th>date</th><th>receipts</th><th>gross_czk</th><th>cash_czk</th><th>card_czk</th><th>storno_czk</th><th>vat_czk</th></tr>
${(sales.results ?? []).map((s) => row([s.device_id, s.date, s.receipts, s.gross_czk, s.cash_czk, s.card_czk, s.storno_czk, s.vat_czk])).join("\n")}
</table>

<h2>Recent backups</h2>
<table><tr><th>device_id</th><th>name</th><th>size_bytes</th><th>uploaded_at</th></tr>
${(backups.results ?? []).map((b) => row([b.device_id, b.name, b.size_bytes, b.uploaded_at])).join("\n")}
</table>
</body></html>`;

  return new Response(html, { status: 200, headers: { "Content-Type": "text/html; charset=utf-8" } });
}

// ---------- router ----------

export default {
  async fetch(request, env, ctx) {
    const url = new URL(request.url);
    const path = url.pathname;
    const method = request.method;

    if (method === "OPTIONS") {
      return new Response(null, { status: 204 });
    }

    if (path === "/" && method === "GET") {
      const authResp = await authenticateDashboard(request, env);
      if (authResp) return authResp;
      try {
        return await handleDashboard(env);
      } catch (e) {
        return err(500, `dashboard error: ${e.message}`);
      }
    }

    if (path.startsWith("/api/")) {
      const auth = await authenticate(request, env);
      if (auth.response) return auth.response;
      const deviceId = auth.deviceId;
      try {
        await ensureDevice(env, deviceId);
        switch (`${method} ${path}`) {
          case "POST /api/health":
            return await handleHealth(request, env, deviceId);
          case "POST /api/sales/summary":
            return await handleSalesSummaryPost(request, env, deviceId);
          case "GET /api/sales":
            return await handleSalesGet(url, env, deviceId);
          case "POST /api/backup":
            return await handleBackupPost(request, url, env, deviceId);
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

      for (const r of rows ?? []) {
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
        if (r.cert_days_left != null && r.cert_days_left < 14) {
          await raise(r.device_id, "cert_expiring", `EET certificate expires in ${r.cert_days_left} days (<14)`);
        }
        if ((r.outbox_retry ?? 0) > 0) {
          await raise(r.device_id, "outbox_stuck", `${r.outbox_retry} receipt(s) stuck in retry outbox`);
        }
      }
    })());
  },
};
