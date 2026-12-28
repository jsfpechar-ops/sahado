# cloud-helper (pos-helper)

Free-tier Cloudflare Worker sidecar for the local-first Czech POS (`pos-app`).
Plain ES-module JavaScript (`src/index.js`), no build step, no dependencies.

It provides, for each registered POS device:

- **Health pings** — version, mode, EET outbox counters, certificate days left. Recovered alerts (stale / outbox_stuck / cert_expiring) are auto-acknowledged on the next healthy ping.
- **Totals-only sales summaries** — daily aggregates (receipts, gross/cash/card/storno/VAT in CZK), never line items or buyer data. Accepts exact `*_hale` fields (converted to CZK) or whole-koruna `*_czk` fields.
- **Backups** — automatic zipped SQLite restore points, sent over HTTPS with the shop's device key and stored in that shop's R2 bucket. Restore points above 50 MB are uploaded in 16 MiB parts (see "Backup protocol"). The newest 30 restore points per device and mode are kept. No recovery password is involved.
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
| `POST /api/backup/part?upload=&index=&mode=&sha256=` | raw part bytes (max 50 MB, sha256 must match) | `{ok:true}`; part is staged, not yet visible |
| `POST /api/backup/commit?upload=&mode=` | JSON manifest (see "Backup protocol") | `{ok:true, name, size, parts}`; atomic publish |
| `GET /api/backup/manifest?mode=` | — | manifest of the latest restore point, or 404 |
| `GET /api/backup/part?upload=&index=&mode=` | — | raw bytes of one part |
| `GET /api/backup/latest?mode=` | — | whole ZIP (streamed) + `X-Backup-Name` + `X-Backup-Sha256` headers |
| `POST /api/backup?name=&mode=` | raw ZIP (max 50 MB) | legacy single-object upload, stored as one part |
| `POST /api/archive?name=&mode=` | raw ZIP named `archive_<mode>_<year>.db.zip` | yearly archive; kept for good, never overwritten |
| `GET /api/archive?name=`, `GET /api/archives` | — | one archive / `{archives:[name]}` |
| `GET /api/backups` | — | `{backups:[{name,size,uploaded_at}]}` |
| `POST /api/mail/send` | `{to, subject, text, attachments:[{filename, content_base64}]}` | `{ok:true, provider}` (relays via Brevo or Resend; secrets stay in Cloudflare) |
| `GET /` | `Authorization: Basic <b64(user:password)>` or `X-Device-Key` | read-only HTML dashboard (401 without valid credentials) |

`OPTIONS` on any path returns `204`.

> **Removed:** `GET /api/update/manifest` no longer exists. OTA updates are
> resolved by `pos-app/src/updater.rs` directly against GitHub Releases
> (`jsfpechar-ops/sahado`); the Worker no longer serves release metadata.

## Backup protocol

- A restore point is a ZIP named `<device>_<mode>_<day>_<install>.zip`; `mode` is `production` or `playground` and is sent explicitly, never inferred from the name.
- The register uploads 16 MiB parts to `/api/backup/part` under a random `upload` id. Each part carries its `sha256`; the Worker rejects a mismatch and stores nothing.
- `/api/backup/commit` receives the manifest `{format_version:1, mode, name, total_size, sha256, parts:[{index,size,sha256}]}`. The Worker verifies every staged part and publishes the new row and deletes the previous same-name row in one D1 batch. Until then the previous restore point stays intact. Replaying the same commit is harmless.
- Old parts and objects are removed only after the commit. Staging left behind by an interrupted upload is swept after 24 h.
- Legacy single-object uploads (`POST /api/backup?name=&mode=`, the older register) are stored as one part; rows created before chunking are served as objects.

## Upgrading an existing database

`setup.sh` applies `schema.sql` and then `migrations/0002_chunked_backups.sql`. The migration adds the `mode`, `format`, `upload_id` and `manifest_json` columns to `backups`; it fails harmlessly with "duplicate column" once applied, which `setup.sh` tolerates. Manual upgrade:

```sh
wrangler d1 execute pos-helper-db --remote --file=migrations/0002_chunked_backups.sql
```

## Deploy (1-command setup)

