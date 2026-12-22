# 22 · F21 (P2) — One shop's cloud key opens every shop

## Problem

All shops share one key. Anyone with one shop PC can read another shop's totals, or push its backups out of the 60 that are kept.

## Result

Each shop gets its own key, calculated from the master key and the device id. The master key itself is no longer accepted from shops.

## Know this first

**This breaks the cloud connection of every shop that is already connected** until its new key is pasted in. Selling is not affected.

## Before you start

- Brief 21 is finished and committed.
- `git status --short` prints nothing.

## Files

- `cloud-helper/README.md`
- `cloud-helper/device-key.mjs` (new)
- `cloud-helper/setup.sh`
- `cloud-helper/src/index.js`
- `cloud-helper/test/worker.test.mjs`

## Step 1 — make the 10 edits

Easiest way (check first, then apply):

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F21
```

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F21 --apply
```

If Python is not available, do the edits by hand, exactly as listed under **Edits** at the end of this file. If anything prints `STOP`, stop and report it.

## Step 2 — run the checks

```bash
cd cloud-helper && npm run check && npm test
```

Expected: `# pass 4` and `# fail 0`. Needs Node 22 or newer.

## Step 3 — commit

```bash
git add -A
```

```bash
git commit -m "Fix F21: One shop's cloud key opens every shop"
```

## After merge — for the owner

The owner (not the executor) deploys, then for EACH shop prints the key and pastes it into `/admin` → Cloud → Device key:

