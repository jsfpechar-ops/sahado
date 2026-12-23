# cloud-helper (pos-helper)

Free-tier Cloudflare Worker sidecar for the local-first Czech POS (`pos-app`).
Plain ES-module JavaScript (`src/index.js`), no build step, no dependencies.

It provides, for each registered POS device:

- **Health pings** — version, mode, EET outbox counters, certificate days left. Recovered alerts (stale / outbox_stuck / cert_expiring) are auto-acknowledged on the next healthy ping.
- **Totals-only sales summaries** — daily aggregates (receipts, gross/cash/card/storno/VAT in CZK), never line items or buyer data. Accepts exact `*_hale` fields (converted to CZK) or whole-koruna `*_czk` fields.
- **Zero-knowledge encrypted backups** — the client encrypts a consistent SQLite snapshot with AES-256-GCM (`crypto.rs`) *before* upload; the Worker and R2 only ever see ciphertext. Uploads are capped at 50 MB and only the newest 60 backups per device are kept (older R2 objects + D1 rows are pruned).
- **Watchdog cron + dashboard** — alerts for stale devices (default 18 h, see `STALE_HOURS`) / expiring EET certificates / stuck outboxes, plus a read-only HTML dashboard at `/` protected by HTTP Basic Auth.

## API contract (used by `pos-app/src/cloud.rs`)

Every `/api/*` request must carry headers `X-Device-Id` and `X-Device-Key`.
Each shop has its own key, derived from the `DEVICE_KEY` master secret:
`MASTER_KEY=<master> node device-key.mjs <device-id>`. Never paste the master key
into a shop PC.
`X-Device-Id` must match `^[A-Za-z0-9._-]+$` and be at most 64 characters.
Unknown device ids are registered in D1 on first sight.

| Method & path | Body / params | Response |
|---|---|---|
| `POST /api/health` | `{version, mode, outbox_pending, outbox_retry, outbox_waiting_for_cert, outbox_failed, last_pok, cert_days_left, ts}` | `{ok:true}` |
| `POST /api/sales/summary` | `{date, receipts, gross_hale, cash_hale, card_hale, storno_hale, vat_hale, gross_czk, ...}` | `{ok:true}` |
| `GET /api/sales?from=YYYY-MM-DD&to=YYYY-MM-DD` | — | `{rows:[...]}` |
| `POST /api/backup?name=<object-name>` | raw ciphertext (`application/octet-stream`, max 50 MB) | `{ok:true, name, size}` |
| `GET /api/backup/latest` | — | raw bytes + `X-Backup-Name` + `X-Backup-Sha256` headers (latest row from D1) |
| `POST /api/archive?name=` | ciphertext | yearly archive; kept for good, never overwritten |
| `GET /api/archive?name=`, `GET /api/archives` | — | one archive / `{archives:[name]}` |
| `GET /api/backups` | — | `{backups:[{name,size,uploaded_at}]}` |
| `GET /` | `Authorization: Basic <b64(user:password)>` or `X-Device-Key` | read-only HTML dashboard (401 without valid credentials) |

`OPTIONS` on any path returns `204`.

> **Removed:** `GET /api/update/manifest` no longer exists. OTA updates are
> resolved by `pos-app/src/updater.rs` directly against GitHub Releases
> (`jsfpechar-ops/sahado`); the Worker no longer serves release metadata.

## Deploy (1-command setup)

Run **once** on your own laptop under your single free Cloudflare account — one
Worker serves all shops (`zizkov-01`, `shop-02`, …); shopkeepers never create a
Cloudflare account:

```sh
cd cloud-helper
./setup.sh                    # login, create D1 + R2, apply schema, set secrets, deploy
# For later code/schema updates without rotating keys:
./setup.sh --keep-secrets
```

Manual steps (what `setup.sh` runs under the hood):

```sh
cd cloud-helper
npm install                      # only devDependency: wrangler

wrangler login
wrangler d1 create pos-helper-db          # copy the printed database_id into wrangler.toml
wrangler d1 execute pos-helper-db --file=schema.sql
wrangler r2 bucket create pos-backups-shop-01   # one per shop, see wrangler.toml
wrangler secret put DEVICE_KEY           # MASTER key; shops get keys from device-key.mjs
wrangler secret put DASHBOARD_KEY        # optional: turns the web dashboard on
wrangler deploy
```

Local development: `npm run dev` (or `wrangler dev`).

### Shops and buckets

`wrangler.toml` prepares five shops: `shop-01` … `shop-05`, each with its own
bucket. For a sixth, add a `[[r2_buckets]]` block with binding `BACKUPS_SHOP_06`
and run `./setup.sh --keep-secrets`. A device id without a bucket is refused.

### Dashboard access (`GET /`)

Without `DASHBOARD_KEY` the dashboard does not exist (`404`). Sign in with HTTP Basic Auth — any username, password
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
`STALE_HOURS` hours (default **18**, minimum 1) — long enough that an overnight
PC shutdown does not fire. Set it as a plain variable in `wrangler.toml`:

```toml
[vars]
STALE_HOURS = "18"
```

## Publish a release (pos.exe over-the-air update)

Releases are published as **GitHub Releases** on `jsfpechar-ops/sahado` with a
`pos*.exe` asset plus `SHA256SUMS`. `pos-app` (`updater.rs`) queries the GitHub
API directly, verifies the downloaded asset against its sha256, runs a
`--version` smoke test, and only then swaps binaries. The Worker does not serve
release metadata anymore (`GET /api/update/manifest` was removed).

## Restore procedure

On the POS machine open `/admin` and use **Restore latest backup** (`pos.exe /admin`),
which calls `GET /api/backup/latest`, decrypts with the configured
`cloud.backup_passphrase`, sanity-checks the SQLite header, and swaps the live
database atomically (keeping a `.pre-restore` copy).

## Free-tier budget notes

Cloudflare free tier (as of the compatibility date above):

- **Workers**: 100,000 requests/day — pos-app pings health every 30 s per device, so this supports many devices comfortably.
- **D1**: 5M reads/day, 100k writes/day — the worker keeps queries minimal (upserts keyed by device, small `LIMIT`s on the dashboard, idempotent alert inserts).
- **R2**: 10 GB storage, 1M Class A (write/list) ops/month — one encrypted backup per device per day fits easily.
- **Cron**: `*/15 * * * *` watchdog is supported on the free plan.

## Zero-knowledge note

Backups are AES-256-GCM encrypted **client-side** before upload. The Worker
stores only ciphertext in R2 and records `sha256` of the ciphertext in D1.
Without `cloud.backup_passphrase` neither Cloudflare nor this Worker can read
the data. Sales summaries contain daily totals only — no line items, no buyer
personal data.