Run **once** on your own laptop under your single free Cloudflare account — one
Worker serves all shops (`shop-01`, `shop-02`, …, matching the R2 buckets in
`wrangler.toml`); shopkeepers never create a Cloudflare account:

```sh
cd cloud-helper
./setup.sh                    # login, create D1 + R2, apply schema, keep existing secrets, deploy
# To intentionally rotate DEVICE_KEY / DASHBOARD_KEY (requires updating every shop):
./setup.sh --rotate-secrets
```

### Privacy of cloud sale copies

`/api/saleslog` stores recent sale rows in D1 for crash recovery. Buyer personal
data (`buyer_name`, `buyer_address`, `refund_account`) is encrypted client-side
(`enc:v1:…`) using the register's `cloud.device_key` before upload and decrypted
on restore.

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

### Accountant email relay (`MAIL_FROM` + `BREVO_API_KEY` or `RESEND_API_KEY`)

Let every connected shop send accountant emails with zero SMTP passwords on the shop PC — shopkeepers only enter their accountant's email address in `/admin`.

1. Pick one free transactional email provider:
   - **Brevo** (free 300 emails/day — supports verifying a single `@seznam.cz` address with no custom domain needed): verify your sender email in Brevo → Senders, and create an API key.
   - **Resend** (free 3,000 emails/month — requires a verified domain): verify your domain and create an API key.
2. Save the two secrets in Cloudflare once:

```sh
npx wrangler secret put MAIL_FROM       # e.g. SAHADO POS <pokladna@seznam.cz>
npx wrangler secret put BREVO_API_KEY   # or: npx wrangler secret put RESEND_API_KEY
```

### Alerts on your phone (`ALERT_WEBHOOK_URL`)

Without this, alerts are visible only on the dashboard. Set it once:

```sh
npx wrangler secret put ALERT_WEBHOOK_URL
```

Paste a private ntfy.sh topic URL (use a long random topic name), or a Slack or
Discord webhook URL. Sent for: silent shop, old backup, expiring certificate, and
EET receipts that were rejected or cannot be signed. Each problem is sent once.
The message contains the device id and counts, never sales data.

### Logs, performance history & optional Grafana Cloud

Every heartbeat stores a 30-day append-only warn/error log (`device_events`) and
PC/app metrics time-series (`device_metrics`: CPU %, RAM free/total, `pos.exe` RSS
& OS handle count, disk free/total, SQLite DB + WAL size, app & OS uptime, today's
sales, and EET outbox counts) in D1, visible on the `/` dashboard with inline 24h
sparklines and log filters.

To also stream logs and metrics to **Grafana Cloud Free Tier** (from the Worker,
with zero extra agent on the shop PC), set these optional Worker secrets:

```sh
npx wrangler secret put GRAFANA_API_KEY     # Grafana Cloud Access Policy token (logs:write, metrics:write)
npx wrangler secret put GRAFANA_LOKI_URL    # e.g. https://logs-prod-012.grafana.net
npx wrangler secret put GRAFANA_LOKI_USER   # Loki numeric instance ID
npx wrangler secret put GRAFANA_OTLP_URL    # e.g. https://otlp-gateway-prod-eu-west-2.grafana.net/otlp
npx wrangler secret put GRAFANA_OTLP_USER   # Grafana Cloud numeric instance ID
```

If any of these are unset, forwarding is skipped and the built-in D1 dashboard
works on its own.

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

On the new PC enter the worker URL, device id and device key, then in
`/admin` → Zálohy → Pro technika use "Najít poslední zálohu". No password.

## Free-tier budget notes

Cloudflare free tier (as of the compatibility date above):

- **Workers**: 100,000 requests/day — pos-app pings health every 30 s per device, so this supports many devices comfortably.
- **D1**: 5M reads/day, 100k writes/day — the worker keeps queries minimal (upserts keyed by device, small `LIMIT`s on the dashboard, idempotent alert inserts).
- **R2**: 10 GB storage, 1M Class A (write/list) ops/month — one backup per device per day fits easily.
- **Cron**: `*/15 * * * *` watchdog is supported on the free plan.

## Privacy note

Backups contain the whole register database and are stored in R2 under your own
Cloudflare account. Sales summaries contain daily totals only.
