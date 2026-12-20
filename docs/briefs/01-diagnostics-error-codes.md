# Brief 01 — Structured error codes + ops diagnostics store

Depends on: nothing. Everything else builds on this.

## Goal

Every background failure gets a **stable machine-readable error code** and is
persisted in SQLite, so `/admin` can show a mini-Grafana view (brief 02) and
you can diagnose the shop PC remotely via the health payload.

## Error-code taxonomy

Create `pos-app/src/ops.rs` with a `Code` enum (string form is the contract —
never renumber/rename existing codes once shipped). Proposed set:

| Code | Subsystem | Meaning |
|------|-----------|---------|
| `EET_SEND_FAIL` | eet | outbox send failed (network/SOAP) — will retry |
| `EET_CERT_MISSING` | eet | no valid signer loaded → `waiting_for_cert` |
| `EET_CERT_EXPIRY` | eet | cert expires within 30 days (warning) |
| `EET_CERT_INVALID` | eet | cert upload/swap rejected (bad password, wrong EIČ, expired) |
| `MAIL_SEND_FAIL` | mail | accountant report or test mail failed |
| `CLOUD_HEALTH_FAIL` | cloud | health ping failed |
| `CLOUD_BACKUP_FAIL` | cloud | encrypted backup upload failed |
| `CLOUD_SALES_FAIL` | cloud | daily sales summary push failed |
| `CLOUD_RESTORE_FAIL` | cloud | restore failed (bad passphrase / not a db) |
| `UPDATE_CHECK_FAIL` | update | GitHub release check failed |
| `UPDATE_DOWNLOAD_FAIL` | update | asset download failed |
| `UPDATE_SHA_MISMATCH` | update | sha256 mismatch — refused |
| `UPDATE_APPLY_FAIL` | update | binary swap failed (old restored) |
| `DB_BACKUP_FAIL` | db | daily VACUUM INTO backup failed |
| `DB_OPEN_FAIL` | db | database open/migrate failed |
| `HW_PRINT_FAIL` | hardware | printer/drawer/pole display error (mock: log only) |
| `OPS_BOOT_CHECK_FAIL` | ops | boot self-check failed (see brief 03) |

Levels: `info | warn | error`.

## Storage (schema v3 in `db::migrate`)

```sql
CREATE TABLE IF NOT EXISTS ops_status (   -- last known state per subsystem
    key        TEXT PRIMARY KEY,           -- e.g. "eet_outbox", "last_backup", "last_health"
    level      TEXT NOT NULL,             -- ok | warn | error
    code       TEXT,                      -- nullable
    message    TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS ops_events (   -- ring buffer of events
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    ts         TEXT NOT NULL,
    level      TEXT NOT NULL,
    code       TEXT NOT NULL,
    subsystem  TEXT NOT NULL,
    message    TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_ops_events_ts ON ops_events(ts);
-- retention: keep the most recent 2000 events (delete older on insert, cheap batch)
```

Bump `PRAGMA user_version` to 3 in the existing v2 migration block style.

## API in `ops.rs`

```rust
pub fn record(state: &AppState, level: &str, code: &str, subsystem: &str, message: &str);
pub fn set_status(state: &AppState, key: &str, level: &str, code: Option<&str>, message: &str);
pub fn status_snapshot(state: &AppState) -> serde_json::Value;   // all ops_status rows
pub fn events(state: &AppState, limit: usize, code_filter: Option<&str>) -> serde_json::Value;
pub fn overall_health(state: &AppState) -> &'static str;        // "ok" | "warn" | "error" — worst of ops_status levels
```

All writes go through the existing `state.db` mutex; keep them synchronous and
tiny (single INSERT / UPSERT) so they can never block checkout meaningfully.
Also mirror every `error`/`warn` to `tracing` as today.

## Wire into existing loops (minimal diffs)

- `eet/worker.rs`: in `run_outbox_worker` and `mark_failed` → `ops::record(..., "EET_SEND_FAIL", "eet", ...)`. When signer is `None` → `EET_CERT_MISSING` status on `eet_signer`. Update `ops_status` keys `eet_pending`, `eet_retry`, `eet_waiting` counts every tick.
- `mailer.rs` `run_mail_scheduler` / `catch_up` / `cert_expiry_check` → `MAIL_SEND_FAIL`, `EET_CERT_EXPIRY`.
- `cloud.rs` `run_cloud_loop`: replace/augment the in-memory `cloud_status` map with `ops::set_status` for `last_health` (`CLOUD_HEALTH_FAIL`), `last_backup` (`CLOUD_BACKUP_FAIL`), `last_sales_push` (`CLOUD_SALES_FAIL`), `last_update_check` (`UPDATE_*_FAIL`). Keep `cloud_status` working (admin page still reads it) or migrate admin to the new endpoints in brief 02 — your choice, but don't break `/api/admin/cloud`.
- `db::daily_backup` failure in `main.rs` → `DB_BACKUP_FAIL`.
- `hardware` print/drawer/pole errors in `web/mod.rs` sale path → `HW_PRINT_FAIL` (non-fatal, sale already committed).

## HTTP endpoints (add in `web/mod.rs`)

- `GET /api/admin/ops` → `{ health, statuses: [...], version, mode }`
- `GET /api/admin/ops/events?limit=200&code=EET_SEND_FAIL` → `{ events: [...] }` newest first

## Tests

- Insert events, assert retention trims to 2000.
- `overall_health` escalates: any error status → "error"; warn → "warn"; else "ok".
- `events` code filter works.
- Migration from user_version=2 → 3 creates both tables.

## Acceptance

`cargo test -p pos` green; manually: force a failure (point `worker_url` at
127.0.0.1:1 with cloud enabled) and see `CLOUD_HEALTH_FAIL` appear in
`/api/admin/ops/events` and `/api/admin/ops` health flip to error.
