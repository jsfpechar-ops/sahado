// D1 schema of pos-helper as one ordered, idempotent upgrade. The Worker runs it once per
// database before serving requests (src/index.js), upgrade-d1.mjs runs it before every deploy,
// and the tests run it against the schema of every release. Fresh, legacy (f7fd1bd),
// partly upgraded and current databases all end in the same schema, and a second run changes
// nothing. Legacy rows are kept; only missing tables, columns and indexes are added.

// Step 1: every table, created only when missing.
export const CREATE_TABLES = [
  `CREATE TABLE IF NOT EXISTS devices (
     device_id  TEXT PRIMARY KEY,
     created_at TEXT NOT NULL,
     last_seen  TEXT NOT NULL
   )`,
  `CREATE TABLE IF NOT EXISTS health (
     device_id               TEXT PRIMARY KEY,
     version                 TEXT,
     mode                    TEXT,
     outbox_pending          INTEGER NOT NULL DEFAULT 0,
     outbox_retry            INTEGER NOT NULL DEFAULT 0,
     outbox_waiting_for_cert INTEGER NOT NULL DEFAULT 0,
     outbox_failed           INTEGER NOT NULL DEFAULT 0,
     last_pok                TEXT,
     cert_days_left          INTEGER,
     ts                      TEXT,
     updated_at              TEXT NOT NULL
   )`,
  `CREATE TABLE IF NOT EXISTS sales_summary (
     device_id  TEXT NOT NULL,
     date       TEXT NOT NULL,
     receipts   INTEGER NOT NULL DEFAULT 0,
     gross_czk  INTEGER NOT NULL DEFAULT 0,
     cash_czk   INTEGER NOT NULL DEFAULT 0,
     card_czk   INTEGER NOT NULL DEFAULT 0,
     storno_czk INTEGER NOT NULL DEFAULT 0,
     vat_czk    INTEGER NOT NULL DEFAULT 0,
     PRIMARY KEY (device_id, date)
   )`,
  `CREATE TABLE IF NOT EXISTS backups (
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
   )`,
  `CREATE TABLE IF NOT EXISTS backup_parts (
     device_id   TEXT NOT NULL,
     upload_id   TEXT NOT NULL,
     mode        TEXT NOT NULL,
     part_index  INTEGER NOT NULL,
     size_bytes  INTEGER NOT NULL,
     sha256      TEXT NOT NULL,
     uploaded_at TEXT NOT NULL,
     PRIMARY KEY (device_id, upload_id, part_index)
   )`,
  `CREATE TABLE IF NOT EXISTS releases (
     version      TEXT PRIMARY KEY,
     tag          TEXT NOT NULL,
     notes        TEXT,
     asset_name   TEXT NOT NULL,
     asset_url    TEXT NOT NULL,
     sha256       TEXT NOT NULL,
     published_at TEXT NOT NULL
   )`,
  `CREATE TABLE IF NOT EXISTS alerts (
     id           INTEGER PRIMARY KEY AUTOINCREMENT,
     device_id    TEXT NOT NULL,
     kind         TEXT NOT NULL,
     detail       TEXT,
     created_at   TEXT NOT NULL,
     acknowledged INTEGER NOT NULL DEFAULT 0,
     notified     INTEGER NOT NULL DEFAULT 0
   )`,
  `CREATE TABLE IF NOT EXISTS mail_quota (
     device_id TEXT NOT NULL,
     day       TEXT NOT NULL,
     sent      INTEGER NOT NULL DEFAULT 0,
     PRIMARY KEY (device_id, day)
   )`,
  `CREATE TABLE IF NOT EXISTS mail_log (
     id        INTEGER PRIMARY KEY AUTOINCREMENT,
     device_id TEXT NOT NULL,
     recipient TEXT NOT NULL,
     subject   TEXT NOT NULL,
     provider  TEXT NOT NULL,
     sent_at   TEXT NOT NULL
   )`,
  `CREATE TABLE IF NOT EXISTS device_diagnostics (
     device_id     TEXT PRIMARY KEY,
     health_level  TEXT NOT NULL DEFAULT 'ok',
     lowspec       INTEGER NOT NULL DEFAULT 0,
     ram_mb        INTEGER,
     has_rollback  INTEGER NOT NULL DEFAULT 0,
     statuses_json TEXT NOT NULL DEFAULT '[]',
     events_json   TEXT NOT NULL DEFAULT '[]',
     updated_at    TEXT NOT NULL
   )`,
  `CREATE TABLE IF NOT EXISTS device_events (
     id          INTEGER PRIMARY KEY AUTOINCREMENT,
     device_id   TEXT NOT NULL,
     ts          TEXT NOT NULL,
     level       TEXT NOT NULL,
     code        TEXT NOT NULL,
     subsystem   TEXT NOT NULL,
     message     TEXT NOT NULL,
     received_at TEXT NOT NULL,
     UNIQUE(device_id, ts, code, subsystem)
   )`,
  `CREATE TABLE IF NOT EXISTS device_metrics (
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
   )`,
  `CREATE TABLE IF NOT EXISTS sales_log (
     device_id   TEXT NOT NULL,
     mode        TEXT NOT NULL,
     install_id  TEXT NOT NULL,
     receipt_no  INTEGER NOT NULL,
     record      TEXT NOT NULL,
     uploaded_at TEXT NOT NULL,
     PRIMARY KEY (device_id, mode, install_id, receipt_no)
   )`,
];

