# 21 · F20 (P2) — Cloud alerts are written down but nobody is told

## Problem

The Worker stores alerts only on a web page. Receipts rejected by EET, or waiting for a certificate, raise no alert at all.

## Result

New alerts are sent once to a phone or chat through one webhook URL. Rejected and blocked receipts become an alert. New tests run the Worker without Cloudflare.

## Know this first

The tests use a local SQLite stand-in for Cloudflare D1. The Worker was **not deployed**.

## Before you start

- Brief 20 is finished and committed.
- `git status --short` prints nothing.

## Files

- `cloud-helper/README.md`
- `cloud-helper/package.json`
- `cloud-helper/src/index.js`
- `cloud-helper/test/worker.test.mjs` (new)

## Step 1 — make the 6 edits

Easiest way (check first, then apply):

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F20
```

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F20 --apply
```

If Python is not available, do the edits by hand, exactly as listed under **Edits** at the end of this file. If anything prints `STOP`, stop and report it.

## Step 2 — run the checks

```bash
cd cloud-helper && npm run check && npm test
```

Expected: `# pass 3` and `# fail 0`. Needs Node 22 or newer.

## Step 3 — commit

```bash
git add -A
```

```bash
git commit -m "Fix F20: Cloud alerts are written down but nobody is told"
```

## After merge — for the owner

The owner (not the executor) then runs this once and pastes a private ntfy.sh, Slack or Discord URL:

```bash
cd cloud-helper && npx wrangler secret put ALERT_WEBHOOK_URL
```

and deploys:

```bash
cd cloud-helper && ./setup.sh --keep-secrets
```

## Do NOT

- Do not change any other file, and do not "clean up" nearby code.
- Do not edit, skip or delete a failing test. If a test fails, stop and report its full output.

---

## Edits

Each FIND text occurs exactly once in the file. Copy every character, including spaces.

#### Edit 1 — `cloud-helper/README.md`

FIND:

`````text
returns `401` for everyone. Sign in with HTTP Basic Auth — any username, password
= `DASHBOARD_KEY` — or send the `X-Device-Key` header.

### Watchdog tuning (`STALE_HOURS`)

The cron watchdog raises a `stale` alert when a device has not pinged for
`````

REPLACE WITH:

`````text
returns `401` for everyone. Sign in with HTTP Basic Auth — any username, password
= `DASHBOARD_KEY` — or send the `X-Device-Key` header.

### Alerts on your phone (`ALERT_WEBHOOK_URL`)

Without this, alerts are visible only on the dashboard. Set it once:

```sh
npx wrangler secret put ALERT_WEBHOOK_URL
```

Paste a private ntfy.sh topic URL (use a long random topic name), or a Slack or
Discord webhook URL. Sent for: silent shop, old backup, expiring certificate, and
EET receipts that were rejected or cannot be signed. Each problem is sent once.
The message contains the device id and counts, never sales data.

### Watchdog tuning (`STALE_HOURS`)

The cron watchdog raises a `stale` alert when a device has not pinged for
`````

#### Edit 2 — `cloud-helper/package.json`

FIND:

`````text
  "description": "Free-tier Cloudflare Worker sidecar for the local-first Czech POS (health, sales summaries, zero-knowledge backups, update manifest).",
  "scripts": {
    "check": "node --check src/index.js",
    "dev": "wrangler dev",
    "deploy": "wrangler deploy"
  },
`````

REPLACE WITH:

`````text
  "description": "Free-tier Cloudflare Worker sidecar for the local-first Czech POS (health, sales summaries, zero-knowledge backups, update manifest).",
  "scripts": {
    "check": "node --check src/index.js",
    "test": "node --test test/*.test.mjs",
    "dev": "wrangler dev",
    "deploy": "wrangler deploy"
  },
`````

#### Edit 3 — `cloud-helper/src/index.js`

FIND:

`````text
  return unauthorized();
}

// First sight of a device_id: insert into devices (idempotent).
async function ensureDevice(env, deviceId) {
  const now = nowIso();
`````

REPLACE WITH:

`````text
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

// First sight of a device_id: insert into devices (idempotent).
async function ensureDevice(env, deviceId) {
  const now = nowIso();
`````

#### Edit 4 — `cloud-helper/src/index.js`

FIND:

`````text
      "UPDATE alerts SET acknowledged = 1 WHERE device_id = ? AND kind = 'cert_expiring' AND acknowledged = 0"
    ).bind(deviceId).run();
  }
  // Store latest subsystem health + recent warn/error ops_events for remote
  // visibility on GET / (no separate Grafana stack needed). Silently skipped if
  // an existing D1 database hasn't applied the new table yet.
`````

REPLACE WITH:

`````text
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
`````

#### Edit 5 — `cloud-helper/src/index.js`

FIND:

`````text
  async scheduled(event, env, ctx) {
    ctx.waitUntil((async () => {
      const now = Date.now();
      const nowStr = nowIso();
      const { results: rows } = await env.DB.prepare(
        `SELECT d.device_id, d.last_seen, h.cert_days_left, h.outbox_retry,
                (SELECT MAX(uploaded_at) FROM backups b WHERE b.device_id = d.device_id) AS last_backup_at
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

      // M-9: shops power off the PC in the evening — 30 min was far too
      // eager. Default to 18 h (overnight shutdown must not page anyone).
`````

REPLACE WITH:

`````text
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
`````

#### Edit 6 — `cloud-helper/test/worker.test.mjs`

NEW FILE:

`````text
// Runs the Worker against in-memory SQLite: `npm test` (Node 22+, no packages).
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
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
const keyFor = async (env, _deviceId) => env.DEVICE_KEY;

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
`````