```bash
cd cloud-helper && MASTER_KEY='<DEVICE_KEY from password manager>' node device-key.mjs zizkov-01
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
## API contract (used by `pos-app/src/cloud.rs`)

Every `/api/*` request must carry headers `X-Device-Id` and `X-Device-Key`
(compared against the `DEVICE_KEY` secret with a timing-safe comparison).
`X-Device-Id` must match `^[A-Za-z0-9._-]+$` and be at most 64 characters.
Unknown device ids are registered in D1 on first sight.
`````

REPLACE WITH:

`````text
## API contract (used by `pos-app/src/cloud.rs`)

Every `/api/*` request must carry headers `X-Device-Id` and `X-Device-Key`.
Each shop has its own key, derived from the `DEVICE_KEY` master secret:
`MASTER_KEY=<master> node device-key.mjs <device-id>`. Never paste the master key
into a shop PC.
`X-Device-Id` must match `^[A-Za-z0-9._-]+$` and be at most 64 characters.
Unknown device ids are registered in D1 on first sight.
`````

#### Edit 2 — `cloud-helper/README.md`

FIND:

`````text
wrangler d1 create pos-helper-db          # copy the printed database_id into wrangler.toml
wrangler d1 execute pos-helper-db --file=schema.sql
wrangler r2 bucket create pos-backups
wrangler secret put DEVICE_KEY           # the shared device key pos-app sends as X-Device-Key
wrangler secret put DASHBOARD_KEY        # optional: dashboard login; falls back to DEVICE_KEY when unset
wrangler deploy
```
`````

REPLACE WITH:

`````text
wrangler d1 create pos-helper-db          # copy the printed database_id into wrangler.toml
wrangler d1 execute pos-helper-db --file=schema.sql
wrangler r2 bucket create pos-backups
wrangler secret put DEVICE_KEY           # MASTER key; shops get keys from device-key.mjs
wrangler secret put DASHBOARD_KEY        # optional: dashboard login; falls back to DEVICE_KEY when unset
wrangler deploy
```
`````

#### Edit 3 — `cloud-helper/device-key.mjs`

NEW FILE:

`````text
#!/usr/bin/env node
// Print the key for ONE shop. The master key stays in your password manager.
//   MASTER_KEY=... node device-key.mjs zizkov-01
import { createHmac } from "node:crypto";

const id = process.argv[2] ?? "";
const master = process.env.MASTER_KEY ?? "";
if (!/^[A-Za-z0-9._-]{1,64}$/.test(id) || !master) {
  console.error("Usage: MASTER_KEY=<DEVICE_KEY secret> node device-key.mjs <device-id>");
  process.exit(1);
}
console.log(createHmac("sha256", master).update(id).digest("hex"));
`````

#### Edit 4 — `cloud-helper/setup.sh`

FIND:

`````text
echo "  Paste these into /admin -> Cloud (or /setup) on each shop PC:"
echo ""
echo "    Worker URL        : ${WORKER_URL:-https://pos-helper.<your-subdomain>.workers.dev}"
echo "    ID zařízení       : zizkov-01   (pick a unique name per shop)"
if [[ -n "$DEVICE_KEY" ]]; then
  echo "    Device key        : $DEVICE_KEY"
else
  echo "    Device key        : (unchanged — your previously saved DEVICE_KEY)"
fi
echo "    Backup passphrase : <pick a strong passphrase per shop & write in safe>"
echo ""
echo "  Your remote logs & backup dashboard:"
`````

REPLACE WITH:

`````text
echo "  Paste these into /admin -> Cloud (or /setup) on each shop PC:"
echo ""
echo "    Worker URL        : ${WORKER_URL:-https://pos-helper.<your-subdomain>.workers.dev}"
DEVICE_ID="${DEVICE_ID:-zizkov-01}"
echo "    ID zařízení       : $DEVICE_ID   (pick a unique name per shop)"
if [[ -n "$DEVICE_KEY" ]]; then
  echo "    Device key        : $(MASTER_KEY="$DEVICE_KEY" node device-key.mjs "$DEVICE_ID")"
else
  echo "    Device key        : (unchanged)"
fi
echo "    Another shop      : MASTER_KEY=<master key> node device-key.mjs shop-02"
echo "    Backup passphrase : <pick a strong passphrase per shop & write in safe>"
echo ""
echo "  Your remote logs & backup dashboard:"
`````

#### Edit 5 — `cloud-helper/setup.sh`

FIND:

`````text
if [[ -n "$DASHBOARD_KEY" ]]; then
  echo "    Password          : $DASHBOARD_KEY"
  echo ""
  echo "  SAVE DEVICE_KEY AND DASHBOARD_KEY IN YOUR PASSWORD MANAGER NOW!"
  echo "  (They will not be shown again; re-run with ./setup.sh --keep-secrets"
  echo "   for future Worker updates without rotating keys.)"
fi
`````

REPLACE WITH:

`````text
if [[ -n "$DASHBOARD_KEY" ]]; then
  echo "    Password          : $DASHBOARD_KEY"
  echo ""
  echo "    MASTER KEY        : $DEVICE_KEY   (never paste this into a shop PC)"
  echo ""
  echo "  SAVE THE MASTER KEY (DEVICE_KEY) AND DASHBOARD_KEY IN YOUR PASSWORD MANAGER NOW!"
  echo "  (They will not be shown again; re-run with ./setup.sh --keep-secrets"
  echo "   for future Worker updates without rotating keys.)"
fi
`````

#### Edit 6 — `cloud-helper/src/index.js`

FIND:

`````text
// pos-helper — free-tier Cloudflare Worker sidecar for the local-first Czech POS.
//
// Plain ES-module JavaScript, zero dependencies. Contract matches pos-app/src/cloud.rs:
//   auth   : every /api/* request carries X-Device-Id + X-Device-Key (timing-safe vs env.DEVICE_KEY)
//   health : POST /api/health               -> upsert health row, touch devices.last_seen, auto-ack recovered alerts
//   sales  : POST /api/sales/summary, GET /api/sales?from=&to=
//   backup : POST /api/backup?name= (50 MB cap, keeps newest 60 per device),
`````

REPLACE WITH:

`````text
// pos-helper — free-tier Cloudflare Worker sidecar for the local-first Czech POS.
//
// Plain ES-module JavaScript, zero dependencies. Contract matches pos-app/src/cloud.rs:
//   auth   : every /api/* request carries X-Device-Id + X-Device-Key (per-shop key derived from env.DEVICE_KEY)
//   health : POST /api/health               -> upsert health row, touch devices.last_seen, auto-ack recovered alerts
//   sales  : POST /api/sales/summary, GET /api/sales?from=&to=
//   backup : POST /api/backup?name= (50 MB cap, keeps newest 60 per device),
`````

#### Edit 7 — `cloud-helper/src/index.js`

FIND:

`````text
  return diff === 0;
}

// Authenticate a /api/* request. Returns { deviceId } or { response } (401/400).
async function authenticate(request, env) {
  const deviceId = request.headers.get("X-Device-Id");
`````

REPLACE WITH:

`````text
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
`````

#### Edit 8 — `cloud-helper/src/index.js`

FIND:

`````text
  if (!SAFE_NAME_RE.test(deviceId) || deviceId.length > 64) {
    return { response: err(400, "invalid X-Device-Id") };
  }
  if (!env.DEVICE_KEY || !(await timingSafeEqualStr(deviceKey, env.DEVICE_KEY))) {
    return { response: err(401, "invalid device key") };
  }
  return { deviceId };
`````

REPLACE WITH:

`````text
  if (!SAFE_NAME_RE.test(deviceId) || deviceId.length > 64) {
    return { response: err(400, "invalid X-Device-Id") };
  }
  if (!env.DEVICE_KEY || !(await timingSafeEqualStr(deviceKey, await deviceKeyFor(env, deviceId)))) {
    return { response: err(401, "invalid device key") };
  }
  return { deviceId };
`````

#### Edit 9 — `cloud-helper/test/worker.test.mjs`

FIND:

`````text
// Runs the Worker against in-memory SQLite: `npm test` (Node 22+, no packages).
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import worker from "../src/index.js";
`````

REPLACE WITH:

`````text
// Runs the Worker against in-memory SQLite: `npm test` (Node 22+, no packages).
import test from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { DatabaseSync } from "node:sqlite";
import worker from "../src/index.js";
`````

#### Edit 10 — `cloud-helper/test/worker.test.mjs`

FIND:

`````text
}

// Key a shop sends in X-Device-Key.
const keyFor = async (env, _deviceId) => env.DEVICE_KEY;

test("rejected or certificate-blocked receipts send exactly one notification", async (t) => {
  const sent = captureFetch(t);
`````

REPLACE WITH:

`````text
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
`````
