-- D1 schema for pos-helper, complete for a fresh database. Apply with:
--   wrangler d1 execute pos-helper-db --file=schema.sql
-- An existing database is brought up to this schema by upgrade-d1.mjs (src/schema.js),
-- which must be kept in step with this file.

CREATE TABLE IF NOT EXISTS devices (
  device_id  TEXT PRIMARY KEY,
  created_at TEXT NOT NULL,
  last_seen  TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS health (
  device_id              TEXT PRIMARY KEY,
  version                TEXT,
  mode                   TEXT,
  outbox_pending         INTEGER NOT NULL DEFAULT 0,
  outbox_retry           INTEGER NOT NULL DEFAULT 0,
  outbox_waiting_for_cert INTEGER NOT NULL DEFAULT 0,
  outbox_failed          INTEGER NOT NULL DEFAULT 0,
  last_pok               TEXT,
  cert_days_left         INTEGER,
  ts                     TEXT,
  updated_at             TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS sales_summary (
  device_id  TEXT NOT NULL,
  date       TEXT NOT NULL,
  receipts   INTEGER NOT NULL DEFAULT 0,
  gross_czk  INTEGER NOT NULL DEFAULT 0,
  cash_czk   INTEGER NOT NULL DEFAULT 0,
  card_czk   INTEGER NOT NULL DEFAULT 0,
  storno_czk INTEGER NOT NULL DEFAULT 0,
  vat_czk    INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (device_id, date)
);

-- One row per committed restore point. mode is set explicitly by the register
-- (production | playground), never derived from the name. format 'object' is a
-- pre-chunking single object at "<device>/<name>"; format 'chunked' is assembled
-- from backup_parts rows of upload_id, and manifest_json is its committed manifest.
CREATE TABLE IF NOT EXISTS backups (
  id            INTEGER PRIMARY KEY AUTOINCREMENT,
  device_id     TEXT NOT NULL,
  name          TEXT NOT NULL,
  size_bytes    INTEGER NOT NULL,
  sha256        TEXT NOT NULL,
  uploaded_at   TEXT NOT NULL,
  mode          TEXT,
  format        TEXT NOT NULL DEFAULT 'object',
  upload_id     TEXT,
  manifest_json TEXT
);

-- Parts of a backup upload. Rows exist before their object (so a crash never
-- leaves an unlisted object) and stay until the backup they belong to is removed.
-- Rows of an upload that never committed are swept after 24 h.
CREATE TABLE IF NOT EXISTS backup_parts (
  device_id   TEXT NOT NULL,
  upload_id   TEXT NOT NULL,
  mode        TEXT NOT NULL,
  part_index  INTEGER NOT NULL,
  size_bytes  INTEGER NOT NULL,
  sha256      TEXT NOT NULL,
  uploaded_at TEXT NOT NULL,
  PRIMARY KEY (device_id, upload_id, part_index)
);

CREATE TABLE IF NOT EXISTS releases (
  version      TEXT PRIMARY KEY,
  tag          TEXT NOT NULL,
  notes        TEXT,
  asset_name   TEXT NOT NULL,
  asset_url    TEXT NOT NULL,
  sha256       TEXT NOT NULL,
  published_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS alerts (
  id           INTEGER PRIMARY KEY AUTOINCREMENT,
  device_id    TEXT NOT NULL,
  kind         TEXT NOT NULL,          -- 'stale' | 'cert_expiring' | 'outbox_stuck' | 'hardware' | 'device_error'
  detail       TEXT,
  created_at   TEXT NOT NULL,
  acknowledged INTEGER NOT NULL DEFAULT 0,
  notified     INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS mail_quota (
  device_id TEXT NOT NULL,
  day       TEXT NOT NULL,
  sent      INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (device_id, day)
);

CREATE TABLE IF NOT EXISTS mail_log (
  id        INTEGER PRIMARY KEY AUTOINCREMENT,
  device_id TEXT NOT NULL,
  recipient TEXT NOT NULL,
  subject   TEXT NOT NULL,
  provider  TEXT NOT NULL,
  sent_at   TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS device_diagnostics (
  device_id     TEXT PRIMARY KEY,
  health_level  TEXT NOT NULL DEFAULT 'ok',
  lowspec       INTEGER NOT NULL DEFAULT 0,
  ram_mb        INTEGER,
  has_rollback  INTEGER NOT NULL DEFAULT 0,
  statuses_json TEXT NOT NULL DEFAULT '[]',
  events_json   TEXT NOT NULL DEFAULT '[]',
  updated_at    TEXT NOT NULL
);

-- Append-only 30-day remote log history (deduplicated per device/ts/code/subsystem).
CREATE TABLE IF NOT EXISTS device_events (
  id          INTEGER PRIMARY KEY AUTOINCREMENT,
  device_id   TEXT NOT NULL,
  ts          TEXT NOT NULL,
  level       TEXT NOT NULL,
  code        TEXT NOT NULL,
  subsystem   TEXT NOT NULL,
  message     TEXT NOT NULL,
  received_at TEXT NOT NULL,
  UNIQUE(device_id, ts, code, subsystem)
);

-- Time-series PC & app metrics samples (30-day retention).
CREATE TABLE IF NOT EXISTS device_metrics (
  id              INTEGER PRIMARY KEY AUTOINCREMENT,
  device_id       TEXT NOT NULL,
  ts              TEXT NOT NULL,
  cpu_pct         REAL,
  ram_total_mb    INTEGER,
  ram_avail_mb    INTEGER,
  process_rss_mb  INTEGER,
  process_handles INTEGER,
  disk_free_mb    INTEGER,
  disk_total_mb   INTEGER,
  db_size_kb      INTEGER,
  db_wal_kb       INTEGER,
  uptime_secs     INTEGER,
  os_uptime_secs  INTEGER,
  sales_today     INTEGER,
  outbox_pending  INTEGER NOT NULL DEFAULT 0,
  outbox_retry    INTEGER NOT NULL DEFAULT 0,
  outbox_failed   INTEGER NOT NULL DEFAULT 0,
  health_level    TEXT NOT NULL DEFAULT 'ok'
);

CREATE INDEX IF NOT EXISTS idx_sales_summary_device_date ON sales_summary (device_id, date);
CREATE INDEX IF NOT EXISTS idx_backups_device_uploaded ON backups (device_id, uploaded_at);
CREATE INDEX IF NOT EXISTS idx_backup_parts_uploaded ON backup_parts (uploaded_at);
CREATE INDEX IF NOT EXISTS idx_alerts_created ON alerts (created_at);
CREATE INDEX IF NOT EXISTS idx_device_events_device_ts ON device_events (device_id, ts DESC);
CREATE INDEX IF NOT EXISTS idx_device_events_received ON device_events (received_at);
CREATE INDEX IF NOT EXISTS idx_device_metrics_device_ts ON device_metrics (device_id, ts DESC);
CREATE INDEX IF NOT EXISTS idx_device_metrics_ts ON device_metrics (ts);

-- One row per sale, sent seconds after it is made. Only needed until the next
-- full backup, so rows older than the backups are dropped.
CREATE TABLE IF NOT EXISTS sales_log (
  device_id   TEXT NOT NULL,
  mode        TEXT NOT NULL,
  install_id  TEXT NOT NULL,
  receipt_no  INTEGER NOT NULL,
  record      TEXT NOT NULL,
  uploaded_at TEXT NOT NULL,
  PRIMARY KEY (device_id, mode, install_id, receipt_no)
);
CREATE INDEX IF NOT EXISTS idx_sales_log_uploaded ON sales_log (device_id, uploaded_at);
CREATE INDEX IF NOT EXISTS idx_sales_log_uploaded_at ON sales_log (uploaded_at DESC, receipt_no DESC);
CREATE INDEX IF NOT EXISTS idx_mail_log_sent ON mail_log (sent_at DESC);
