// pos-helper — free-tier Cloudflare Worker sidecar for the local-first Czech POS.
//
// Plain ES-module JavaScript, zero dependencies. Contract matches pos-app/src/cloud.rs:
//   auth   : every /api/* request carries X-Device-Id + X-Device-Key (timing-safe vs env.DEVICE_KEY)
//   health : POST /api/health               -> upsert health row, touch devices.last_seen
//   sales  : POST /api/sales/summary, GET /api/sales?from=&to=
//   backup : POST /api/backup?name=, GET /api/backup/latest, GET /api/backups
//   update : GET /api/update/manifest      -> latest row of `releases`
//   dash   : GET /                         -> read-only inline-HTML dashboard
//   cron   : scheduled() watchdog           -> alerts for stale / cert_expiring / outbox_stuck
//
// Zero-knowledge: backup bodies are AES-256-GCM ciphertext produced client-side;
// this Worker only ever stores/forwards ciphertext and records its sha256.

const JSON_CT = "application/json; charset=utf-8";
const OCTET_CT = "application/octet-stream";
const DATE_RE = /^\d{4}-\d{2}-\d{2}$/;
const SAFE_NAME_RE = /^[A-Za-z0-9._-]+$/;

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

// Authenticate a /api/* request. Returns { deviceId } or { response } (401).
async function authenticate(request, env) {
  const deviceId = request.headers.get("X-Device-Id");
  const deviceKey = request.headers.get("X-Device-Key");
  if (!deviceId || !deviceKey) {
    return { response: err(401, "missing X-Device-Id or X-Device-Key header") };
  }
  if (!env.DEVICE_KEY || !(await timingSafeEqualStr(deviceKey, env.DEVICE_KEY))) {
    return { response: err(401, "invalid device key") };
  }
  return { deviceId };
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
  await env.DB.prepare(
    `INSERT OR REPLACE INTO sales_summary
       (device_id, date, receipts, gross_czk, cash_czk, card_czk, storno_czk, vat_czk)
     VALUES (?, ?, ?, ?, ?, ?, ?, ?)`
  ).bind(
    deviceId, date,
    body.receipts ?? 0, body.gross_czk ?? 0, body.cash_czk ?? 0,
    body.card_czk ?? 0, body.storno_czk ?? 0, body.vat_czk ?? 0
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

async function handleBackupPost(request, url, env, deviceId) {
  const name = url.searchParams.get("name");
  if (!name || !SAFE_NAME_RE.test(name)) {
    return err(400, "query param name must be a non-empty object name ([A-Za-z0-9._-]+)");
  }
  const ciphertext = await request.arrayBuffer();
  const sha256 = await sha256Hex(ciphertext);
  const key = `${deviceId}/${name}`;
  await env.BACKUPS_BUCKET.put(key, ciphertext);
  await env.DB.prepare(
    "INSERT INTO backups (device_id, name, size_bytes, sha256, uploaded_at) VALUES (?, ?, ?, ?, ?)"
  ).bind(deviceId, name, ciphertext.byteLength, sha256, nowIso()).run();
  return json({ ok: true, name, size: ciphertext.byteLength });
}

async function handleBackupLatest(env, deviceId) {
  const prefix = `${deviceId}/`;
  const listed = await env.BACKUPS_BUCKET.list({ prefix });
  const objects = listed.objects ?? [];
  if (objects.length === 0) {
    return err(404, "no backups for this device");
  }
  // list() returns keys in lexicographic order; backup names start with the
  // device id + date, so the last entry is the newest.
  const last = objects[objects.length - 1];
  const object = await env.BACKUPS_BUCKET.get(last.key);
  if (!object) {
    return err(404, "backup object missing in R2");
  }
  const name = last.key.slice(prefix.length);
  return new Response(object.body, {
    status: 200,
    headers: { "Content-Type": OCTET_CT, "X-Backup-Name": name },
  });
}

async function handleBackupsList(env, deviceId) {
  const { results } = await env.DB.prepare(
    "SELECT name, size_bytes AS size, uploaded_at FROM backups WHERE device_id = ? ORDER BY uploaded_at DESC"
  ).bind(deviceId).all();
  return json({ backups: results ?? [] });
}

async function handleUpdateManifest(env) {
  const row = await env.DB.prepare(
    `SELECT version, notes, asset_name, asset_url, sha256
     FROM releases ORDER BY published_at DESC LIMIT 1`
  ).first();
  if (!row) {
    return err(404, "no release published");
  }
  return json({
    version: row.version,
    notes: row.notes ?? "",
    assets: [{ name: row.asset_name, url: row.asset_url, sha256: row.sha256 }],
  });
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

  const row = (cells) => `<tr>${cells.map((c) => `<td>${esc(c)}</td>`).join("")}</tr>`;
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
</style></head><body>
<h1>pos-helper dashboard</h1>
<p class="muted">Read-only. Refreshed on each load. Times are UTC ISO-8601.</p>

<h2>Devices</h2>
<table><tr><th>device_id</th><th>last_seen</th><th>version</th><th>mode</th>
<th>cert_days_left</th><th>outbox_pending</th><th>outbox_retry</th><th>waiting_for_cert</th></tr>
${(devices.results ?? []).map((d) => row([d.device_id, d.last_seen, d.version, d.mode, d.cert_days_left, d.outbox_pending, d.outbox_retry, d.outbox_waiting_for_cert])).join("\n")}
</table>

<h2>Recent sales summaries</h2>
<table><tr><th>device_id</th><th>date</th><th>receipts</th><th>gross_czk</th><th>cash_czk</th><th>card_czk</th><th>storno_czk</th><th>vat_czk</th></tr>
${(sales.results ?? []).map((s) => row([s.device_id, s.date, s.receipts, s.gross_czk, s.cash_czk, s.card_czk, s.storno_czk, s.vat_czk])).join("\n")}
</table>

<h2>Recent backups</h2>
<table><tr><th>device_id</th><th>name</th><th>size_bytes</th><th>uploaded_at</th></tr>
${(backups.results ?? []).map((b) => row([b.device_id, b.name, b.size_bytes, b.uploaded_at])).join("\n")}
</table>

<h2>Unacknowledged alerts</h2>
<table><tr><th>device_id</th><th>kind</th><th>detail</th><th>created_at</th></tr>
${(alerts.results ?? []).map((a) => row([a.device_id, a.kind, a.detail, a.created_at])).join("\n")}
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
            return await handleBackupLatest(env, deviceId);
          case "GET /api/backups":
            return await handleBackupsList(env, deviceId);
          case "GET /api/update/manifest":
            return await handleUpdateManifest(env);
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
      const nowStr = nowIso();
      const { results: rows } = await env.DB.prepare(
        `SELECT d.device_id, d.last_seen, h.cert_days_left, h.outbox_retry
         FROM devices d LEFT JOIN health h ON h.device_id = d.device_id`
      ).all();

      const raise = async (deviceId, kind, detail) => {
        await env.DB.prepare(
          `INSERT OR IGNORE INTO alerts (device_id, kind, detail, created_at)
           SELECT ?, ?, ?, ?
           WHERE NOT EXISTS (
             SELECT 1 FROM alerts
             WHERE device_id = ? AND kind = ? AND acknowledged = 0
           )`
        ).bind(deviceId, kind, detail, nowStr, deviceId, kind).run();
      };

      for (const r of rows ?? []) {
        const lastSeenMs = r.last_seen ? Date.parse(r.last_seen) : NaN;
        if (Number.isNaN(lastSeenMs) || now - lastSeenMs > 30 * 60 * 1000) {
          await raise(r.device_id, "stale", `last_seen ${r.last_seen ?? "never"} (>30 min ago)`);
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
