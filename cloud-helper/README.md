# cloud-helper (pos-helper)

Free-tier Cloudflare Worker sidecar for the local-first Czech POS (`pos-app`).
Plain ES-module JavaScript (`src/index.js`), no build step, no dependencies.

It provides, for each registered POS device:

- **Health pings** — version, mode, EET outbox counters, certificate days left.
- **Totals-only sales summaries** — daily aggregates (receipts, gross/cash/card/storno/VAT in CZK), never line items or buyer data.
- **Zero-knowledge encrypted backups** — the client encrypts a consistent SQLite snapshot with AES-256-GCM (`crypto.rs`) *before* upload; the Worker and R2 only ever see ciphertext.
- **Update manifest** — latest published release served from D1, pointing at a GitHub Releases asset with its sha256.
- **Watchdog cron + dashboard** — alerts for stale devices / expiring EET certificates / stuck outboxes, plus a read-only HTML dashboard at `/`.

## API contract (used by `pos-app/src/cloud.rs`)

Every `/api/*` request must carry headers `X-Device-Id` and `X-Device-Key`
(compared against the `DEVICE_KEY` secret with a timing-safe comparison).
Unknown device ids are registered in D1 on first sight.

| Method & path | Body / params | Response |
|---|---|---|
| `POST /api/health` | `{version, mode, outbox_pending, outbox_retry, outbox_waiting_for_cert, last_pok, cert_days_left, ts}` | `{ok:true}` |
| `POST /api/sales/summary` | `{date, receipts, gross_czk, cash_czk, card_czk, storno_czk, vat_czk}` | `{ok:true}` |
| `GET /api/sales?from=YYYY-MM-DD&to=YYYY-MM-DD` | — | `{rows:[...]}` |
| `POST /api/backup?name=<object-name>` | raw ciphertext (`application/octet-stream`) | `{ok:true, name, size}` |
| `GET /api/backup/latest` | — | raw bytes + `X-Backup-Name` header |
| `GET /api/backups` | — | `{backups:[{name,size,uploaded_at}]}` |
| `GET /api/update/manifest` | — | `{version, notes, assets:[{name,url,sha256}]}` or 404 `{"error":"no release published"}` |
| `GET /` | — | read-only HTML dashboard |

`OPTIONS` on any path returns `204`.

## Deploy

```sh
cd cloud-helper
npm install                      # only devDependency: wrangler

wrangler login
wrangler d1 create pos-helper-db          # copy the printed database_id into wrangler.toml
wrangler d1 execute pos-helper-db --file=schema.sql
wrangler r2 bucket create pos-backups
wrangler secret put DEVICE_KEY           # the shared device key pos-app sends as X-Device-Key
wrangler deploy
```

Local development: `npm run dev` (or `wrangler dev`).

## Publish a release (pos.exe over-the-air update)

Insert one row into D1 — the worker serves the newest row by `published_at`:

```sh
wrangler d1 execute pos-helper-db --command "
INSERT OR REPLACE INTO releases (version, tag, notes, asset_name, asset_url, sha256, published_at)
VALUES ('1.2.3', 'v1.2.3', 'Bug fixes', 'pos.exe',
        'https://github.com/<org>/<repo>/releases/download/v1.2.3/pos.exe',
        '<sha256-of-pos.exe>', datetime('now'));"
```

`pos-app` verifies the downloaded asset against `sha256` before swapping binaries (`updater.rs`), so the digest must be correct.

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