// Step 2: columns that older databases lack. Each is added only when missing.
export const ADD_COLUMNS = [
  { table: "health", column: "outbox_failed", definition: "INTEGER NOT NULL DEFAULT 0" },
  { table: "backups", column: "mode", definition: "TEXT" },
  { table: "backups", column: "format", definition: "TEXT NOT NULL DEFAULT 'object'" },
  { table: "backups", column: "upload_id", definition: "TEXT" },
  { table: "backups", column: "manifest_json", definition: "TEXT" },
  { table: "alerts", column: "notified", definition: "INTEGER NOT NULL DEFAULT 0" },
  { table: "device_metrics", column: "cpu_pct", definition: "REAL" },
  { table: "device_metrics", column: "process_handles", definition: "INTEGER" },
  { table: "device_metrics", column: "disk_free_mb", definition: "INTEGER" },
  { table: "device_metrics", column: "disk_total_mb", definition: "INTEGER" },
  { table: "device_metrics", column: "db_wal_kb", definition: "INTEGER" },
  { table: "device_metrics", column: "os_uptime_secs", definition: "INTEGER" },
  { table: "device_metrics", column: "sales_today", definition: "INTEGER" },
  { table: "device_metrics", column: "outbox_failed", definition: "INTEGER NOT NULL DEFAULT 0" },
];

// Step 3: restore points created before chunking have no mode. Their names carry it
// ("<device>_<mode>_<day>_<install>.zip"). A name without the exact prefix stays unassigned.
export const BACKFILL_BACKUP_MODE = `UPDATE backups
   SET mode = CASE
         WHEN substr(name, length(device_id) + 2, 11) = 'production_' THEN 'production'
         WHEN substr(name, length(device_id) + 2, 11) = 'playground_' THEN 'playground'
       END
 WHERE mode IS NULL
   AND substr(name, 1, length(device_id) + 1) = device_id || '_'`;

// Step 4: indexes, all on columns that exist by now.
export const CREATE_INDEXES = [
  "CREATE INDEX IF NOT EXISTS idx_sales_summary_device_date ON sales_summary (device_id, date)",
  "CREATE INDEX IF NOT EXISTS idx_backups_device_uploaded ON backups (device_id, uploaded_at)",
  "CREATE INDEX IF NOT EXISTS idx_backup_parts_uploaded ON backup_parts (uploaded_at)",
  "CREATE INDEX IF NOT EXISTS idx_alerts_created ON alerts (created_at)",
  "CREATE INDEX IF NOT EXISTS idx_device_events_device_ts ON device_events (device_id, ts DESC)",
  "CREATE INDEX IF NOT EXISTS idx_device_events_received ON device_events (received_at)",
  "CREATE INDEX IF NOT EXISTS idx_device_metrics_device_ts ON device_metrics (device_id, ts DESC)",
  "CREATE INDEX IF NOT EXISTS idx_device_metrics_ts ON device_metrics (ts)",
  "CREATE INDEX IF NOT EXISTS idx_sales_log_uploaded ON sales_log (device_id, uploaded_at)",
  "CREATE INDEX IF NOT EXISTS idx_sales_log_uploaded_at ON sales_log (uploaded_at DESC, receipt_no DESC)",
  "CREATE INDEX IF NOT EXISTS idx_mail_log_sent ON mail_log (sent_at DESC)",
];

// Step 5: the schema every query of the Worker relies on. Checked after the upgrade.
export const REQUIRED_COLUMNS = {
  devices: ["device_id", "created_at", "last_seen"],
  health: ["device_id", "version", "mode", "outbox_pending", "outbox_retry", "outbox_waiting_for_cert",
    "outbox_failed", "last_pok", "cert_days_left", "ts", "updated_at"],
  sales_summary: ["device_id", "date", "receipts", "gross_czk", "cash_czk", "card_czk", "storno_czk", "vat_czk"],
  backups: ["id", "device_id", "name", "size_bytes", "sha256", "uploaded_at", "mode", "format", "upload_id",
    "manifest_json"],
  backup_parts: ["device_id", "upload_id", "mode", "part_index", "size_bytes", "sha256", "uploaded_at"],
  releases: ["version", "tag", "notes", "asset_name", "asset_url", "sha256", "published_at"],
  alerts: ["id", "device_id", "kind", "detail", "created_at", "acknowledged", "notified"],
  mail_quota: ["device_id", "day", "sent"],
  mail_log: ["id", "device_id", "recipient", "subject", "provider", "sent_at"],
  device_diagnostics: ["device_id", "health_level", "lowspec", "ram_mb", "has_rollback", "statuses_json",
    "events_json", "updated_at"],
  device_events: ["id", "device_id", "ts", "level", "code", "subsystem", "message", "received_at"],
  device_metrics: ["id", "device_id", "ts", "cpu_pct", "ram_total_mb", "ram_avail_mb", "process_rss_mb",
    "process_handles", "disk_free_mb", "disk_total_mb", "db_size_kb", "db_wal_kb", "uptime_secs",
    "os_uptime_secs", "sales_today", "outbox_pending", "outbox_retry", "outbox_failed", "health_level"],
  sales_log: ["device_id", "mode", "install_id", "receipt_no", "record", "uploaded_at"],
};

export class SchemaError extends Error {}

// Columns that exist now, per required table. A missing table has no entry.
// Uses standard `PRAGMA table_info(table)` (not the `pragma_table_info()` table-valued
// function, which Cloudflare D1 rejects).
export async function readColumns(query) {
  const columns = new Map();
  for (const t of Object.keys(REQUIRED_COLUMNS)) {
    const rows = await query(`PRAGMA table_info(${t})`);
    if (rows.length > 0) {
      columns.set(t, new Set(rows.map((r) => r.name)));
    }
  }
  return columns;
}

export function schemaProblems(columns) {
  const problems = [];
  for (const [table, required] of Object.entries(REQUIRED_COLUMNS)) {
    if (!columns.has(table)) {
      problems.push(`missing table ${table}`);
      continue;
    }
    for (const column of required) {
      if (!columns.get(table).has(column)) problems.push(`missing column ${table}.${column}`);
    }
  }
  return problems;
}

// query(sql) -> rows; exec(statements) runs them in order. Throws SchemaError when the
// schema is still incomplete afterwards.
export async function upgradeDatabase({ query, exec }) {
  await exec(CREATE_TABLES);
  const before = await readColumns(query);
  const additions = ADD_COLUMNS
    .filter((a) => !before.get(a.table)?.has(a.column))
    .map((a) => `ALTER TABLE ${a.table} ADD COLUMN ${a.column} ${a.definition}`);
  await exec(additions);
  await exec([BACKFILL_BACKUP_MODE, ...CREATE_INDEXES]);
  const problems = schemaProblems(await readColumns(query));
  if (problems.length > 0) throw new SchemaError(`schema incomplete: ${problems.join("; ")}`);
  return { added: additions.length };
}
