//! SQLite storage: WAL mode, migrations, seeded goods grid,
//! atomic sale + EET-outbox commits, and daily backups.

use crate::config::VatRates;
use crate::vat::VatSummary;
use rusqlite::{params, Connection, TransactionBehavior};
use std::collections::BTreeMap;
use std::path::Path;
use thiserror::Error;
use time::OffsetDateTime;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum DbError {
    #[error("sqlite: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Invalid(String),
    #[error("conflict: {0}")]
    Conflict(String),
}

pub type DbResult<T> = Result<T, DbError>;

/// Open the database file with crash-resilience pragmas (WAL, FULL, busy timeout).
pub fn open(path: &Path) -> DbResult<Connection> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let conn = Connection::open(path)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    // Crash safety wins: synchronous NEVER goes below NORMAL (hard rule).
    conn.pragma_update(None, "synchronous", "FULL")?;
    conn.pragma_update(None, "busy_timeout", 10000)?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    // Brief 06 (POS_LOWSPEC=1, weak-hardware profile): bound the page cache
    // (~8 MB) and checkpoint the WAL more often to smooth I/O spikes.
    if crate::ops::lowspec() {
        conn.pragma_update(None, "cache_size", -8000i64)?; // ≈8 MB cap (negative = KiB)
        conn.pragma_update(None, "wal_autocheckpoint", 256)?;
    }
    Ok(conn)
}

/// Read-only connection to the live database for exports and archive copies. In WAL
/// mode a reader never blocks the checkout writer, so long reads run without `state.db`.
pub fn open_read_only(path: &Path) -> DbResult<Connection> {
    let conn = Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(std::time::Duration::from_millis(10000))?;
    Ok(conn)
}

/// Run one schema upgrade step inside a single transaction. `PRAGMA user_version`
/// is transactional in SQLite, so after a power cut the step is either complete
/// (new version number) or did not happen at all.
fn run_migration(conn: &Connection, sql: &str) -> DbResult<()> {
    conn.execute_batch("BEGIN IMMEDIATE;")?;
    let result = conn
        .execute_batch(sql)
        .and_then(|_| conn.execute_batch("COMMIT;"));
    if result.is_err() {
        let _ = conn.execute_batch("ROLLBACK;");
    }
    Ok(result?)
}

pub fn migrate(conn: &Connection) -> DbResult<()> {
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS buttons (
            position        INTEGER PRIMARY KEY CHECK (position BETWEEN 1 AND 30),
            label           TEXT NOT NULL,
            vat_rate        INTEGER NOT NULL,   -- any rate from config [vat]; enforced app-side
            typical_max_czk INTEGER NOT NULL DEFAULT 5000,
            active          INTEGER NOT NULL DEFAULT 1
        );

        CREATE TABLE IF NOT EXISTS sales (
            id              INTEGER PRIMARY KEY AUTOINCREMENT,
            receipt_no      INTEGER NOT NULL UNIQUE,          -- gap-free sequential číselná řada
            ts              TEXT NOT NULL,                    -- RFC3339 Europe/Prague (substr(ts,1,10) = Czech calendar date)
            payment_method  TEXT NOT NULL CHECK (payment_method IN ('cash','card')),
            total_hale      INTEGER NOT NULL,                 -- signed; negative for storno
            zaklad21_hale   INTEGER NOT NULL DEFAULT 0,
            dph21_hale      INTEGER NOT NULL DEFAULT 0,
            zaklad12_hale   INTEGER NOT NULL DEFAULT 0,
            dph12_hale      INTEGER NOT NULL DEFAULT 0,
            osvobozeno0_hale INTEGER NOT NULL DEFAULT 0,
            buyer_ico       TEXT,
            buyer_dic       TEXT,
            is_storno       INTEGER NOT NULL DEFAULT 0,
            kh_section      TEXT NOT NULL DEFAULT 'A.5',     -- A.4 | A.5 | storno
            pok_code        TEXT
        );

        CREATE TABLE IF NOT EXISTS sale_items (
            id          INTEGER PRIMARY KEY AUTOINCREMENT,
            sale_id     INTEGER NOT NULL REFERENCES sales(id),
            position    INTEGER NOT NULL,
            label       TEXT NOT NULL,
            vat_rate    INTEGER NOT NULL,
            qty         INTEGER NOT NULL DEFAULT 1,
            line_hale   INTEGER NOT NULL                   -- signed line total incl. VAT
        );

        CREATE TABLE IF NOT EXISTS eet_outbox (
            id            INTEGER PRIMARY KEY AUTOINCREMENT,
            message_uuid  TEXT NOT NULL UNIQUE,
            sale_id       INTEGER NOT NULL REFERENCES sales(id),
            status        TEXT NOT NULL DEFAULT 'pending'   -- pending|sent|retry|waiting_for_cert
                CHECK (status IN ('pending','sent','retry','waiting_for_cert')),
            attempts      INTEGER NOT NULL DEFAULT 0,
            next_retry_at TEXT NOT NULL,
            last_error    TEXT,
            pok_code      TEXT,
            sent_at       TEXT,
            created_at    TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_outbox_status ON eet_outbox(status, next_retry_at);

        CREATE TABLE IF NOT EXISTS eet_config (
            id                 INTEGER PRIMARY KEY CHECK (id = 1),
            eic                TEXT NOT NULL,
            evidencni_jednotka TEXT NOT NULL,
            pokladni_zarizeni  TEXT NOT NULL,
            cert_path          TEXT NOT NULL,
            cert_not_after     TEXT,
            cert_updated_at    TEXT
        );

        CREATE TABLE IF NOT EXISTS sent_reports (
            report_key  TEXT PRIMARY KEY,                   -- daily_YYYY-MM-DD | monthly_YYYY-MM
            sent_at     TEXT NOT NULL,
            recipient   TEXT NOT NULL
        );
        "#,
    )?;

    // Schema v2: drop the legacy CHECK (vat_rate IN (0,12,21)) on buttons so
    // VAT rates come from config instead of being hardcoded in the schema.
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 2 {
        run_migration(
            conn,
            r#"
            CREATE TABLE buttons_v2 (
                position        INTEGER PRIMARY KEY CHECK (position BETWEEN 1 AND 30),
                label           TEXT NOT NULL,
                vat_rate        INTEGER NOT NULL,
                typical_max_czk INTEGER NOT NULL DEFAULT 5000,
                active          INTEGER NOT NULL DEFAULT 1
            );
            INSERT INTO buttons_v2 SELECT position, label, vat_rate, typical_max_czk, active FROM buttons;
            DROP TABLE buttons;
            ALTER TABLE buttons_v2 RENAME TO buttons;
            PRAGMA user_version = 2;
            "#,
        )?;
    }

    // Schema v3: structured ops diagnostics (brief 01) — last-known status per
    // subsystem (ops_status) and a ring buffer of diagnostic events (ops_events).
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 3 {
        run_migration(
            conn,
            r#"
            CREATE TABLE IF NOT EXISTS ops_status (
                key        TEXT PRIMARY KEY,           -- e.g. "eet_outbox", "last_backup", "last_health"
                level      TEXT NOT NULL,               -- ok | warn | error
                code       TEXT,                        -- nullable structured error code
                message    TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS ops_events (
                id         INTEGER PRIMARY KEY AUTOINCREMENT,
                ts         TEXT NOT NULL,
                level      TEXT NOT NULL,               -- info | warn | error
                code       TEXT NOT NULL,
                subsystem  TEXT NOT NULL,
                message    TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_ops_events_ts ON ops_events(ts);
            PRAGMA user_version = 3;
            "#,
        )?;
    }

    // Schema v4 (brief 07 Wave 1): storno linkage on sales + eet_outbox 'failed'
    // status. storno_of is deliberately NOT in the CREATE TABLE block above —
    // adding it here only, so fresh DBs never hit "duplicate column name".
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 4 {
        run_migration(
            conn,
            r#"
            ALTER TABLE sales ADD COLUMN storno_of INTEGER REFERENCES sales(receipt_no);
            CREATE UNIQUE INDEX IF NOT EXISTS idx_sales_storno_of
                ON sales(storno_of) WHERE storno_of IS NOT NULL;
            CREATE TABLE eet_outbox_v4 (
                id            INTEGER PRIMARY KEY AUTOINCREMENT,
                message_uuid  TEXT NOT NULL UNIQUE,
                sale_id       INTEGER NOT NULL REFERENCES sales(id),
                status        TEXT NOT NULL DEFAULT 'pending'
                    CHECK (status IN ('pending','sent','retry','waiting_for_cert','failed')),
                attempts      INTEGER NOT NULL DEFAULT 0,
                next_retry_at TEXT NOT NULL,
                last_error    TEXT,
                pok_code      TEXT,
                sent_at       TEXT,
                created_at    TEXT NOT NULL
            );
            INSERT INTO eet_outbox_v4
                (id, message_uuid, sale_id, status, attempts, next_retry_at, last_error, pok_code, sent_at, created_at)
            SELECT id, message_uuid, sale_id, status, attempts, next_retry_at, last_error, pok_code, sent_at, created_at
            FROM eet_outbox;
            DROP TABLE eet_outbox;
            ALTER TABLE eet_outbox_v4 RENAME TO eet_outbox;
            CREATE INDEX IF NOT EXISTS idx_outbox_status ON eet_outbox(status, next_retry_at);
            PRAGMA user_version = 4;
            "#,
        )?;
    }

    // Schema v5: barcode catalog for USB HID / serial laser barcode scanners.
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 5 {
        run_migration(
            conn,
            r#"
            CREATE TABLE IF NOT EXISTS barcodes (
                code            TEXT PRIMARY KEY,
                label           TEXT NOT NULL,
                vat_rate        INTEGER NOT NULL,
                price_hale      INTEGER,
                button_position INTEGER NOT NULL DEFAULT 1
            );
            PRAGMA user_version = 5;
            "#,
        )?;
    }

    // Schema v6: idempotent checkout_id on sales (prevents duplicate sales on
    // lost HTTP responses) + app_meta key-value table (receipt_no_floor, mode,
    // non-secret config snapshot for safe restore).
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 6 {
        run_migration(
            conn,
            r#"
            ALTER TABLE sales ADD COLUMN checkout_id TEXT;
            CREATE UNIQUE INDEX IF NOT EXISTS idx_sales_checkout_id
                ON sales(checkout_id) WHERE checkout_id IS NOT NULL;
            CREATE TABLE IF NOT EXISTS app_meta (
                key   TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            PRAGMA user_version = 6;
            "#,
        )?;
    }

    // Schema v7: exclusive outbox send lease (claim_token / claim_expires_at),
    // immutable original EET registered identity per queued sale (eic /
    // evidencni_jednotka / pokladni_zarizeni), and support resolution tracking
    // ('resolved' status + resolved_at / resolution_note).
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 7 {
        run_migration(
            conn,
            r#"
            CREATE TABLE eet_outbox_v7 (
                id                  INTEGER PRIMARY KEY AUTOINCREMENT,
                message_uuid        TEXT NOT NULL UNIQUE,
                sale_id             INTEGER NOT NULL REFERENCES sales(id),
                status              TEXT NOT NULL DEFAULT 'pending'
                    CHECK (status IN ('pending','sent','retry','waiting_for_cert','failed','resolved')),
                attempts            INTEGER NOT NULL DEFAULT 0,
                next_retry_at       TEXT NOT NULL,
                last_error          TEXT,
                pok_code            TEXT,
                sent_at             TEXT,
                created_at          TEXT NOT NULL,
                claim_token         TEXT,
                claim_expires_at    TEXT,
                eic                 TEXT,
                evidencni_jednotka  TEXT,
                pokladni_zarizeni   TEXT,
                resolved_at         TEXT,
                resolution_note     TEXT
            );
            INSERT INTO eet_outbox_v7
                (id, message_uuid, sale_id, status, attempts, next_retry_at, last_error, pok_code, sent_at, created_at)
            SELECT id, message_uuid, sale_id, status, attempts, next_retry_at, last_error, pok_code, sent_at, created_at
            FROM eet_outbox;
            DROP TABLE eet_outbox;
            ALTER TABLE eet_outbox_v7 RENAME TO eet_outbox;
            CREATE INDEX IF NOT EXISTS idx_outbox_status ON eet_outbox(status, next_retry_at);
            PRAGMA user_version = 7;
            "#,
        )?;
    }

    // Schema v8: durable persisted queue for unsent accountant reports so
    // powered-off days or multi-day SMTP outages never drop reports.
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 8 {
        run_migration(
            conn,
            r#"
            CREATE TABLE IF NOT EXISTS pending_reports (
                report_key       TEXT PRIMARY KEY,
                subject          TEXT NOT NULL,
                body             TEXT NOT NULL,
                attachments_json TEXT NOT NULL,
                created_at       TEXT NOT NULL,
                attempts         INTEGER NOT NULL DEFAULT 0,
                last_error       TEXT,
                next_retry_at    TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_pending_reports_retry ON pending_reports(next_retry_at);
            PRAGMA user_version = 8;
            "#,
        )?;
    }

    // Schema v9: indexes so receipt lists and daily reports stay fast after
    // years of sales.
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 9 {
        run_migration(
            conn,
            r#"
            CREATE INDEX IF NOT EXISTS idx_sale_items_sale_id ON sale_items(sale_id);
            CREATE INDEX IF NOT EXISTS idx_sales_day ON sales(substr(ts, 1, 10));
            CREATE INDEX IF NOT EXISTS idx_outbox_sale_id ON eet_outbox(sale_id);
            PRAGMA user_version = 9;
            "#,
        )?;
    }

    // Schema v10: buyer name and registered address, required on a full tax
    // document (§ 29 ZDPH).
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 10 {
        run_migration(
            conn,
            r#"
            ALTER TABLE sales ADD COLUMN buyer_name TEXT;
            ALTER TABLE sales ADD COLUMN buyer_address TEXT;
            PRAGMA user_version = 10;
            "#,
        )?;
    }

    // Schema v11: why a receipt was cancelled, and the cash handed over by the
    // customer (printed as "Přijato / Vráceno", also on a reprint).
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 11 {
        run_migration(
            conn,
            r#"
            ALTER TABLE sales ADD COLUMN storno_reason TEXT;
            ALTER TABLE sales ADD COLUMN cash_given_hale INTEGER;
            PRAGMA user_version = 11;
            "#,
        )?;
    }

    // Schema v12: partial refunds. One receipt may have several refunds, so
    // storno_of is no longer unique; the refundable rest is checked instead.
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 12 {
        run_migration(
            conn,
            r#"
            DROP INDEX IF EXISTS idx_sales_storno_of;
            CREATE INDEX idx_sales_storno_of ON sales(storno_of) WHERE storno_of IS NOT NULL;
            ALTER TABLE sale_items ADD COLUMN orig_item_id INTEGER;
            CREATE INDEX idx_sale_items_orig ON sale_items(orig_item_id) WHERE orig_item_id IS NOT NULL;
            PRAGMA user_version = 12;
            "#,
        )?;
    }

    // Schema v13: QR payments. payment_method stays 'card' (exact, no drawer) and
    // is_qr tells them apart, so an older version can still open the database.
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 13 {
        run_migration(
            conn,
            r#"
            ALTER TABLE sales ADD COLUMN is_qr INTEGER NOT NULL DEFAULT 0;
            PRAGMA user_version = 13;
            "#,
        )?;
    }

    // Schema v14: where the money of a QR refund was sent (the accountant matches
    // it with the bank statement).
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 14 {
        run_migration(
            conn,
            r#"
            ALTER TABLE sales ADD COLUMN refund_account TEXT;
            PRAGMA user_version = 14;
            "#,
        )?;
    }

    // Schema v15: sales waiting to be copied to the cloud (see salelog.rs). A new
    // number on every change, so a copy already on its way cannot clear it.
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 15 {
        run_migration(
            conn,
            r#"
            CREATE TABLE IF NOT EXISTS cloud_queue (
                seq     INTEGER PRIMARY KEY AUTOINCREMENT,
                sale_id INTEGER NOT NULL UNIQUE
            );
            CREATE TRIGGER IF NOT EXISTS cloud_queue_new AFTER INSERT ON sales BEGIN
                INSERT OR REPLACE INTO cloud_queue (sale_id) VALUES (NEW.id);
            END;
            CREATE TRIGGER IF NOT EXISTS cloud_queue_eet AFTER UPDATE OF status ON eet_outbox BEGIN
                INSERT OR REPLACE INTO cloud_queue (sale_id) VALUES (NEW.sale_id);
            END;
            PRAGMA user_version = 15;
            "#,
        )?;
    }

    // Schema v16: room for 60 goods buttons (10 in each of 6 groups). Some
    // registers got this as their v15, so the sale queue is created here too.
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 16 {
        run_migration(
            conn,
            r#"
            CREATE TABLE buttons_v16 (
                position        INTEGER PRIMARY KEY CHECK (position BETWEEN 1 AND 60),
                label           TEXT NOT NULL,
                vat_rate        INTEGER NOT NULL,
                typical_max_czk INTEGER NOT NULL DEFAULT 5000,
                active          INTEGER NOT NULL DEFAULT 1
            );
            INSERT INTO buttons_v16 SELECT position, label, vat_rate, typical_max_czk, active FROM buttons;
            DROP TABLE buttons;
            ALTER TABLE buttons_v16 RENAME TO buttons;
            CREATE TABLE IF NOT EXISTS cloud_queue (
                seq     INTEGER PRIMARY KEY AUTOINCREMENT,
                sale_id INTEGER NOT NULL UNIQUE
            );
            CREATE TRIGGER IF NOT EXISTS cloud_queue_new AFTER INSERT ON sales BEGIN
                INSERT OR REPLACE INTO cloud_queue (sale_id) VALUES (NEW.id);
            END;
            CREATE TRIGGER IF NOT EXISTS cloud_queue_eet AFTER UPDATE OF status ON eet_outbox BEGIN
                INSERT OR REPLACE INTO cloud_queue (sale_id) VALUES (NEW.sale_id);
            END;
            PRAGMA user_version = 16;
            "#,
        )?;
    }

    // Schema v17: the cash that really moved (signed haléře, stored once per
    // sale or refund). NULL = written before v17: the value is derived from the
    // old rule (see RECEIVED_SQL), so earlier documents keep their figures.
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 17 {
        run_migration(
            conn,
            r#"
            ALTER TABLE sales ADD COLUMN received_hale INTEGER;
            PRAGMA user_version = 17;
            "#,
        )?;
    }

    // Schema v18: the VAT rates a receipt was booked with (basic and reduced
    // bucket). NULL = written before v18: derived from its lines, see
    // `derive_rate_pair`. A refund stores the rates of the receipt it returns.
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 18 {
        run_migration(
            conn,
            r#"
            ALTER TABLE sales ADD COLUMN vat_basic_rate INTEGER;
            ALTER TABLE sales ADD COLUMN vat_reduced_rate INTEGER;
            PRAGMA user_version = 18;
            "#,
        )?;
    }

    // Schema v19: partial indexes over the outbox rows that still need the worker
    // or the tax office. A healthy register has almost none of them, so the oldest
    // and due lookups read a tiny index, with or without ANALYZE statistics. The
    // predicates must match the queries in eet/worker.rs exactly, or SQLite will
    // not use these indexes.
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 19 {
        run_migration(
            conn,
            r#"
            CREATE INDEX IF NOT EXISTS idx_eet_outbox_actionable_due
                ON eet_outbox(next_retry_at, id) WHERE status IN ('pending','retry','waiting_for_cert');
            CREATE INDEX IF NOT EXISTS idx_eet_outbox_unconfirmed_oldest
                ON eet_outbox(created_at, id) WHERE status IN ('pending','retry','waiting_for_cert');
            PRAGMA user_version = 19;
            "#,
        )?;
    }

    // Schema v20: optional per-unit recycling contribution (recyklační příspěvek,
    // Act No. 542/2020 Coll. § 73) on buttons, barcodes, and booked sale lines.
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 20 {
        let mut sql = String::new();
        for tbl in ["buttons", "barcodes", "sale_items"] {
            let has_col: i64 = conn.query_row(
                &format!("SELECT COUNT(*) FROM pragma_table_info('{tbl}') WHERE name='recycling_fee_hale'"),
                [],
                |r| r.get(0),
            )?;
            if has_col == 0 {
                sql.push_str(&format!(
                    "ALTER TABLE {tbl} ADD COLUMN recycling_fee_hale INTEGER NOT NULL DEFAULT 0;\n"
                ));
            }
        }
        sql.push_str("PRAGMA user_version = 20;\n");
        run_migration(conn, &sql)?;
    }

    // Schema v21: per-item discount amount and optional label on booked sale lines
    // so receipts print original price, explicit discount line, and total discount
    // in line with Czech § 29/1i & § 30a ZDPH while `line_hale` remains net of discount.
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 21 {
        let mut sql = String::new();
        for (col, ddl) in [
            ("discount_hale", "ALTER TABLE sale_items ADD COLUMN discount_hale INTEGER NOT NULL DEFAULT 0;\n"),
            ("discount_label", "ALTER TABLE sale_items ADD COLUMN discount_label TEXT NOT NULL DEFAULT '';\n"),
        ] {
            let has_col: i64 = conn.query_row(
                &format!("SELECT COUNT(*) FROM pragma_table_info('sale_items') WHERE name='{col}'"),
                [],
                |r| r.get(0),
            )?;
            if has_col == 0 {
                sql.push_str(ddl);
            }
        }
        sql.push_str("PRAGMA user_version = 21;\n");
        run_migration(conn, &sql)?;
    }

    // Schema v22: lift the 60-button ceiling on `buttons.position` so shops can
    // create as many goods buttons (SKUs) as they need.
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 22 {
        run_migration(
            conn,
            r#"
            CREATE TABLE buttons_v22 (
                position           INTEGER PRIMARY KEY CHECK (position >= 1),
                label              TEXT NOT NULL,
                vat_rate           INTEGER NOT NULL,
                typical_max_czk    INTEGER NOT NULL DEFAULT 5000,
                active             INTEGER NOT NULL DEFAULT 1,
                recycling_fee_hale INTEGER NOT NULL DEFAULT 0
            );
            INSERT INTO buttons_v22 (position, label, vat_rate, typical_max_czk, active, recycling_fee_hale)
                SELECT position, label, vat_rate, typical_max_czk, active, recycling_fee_hale FROM buttons;
            DROP TABLE buttons;
            ALTER TABLE buttons_v22 RENAME TO buttons;
            PRAGMA user_version = 22;
            "#,
        )?;
    }

    // Schema v23:
    // - immutable request fingerprint on sales (detect mismatched checkout_id replays)
    // - reserved QR variable symbol (sales.qr_vs + qr_reservations)
    // - per-line booked VAT split (sale_items.zaklad_hale / dph_hale) for exact cumulative refunds
    // - persistent print & drawer job queue (print_jobs) committed with every sale/storno
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 23 {
        conn.execute_batch("BEGIN IMMEDIATE;")?;
        let res = (|| -> DbResult<()> {
            for (tbl, col, ddl) in [
                ("sales", "request_fingerprint", "ALTER TABLE sales ADD COLUMN request_fingerprint TEXT"),
                ("sales", "qr_vs", "ALTER TABLE sales ADD COLUMN qr_vs INTEGER"),
                ("sale_items", "zaklad_hale", "ALTER TABLE sale_items ADD COLUMN zaklad_hale INTEGER"),
                ("sale_items", "dph_hale", "ALTER TABLE sale_items ADD COLUMN dph_hale INTEGER"),
            ] {
                let has_col: i64 = conn.query_row(
                    &format!("SELECT COUNT(*) FROM pragma_table_info('{tbl}') WHERE name='{col}'"),
                    [],
                    |r| r.get(0),
                )?;
                if has_col == 0 {
                    conn.execute_batch(ddl)?;
                }
            }
            conn.execute_batch(
                r#"
                CREATE UNIQUE INDEX IF NOT EXISTS idx_sales_qr_vs
                    ON sales(qr_vs) WHERE qr_vs IS NOT NULL;
                CREATE TABLE IF NOT EXISTS qr_reservations (
                    vs          INTEGER PRIMARY KEY,
                    amount_hale INTEGER NOT NULL,
                    created_at  TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS print_jobs (
                    id             INTEGER PRIMARY KEY AUTOINCREMENT,
                    sale_id        INTEGER NOT NULL UNIQUE REFERENCES sales(id),
                    receipt_no     INTEGER NOT NULL,
                    kind           TEXT NOT NULL CHECK (kind IN ('receipt', 'storno')),
                    status         TEXT NOT NULL CHECK (status IN ('pending', 'submitted', 'printed', 'failed', 'unknown', 'skipped')),
                    spool_job_id   INTEGER,
                    attempts       INTEGER NOT NULL DEFAULT 0,
                    last_error     TEXT,
                    drawer_status  TEXT NOT NULL DEFAULT 'none' CHECK (drawer_status IN ('none', 'pending', 'done', 'failed', 'unknown')),
                    drawer_error   TEXT,
                    created_at     TEXT NOT NULL,
                    updated_at     TEXT NOT NULL
                );
                CREATE INDEX IF NOT EXISTS idx_print_jobs_pending
                    ON print_jobs(status, id) WHERE status IN ('pending', 'submitted');
                CREATE INDEX IF NOT EXISTS idx_print_jobs_attention
                    ON print_jobs(id DESC) WHERE status IN ('failed', 'unknown') OR drawer_status IN ('failed', 'unknown');
                "#,
            )?;
            let missing: Vec<(i64, i64, i64)> = {
                let mut stmt = conn.prepare(
                    "SELECT id, line_hale, vat_rate FROM sale_items WHERE zaklad_hale IS NULL OR dph_hale IS NULL",
                )?;
                let rows = stmt
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                    .collect::<Result<Vec<_>, _>>()?;
                rows
            };
            for (item_id, line_hale, vat_rate) in missing {
                let rate = u8::try_from(vat_rate).unwrap_or(0);
                let (zaklad, dph) = crate::vat::split_vat_inclusive(line_hale, rate);
                conn.execute(
                    "UPDATE sale_items SET zaklad_hale = ?1, dph_hale = ?2 WHERE id = ?3",
                    params![zaklad, dph, item_id],
                )?;
            }
            conn.execute_batch("PRAGMA user_version = 23;")?;
            Ok(())
        })();
        match res {
            Ok(()) => conn.execute_batch("COMMIT;")?,
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK;");
                return Err(e);
            }
        }
    }
    // v24: non-FK column preserving the original receipt number of a cross-year
    // refund once the original sale's year moves into the yearly archive (P1-3).
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 24 {
        let has_col: i64 = conn.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('sales') WHERE name = 'storno_of_archived'",
            [],
            |r| r.get(0),
        )?;
        let mut sql = String::new();
        if has_col == 0 {
            sql.push_str("ALTER TABLE sales ADD COLUMN storno_of_archived INTEGER;\n");
        }
        sql.push_str("PRAGMA user_version = 24;\n");
        run_migration(conn, &sql)?;
    }
    // v25: seller identity snapshot on sales (P2-5), exact partial indexes for
    // print/drawer queues (P2-3), and sales(ts) index for period reports & clock checks.
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 25 {
        let has_col: i64 = conn.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('sales') WHERE name = 'seller_json'",
            [],
            |r| r.get(0),
        )?;
        let mut sql = String::new();
        if has_col == 0 {
            sql.push_str("ALTER TABLE sales ADD COLUMN seller_json TEXT;\n");
        }
        sql.push_str(
            r#"
            CREATE INDEX IF NOT EXISTS idx_print_jobs_status_pending
                ON print_jobs(id) WHERE status = 'pending';
            CREATE INDEX IF NOT EXISTS idx_print_jobs_drawer_pending
                ON print_jobs(id) WHERE drawer_status = 'pending';
            CREATE INDEX IF NOT EXISTS idx_sales_ts
                ON sales(ts);
            PRAGMA user_version = 25;
            "#,
        );
        run_migration(conn, &sql)?;
    }

    // Schema v26: unified add-ons (příplatky: záloha na vratný obal, recyklační
    // příspěvek elektro, …). Migrates any existing per-button/per-barcode
    // `recycling_fee_hale > 0` into `addons` with `included_in_price = 1` and links it.
    // The legacy columns keep their values: a rolled-back v0.5.2 binary still reads
    // them. Current code ignores them for every product that has an add-on linked.
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 26 {
        conn.execute_batch("BEGIN IMMEDIATE;")?;
        let res = (|| -> DbResult<()> {
            conn.execute_batch(
                r#"
                CREATE TABLE IF NOT EXISTS addons (
                    id                INTEGER PRIMARY KEY AUTOINCREMENT,
                    name              TEXT NOT NULL,
                    price_hale        INTEGER NOT NULL CHECK (price_hale > 0),
                    vat_rate          INTEGER NOT NULL,
                    included_in_price INTEGER NOT NULL DEFAULT 0
                );
                "#,
            )?;
            for (tbl, col, ddl) in [
                ("buttons", "addon_id", "ALTER TABLE buttons ADD COLUMN addon_id INTEGER"),
                ("barcodes", "addon_id", "ALTER TABLE barcodes ADD COLUMN addon_id INTEGER"),
                ("sale_items", "is_addon", "ALTER TABLE sale_items ADD COLUMN is_addon INTEGER NOT NULL DEFAULT 0"),
            ] {
                let has_col: i64 = conn.query_row(
                    &format!("SELECT COUNT(*) FROM pragma_table_info('{tbl}') WHERE name='{col}'"),
                    [],
                    |r| r.get(0),
                )?;
                if has_col == 0 {
                    conn.execute_batch(ddl)?;
                }
            }
            // Migrate existing non-zero recycling fees on buttons/barcodes into
            // reusable add-ons (`included_in_price = 1`) and link them.
            let pairs: Vec<(i64, i64)> = {
                let mut stmt = conn.prepare(
                    r#"SELECT DISTINCT recycling_fee_hale, vat_rate FROM (
                           SELECT recycling_fee_hale, vat_rate FROM buttons WHERE recycling_fee_hale > 0
                           UNION
                           SELECT recycling_fee_hale, vat_rate FROM barcodes WHERE recycling_fee_hale > 0
                       ) ORDER BY recycling_fee_hale ASC, vat_rate ASC"#,
                )?;
                let rows = stmt
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<Result<Vec<_>, _>>()?;
                rows
            };
            for (fee_hale, vat_rate) in pairs {
                let existing_id: Option<i64> = match conn.query_row(
                    "SELECT id FROM addons WHERE name = ?1 AND price_hale = ?2 AND vat_rate = ?3 AND included_in_price = 1 LIMIT 1",
                    params!["Recyklační příspěvek", fee_hale, vat_rate],
                    |r| r.get(0),
                ) {
                    Ok(id) => Some(id),
                    Err(rusqlite::Error::QueryReturnedNoRows) => None,
                    Err(e) => return Err(e.into()),
                };
                let addon_id = match existing_id {
                    Some(id) => id,
                    None => {
                        conn.execute(
                            "INSERT INTO addons (name, price_hale, vat_rate, included_in_price) VALUES (?1, ?2, ?3, 1)",
                            params!["Recyklační příspěvek", fee_hale, vat_rate],
                        )?;
                        conn.last_insert_rowid()
                    }
                };
                conn.execute(
                    "UPDATE buttons SET addon_id = ?1 WHERE recycling_fee_hale = ?2 AND vat_rate = ?3 AND addon_id IS NULL",
                    params![addon_id, fee_hale, vat_rate],
                )?;
                conn.execute(
                    "UPDATE barcodes SET addon_id = ?1 WHERE recycling_fee_hale = ?2 AND vat_rate = ?3 AND addon_id IS NULL",
                    params![addon_id, fee_hale, vat_rate],
                )?;
            }
            conn.execute_batch("PRAGMA user_version = 26;")?;
            Ok(())
        })();
        match res {
            Ok(()) => conn.execute_batch("COMMIT;")?,
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK;");
                return Err(e);
            }
        }
    }
    // v27: the seller snapshot of the period a queued accountant report was built for.
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 27 {
        let has_col: i64 = conn.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('pending_reports') WHERE name = 'seller_json'",
            [],
            |r| r.get(0),
        )?;
        let mut sql = String::new();
        if has_col == 0 {
            sql.push_str("ALTER TABLE pending_reports ADD COLUMN seller_json TEXT;\n");
        }
        sql.push_str("PRAGMA user_version = 27;\n");
        run_migration(conn, &sql)?;
    }
    Ok(())
}

pub fn get_meta(conn: &Connection, key: &str) -> DbResult<Option<String>> {
    match conn.query_row("SELECT value FROM app_meta WHERE key = ?1", params![key], |r| r.get(0)) {
        Ok(v) => Ok(Some(v)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn set_meta(conn: &Connection, key: &str, value: &str) -> DbResult<()> {
    conn.execute(
        "INSERT INTO app_meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

/// After a VAT law change (config.toml [vat] edited), move buttons and barcodes
/// from the OLD basic/reduced rate to the NEW one. Booked sales are not touched.
/// Returns true when something was changed.
pub fn apply_vat_rate_change(conn: &Connection, rates: &VatRates) -> DbResult<bool> {
    let read = |key: &str| -> DbResult<Option<i64>> {
        Ok(get_meta(conn, key)?.and_then(|s| s.parse().ok()))
    };
    let (new_basic, new_reduced) = (rates.basic as i64, rates.reduced as i64);
    let old = (read("vat_basic_rate")?, read("vat_reduced_rate")?);
    let changed = match old {
        (Some(b), Some(r)) => (b, r) != (new_basic, new_reduced),
        _ => false,
    };
    let tx = conn.unchecked_transaction()?;
    if let (true, (Some(old_basic), Some(old_reduced))) = (changed, old) {
        for table in ["buttons", "barcodes", "addons"] {
            // One CASE statement, so swapped values can never be mapped twice.
            tx.execute(
                &format!(
                    "UPDATE {table} SET vat_rate = CASE vat_rate WHEN ?1 THEN ?2 WHEN ?3 THEN ?4 ELSE vat_rate END"
                ),
                params![old_basic, new_basic, old_reduced, new_reduced],
            )?;
        }
    }
    set_meta(&tx, "vat_basic_rate", &new_basic.to_string())?;
    set_meta(&tx, "vat_reduced_rate", &new_reduced.to_string())?;
    tx.commit()?;
    Ok(changed)
}

/// Fill the initial 30-button grid with placeholder goods if the table is empty.
/// All of them get the basic VAT rate: the shop renames them, and a forgotten
/// rate must not mean too little VAT. Shops can add unlimited extra buttons later.
pub fn seed_buttons(conn: &Connection, rates: &VatRates, label_prefix: &str, default_max_czk: i64) -> DbResult<()> {
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM buttons", [], |r| r.get(0))?;
    let placeholder = |pos: i64| format!("{label_prefix} {pos:02}");
    if count == 0 {
        for pos in 1..=30i64 {
            conn.execute(
                "INSERT INTO buttons (position, label, vat_rate, typical_max_czk, active) VALUES (?1,?2,?3,?4,1)",
                params![pos, placeholder(pos), rates.basic, default_max_czk],
            )?;
        }
    } else if get_meta(conn, "basic_rate_placeholders")?.is_none() {
        // Older versions started buttons 21-30 at 12 % and 0 %. Correct, once, those
        // that nobody has renamed yet.
        for pos in 21..=30i64 {
            let old_rate = if pos <= 25 { rates.reduced } else { rates.exempt };
            conn.execute(
                "UPDATE buttons SET vat_rate = ?1 WHERE position = ?2 AND label = ?3 AND vat_rate = ?4",
                params![rates.basic, pos, placeholder(pos), old_rate],
            )?;
        }
    }
    set_meta(conn, "basic_rate_placeholders", "1")
}

/// First start in real mode: take over the goods prepared in test mode (buttons,
/// groups, barcodes), so nobody has to type them again. Sales are never copied.
/// Returns true when something was copied.
pub fn take_goods_from_test_db(conn: &Connection, test_db: &Path) -> DbResult<bool> {
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM buttons", [], |r| r.get(0))?;
    if count > 0 || !test_db.is_file() {
        return Ok(false);
    }
    replace_goods(conn, test_db).map(|()| true)
}

/// Make the goods in `conn` (buttons, groups, pictures, barcodes, VAT rates) the
/// same as in the database at `source`. Used to fill the practice register with
/// the real goods every time it is switched on. Sales are never touched.
pub fn replace_goods(conn: &Connection, source: &Path) -> DbResult<()> {
    conn.execute("ATTACH DATABASE ?1 AS source_db", params![source.to_string_lossy()])?;
    let copied = (|| -> DbResult<()> {
        let tx = conn.unchecked_transaction()?;
        let has_btn_rp: i64 = tx.query_row(
            "SELECT COUNT(*) FROM source_db.pragma_table_info('buttons') WHERE name='recycling_fee_hale'",
            [],
            |r| r.get(0),
        )?;
        let has_bc_rp: i64 = tx.query_row(
            "SELECT COUNT(*) FROM source_db.pragma_table_info('barcodes') WHERE name='recycling_fee_hale'",
            [],
            |r| r.get(0),
        )?;
        let has_addons_tbl: i64 = tx.query_row(
            "SELECT COUNT(*) FROM source_db.sqlite_master WHERE type='table' AND name='addons'",
            [],
            |r| r.get(0),
        )?;
        let has_btn_addon: i64 = tx.query_row(
            "SELECT COUNT(*) FROM source_db.pragma_table_info('buttons') WHERE name='addon_id'",
            [],
            |r| r.get(0),
        )?;
        let has_bc_addon: i64 = tx.query_row(
            "SELECT COUNT(*) FROM source_db.pragma_table_info('barcodes') WHERE name='addon_id'",
            [],
            |r| r.get(0),
        )?;
        let btn_rp_expr = if has_btn_rp > 0 { "recycling_fee_hale" } else { "0" };
        let bc_rp_expr = if has_bc_rp > 0 { "recycling_fee_hale" } else { "0" };
        let btn_addon_expr = if has_btn_addon > 0 { "addon_id" } else { "NULL" };
        let bc_addon_expr = if has_bc_addon > 0 { "addon_id" } else { "NULL" };
        let copy_addons_sql = if has_addons_tbl > 0 {
            "DELETE FROM main.addons;
             INSERT INTO main.addons (id, name, price_hale, vat_rate, included_in_price)
                 SELECT id, name, price_hale, vat_rate, included_in_price FROM source_db.addons;"
        } else {
            "DELETE FROM main.addons;"
        };
        tx.execute_batch(&format!(
            "{copy_addons_sql}
             DELETE FROM main.buttons;
             INSERT INTO main.buttons (position, label, vat_rate, typical_max_czk, active, recycling_fee_hale, addon_id)
                 SELECT position, label, vat_rate, typical_max_czk, active, {btn_rp_expr}, {btn_addon_expr} FROM source_db.buttons;
             DELETE FROM main.barcodes;
             INSERT INTO main.barcodes (code, label, vat_rate, price_hale, button_position, recycling_fee_hale, addon_id)
                 SELECT code, label, vat_rate, price_hale, button_position, {bc_rp_expr}, {bc_addon_expr} FROM source_db.barcodes;
             DELETE FROM main.app_meta WHERE key IN ('button_groups', 'button_order') OR key LIKE 'button_image_%';
             INSERT OR REPLACE INTO main.app_meta (key, value)
                 SELECT key, value FROM source_db.app_meta
                 WHERE key IN ('button_groups', 'button_order', 'vat_basic_rate', 'vat_reduced_rate', 'basic_rate_placeholders')
                    OR key LIKE 'button_image_%';"
        ))?;
        tx.commit()?;
        Ok(())
    })();
    conn.execute_batch("DETACH DATABASE source_db")?;
    copied
}

/// Healthy touchscreen caps: up to 8 groups × 15 active goods per group (3 clean
/// rows of 5 tiles without scrolling on 1280×800), with no hard 60-button DB ceiling.
const MAX_GROUPS: usize = 8;
const MAX_PER_GROUP: usize = 15;

/// Group name for every button that has one. The shop makes its own groups; at
/// first there are none. Kept in app_meta, not in the buttons table: an older
/// version of the program can still open the same database.
pub fn button_groups(conn: &Connection) -> DbResult<BTreeMap<i64, String>> {
    let saved = get_meta(conn, "button_groups")?.unwrap_or_default();
    Ok(serde_json::from_str(&saved).unwrap_or_default())
}

/// Deserialize an optional nullable JSON field (`missing` => `None`, `null` => `Some(None)`, `v` => `Some(Some(v))`).
fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: serde::Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    serde::Deserialize::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Addon {
    pub id: i64,
    pub name: String,
    pub price_hale: i64,
    pub vat_rate: u8,
    pub included_in_price: bool,
}

pub fn list_addons(conn: &Connection) -> DbResult<Vec<Addon>> {
    let mut stmt = conn.prepare(
        "SELECT id, name, price_hale, vat_rate, included_in_price FROM addons ORDER BY name, id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(Addon {
            id: r.get(0)?,
            name: r.get(1)?,
            price_hale: r.get(2)?,
            vat_rate: r.get::<_, i64>(3)? as u8,
            included_in_price: r.get::<_, i64>(4)? != 0,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub fn get_addon(conn: &Connection, id: i64) -> DbResult<Option<Addon>> {
    match conn.query_row(
        "SELECT id, name, price_hale, vat_rate, included_in_price FROM addons WHERE id=?1",
        params![id],
        |r| {
            Ok(Addon {
                id: r.get(0)?,
                name: r.get(1)?,
                price_hale: r.get(2)?,
                vat_rate: r.get::<_, i64>(3)? as u8,
                included_in_price: r.get::<_, i64>(4)? != 0,
            })
        },
    ) {
        Ok(a) => Ok(Some(a)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn upsert_addon(
    conn: &Connection,
    id: Option<i64>,
    name: &str,
    price_hale: i64,
    vat_rate: u8,
    included_in_price: bool,
    rates: &VatRates,
) -> DbResult<Addon> {
    let clean_name = name.trim();
    if clean_name.is_empty() || clean_name.chars().count() > 40 {
        return Err(DbError::Invalid("název příplatku musí mít 1 až 40 znaků".into()));
    }
    if !(1..=10_000_000).contains(&price_hale) {
        return Err(DbError::Invalid("cena příplatku musí být 0,01 až 100 000 Kč".into()));
    }
    if !rates.is_allowed(vat_rate) {
        return Err(DbError::Invalid(format!("nepovolená sazba DPH {vat_rate} %")));
    }
    let inc = if included_in_price { 1i64 } else { 0i64 };
    let saved_id = if let Some(aid) = id {
        let updated = conn.execute(
            "UPDATE addons SET name=?1, price_hale=?2, vat_rate=?3, included_in_price=?4 WHERE id=?5",
            params![clean_name, price_hale, vat_rate as i64, inc, aid],
        )?;
        if updated == 0 {
            return Err(DbError::Invalid("příplatek nebyl nalezen".into()));
        }
        aid
    } else {
        conn.execute(
            "INSERT INTO addons (name, price_hale, vat_rate, included_in_price) VALUES (?1, ?2, ?3, ?4)",
            params![clean_name, price_hale, vat_rate as i64, inc],
        )?;
        conn.last_insert_rowid()
    };
    Ok(Addon {
        id: saved_id,
        name: clean_name.to_string(),
        price_hale,
        vat_rate,
        included_in_price,
    })
}

pub fn delete_addon(conn: &mut Connection, id: i64) -> DbResult<bool> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "UPDATE buttons SET addon_id = NULL, recycling_fee_hale = 0 WHERE addon_id = ?1",
        params![id],
    )?;
    tx.execute(
        "UPDATE barcodes SET addon_id = NULL, recycling_fee_hale = 0 WHERE addon_id = ?1",
        params![id],
    )?;
    let n = tx.execute("DELETE FROM addons WHERE id = ?1", params![id])?;
    tx.commit()?;
    Ok(n > 0)
}

/// The order the goods stand in on screen, as button positions. A position is the
/// identity of a button (barcodes and receipts point at it), so moving goods never
/// renumbers them. Kept in app_meta like the groups, for the same reason.
fn sort_by_order<T>(conn: &Connection, items: &mut [T], position: impl Fn(&T) -> i64) -> DbResult<()> {
    let saved = get_meta(conn, "button_order")?.unwrap_or_default();
    let order: Vec<i64> = serde_json::from_str(&saved).unwrap_or_default();
    let place: BTreeMap<i64, usize> = order.iter().enumerate().map(|(i, p)| (*p, i)).collect();
    // Goods added since the last move stand at the end.
    items.sort_by_key(|b| (place.get(&position(b)).copied().unwrap_or(usize::MAX), position(b)));
    Ok(())
}

/// Save the order the shop arranged by hand. `moved` is the one button that went
/// into another group on the way ("" = without a group).
pub fn arrange_buttons(conn: &mut Connection, order: &[i64], moved: Option<(i64, &str)>) -> DbResult<()> {
    let buttons = list_all_buttons(conn)?;
    let known: std::collections::BTreeSet<i64> = buttons.iter().map(|b| b.position).collect();
    let mut seen = std::collections::BTreeSet::new();
    if order.is_empty() || !order.iter().all(|p| known.contains(p) && seen.insert(*p)) {
        return Err(DbError::Invalid("Pořadí se nepodařilo uložit. Otevřete Zboží znovu a zkuste to ještě jednou.".into()));
    }
    let mut groups = button_groups(conn)?;
    if let Some((position, group)) = moved {
        let button = buttons.iter().find(|b| b.position == position);
        let exists = group.is_empty() || groups.values().any(|g| g == group);
        let Some(button) = button.filter(|_| exists) else {
            return Err(DbError::Invalid("Pořadí se nepodařilo uložit. Otevřete Zboží znovu a zkuste to ještě jednou.".into()));
        };
        let there = buttons
            .iter()
            .filter(|b| b.active && b.position != position && b.group.as_deref() == Some(group))
            .count();
        if button.active && !group.is_empty() && button.group.as_deref() != Some(group) && there >= MAX_PER_GROUP {
            return Err(DbError::Invalid(format!("Ve skupině „{group}“ může být nejvýš {MAX_PER_GROUP} druhů zboží.")));
        }
        groups.remove(&position);
        if !group.is_empty() {
            groups.insert(position, group.to_string());
        }
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    set_meta(&tx, "button_groups", &serde_json::to_string(&groups).unwrap_or_default())?;
    set_meta(&tx, "button_order", &serde_json::to_string(order).unwrap_or_default())?;
    tx.commit()?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct Button {
    pub position: i64,
    pub label: String,
    pub vat_rate: i64,
    pub typical_max_czk: i64,
    pub recycling_fee_hale: i64,
    pub addon_id: Option<i64>,
    pub group: String,
    /// Small JPEG as a data URL. In a save request: missing = keep, "" = remove.
    pub image: Option<String>,
}

pub fn list_buttons(conn: &Connection) -> DbResult<Vec<Button>> {
    let groups = button_groups(conn)?;
    let mut stmt = conn.prepare(
        "SELECT position, label, vat_rate, typical_max_czk, recycling_fee_hale, addon_id FROM buttons WHERE active=1 ORDER BY position",
    )?;
    let rows = stmt.query_map([], |r| {
        let position = r.get(0)?;
        Ok(Button {
            position,
            group: groups.get(&position).cloned().unwrap_or_default(),
            image: button_image(conn, position).ok().flatten(),
            label: r.get(1)?,
            vat_rate: r.get(2)?,
            typical_max_czk: r.get(3)?,
            recycling_fee_hale: r.get(4)?,
            addon_id: r.get(5)?,
        })
    })?;
    let mut buttons: Vec<_> = rows.collect::<Result<_, _>>()?;
    sort_by_order(conn, &mut buttons, |b| b.position)?;
    Ok(buttons)
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AdminButton {
    pub position: i64,
    pub label: String,
    pub vat_rate: u8,
    pub typical_max_czk: i64,
    pub active: bool,
    /// Optional per-unit recycling fee in haléře (missing = keep saved value).
    #[serde(default)]
    pub recycling_fee_hale: Option<i64>,
    /// Optional linked add-on id (missing = keep saved, null = clear, id = set).
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub addon_id: Option<Option<i64>>,
    /// Missing in the request = keep the saved group.
    #[serde(default)]
    pub group: Option<String>,
    /// Small JPEG as a data URL. In a save request: missing = keep, "" = remove.
    #[serde(default)]
    pub image: Option<String>,
}

/// All buttons (active and inactive) for the /admin SKU editor.
pub fn list_all_buttons(conn: &Connection) -> DbResult<Vec<AdminButton>> {
    let groups = button_groups(conn)?;
    let mut stmt = conn.prepare(
        "SELECT position, label, vat_rate, typical_max_czk, active, recycling_fee_hale, addon_id FROM buttons ORDER BY position",
    )?;
    let rows = stmt.query_map([], |r| {
        let position = r.get(0)?;
        Ok(AdminButton {
            position,
            group: Some(groups.get(&position).cloned().unwrap_or_default()),
            image: button_image(conn, position).ok().flatten(),
            label: r.get(1)?,
            vat_rate: r.get::<_, i64>(2)? as u8,
            typical_max_czk: r.get(3)?,
            active: r.get::<_, i64>(4)? != 0,
            recycling_fee_hale: Some(r.get(5)?),
            addon_id: Some(r.get(6)?),
        })
    })?;
    let mut buttons: Vec<_> = rows.collect::<Result<_, _>>()?;
    sort_by_order(conn, &mut buttons, |b| b.position)?;
    Ok(buttons)
}

/// Saved groups + the edited ones (at most `MAX_GROUPS` distinct named groups).
fn merged_groups(conn: &Connection, edited: &[AdminButton]) -> DbResult<BTreeMap<i64, String>> {
    let mut groups = button_groups(conn)?;
    for b in edited {
        let Some(group) = b.group.as_deref().map(str::trim) else { continue };
        if group.chars().count() > 16 {
            return Err(DbError::Invalid(format!("Skupina „{group}“ je moc dlouhá. Může mít nejvýš 16 znaků.")));
        }
        groups.remove(&b.position);
        if !group.is_empty() {
            groups.insert(b.position, group.to_string());
        }
    }
    let count = groups.values().collect::<std::collections::BTreeSet<_>>().len();
    if count > MAX_GROUPS {
        return Err(DbError::Invalid(format!("Skupin je {count}. Nejvýš jich může být {MAX_GROUPS}.")));
    }
    Ok(groups)
}

/// A named group shows at most `MAX_PER_GROUP` active goods (3 clean rows of 5).
/// A group that is already bigger can still be edited or renamed, just not grown.
fn check_group_sizes(conn: &Connection, edited: &[AdminButton], groups: &BTreeMap<i64, String>) -> DbResult<()> {
    let old_groups = button_groups(conn)?;
    let before_active: BTreeMap<i64, bool> =
        list_all_buttons(conn)?.into_iter().map(|b| (b.position, b.active)).collect();
    let mut after_active = before_active.clone();
    after_active.extend(edited.iter().map(|b| (b.position, b.active)));
    let count = |g: &BTreeMap<i64, String>, active: &BTreeMap<i64, bool>, name: &str| {
        g.iter().filter(|(pos, n)| n.as_str() == name && active.get(pos) == Some(&true)).count()
    };
    for name in groups.values().collect::<std::collections::BTreeSet<_>>() {
        let after = count(groups, &after_active, name);
        let came_from = groups.iter().find(|(_, n)| *n == name).and_then(|(pos, _)| old_groups.get(pos));
        let before = count(&old_groups, &before_active, name)
            .max(came_from.map_or(0, |o| count(&old_groups, &before_active, o)));
        if after > MAX_PER_GROUP && after > before {
            return Err(DbError::Invalid(format!("Ve skupině „{name}“ může být nejvýš {MAX_PER_GROUP} druhů zboží.")));
        }
    }
    Ok(())
}

/// Pictures on goods buttons live in app_meta, so backups carry them and an
/// older version of the program can still open the same database.
fn button_image(conn: &Connection, position: i64) -> DbResult<Option<String>> {
    Ok(get_meta(conn, &format!("button_image_{position}"))?.filter(|s| !s.is_empty()))
}

/// The browser shrinks a picture before sending it, so anything big is wrong.
const MAX_IMAGE_CHARS: usize = 60_000;

fn valid_image(data: &str) -> bool {
    data.is_empty()
        || (data.len() <= MAX_IMAGE_CHARS
            && data.strip_prefix("data:image/jpeg;base64,").is_some_and(|b| {
                b.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/' | b'='))
            }))
}

/// Validate and atomically save edited cashier buttons.
pub fn bulk_update_buttons(
    conn: &mut Connection,
    buttons: &[AdminButton],
    rates: &VatRates,
) -> DbResult<usize> {
    if buttons.is_empty() {
        return Err(DbError::Invalid("seznam tlačítek je prázdný".into()));
    }
    for b in buttons {
        if b.position < 1 {
            return Err(DbError::Invalid(format!(
                "pozice tlačítka musí být kladné číslo (zadáno {})",
                b.position
            )));
        }
        let label = b.label.trim();
        if label.is_empty() || label.chars().count() > 40 {
            return Err(DbError::Invalid(format!(
                "tlačítko {}: název musí mít 1 až 40 znaků",
                b.position
            )));
        }
        if !rates.is_allowed(b.vat_rate) {
            return Err(DbError::Invalid(format!(
                "tlačítko {}: nepovolená sazba DPH {} %",
                b.position, b.vat_rate
            )));
        }
        if !(1..=1_000_000).contains(&b.typical_max_czk) {
            return Err(DbError::Invalid(format!(
                "tlačítko {}: maximální částka musí být 1 až 1 000 000 Kč",
                b.position
            )));
        }
        if let Some(rp) = b.recycling_fee_hale {
            if !(0..=10_000_000).contains(&rp) {
                return Err(DbError::Invalid(format!(
                    "tlačítko {}: recyklační příspěvek musí být 0 až 100 000 Kč",
                    b.position
                )));
            }
        }
        if let Some(Some(aid)) = b.addon_id {
            if get_addon(conn, aid)?.is_none() {
                return Err(DbError::Invalid(format!(
                    "tlačítko {}: vybraný příplatek neexistuje",
                    b.position
                )));
            }
        }
    }
    if let Some(b) = buttons.iter().find(|b| !b.image.as_deref().is_none_or(valid_image)) {
        return Err(DbError::Invalid(format!("tlačítko {}: obrázek se nepodařilo uložit, zkuste jiný", b.position)));
    }
    let groups = merged_groups(conn, buttons)?;
    check_group_sizes(conn, buttons, &groups)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    set_meta(&tx, "button_groups", &serde_json::to_string(&groups).unwrap_or_default())?;
    for b in buttons {
        if let Some(image) = &b.image {
            set_meta(&tx, &format!("button_image_{}", b.position), image)?;
        }
        let (update_addon, addon_val) = match b.addon_id {
            Some(val) => (1i64, val),
            None => (0i64, None),
        };
        tx.execute(
            r#"INSERT INTO buttons (position, label, vat_rate, typical_max_czk, active, recycling_fee_hale, addon_id)
               VALUES (?1, ?2, ?3, ?4, ?5, COALESCE(?6, 0), ?7)
               ON CONFLICT(position) DO UPDATE SET
                   label = excluded.label,
                   vat_rate = excluded.vat_rate,
                   typical_max_czk = excluded.typical_max_czk,
                   active = excluded.active,
                   recycling_fee_hale = CASE
                       WHEN ?6 IS NOT NULL THEN ?6
                       WHEN ?8 = 1 AND ?7 IS NULL AND buttons.addon_id IS NOT NULL THEN 0
                       ELSE buttons.recycling_fee_hale
                   END,
                   addon_id = CASE WHEN ?8 = 1 THEN ?7 ELSE buttons.addon_id END"#,
            params![
                b.position,
                b.label.trim(),
                b.vat_rate as i64,
                b.typical_max_czk,
                if b.active { 1i64 } else { 0i64 },
                b.recycling_fee_hale,
                addon_val,
                update_addon,
            ],
        )?;
    }
    tx.commit()?;
    Ok(buttons.len())
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct BarcodeProduct {
    pub code: String,
    pub label: String,
    pub vat_rate: u8,
    pub price_hale: Option<i64>,
    pub button_position: i64,
    pub recycling_fee_hale: i64,
    pub addon_id: Option<i64>,
}

pub fn lookup_barcode(conn: &Connection, code: &str) -> DbResult<Option<BarcodeProduct>> {
    let clean = code.trim();
    if clean.is_empty() {
        return Ok(None);
    }
    match conn.query_row(
        "SELECT code, label, vat_rate, price_hale, button_position, recycling_fee_hale, addon_id FROM barcodes WHERE code=?1",
        params![clean],
        |r| {
            Ok(BarcodeProduct {
                code: r.get(0)?,
                label: r.get(1)?,
                vat_rate: r.get::<_, i64>(2)? as u8,
                price_hale: r.get(3)?,
                button_position: r.get(4)?,
                recycling_fee_hale: r.get(5)?,
                addon_id: r.get(6)?,
            })
        },
    ) {
        Ok(p) => Ok(Some(p)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn list_barcodes(conn: &Connection) -> DbResult<Vec<BarcodeProduct>> {
    let mut stmt = conn.prepare(
        "SELECT code, label, vat_rate, price_hale, button_position, recycling_fee_hale, addon_id FROM barcodes ORDER BY label, code",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(BarcodeProduct {
            code: r.get(0)?,
            label: r.get(1)?,
            vat_rate: r.get::<_, i64>(2)? as u8,
            price_hale: r.get(3)?,
            button_position: r.get(4)?,
            recycling_fee_hale: r.get(5)?,
            addon_id: r.get(6)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// One page of the barcode catalog, ordered like `list_barcodes`, with the number of
/// all matches. `q` matches code or label as plain text (ASCII case ignored).
pub fn list_barcodes_page(conn: &Connection, q: &str, limit: i64, offset: i64) -> DbResult<(Vec<BarcodeProduct>, i64)> {
    let pattern = format!("%{}%", q.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
    let filter = "(code LIKE ?1 ESCAPE '\\' OR label LIKE ?1 ESCAPE '\\')";
    let total: i64 = conn.query_row(&format!("SELECT COUNT(*) FROM barcodes WHERE {filter}"), params![pattern], |r| r.get(0))?;
    let mut stmt = conn.prepare(&format!(
        "SELECT code, label, vat_rate, price_hale, button_position, recycling_fee_hale, addon_id FROM barcodes WHERE {filter} \
         ORDER BY label, code LIMIT ?2 OFFSET ?3"
    ))?;
    let rows = stmt.query_map(params![pattern, limit, offset], |r| {
        Ok(BarcodeProduct {
            code: r.get(0)?,
            label: r.get(1)?,
            vat_rate: r.get::<_, i64>(2)? as u8,
            price_hale: r.get(3)?,
            button_position: r.get(4)?,
            recycling_fee_hale: r.get(5)?,
            addon_id: r.get(6)?,
        })
    })?;
    Ok((rows.collect::<Result<_, _>>()?, total))
}

pub fn upsert_barcode(conn: &Connection, item: &BarcodeProduct, rates: &VatRates) -> DbResult<()> {
    let code = item.code.trim();
    let label = item.label.trim();
    if code.len() < 3 || code.len() > 64 {
        return Err(DbError::Invalid("čárový kód musí mít 3 až 64 znaků".into()));
    }
    if label.is_empty() || label.chars().count() > 80 {
        return Err(DbError::Invalid("název zboží musí mít 1 až 80 znaků".into()));
    }
    if !rates.is_allowed(item.vat_rate) {
        return Err(DbError::Invalid(format!(
            "nepovolená sazba DPH {} %",
            item.vat_rate
        )));
    }
    if let Some(p) = item.price_hale {
        if p <= 0 {
            return Err(DbError::Invalid("cena musí být kladná".into()));
        }
    }
    if !(0..=10_000_000).contains(&item.recycling_fee_hale) {
        return Err(DbError::Invalid("recyklační příspěvek musí být 0 až 100 000 Kč".into()));
    }
    if let Some(aid) = item.addon_id {
        if get_addon(conn, aid)?.is_none() {
            return Err(DbError::Invalid("vybraný příplatek neexistuje".into()));
        }
    }
    let pos = item.button_position.max(1);
    conn.execute(
        r#"INSERT INTO barcodes (code, label, vat_rate, price_hale, button_position, recycling_fee_hale, addon_id)
           VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
           ON CONFLICT(code) DO UPDATE SET
               label = excluded.label,
               vat_rate = excluded.vat_rate,
               price_hale = excluded.price_hale,
               button_position = excluded.button_position,
               recycling_fee_hale = excluded.recycling_fee_hale,
               addon_id = excluded.addon_id"#,
        params![code, label, item.vat_rate as i64, item.price_hale, pos, item.recycling_fee_hale, item.addon_id],
    )?;
    Ok(())
}

/// Legacy recycling fee to store with a barcode save. An explicit amount wins. Otherwise
/// the saved amount stays, but removing the add-on link removes the fee it replaced.
pub fn barcode_fee_for_save(
    conn: &Connection,
    code: &str,
    explicit_hale: Option<i64>,
    addon_id: Option<i64>,
) -> DbResult<i64> {
    if let Some(fee) = explicit_hale {
        return Ok(fee);
    }
    Ok(match lookup_barcode(conn, code)? {
        Some(saved) if saved.addon_id.is_none() || addon_id.is_some() => saved.recycling_fee_hale,
        _ => 0,
    })
}

pub fn delete_barcode(conn: &Connection, code: &str) -> DbResult<bool> {
    let n = conn.execute("DELETE FROM barcodes WHERE code=?1", params![code.trim()])?;
    Ok(n > 0)
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct BarcodeCsvImportResult {
    pub imported: usize,
    pub skipped: usize,
    pub errors: Vec<String>,
}

/// Split one RFC-4180-style CSV line using `delim` (supports double-quoted fields).
fn split_csv_line(line: &str, delim: char) -> Vec<String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut chars = line.chars().peekable();
    let mut in_quotes = false;
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cur.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                cur.push(c);
            }
        } else if c == '"' && cur.is_empty() {
            in_quotes = true;
        } else if c == delim {
            fields.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    fields.push(cur);
    fields
}

#[derive(Clone, Copy)]
enum AddonCsvColumn {
    Name(usize),
    Id(usize),
}

impl AddonCsvColumn {
    fn index(self) -> usize {
        match self {
            Self::Name(col) | Self::Id(col) => col,
        }
    }
}

/// Ids of the add-ons with exactly this name. Names are stored trimmed and compared exactly.
fn addon_ids_named(conn: &Connection, name: &str) -> DbResult<Vec<i64>> {
    let mut stmt = conn.prepare("SELECT id FROM addons WHERE name = ?1 ORDER BY id LIMIT 2")?;
    let ids = stmt
        .query_map(params![name], |r| r.get::<_, i64>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ids)
}

/// Bulk-import EAN barcodes from CSV text:
/// `code;label;vat_rate;price_czk;button_position;recycling_fee_czk;addon_name` (supports `;` or `,`,
/// UTF-8 BOM, optional header row, Czech decimal commas, and optional price/position).
/// An `addon_name` column (found by the header) links the add-on with that exact name on this
/// register, and an empty cell clears it. A name shared by several add-ons is refused. A legacy
/// `addon_id` column is still read, but only when the header has no `addon_name` column: if both
/// are present, `addon_name` takes precedence and `addon_id` is ignored. A row shorter than the
/// add-on column is skipped with an error rather than read as a blank cell. Without either column
/// the barcode keeps its current add-on. The header is the first non-empty line that is not a
/// `#` comment, so blank or comment lines above it are allowed.
/// An empty fee cell keeps the saved fee while the add-on stays linked, so the legacy fee
/// survives for rollback.
pub fn import_barcodes_csv(
    conn: &mut Connection,
    csv_text: &str,
    rates: &VatRates,
) -> DbResult<BarcodeCsvImportResult> {
    let text = csv_text.strip_prefix('\u{FEFF}').unwrap_or(csv_text);
    let first_content = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))
        .unwrap_or("");
    let delim = if first_content.contains(';') { ';' } else { ',' };

    let mut imported = 0usize;
    let mut skipped = 0usize;
    let mut errors = Vec::new();
    // Add-on column from the header. Without one, an import keeps the add-on each
    // barcode already has, so files from older exports stay safe.
    let mut addon_col: Option<AddonCsvColumn> = None;
    let mut header_checked = false;

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    for (idx, raw_line) in text.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let cols = split_csv_line(trimmed, delim);
        let code = cols.first().map(|s| s.trim()).unwrap_or("");
        // Skip header row automatically.
        let lower0 = code.to_ascii_lowercase();
        let is_first_content_line = !header_checked;
        header_checked = true;
        if is_first_content_line
            && matches!(
                lower0.as_str(),
                "code" | "ean" | "kod" | "kód" | "barcode" | "carovy_kod" | "čárový kód"
            )
        {
            addon_col = cols
                .iter()
                .position(|c| c.trim().eq_ignore_ascii_case("addon_name"))
                .map(AddonCsvColumn::Name)
                .or_else(|| {
                    cols.iter()
                        .position(|c| c.trim().eq_ignore_ascii_case("addon_id"))
                        .map(AddonCsvColumn::Id)
                });
            continue;
        }
        let label = cols.get(1).map(|s| s.trim()).unwrap_or("");
        let vat_str = cols
            .get(2)
            .map(|s| s.trim().trim_end_matches('%').trim())
            .unwrap_or("");
        let vat_rate: u8 = if vat_str.is_empty() {
            rates.basic
        } else {
            match vat_str.parse::<u8>() {
                Ok(v) => v,
                Err(_) => {
                    skipped += 1;
                    if errors.len() < 20 {
                        errors.push(format!("řádek {line_no}: neplatná sazba DPH '{vat_str}'"));
                    }
                    continue;
                }
            }
        };
        let price_raw = cols
            .get(3)
            .map(|s| {
                s.trim()
                    .trim_end_matches("Kč")
                    .trim_end_matches("Kc")
                    .trim()
            })
            .unwrap_or("");
        let price_hale = if price_raw.is_empty() {
            None
        } else {
            match crate::vat::parse_czk(price_raw) {
                Some(h) if h > 0 => Some(h),
                _ => {
                    skipped += 1;
                    if errors.len() < 20 {
                        errors.push(format!("řádek {line_no}: neplatná cena '{price_raw}'"));
                    }
                    continue;
                }
            }
        };
        let pos_raw = cols.get(4).map(|s| s.trim()).unwrap_or("");
        let button_position = if pos_raw.is_empty() {
            1
        } else {
            pos_raw.parse::<i64>().unwrap_or(1).max(1)
        };
        let rp_raw = cols
            .get(5)
            .map(|s| s.trim().trim_end_matches("Kč").trim_end_matches("Kc").trim())
            .unwrap_or("");
        let recycling_fee_explicit = if rp_raw.is_empty() {
            None
        } else {
            match crate::vat::parse_czk(rp_raw) {
                Some(h) if h >= 0 => Some(h),
                _ => {
                    skipped += 1;
                    if errors.len() < 20 {
                        errors.push(format!("řádek {line_no}: neplatný recyklační příspěvek '{rp_raw}'"));
                    }
                    continue;
                }
            }
        };
        if addon_col.is_some_and(|c| c.index() >= cols.len()) {
            skipped += 1;
            if errors.len() < 20 {
                errors.push(format!("řádek {line_no}: chybí sloupec příplatku"));
            }
            continue;
        }
        let addon_id = match addon_col {
            None => lookup_barcode(&tx, code)?.and_then(|saved| saved.addon_id),
            Some(AddonCsvColumn::Name(col)) => {
                let addon_name = cols.get(col).map(|s| s.trim()).unwrap_or("");
                if addon_name.is_empty() {
                    None
                } else {
                    match addon_ids_named(&tx, addon_name)?.as_slice() {
                        [id] => Some(*id),
                        found => {
                            skipped += 1;
                            if errors.len() < 20 {
                                let reason = if found.is_empty() {
                                    "neznámý příplatek"
                                } else {
                                    "více příplatků má stejný název"
                                };
                                errors.push(format!("řádek {line_no}: {reason} '{addon_name}'"));
                            }
                            continue;
                        }
                    }
                }
            }
            Some(AddonCsvColumn::Id(col)) => {
                let addon_raw = cols.get(col).map(|s| s.trim()).unwrap_or("");
                if addon_raw.is_empty() {
                    None
                } else {
                    match addon_raw.parse::<i64>() {
                        Ok(id) => Some(id),
                        Err(_) => {
                            skipped += 1;
                            if errors.len() < 20 {
                                errors.push(format!("řádek {line_no}: neplatný příplatek '{addon_raw}'"));
                            }
                            continue;
                        }
                    }
                }
            }
        };
        let recycling_fee_hale = match recycling_fee_explicit {
            Some(h) => h,
            None => barcode_fee_for_save(&tx, code, None, addon_id)?,
        };

        let item = BarcodeProduct {
            code: code.to_string(),
            label: label.to_string(),
            vat_rate,
            price_hale,
            button_position,
            recycling_fee_hale,
            addon_id,
        };
        if let Err(e) = upsert_barcode(&tx, &item, rates) {
            skipped += 1;
            if errors.len() < 20 {
                errors.push(format!("řádek {line_no}: {e}"));
            }
            continue;
        }
        imported += 1;
    }
    tx.commit()?;
    Ok(BarcodeCsvImportResult {
        imported,
        skipped,
        errors,
    })
}

fn csv_escape_semi(s: &str) -> String {
    // P2-7: drop leading spreadsheet formula characters, matching mailer::csv_text.
    let s = s.trim_start_matches(['=', '+', '-', '@', '\t', '\r']);
    csv_quote_semi(s)
}

/// RFC-4180 quoting for `;` CSV cells without touching the text. Used for lookup keys such as
/// add-on names, which must round-trip exactly.
fn csv_quote_semi(s: &str) -> String {
    if s.contains(';') || s.contains('"') || s.contains('\n') || s.contains('\r') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// Export all saved EAN barcodes as Czech-Excel-friendly UTF-8 BOM semicolon CSV.
pub fn export_barcodes_csv(conn: &Connection) -> DbResult<String> {
    let items = list_barcodes(conn)?;
    let addon_names: BTreeMap<i64, String> = list_addons(conn)?.into_iter().map(|a| (a.id, a.name)).collect();
    let mut out = String::from("\u{FEFF}code;label;vat_rate;price_czk;button_position;recycling_fee_czk;addon_name\r\n");
    for it in items {
        let price = it
            .price_hale
            .map(crate::vat::fmt_czk_comma)
            .unwrap_or_default();
        let rp = if it.recycling_fee_hale > 0 {
            crate::vat::fmt_czk_comma(it.recycling_fee_hale)
        } else {
            String::new()
        };
        let addon = it
            .addon_id
            .and_then(|id| addon_names.get(&id))
            .map(|name| csv_quote_semi(name))
            .unwrap_or_default();
        out.push_str(&format!(
            "{};{};{};{};{};{};{}\r\n",
            csv_escape_semi(&it.code),
            csv_escape_semi(&it.label),
            it.vat_rate,
            price,
            it.button_position,
            rp,
            addon
        ));
    }
    Ok(out)
}

#[derive(Debug, Clone, Default)]
pub struct SaleItemInput {
    pub position: i64,
    pub label: String,
    pub vat_rate: u8,
    pub qty: i64,
    pub line_hale: i64, // VAT-inclusive, signed (post-discount)
    /// Total visible recycling contribution for this line in haléře (signed; 0 for non-electronics).
    pub recycling_fee_hale: i64,
    /// Positive VAT-inclusive discount amount granted on this line in haléře (0 when no discount).
    pub discount_hale: i64,
    /// Optional short discount label (e.g. "20 %") printed on the receipt discount line.
    pub discount_label: String,
    /// Refund lines only: `sale_items.id` of the original line being refunded.
    pub orig_item_id: Option<i64>,
    /// Booked VAT base in haléře (populated on write & loaded from DB).
    pub zaklad_hale: Option<i64>,
    /// Booked VAT amount in haléře (populated on write & loaded from DB).
    pub dph_hale: Option<i64>,
    /// True when this line is a chained add-on (příplatek: záloha, recyklační příspěvek, …).
    pub is_addon: bool,
}

#[derive(Debug, Clone, Default)]
pub struct SaleInput {
    pub items: Vec<SaleItemInput>,
    pub payment_method: String, // "cash" | "card" | "qr"
    pub buyer_ico: Option<String>,
    pub buyer_dic: Option<String>,
    pub buyer_name: Option<String>,
    pub buyer_address: Option<String>,
    pub storno_reason: Option<String>,
    /// Customer's account, refunds of QR payments only.
    pub refund_account: Option<String>,
    pub cash_given_hale: Option<i64>,
    pub is_storno: bool,
    pub storno_of: Option<i64>, // receipt_no of the original sale (stornos only)
    /// Explicit opt-in for an anonymous walk-in no-receipt return (§ 42(4)(b) ZDPH,
    /// `is_storno = true`, `storno_of = None`, up to 10 000 Kč incl. VAT). Kept off
    /// by default so a receipt-linked storno missing `storno_of` is still rejected.
    pub unlinked_return: bool,
    /// Client-generated idempotency key; prevents duplicate sales when
    /// a response is lost and the browser retries the same checkout.
    pub checkout_id: Option<String>,
    /// Canonical immutable request fingerprint bound to `checkout_id`.
    pub request_fingerprint: Option<String>,
    /// Reserved bank variable symbol for QR payments.
    pub qr_vs: Option<i64>,
    /// JSON snapshot of `ShopCfg` at the time of sale so historical reprints
    /// keep the seller identity from when the receipt was issued (P2-5).
    pub seller_json: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Sale {
    /// Refunds only: total of the original receipt. It decides the document type
    /// (a small refund of a 12 000 Kč receipt still belongs to that receipt).
    pub orig_total_hale: Option<i64>,
    pub id: i64,
    pub receipt_no: i64,
    pub ts: String,
    pub payment_method: String,
    pub total_hale: i64,
    pub vat: VatSummary,
    pub buyer_ico: Option<String>,
    pub buyer_dic: Option<String>,
    pub buyer_name: Option<String>,
    pub buyer_address: Option<String>,
    pub storno_reason: Option<String>,
    pub refund_account: Option<String>,
    pub cash_given_hale: Option<i64>,
    pub is_storno: bool,
    pub kh_section: String,
    pub pok_code: Option<String>,
    pub storno_of: Option<i64>,
    pub items: Vec<SaleItemInput>,
    /// `sales.received_hale` (None for rows written before schema v17).
    pub stored_received_hale: Option<i64>,
    /// VAT rates behind the basic and reduced buckets of this document.
    pub rate_pair: RatePair,
    /// Reserved QR bank variable symbol (`sales.qr_vs`).
    pub qr_vs: Option<i64>,
    /// JSON snapshot of `ShopCfg` stored with the sale (None on pre-v25 rows).
    pub seller_json: Option<String>,
}

/// The VAT rates behind a document's basic and reduced buckets. `None` means
/// the bucket holds no line at a rate (the exempt bucket has no rate at all).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
pub struct RatePair {
    pub basic: Option<u8>,
    pub reduced: Option<u8>,
}

/// VAT of one rate inside one document, in haléře.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateSlot {
    pub rate: u8,
    pub zaklad: i64,
    pub dph: i64,
}

/// Rates of a document that has no stored pair, read from its lines and its
/// buckets. Lines at one rate sit in the basic bucket unless only the reduced
/// bucket holds money; two rates are the basic (higher) and reduced (lower).
pub fn derive_rate_pair(items: &[SaleItemInput], vat: &VatSummary) -> RatePair {
    let mut rates: Vec<u8> = items.iter().map(|i| i.vat_rate).filter(|r| *r != 0).collect();
    rates.sort_unstable();
    rates.dedup();
    let basic_used = vat.zaklad_basic != 0 || vat.dph_basic != 0;
    let reduced_used = vat.zaklad_reduced != 0 || vat.dph_reduced != 0;
    match rates.as_slice() {
        [] => RatePair::default(),
        [only] if !basic_used && reduced_used => RatePair { basic: None, reduced: Some(*only) },
        [only] => RatePair { basic: Some(*only), reduced: None },
        [.., low, high] => RatePair { basic: Some(*high), reduced: Some(*low) },
    }
}

/// Rates for a new document, taken from its lines at the configured rates.
fn rate_pair_for_lines(items: &[SaleItemInput], rates: &VatRates) -> RatePair {
    let uses = |rate: u8| items.iter().any(|i| i.vat_rate == rate);
    RatePair {
        basic: uses(rates.basic).then_some(rates.basic),
        reduced: uses(rates.reduced).then_some(rates.reduced),
    }
}

impl Sale {
    /// Buyer identified well enough for a full tax document (§ 29 ZDPH: name and
    /// registered address; IČO alone is not enough).
    pub fn has_full_buyer(&self) -> bool {
        let filled = |v: &Option<String>| v.as_deref().is_some_and(|s| !s.trim().is_empty());
        filled(&self.buyer_name) && filled(&self.buyer_address)
    }

    /// Money really received from (or returned to) the customer, signed: cash
    /// rounded to whole koruna (a refund returns only the cumulative rounded
    /// share, see `refund_received_hale`), card and QR exact. This is the amount
    /// EET requires in `celk_trzba` ("částka skutečně přijatá poplatníkem",
    /// EET_popis_polozek, item 12).
    pub fn received_hale(&self) -> i64 {
        self.stored_received_hale.unwrap_or_else(|| {
            self.total_hale + crate::vat::cash_rounding_hale(self.total_hale, &self.payment_method)
        })
    }

    /// Cash rounding of this document: what `received_hale` adds to `total_hale`.
    pub fn rounding_hale(&self) -> i64 {
        self.received_hale() - self.total_hale
    }
}

impl Sale {
    /// VAT rates this sale was booked with. `current` fills in a rate the sale
    /// did not use (or when the bucket cannot be told from the items).
    pub fn rates_used(&self, current: &VatRates) -> VatRates {
        let mut used: Vec<u8> = self.items.iter().map(|i| i.vat_rate).filter(|r| *r != 0).collect();
        used.sort_unstable();
        used.dedup();
        let has_basic = self.vat.zaklad_basic != 0 || self.vat.dph_basic != 0;
        let has_reduced = self.vat.zaklad_reduced != 0 || self.vat.dph_reduced != 0;
        let (basic, reduced) = match (used.as_slice(), has_basic, has_reduced) {
            ([low, high], _, _) => (*high, *low),
            // The unused bucket keeps today's rate unless it would collide.
            ([only], true, false) => (*only, if current.reduced == *only { 0 } else { current.reduced }),
            ([only], false, true) => (if current.basic == *only { 0 } else { current.basic }, *only),
            _ => (current.basic, current.reduced),
        };
        VatRates { basic, reduced, exempt: 0 }
    }

    /// VAT per rate for the buckets that hold money. Fails rather than guess
    /// the rate of a bucket that has money but no known rate.
    pub fn rate_slots(&self) -> DbResult<Vec<RateSlot>> {
        let mut out = Vec::new();
        let buckets = [
            (self.rate_pair.basic, self.vat.zaklad_basic, self.vat.dph_basic),
            (self.rate_pair.reduced, self.vat.zaklad_reduced, self.vat.dph_reduced),
        ];
        for (rate, zaklad, dph) in buckets {
            if zaklad == 0 && dph == 0 {
                continue;
            }
            let rate = rate.ok_or_else(|| {
                DbError::Invalid(format!("doklad č. {} nemá známou sazbu DPH", self.receipt_no))
            })?;
            out.push(RateSlot { rate, zaklad, dph });
        }
        Ok(out)
    }
}

/// One line of a receipt and how much of it can still be refunded.
#[derive(Debug, Clone, serde::Serialize)]
pub struct RefundableItem {
    pub item_id: i64,
    pub position: i64,
    pub label: String,
    pub vat_rate: u8,
    pub qty: i64,
    pub line_hale: i64,
    pub recycling_fee_hale: i64,
    pub is_addon: bool,
    pub remaining_hale: i64,
}

pub fn refundable_items(conn: &Connection, receipt_no: i64) -> DbResult<Vec<RefundableItem>> {
    let mut stmt = conn.prepare(
        r#"SELECT i.id, i.position, i.label, i.vat_rate, i.qty, i.line_hale, i.recycling_fee_hale, i.is_addon,
                  i.line_hale + COALESCE((SELECT SUM(r.line_hale) FROM sale_items r WHERE r.orig_item_id = i.id), 0)
           FROM sale_items i JOIN sales s ON s.id = i.sale_id
           WHERE s.receipt_no = ?1 ORDER BY i.id"#,
    )?;
    let rows = stmt.query_map(params![receipt_no], |r| {
        Ok(RefundableItem {
            item_id: r.get(0)?,
            position: r.get(1)?,
            label: r.get(2)?,
            vat_rate: r.get::<_, i64>(3)? as u8,
            qty: r.get(4)?,
            line_hale: r.get(5)?,
            recycling_fee_hale: r.get(6)?,
            is_addon: r.get::<_, i64>(7)? != 0,
            remaining_hale: r.get(8)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// "cash" | "card" | "qr" of a row in `sales`.
pub const METHOD_SQL: &str = "CASE WHEN is_qr = 1 THEN 'qr' ELSE payment_method END";

/// Cash that actually moved for a row in `sales`, signed. Rows from before v17
/// have no stored value: they use the old per-document rounding, which is what
/// was really paid or returned at the time.
pub const RECEIVED_SQL: &str = "COALESCE(received_hale, total_hale + CASE WHEN payment_method = 'cash' \
    THEN (CASE WHEN total_hale < 0 THEN -1 ELSE 1 END) * ((ABS(total_hale) + 50) / 100) * 100 - total_hale \
    ELSE 0 END)";

/// Cash rounding of a row in `sales` (`RECEIVED_SQL` minus the exact total).
/// Drawer = sum(total) + sum(rounding).
pub const CASH_ROUNDING_SQL: &str = "CASE WHEN payment_method = 'cash' THEN COALESCE(received_hale, total_hale + \
    (CASE WHEN total_hale < 0 THEN -1 ELSE 1 END) * ((ABS(total_hale) + 50) / 100) * 100 - total_hale) - total_hale \
    ELSE 0 END";

/// EU / Europe/Prague UTC offset for a given instant:
/// CEST (+02:00) from last Sunday of March 01:00 UTC until last Sunday of October 01:00 UTC;
/// otherwise CET (+01:00). Deterministic across all OSes and multi-threaded runtimes.
pub fn prague_offset(dt: OffsetDateTime) -> time::UtcOffset {
    let utc = dt.to_offset(time::UtcOffset::UTC);
    let y = utc.year();
    let last_sunday = |month: time::Month| -> OffsetDateTime {
        let d31 = time::Date::from_calendar_date(y, month, 31).expect("March/October has 31 days");
        let back = d31.weekday().number_days_from_sunday() as i64;
        let sun = d31 - time::Duration::days(back);
        sun.with_hms(1, 0, 0).expect("01:00:00 valid").assume_utc()
    };
    let cest_start = last_sunday(time::Month::March);
    let cest_end = last_sunday(time::Month::October);
    if utc >= cest_start && utc < cest_end {
        time::UtcOffset::from_hms(2, 0, 0).expect("+02:00 valid")
    } else {
        time::UtcOffset::from_hms(1, 0, 0).expect("+01:00 valid")
    }
}

pub fn to_prague(dt: OffsetDateTime) -> OffsetDateTime {
    dt.to_offset(prague_offset(dt))
}

pub fn prague_now() -> OffsetDateTime {
    to_prague(OffsetDateTime::now_utc())
}

/// Today's Czech calendar date as `"YYYY-MM-DD"`.
pub fn prague_today_ymd() -> String {
    prague_now()
        .format(&time::macros::format_description!("[year]-[month]-[day]"))
        .unwrap_or_default()
}

/// Format an instant in Europe/Prague local time as RFC3339 (no subseconds),
/// e.g. "2026-07-15T14:30:00+02:00". Guarantees substr(ts,1,10) is the Czech calendar date.
pub fn format_prague_rfc3339(dt: OffsetDateTime) -> String {
    to_prague(dt)
        .format(&time::macros::format_description!(
            "[year]-[month]-[day]T[hour]:[minute]:[second][offset_hour sign:mandatory]:[offset_minute]"
        ))
        .unwrap_or_default()
}

pub fn now_rfc3339() -> String {
    format_prague_rfc3339(OffsetDateTime::now_utc())
}

/// Fixed 20-char UTC ISO-8601 ("YYYY-MM-DDTHH:MM:SSZ") for monotonic SQLite
/// string comparisons on eet_outbox.next_retry_at (immune to DST and mixed offsets).
pub fn format_utc_iso(dt: OffsetDateTime) -> String {
    dt.to_offset(time::UtcOffset::UTC)
        .format(&time::macros::format_description!(
            "[year]-[month]-[day]T[hour]:[minute]:[second]Z"
        ))
        .unwrap_or_default()
}

pub fn now_utc_iso() -> String {
    format_utc_iso(OffsetDateTime::now_utc())
}

/// Reasons offered when cancelling a receipt; the first one is the default.
pub const STORNO_REASONS: [&str; 3] = ["Vrácení zboží", "Reklamace", "Chyba obsluhy"];

/// Largest cash payment from one customer per day (zákon č. 254/2004 Sb.).
pub const CASH_LIMIT_HALE: i64 = 27_000_000;

/// Over this amount (incl. VAT) a simplified tax document is not allowed.
pub const FULL_DOCUMENT_LIMIT_HALE: i64 = 1_000_000;

/// KH rule (Czech Kontrolní hlášení), confirmed by the accountant 22 Dec 2026:
/// A.4 needs ALL of: this document's own amount over 10 000 Kč incl. VAT in
/// absolute value (before cash rounding), a buyer DIČ, and a full tax document
/// (buyer name + address). Everything else is A.5. A refund is judged by its own
/// amount, not by the receipt it corrects.
pub fn kh_section(total_hale: i64, buyer_dic: &Option<String>, full_document: bool) -> String {
    let has_dic = buyer_dic
        .as_deref()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    if total_hale.abs() > FULL_DOCUMENT_LIMIT_HALE && has_dic && full_document {
        "A.4".to_string()
    } else {
        "A.5".to_string()
    }
}

fn normalize_checkout_id(raw: Option<&str>) -> DbResult<Option<String>> {
    let Some(s) = raw else { return Ok(None) };
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > 128
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(DbError::Invalid("neplatné ID platby (checkout_id)".into()));
    }
    Ok(Some(trimmed.to_string()))
}

/// Registered EET identity captured when a sale is committed so later config
/// edits never retroactively alter queued receipts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EetIdentity {
    pub eic: String,
    pub evidencni_jednotka: String,
    pub pokladni_zarizeni: String,
}

impl EetIdentity {
    pub fn from_cfg(eet: &crate::config::EetCfg) -> Self {
        Self {
            eic: eet.eic.clone(),
            evidencni_jednotka: eet.evidencni_jednotka.clone(),
            pokladni_zarizeni: eet.pokladni_zarizeni.clone(),
        }
    }
}

/// Commit a sale and its EET outbox row in ONE SQLite transaction.
/// Receipt numbering is gap-free sequential per database (per mode).
/// `rates` are the configured VAT rates — an item with a rate outside the
/// configured set is rejected before anything is written.
#[cfg(test)]
pub fn commit_sale(conn: &mut Connection, input: &SaleInput, rates: &VatRates) -> DbResult<Sale> {
    commit_sale_idempotent(conn, input, rates).map(|(sale, _)| sale)
}

/// Idempotent variant of `commit_sale`: when `input.checkout_id` matches an
/// already-committed sale, returns `(existing_sale, true)` without inserting a
/// duplicate sale or EET outbox row.
#[cfg(test)]
pub fn commit_sale_idempotent(
    conn: &mut Connection,
    input: &SaleInput,
    rates: &VatRates,
) -> DbResult<(Sale, bool)> {
    commit_sale_idempotent_with_identity(conn, input, rates, None)
}

/// Number the next document will get (gap-free series).
pub fn next_receipt_no(conn: &Connection) -> DbResult<i64> {
    let max_existing: i64 = conn.query_row("SELECT COALESCE(MAX(receipt_no), 0) FROM sales", [], |r| r.get(0))?;
    let floor = get_meta(conn, "receipt_no_floor")?.and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
    max_existing
        .max(floor)
        .checked_add(1)
        .ok_or_else(|| DbError::Invalid("číselná řada účtenek dosáhla maxima".into()))
}

/// Atomically reserve a unique bank variable symbol (VS) for a QR payment of `amount_hale`.
/// Never collides with another open QR view or an earlier receipt/reservation.
pub fn reserve_qr_vs(conn: &mut Connection, amount_hale: i64) -> DbResult<i64> {
    if amount_hale <= 0 || amount_hale > crate::vat::MAX_AMOUNT_HALE {
        return Err(DbError::Invalid("neplatná částka pro QR platbu".into()));
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let max_receipt: i64 = tx.query_row("SELECT COALESCE(MAX(receipt_no), 0) FROM sales", [], |r| r.get(0))?;
    let max_sale_vs: i64 = tx.query_row("SELECT COALESCE(MAX(qr_vs), 0) FROM sales", [], |r| r.get(0))?;
    let max_reserved: i64 = tx.query_row("SELECT COALESCE(MAX(vs), 0) FROM qr_reservations", [], |r| r.get(0))?;
    let floor = get_meta(&tx, "receipt_no_floor")?
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0);
    let vs = max_receipt
        .max(max_sale_vs)
        .max(max_reserved)
        .max(floor)
        .checked_add(1)
        .ok_or_else(|| DbError::Invalid("variabilní symbol dosáhl maxima".into()))?;
    tx.execute(
        "INSERT INTO qr_reservations (vs, amount_hale, created_at) VALUES (?1, ?2, ?3)",
        params![vs, amount_hale, now_utc_iso()],
    )?;
    tx.commit()?;
    Ok(vs)
}

/// Persistent receipt print & cash-drawer job committed atomically with a sale/storno.
#[derive(Debug, Clone, serde::Serialize)]
pub struct PrintJob {
    pub id: i64,
    pub sale_id: i64,
    pub receipt_no: i64,
    pub kind: String,
    pub status: String,
    pub spool_job_id: Option<i64>,
    pub attempts: i64,
    pub last_error: Option<String>,
    pub drawer_status: String,
    pub drawer_error: Option<String>,
}

impl PrintJob {
    pub fn print_failed(&self) -> bool {
        matches!(self.status.as_str(), "failed" | "unknown")
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PrintJobSpec {
    pub should_print: bool,
    pub should_kick_drawer: bool,
}

fn print_job_from_row(r: &rusqlite::Row) -> rusqlite::Result<PrintJob> {
    Ok(PrintJob {
        id: r.get(0)?,
        sale_id: r.get(1)?,
        receipt_no: r.get(2)?,
        kind: r.get(3)?,
        status: r.get(4)?,
        spool_job_id: r.get(5)?,
        attempts: r.get(6)?,
        last_error: r.get(7)?,
        drawer_status: r.get(8)?,
        drawer_error: r.get(9)?,
    })
}

const PRINT_JOB_SELECT: &str = "SELECT id, sale_id, receipt_no, kind, status, spool_job_id, attempts, last_error, drawer_status, drawer_error FROM print_jobs";

pub fn get_print_job_by_sale_id(conn: &Connection, sale_id: i64) -> DbResult<Option<PrintJob>> {
    match conn.query_row(
        &format!("{PRINT_JOB_SELECT} WHERE sale_id = ?1"),
        params![sale_id],
        print_job_from_row,
    ) {
        Ok(job) => Ok(Some(job)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

#[allow(dead_code)]
pub fn get_print_job_by_receipt_no(conn: &Connection, receipt_no: i64) -> DbResult<Option<PrintJob>> {
    match conn.query_row(
        &format!("{PRINT_JOB_SELECT} WHERE receipt_no = ?1"),
        params![receipt_no],
        print_job_from_row,
    ) {
        Ok(job) => Ok(Some(job)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Recent print/drawer jobs that need cashier attention (failed or interrupted by power cut).
pub fn list_attention_print_jobs(conn: &Connection, limit: usize) -> DbResult<Vec<PrintJob>> {
    let lim = limit.clamp(1, 20) as i64;
    let mut stmt = conn.prepare(&format!(
        "{PRINT_JOB_SELECT} WHERE status IN ('failed','unknown') OR drawer_status IN ('failed','unknown') ORDER BY id DESC LIMIT ?1"
    ))?;
    let rows = stmt.query_map(params![lim], print_job_from_row)?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

/// On startup, any print job interrupted mid-spool (`submitted`) becomes `unknown` so
/// the cashier can explicitly print a copy without blind double-printing, and any
/// pending drawer kick from before restart becomes `unknown` so the drawer is never
/// kicked unexpectedly after a power cut.
pub fn mark_interrupted_print_jobs_unknown(conn: &mut Connection) -> DbResult<(usize, usize)> {
    let now = now_utc_iso();
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let prints = tx.execute(
        "UPDATE print_jobs SET status = 'unknown', last_error = COALESCE(last_error, 'Tisk byl přerušen restartem pokladny — zkontrolujte papír a případně vytiskněte kopii.'), updated_at = ?1 WHERE status = 'submitted'",
        params![now],
    )?;
    let drawers = tx.execute(
        "UPDATE print_jobs SET drawer_status = 'unknown', drawer_error = COALESCE(drawer_error, 'Otevření zásuvky mohlo být přerušeno restartem pokladny.'), updated_at = ?1 WHERE drawer_status = 'pending'",
        params![now],
    )?;
    tx.commit()?;
    Ok((prints, drawers))
}

/// Claim the oldest pending print job by transitioning it to `submitted` before I/O.
pub fn claim_next_print_job(conn: &mut Connection) -> DbResult<Option<PrintJob>> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let job = match tx.query_row(
        &format!("{PRINT_JOB_SELECT} WHERE status = 'pending' ORDER BY id ASC LIMIT 1"),
        [],
        print_job_from_row,
    ) {
        Ok(j) => j,
        Err(rusqlite::Error::QueryReturnedNoRows) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let now = now_utc_iso();
    tx.execute(
        "UPDATE print_jobs SET status = 'submitted', attempts = attempts + 1, updated_at = ?1 WHERE id = ?2",
        params![now, job.id],
    )?;
    tx.commit()?;
    let mut claimed = job;
    claimed.status = "submitted".to_string();
    claimed.attempts += 1;
    Ok(Some(claimed))
}

pub fn mark_print_job_printed(conn: &Connection, job_id: i64, spool_job_id: Option<u32>) -> DbResult<()> {
    conn.execute(
        "UPDATE print_jobs SET status = 'printed', spool_job_id = COALESCE(?1, spool_job_id), last_error = NULL, updated_at = ?2 WHERE id = ?3",
        params![spool_job_id.map(i64::from), now_utc_iso(), job_id],
    )?;
    Ok(())
}

pub fn mark_print_job_failed(conn: &Connection, job_id: i64, err: &str) -> DbResult<()> {
    conn.execute(
        "UPDATE print_jobs SET status = 'failed', last_error = ?1, updated_at = ?2 WHERE id = ?3",
        params![err, now_utc_iso(), job_id],
    )?;
    Ok(())
}

/// Mark a receipt's print job printed after a manual reprint succeeds.
pub fn mark_receipt_printed_manually(conn: &Connection, receipt_no: i64, spool_job_id: Option<u32>) -> DbResult<()> {
    conn.execute(
        "UPDATE print_jobs SET status = 'printed', spool_job_id = COALESCE(?1, spool_job_id), last_error = NULL, updated_at = ?2 WHERE receipt_no = ?3",
        params![spool_job_id.map(i64::from), now_utc_iso(), receipt_no],
    )?;
    Ok(())
}

/// Claim the oldest pending drawer kick by transitioning it to `unknown` BEFORE kicking,
/// so a crash during the physical kick never replays it automatically.
pub fn claim_next_drawer_job(conn: &mut Connection) -> DbResult<Option<PrintJob>> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let job = match tx.query_row(
        &format!("{PRINT_JOB_SELECT} WHERE drawer_status = 'pending' ORDER BY id ASC LIMIT 1"),
        [],
        print_job_from_row,
    ) {
        Ok(j) => j,
        Err(rusqlite::Error::QueryReturnedNoRows) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    tx.execute(
        "UPDATE print_jobs SET drawer_status = 'unknown', updated_at = ?1 WHERE id = ?2",
        params![now_utc_iso(), job.id],
    )?;
    tx.commit()?;
    Ok(Some(job))
}

pub fn mark_drawer_job_done(conn: &Connection, job_id: i64) -> DbResult<()> {
    conn.execute(
        "UPDATE print_jobs SET drawer_status = 'done', drawer_error = NULL, updated_at = ?1 WHERE id = ?2",
        params![now_utc_iso(), job_id],
    )?;
    Ok(())
}

pub fn mark_drawer_job_failed(conn: &Connection, job_id: i64, err: &str) -> DbResult<()> {
    conn.execute(
        "UPDATE print_jobs SET drawer_status = 'failed', drawer_error = ?1, updated_at = ?2 WHERE id = ?3",
        params![err, now_utc_iso(), job_id],
    )?;
    Ok(())
}

/// Dismiss a failed/unknown drawer alert once the cashier acknowledges it.
pub fn acknowledge_drawer_alert(conn: &Connection, receipt_no: i64) -> DbResult<()> {
    conn.execute(
        "UPDATE print_jobs SET drawer_status = 'done', drawer_error = NULL, updated_at = ?1 WHERE receipt_no = ?2 AND drawer_status IN ('failed','unknown')",
        params![now_utc_iso(), receipt_no],
    )?;
    Ok(())
}

/// Round to whole koruna, half up, for a non-negative haléř amount.
fn round_to_koruna_hale(hale: i64) -> i64 {
    (((i128::from(hale) + 50) / 100) * 100) as i64
}

/// Selection of what to refund on an original receipt: either everything remaining
/// (`All`) or explicit per-line positive haléř amounts (`Parts`).
#[derive(Debug, Clone)]
pub enum RefundSelection {
    All,
    Parts(Vec<RefundPartInput>),
}

#[derive(Debug, Clone, Copy)]
pub struct RefundPartInput {
    pub item_id: i64,
    pub amount_hale: i64,
}

#[derive(Debug, Clone)]
pub struct RefundQuote {
    pub original: Sale,
    pub items: Vec<SaleItemInput>,
    pub vat: VatSummary,
    pub total_hale: i64,
    pub received_hale: i64,
}

struct OrigLineLedger {
    item_id: i64,
    position: i64,
    label: String,
    vat_rate: u8,
    qty: i64,
    orig_gross: i64,
    orig_dph: i64,
    orig_fee: i64,
    prior_gross: i64,
    prior_dph: i64,
    prior_fee: i64,
    is_addon: bool,
}

fn load_orig_line_ledgers(conn: &Connection, receipt_no: i64) -> DbResult<Vec<OrigLineLedger>> {
    let mut stmt = conn.prepare(
        r#"SELECT i.id, i.position, i.label, i.vat_rate, i.qty, i.line_hale,
                  i.dph_hale, i.recycling_fee_hale,
                  COALESCE((SELECT -SUM(r.line_hale) FROM sale_items r WHERE r.orig_item_id = i.id), 0),
                  COALESCE((SELECT -SUM(r.recycling_fee_hale) FROM sale_items r WHERE r.orig_item_id = i.id), 0),
                  i.is_addon
           FROM sale_items i JOIN sales s ON s.id = i.sale_id
           WHERE s.receipt_no = ?1 ORDER BY i.id"#,
    )?;
    let mut refund_stmt = conn.prepare(
        "SELECT r.line_hale, r.vat_rate, r.dph_hale FROM sale_items r WHERE r.orig_item_id = ?1",
    )?;
    let base_rows = stmt
        .query_map(params![receipt_no], |r| {
            let rate_raw: i64 = r.get(3)?;
            let vat_rate = u8::try_from(rate_raw).unwrap_or(0);
            let orig_gross: i64 = r.get(5)?;
            let stored_dph: Option<i64> = r.get(6)?;
            let orig_dph = stored_dph.unwrap_or_else(|| crate::vat::split_vat_inclusive(orig_gross, vat_rate).1);
            Ok(OrigLineLedger {
                item_id: r.get(0)?,
                position: r.get(1)?,
                label: r.get(2)?,
                vat_rate,
                qty: r.get(4)?,
                orig_gross,
                orig_dph,
                orig_fee: r.get(7)?,
                prior_gross: r.get(8)?,
                prior_dph: 0,
                prior_fee: r.get(9)?,
                is_addon: r.get::<_, i64>(10)? != 0,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut ledgers = Vec::with_capacity(base_rows.len());
    for mut ledger in base_rows {
        // Compute missing prior refund VAT from each prior refund line (P2-13) so a
        // rollback/upgrade leaving NULL dph_hale does not over-refund VAT on the next half.
        let mut prior_dph = 0i64;
        let prior_rows = refund_stmt.query_map(params![ledger.item_id], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, Option<i64>>(2)?))
        })?;
        for row in prior_rows {
            let (line_hale, rate_raw, dph_opt) = row?;
            let r_dph = match dph_opt {
                Some(d) => -d,
                None => {
                    let rate = u8::try_from(rate_raw).unwrap_or(ledger.vat_rate);
                    crate::vat::split_vat_inclusive(-line_hale, rate).1
                }
            };
            prior_dph = prior_dph.saturating_add(r_dph);
        }
        ledger.prior_dph = prior_dph;
        ledgers.push(ledger);
    }
    Ok(ledgers)
}

fn allocate_one_refund_line(orig: &OrigLineLedger, requested_gross: i64) -> DbResult<SaleItemInput> {
    if orig.orig_gross < 0 {
        // Mixed-line sales can include negative credit lines (e.g. same-visit
        // exchange). A full Storno of that receipt reverses the credit line in
        // full by emitting its exact positive mirror so net refund & VAT match.
        if orig.orig_gross.unsigned_abs() > crate::vat::MAX_AMOUNT_HALE as u64 {
            return Err(DbError::Conflict(
                "Původní položka má neplatnou částku. Vrácení je zablokováno — vyřešte s účetní.".into(),
            ));
        }
        if requested_gross != orig.orig_gross {
            return Err(DbError::Invalid("zápornou položku lze stornovat jen při celém stornu účtenky".into()));
        }
        if orig.prior_gross != 0 || orig.prior_dph != 0 || orig.prior_fee != 0 {
            return Err(DbError::Conflict(
                "U této účtenky došlo v historii k nesouladu při vrácení. Vrácení je zablokováno — vyřešte s účetní.".into(),
            ));
        }
        let orig_zaklad = orig
            .orig_gross
            .checked_sub(orig.orig_dph)
            .ok_or_else(|| DbError::Invalid("interní chyba výpočtu DPH".into()))?;
        return Ok(SaleItemInput {
            position: orig.position,
            label: orig.label.clone(),
            vat_rate: orig.vat_rate,
            qty: orig.qty.max(1),
            line_hale: -orig.orig_gross,
            recycling_fee_hale: 0,
            discount_hale: 0,
            discount_label: String::new(),
            orig_item_id: Some(orig.item_id),
            zaklad_hale: Some(-orig_zaklad),
            dph_hale: Some(-orig.orig_dph),
            is_addon: orig.is_addon,
        });
    }
    if requested_gross <= 0 || requested_gross > crate::vat::MAX_AMOUNT_HALE {
        return Err(DbError::Invalid("neplatná částka k vrácení".into()));
    }
    if orig.orig_gross == 0 {
        return Err(DbError::Conflict(
            "Původní položka má neplatnou částku. Vrácení je zablokováno — vyřešte s účetní.".into(),
        ));
    }
    if orig.prior_gross < 0 || orig.prior_gross > orig.orig_gross {
        return Err(DbError::Conflict(
            "U této účtenky došlo v historii k přečerpání vrácené částky. Vrácení je zablokováno — vyřešte s účetní.".into(),
        ));
    }
    let cum_gross = orig
        .prior_gross
        .checked_add(requested_gross)
        .ok_or_else(|| DbError::Invalid("částka k vrácení přesahuje povolený limit".into()))?;
    if cum_gross > orig.orig_gross {
        return Err(DbError::Invalid(format!(
            "u položky „{}“ nelze vrátit tolik",
            orig.label
        )));
    }
    if orig.prior_dph < 0 || orig.prior_dph > orig.orig_dph {
        return Err(DbError::Conflict(
            "U této účtenky došlo v historii k nesouladu DPH při vrácení. Vrácení je zablokováno — vyřešte s účetní.".into(),
        ));
    }
    let cum_dph = if cum_gross == orig.orig_gross {
        orig.orig_dph
    } else {
        crate::vat::split_vat_inclusive(cum_gross, orig.vat_rate)
            .1
            .min(orig.orig_dph)
    };
    let delta_dph = cum_dph.checked_sub(orig.prior_dph).ok_or_else(|| {
        DbError::Conflict(
            "U této účtenky došlo v historii k nesouladu DPH při vrácení. Vrácení je zablokováno — vyřešte s účetní.".into(),
        )
    })?;
    if delta_dph < 0 || delta_dph > requested_gross {
        return Err(DbError::Conflict(
            "U této účtenky došlo v historii k nesouladu DPH při vrácení. Vrácení je zablokováno — vyřešte s účetní.".into(),
        ));
    }
    let delta_zaklad = requested_gross
        .checked_sub(delta_dph)
        .ok_or_else(|| DbError::Invalid("interní chyba výpočtu DPH".into()))?;

    let orig_fee = orig.orig_fee.max(0);
    if orig.prior_fee < 0 || orig.prior_fee > orig_fee {
        return Err(DbError::Conflict(
            "U této účtenky došlo v historii k nesouladu recyklačního příspěvku při vrácení. Vrácení je zablokováno — vyřešte s účetní.".into(),
        ));
    }
    let cum_fee = if orig_fee == 0 {
        0
    } else if cum_gross == orig.orig_gross {
        orig_fee
    } else {
        let num = i128::from(orig_fee) * i128::from(cum_gross) + i128::from(orig.orig_gross) / 2;
        ((num / i128::from(orig.orig_gross)) as i64).clamp(0, orig_fee)
    };
    let delta_fee = cum_fee.checked_sub(orig.prior_fee).ok_or_else(|| {
        DbError::Conflict(
            "U této účtenky došlo v historii k nesouladu recyklačního příspěvku při vrácení. Vrácení je zablokováno — vyřešte s účetní.".into(),
        )
    })?;
    if delta_fee < 0 || delta_fee > orig_fee {
        return Err(DbError::Conflict(
            "U této účtenky došlo v historii k nesouladu recyklačního příspěvku při vrácení. Vrácení je zablokováno — vyřešte s účetní.".into(),
        ));
    }

    Ok(SaleItemInput {
        position: orig.position,
        label: if requested_gross < orig.orig_gross {
            format!("{} (část)", orig.label)
        } else {
            orig.label.clone()
        },
        vat_rate: orig.vat_rate,
        qty: if requested_gross >= orig.orig_gross {
            orig.qty.max(1)
        } else {
            1
        },
        line_hale: -requested_gross,
        recycling_fee_hale: -delta_fee,
        discount_hale: 0,
        discount_label: String::new(),
        orig_item_id: Some(orig.item_id),
        zaklad_hale: Some(-delta_zaklad),
        dph_hale: Some(-delta_dph),
        is_addon: orig.is_addon,
    })
}

/// Compute the exact refund quote (cumulative per-line VAT & recycling fee deltas
/// plus cumulative cash payout) shared identically between preview and commit.
pub fn quote_refund(
    conn: &Connection,
    receipt_no: i64,
    selection: &RefundSelection,
    fallback_rates: &VatRates,
) -> DbResult<RefundQuote> {
    let orig = get_sale(conn, receipt_no)?
        .ok_or_else(|| DbError::Invalid("původní účtenka neexistuje".into()))?;
    if orig.is_storno {
        return Err(DbError::Conflict("nelze stornovat storno doklad".into()));
    }
    let ledgers = load_orig_line_ledgers(conn, receipt_no)?;
    let mut items = Vec::new();
    match selection {
        RefundSelection::All => {
            for l in &ledgers {
                let rem = l.orig_gross.checked_sub(l.prior_gross).ok_or_else(|| {
                    DbError::Conflict(
                        "U této účtenky došlo v historii k přečerpání vrácené částky.".into(),
                    )
                })?;
                if rem != 0 {
                    items.push(allocate_one_refund_line(l, rem)?);
                }
            }
            if items.is_empty() {
                return Err(DbError::Conflict("tato účtenka již byla stornována".into()));
            }
        }
        RefundSelection::Parts(parts) => {
            if parts.is_empty() {
                return Err(DbError::Invalid("vyberte, co se vrací".into()));
            }
            let mut seen = std::collections::HashSet::with_capacity(parts.len());
            for p in parts {
                if !seen.insert(p.item_id) {
                    return Err(DbError::Invalid("položka je ve vrácení uvedena vícekrát".into()));
                }
                let Some(orig_line) = ledgers.iter().find(|l| l.item_id == p.item_id) else {
                    return Err(DbError::Invalid("neplatná položka ke stornu".into()));
                };
                items.push(allocate_one_refund_line(orig_line, p.amount_hale)?);
            }
        }
    }

    let mut total_hale: i64 = 0;
    for it in &items {
        total_hale = total_hale
            .checked_add(it.line_hale)
            .ok_or_else(|| DbError::Invalid("částka přesahuje povolený limit".into()))?;
    }
    let refunded: i64 = conn.query_row(
        "SELECT COALESCE(SUM(total_hale), 0) FROM sales WHERE storno_of = ?1",
        params![receipt_no],
        |r| r.get(0),
    )?;
    let rest = orig
        .total_hale
        .checked_add(refunded)
        .ok_or_else(|| DbError::Invalid("interní chyba součtu účtenky".into()))?;
    if rest <= 0 {
        return Err(DbError::Conflict("tato účtenka již byla stornována".into()));
    }
    if total_hale >= 0 || rest.checked_add(total_hale).map_or(true, |v| v < 0) {
        return Err(DbError::Invalid("nelze vrátit víc, než zákazník zaplatil".into()));
    }

    let orig_rates = orig.rates_used(fallback_rates);
    let splits: Vec<(i64, i64, i64, u8)> = items
        .iter()
        .map(|it| {
            let (z, d) = match (it.zaklad_hale, it.dph_hale) {
                (Some(z), Some(d)) => (z, d),
                _ => crate::vat::split_vat_inclusive(it.line_hale, it.vat_rate),
            };
            (it.line_hale, z, d, it.vat_rate)
        })
        .collect();
    let vat = VatSummary::from_line_splits(&splits, &orig_rates).map_err(DbError::Invalid)?;
    if !vat.is_consistent() {
        return Err(DbError::Invalid("interní chyba výpočtu DPH".into()));
    }
    let received_hale = refund_received_hale(conn, &orig, total_hale)?;
    Ok(RefundQuote {
        original: orig,
        items,
        vat,
        total_hale,
        received_hale,
    })
}

/// Cash that a refund of `exact_hale` (signed, negative) moves, signed: the
/// drawer movement and the `received_hale` of the refund row.
///
/// Card and QR refunds are exact. A cash refund brings the cumulative cash
/// returned to `min(round(refunded so far incl. this one), cash collected)`, so
/// any split of a receipt returns the same total as one refund, never more than
/// the customer paid, and the last refund always ends at the collected amount.
///
/// Earlier cash refunds that already paid out more than that rule allows (legacy
/// partial refunds before v17, each rounded on its own) are refused: the record
/// is kept as it is and a manager has to reconcile it.
pub fn refund_received_hale(conn: &Connection, orig: &Sale, exact_hale: i64) -> DbResult<i64> {
    if exact_hale >= 0 {
        return Err(DbError::Invalid("vrácení musí být záporné".into()));
    }
    if orig.payment_method != "cash" {
        return Ok(exact_hale);
    }
    let (refunded_exact, refunded_cash): (i64, i64) = conn.query_row(
        &format!(
            "SELECT COALESCE(SUM(total_hale), 0), COALESCE(SUM({RECEIVED_SQL}), 0) \
             FROM sales WHERE storno_of = ?1"
        ),
        params![orig.receipt_no],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    cash_for_next_refund(orig.received_hale(), -refunded_exact, -refunded_cash, -exact_hale)
        .map(|paid| -paid)
        .ok_or_else(|| {
            DbError::Invalid(
                "Hotovost u této účtenky už byla vrácena víc, než odpovídá platbě. \
                 Vrácení v hotovosti je zablokováno. Zavolejte vedoucího k vyrovnání pokladny."
                    .into(),
            )
        })
}

/// Cash (positive haléře) returned by the next refund of `new_exact`, given what
/// the receipt already refunded. `None` when earlier refunds already paid out more
/// cash than this rule allows.
fn cash_for_next_refund(collected: i64, prev_exact: i64, prev_cash: i64, new_exact: i64) -> Option<i64> {
    let collected = collected.max(0);
    if prev_cash > round_to_koruna_hale(prev_exact).min(collected) {
        return None;
    }
    let next_exact = prev_exact.checked_add(new_exact)?;
    let target = round_to_koruna_hale(next_exact).min(collected);
    Some((target - prev_cash).max(0).min(collected - prev_cash))
}

/// Look up an existing committed operation by `checkout_id`, returning the sale,
/// its stored canonical request fingerprint (if recorded), and its print job (if any).
pub fn lookup_checkout_operation(
    conn: &Connection,
    checkout_id: &str,
) -> DbResult<Option<(Sale, Option<String>, Option<PrintJob>)>> {
    let Some(cid) = normalize_checkout_id(Some(checkout_id))? else {
        return Ok(None);
    };
    let row: Option<(i64, Option<String>)> = match conn.query_row(
        "SELECT receipt_no, request_fingerprint FROM sales WHERE checkout_id = ?1",
        params![cid],
        |r| Ok((r.get(0)?, r.get(1)?)),
    ) {
        Ok(v) => Some(v),
        Err(rusqlite::Error::QueryReturnedNoRows) => None,
        Err(e) => return Err(e.into()),
    };
    let Some((no, fp)) = row else {
        return Ok(None);
    };
    let Some(sale) = get_sale(conn, no)? else {
        return Err(DbError::Invalid("uložená účtenka nebyla nalezena".into()));
    };
    let job = get_print_job_by_sale_id(conn, sale.id)?;
    Ok(Some((sale, fp, job)))
}

/// Idempotent sale commit that stamps the original registered EET identity
/// (`eic`, `evidencni_jednotka`, `pokladni_zarizeni`) directly on the queued
/// `eet_outbox` row inside the same SQLite transaction.
pub fn commit_sale_idempotent_with_identity(
    conn: &mut Connection,
    input: &SaleInput,
    rates: &VatRates,
    eet_identity: Option<&EetIdentity>,
) -> DbResult<(Sale, bool)> {
    let (sale, dup, _) =
        commit_sale_with_print_job(conn, input, rates, eet_identity, PrintJobSpec::default())?;
    Ok((sale, dup))
}

/// Full transactional commit: books the sale/storno, per-line VAT & fee allocations,
/// EET outbox row, and persistent print/drawer job in ONE `IMMEDIATE` transaction.
/// When `input.checkout_id` already exists:
/// - exact fingerprint match returns `(existing_sale, true, existing_print_job)`
/// - mismatched fingerprint returns `DbError::Conflict`
pub fn commit_sale_with_print_job(
    conn: &mut Connection,
    input: &SaleInput,
    rates: &VatRates,
    eet_identity: Option<&EetIdentity>,
    print_spec: PrintJobSpec,
) -> DbResult<(Sale, bool, Option<PrintJob>)> {
    if input.items.is_empty() {
        return Err(DbError::Invalid("prázdný nákup".into()));
    }
    if !["cash", "card", "qr"].contains(&input.payment_method.as_str()) {
        return Err(DbError::Invalid("neplatný způsob platby".into()));
    }
    let checkout_id = normalize_checkout_id(input.checkout_id.as_deref())?;

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

    if let Some(ref cid) = checkout_id {
        let existing: Option<(i64, Option<String>)> = match tx.query_row(
            "SELECT receipt_no, request_fingerprint FROM sales WHERE checkout_id = ?1",
            params![cid],
            |r| Ok((r.get(0)?, r.get(1)?)),
        ) {
            Ok(v) => Some(v),
            Err(rusqlite::Error::QueryReturnedNoRows) => None,
            Err(e) => return Err(e.into()),
        };
        if let Some((no, stored_fp)) = existing {
            if let (Some(ref stored), Some(ref incoming)) = (&stored_fp, &input.request_fingerprint) {
                if stored != incoming {
                    return Err(DbError::Conflict(
                        "Toto ID operace už patří jinému nákupu nebo vrácení. Zkontrolujte poslední účtenku a zkuste operaci znovu.".into(),
                    ));
                }
            }
            drop(tx);
            if let Some(sale) = get_sale(conn, no)? {
                let job = get_print_job_by_sale_id(conn, sale.id)?;
                return Ok((sale, true, job));
            }
            return Err(DbError::Invalid("uložená účtenka nebyla nalezena".into()));
        }
    }

    // Checked sum of incoming item amounts.
    let mut items_total: i64 = 0;
    for item in &input.items {
        items_total = items_total
            .checked_add(item.line_hale)
            .ok_or_else(|| DbError::Invalid("částka přesahuje povolený limit".into()))?;
    }

    // Refund guards & cumulative per-line allocation: the original must exist,
    // must not itself be a storno, and cumulative gross/VAT/recycling-fee deltas
    // must stay within bounds without ever reversing VAT sign.
    let mut original: Option<Sale> = None;
    let committed_items: Vec<SaleItemInput>;
    let vat: VatSummary;
    if input.is_storno && input.unlinked_return {
        if input.storno_of.is_some() {
            return Err(DbError::Invalid("vrácení bez účtenky nesmí odkazovat na původní účtenku".into()));
        }
        if !matches!(input.payment_method.as_str(), "cash" | "card") {
            return Err(DbError::Invalid("vrácení bez účtenky lze vyplatit jen hotově nebo na kartu".into()));
        }
        let filled = |v: &Option<String>| v.as_deref().is_some_and(|s| !s.trim().is_empty());
        if filled(&input.buyer_ico)
            || filled(&input.buyer_dic)
            || filled(&input.buyer_name)
            || filled(&input.buyer_address)
        {
            return Err(DbError::Invalid(
                "vrácení pro firmu vyžaduje Storno původní účtenky".into(),
            ));
        }
        let mut items_with_vat = Vec::with_capacity(input.items.len());
        let mut splits = Vec::with_capacity(input.items.len());
        let mut neg_abs_total: i64 = 0;
        for item in &input.items {
            if item.orig_item_id.is_some() {
                return Err(DbError::Invalid("vrácení bez účtenky nesmí odkazovat na položku účtenky".into()));
            }
            if item.line_hale == 0 || item.line_hale.unsigned_abs() > crate::vat::MAX_AMOUNT_HALE as u64 {
                return Err(DbError::Invalid("neplatná částka položky".into()));
            }
            if item.line_hale < 0 {
                if item.is_addon || item.discount_hale != 0 || item.recycling_fee_hale != 0 {
                    return Err(DbError::Invalid("neplatná položka vrácení bez účtenky".into()));
                }
                let abs_hale = item
                    .line_hale
                    .checked_neg()
                    .ok_or_else(|| DbError::Invalid("částka přesahuje povolený limit".into()))?;
                neg_abs_total = neg_abs_total
                    .checked_add(abs_hale)
                    .ok_or_else(|| DbError::Invalid("částka přesahuje povolený limit".into()))?;
            }
            let (z, d) = crate::vat::split_vat_inclusive(item.line_hale, item.vat_rate);
            let mut cloned = item.clone();
            cloned.zaklad_hale = Some(z);
            cloned.dph_hale = Some(d);
            splits.push((item.line_hale, z, d, item.vat_rate));
            items_with_vat.push(cloned);
        }
        if neg_abs_total > FULL_DOCUMENT_LIMIT_HALE {
            return Err(DbError::Invalid(
                "Vrácení bez účtenky jde jen do 10 000 Kč. Nad 10 000 Kč použijte Storno účtenky.".into(),
            ));
        }
        if items_total >= 0 || items_total.unsigned_abs() > FULL_DOCUMENT_LIMIT_HALE as u64 {
            return Err(DbError::Invalid(
                "Vrácení bez účtenky jde jen do 10 000 Kč. Nad 10 000 Kč použijte Storno účtenky.".into(),
            ));
        }
        vat = VatSummary::from_line_splits(&splits, rates).map_err(DbError::Invalid)?;
        committed_items = items_with_vat;
    } else if input.is_storno {
        let orig_no = input
            .storno_of
            .ok_or_else(|| DbError::Invalid("chybí číslo stornované účtenky".into()))?;
        let orig = get_sale(&tx, orig_no)?
            .ok_or_else(|| DbError::Invalid("původní účtenka neexistuje".into()))?;
        if orig.is_storno {
            return Err(DbError::Invalid("nelze stornovat storno doklad".into()));
        }
        let refunded: i64 = tx.query_row(
            "SELECT COALESCE(SUM(total_hale), 0) FROM sales WHERE storno_of = ?1",
            params![orig_no],
            |r| r.get(0),
        )?;
        let rest = orig
            .total_hale
            .checked_add(refunded)
            .ok_or_else(|| DbError::Invalid("interní chyba součtu účtenky".into()))?;
        if rest <= 0 {
            return Err(DbError::Invalid("tato účtenka již byla stornována".into()));
        }
        if items_total >= 0 || rest.checked_add(items_total).map_or(true, |v| v < 0) {
            return Err(DbError::Invalid("nelze vrátit víc, než zákazník zaplatil".into()));
        }

        let all_linked = input.items.iter().all(|i| i.orig_item_id.is_some());
        let any_linked = input.items.iter().any(|i| i.orig_item_id.is_some());
        if any_linked && !all_linked {
            return Err(DbError::Invalid("chybí vazba na původní položku účtenky".into()));
        }
        if all_linked {
            let ledgers = load_orig_line_ledgers(&tx, orig_no)?;
            let mut seen = std::collections::HashSet::with_capacity(input.items.len());
            let mut allocated = Vec::with_capacity(input.items.len());
            for item in &input.items {
                let id = item
                    .orig_item_id
                    .ok_or_else(|| DbError::Invalid("chybí vazba na původní položku účtenky".into()))?;
                if !seen.insert(id) {
                    return Err(DbError::Invalid("položka je ve vrácení uvedena vícekrát".into()));
                }
                let Some(orig_line) = ledgers.iter().find(|l| l.item_id == id) else {
                    return Err(DbError::Invalid("neplatná položka ke stornu".into()));
                };
                if item.line_hale == 0 {
                    return Err(DbError::Invalid("neplatná částka k vrácení".into()));
                }
                let requested_gross = item
                    .line_hale
                    .checked_neg()
                    .ok_or_else(|| DbError::Invalid("neplatná částka k vrácení".into()))?;
                let mut alloc = allocate_one_refund_line(orig_line, requested_gross)?;
                // Preserve caller's display label/qty if customized while keeping authoritative VAT/fee deltas.
                if !item.label.trim().is_empty() {
                    alloc.label = item.label.clone();
                }
                if item.qty > 0 {
                    alloc.qty = item.qty;
                }
                allocated.push(alloc);
            }
            let orig_rates = orig.rates_used(rates);
            let splits: Vec<(i64, i64, i64, u8)> = allocated
                .iter()
                .map(|i| {
                    let (z, d) = match (i.zaklad_hale, i.dph_hale) {
                        (Some(z), Some(d)) => (z, d),
                        _ => crate::vat::split_vat_inclusive(i.line_hale, i.vat_rate),
                    };
                    (i.line_hale, z, d, i.vat_rate)
                })
                .collect();
            vat = VatSummary::from_line_splits(&splits, &orig_rates).map_err(DbError::Invalid)?;
            committed_items = allocated;
        } else {
            // Unlinked legacy full-storno path (used only by synthetic tests without orig_item_id).
            if refunded != 0 || rest.checked_add(items_total) != Some(0) {
                return Err(DbError::Invalid("částečné vrácení vyžaduje výběr původních položek".into()));
            }
            let orig_rates = orig.rates_used(rates);
            let mut items_with_vat = Vec::with_capacity(input.items.len());
            for item in &input.items {
                let (z, d) = crate::vat::split_vat_inclusive(item.line_hale, item.vat_rate);
                let mut cloned = item.clone();
                cloned.zaklad_hale = Some(z);
                cloned.dph_hale = Some(d);
                items_with_vat.push(cloned);
            }
            let lines: Vec<(i64, u8)> = items_with_vat.iter().map(|i| (i.line_hale, i.vat_rate)).collect();
            let computed = VatSummary::from_lines(&lines, &orig_rates).map_err(DbError::Invalid)?;
            vat = if computed == orig.vat.negated() { computed } else { orig.vat.negated() };
            committed_items = items_with_vat;
        }
        original = Some(orig);
    } else {
        let mut items_with_vat = Vec::with_capacity(input.items.len());
        let mut splits = Vec::with_capacity(input.items.len());
        let mut neg_abs_total: i64 = 0;
        for item in &input.items {
            if item.line_hale == 0 || item.line_hale.unsigned_abs() > crate::vat::MAX_AMOUNT_HALE as u64 {
                return Err(DbError::Invalid("částka musí být nenulová".into()));
            }
            if item.line_hale < 0 {
                if item.is_addon || item.discount_hale != 0 || item.recycling_fee_hale != 0 {
                    return Err(DbError::Invalid("neplatná záporná položka".into()));
                }
                let abs_hale = item
                    .line_hale
                    .checked_neg()
                    .ok_or_else(|| DbError::Invalid("částka přesahuje povolený limit".into()))?;
                neg_abs_total = neg_abs_total
                    .checked_add(abs_hale)
                    .ok_or_else(|| DbError::Invalid("částka přesahuje povolený limit".into()))?;
            }
            let (z, d) = crate::vat::split_vat_inclusive(item.line_hale, item.vat_rate);
            let mut cloned = item.clone();
            cloned.zaklad_hale = Some(z);
            cloned.dph_hale = Some(d);
            splits.push((item.line_hale, z, d, item.vat_rate));
            items_with_vat.push(cloned);
        }
        if neg_abs_total > FULL_DOCUMENT_LIMIT_HALE {
            return Err(DbError::Invalid(
                "Vrácení bez účtenky jde jen do 10 000 Kč. Nad 10 000 Kč použijte Storno účtenky.".into(),
            ));
        }
        if neg_abs_total > 0 {
            let filled = |o: &Option<String>| o.as_deref().is_some_and(|s| !s.trim().is_empty());
            if filled(&input.buyer_ico)
                || filled(&input.buyer_dic)
                || filled(&input.buyer_name)
                || filled(&input.buyer_address)
            {
                return Err(DbError::Invalid(
                    "vrácení pro firmu vyžaduje Storno původní účtenky".into(),
                ));
            }
        }
        if items_total <= 0 || items_total > crate::vat::MAX_AMOUNT_HALE {
            return Err(DbError::Invalid("celková částka prodeje musí být kladná".into()));
        }
        vat = VatSummary::from_line_splits(&splits, rates).map_err(DbError::Invalid)?;
        committed_items = items_with_vat;
    }

    if !vat.is_consistent() {
        return Err(DbError::Invalid("interní chyba výpočtu DPH".into()));
    }
    let total = vat.celkem;
    let received = match &original {
        Some(orig) => refund_received_hale(&tx, orig, total)?,
        None => total
            .checked_add(crate::vat::cash_rounding_hale(total, &input.payment_method))
            .ok_or_else(|| DbError::Invalid("částka přesahuje povolený limit".into()))?,
    };

    // Validate reserved QR bank reference when present on a QR sale.
    let qr_vs = if !input.is_storno && input.payment_method == "qr" {
        if let Some(vs) = input.qr_vs {
            let reserved_amount: Option<i64> = match tx.query_row(
                "SELECT amount_hale FROM qr_reservations WHERE vs = ?1",
                params![vs],
                |r| r.get(0),
            ) {
                Ok(a) => Some(a),
                Err(rusqlite::Error::QueryReturnedNoRows) => None,
                Err(e) => return Err(e.into()),
            };
            let Some(res_amt) = reserved_amount else {
                return Err(DbError::Invalid("variabilní symbol QR platby není platně rezervován".into()));
            };
            if res_amt != total {
                return Err(DbError::Conflict(
                    "Částka nákupu se změnila oproti vygenerovanému QR kódu. Vygenerujte QR kód znovu.".into(),
                ));
            }
            let already_used: i64 = tx.query_row(
                "SELECT COUNT(*) FROM sales WHERE qr_vs = ?1",
                params![vs],
                |r| r.get(0),
            )?;
            if already_used > 0 {
                return Err(DbError::Conflict(
                    "Tento variabilní symbol QR platby už byl použit u jiné účtenky. Vygenerujte nový QR kód.".into(),
                ));
            }
            Some(vs)
        } else {
            None
        }
    } else {
        None
    };

    let receipt_no = next_receipt_no(&tx)?;
    let ts = now_rfc3339();

    // A refund keeps the rates of the receipt it returns, even if config changed since.
    let rate_pair = match &original {
        Some(orig) => orig.rate_pair,
        None => rate_pair_for_lines(&committed_items, rates),
    };
    let filled = |v: &Option<String>| v.as_deref().is_some_and(|s| !s.trim().is_empty());
    let full_document = filled(&input.buyer_name) && filled(&input.buyer_address);
    let kh = kh_section(total, &input.buyer_dic, full_document);

    tx.execute(
        r#"INSERT INTO sales
           (receipt_no, ts, payment_method, total_hale,
            zaklad21_hale, dph21_hale, zaklad12_hale, dph12_hale, osvobozeno0_hale,
            buyer_ico, buyer_dic, is_storno, kh_section, storno_of, checkout_id,
            buyer_name, buyer_address, storno_reason, cash_given_hale, is_qr, refund_account,
            received_hale, vat_basic_rate, vat_reduced_rate, request_fingerprint, qr_vs, seller_json)
           VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27)"#,
        params![
            receipt_no,
            ts,
            if input.payment_method == "cash" { "cash" } else { "card" },
            total,
            vat.zaklad_basic,
            vat.dph_basic,
            vat.zaklad_reduced,
            vat.dph_reduced,
            vat.osvobozeno,
            input.buyer_ico,
            input.buyer_dic,
            input.is_storno as i64,
            kh,
            input.storno_of,
            checkout_id,
            input.buyer_name,
            input.buyer_address,
            input.storno_reason,
            input.cash_given_hale,
            (input.payment_method == "qr") as i64,
            input.refund_account,
            received,
            rate_pair.basic.map(i64::from),
            rate_pair.reduced.map(i64::from),
            input.request_fingerprint,
            qr_vs,
            input.seller_json,
        ],
    )?;
    let sale_id = tx.last_insert_rowid();

    for item in &committed_items {
        let (z, d) = match (item.zaklad_hale, item.dph_hale) {
            (Some(z), Some(d)) => (z, d),
            _ => crate::vat::split_vat_inclusive(item.line_hale, item.vat_rate),
        };
        tx.execute(
            "INSERT INTO sale_items (sale_id, position, label, vat_rate, qty, line_hale, orig_item_id, recycling_fee_hale, discount_hale, discount_label, zaklad_hale, dph_hale, is_addon) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
            params![
                sale_id,
                item.position,
                item.label,
                item.vat_rate,
                item.qty,
                item.line_hale,
                item.orig_item_id,
                item.recycling_fee_hale,
                item.discount_hale.max(0),
                item.discount_label.trim(),
                z,
                d,
                if item.is_addon { 1i64 } else { 0i64 },
            ],
        )?;
    }

    // EET 2.0 outbox row — same transaction, so a sale can never exist unsent-unqueued.
    let (id_eic, id_jednotka, id_pokl): (Option<String>, Option<String>, Option<String>) =
        if let Some(id) = eet_identity {
            (
                (!id.eic.trim().is_empty()).then(|| id.eic.trim().to_string()),
                (!id.evidencni_jednotka.trim().is_empty())
                    .then(|| id.evidencni_jednotka.trim().to_string()),
                (!id.pokladni_zarizeni.trim().is_empty())
                    .then(|| id.pokladni_zarizeni.trim().to_string()),
            )
        } else {
            tx.query_row(
                "SELECT eic, evidencni_jednotka, pokladni_zarizeni FROM eet_config WHERE id = 1",
                [],
                |r| {
                    let a: String = r.get(0)?;
                    let b: String = r.get(1)?;
                    let c: String = r.get(2)?;
                    Ok((
                        (!a.trim().is_empty()).then_some(a),
                        (!b.trim().is_empty()).then_some(b),
                        (!c.trim().is_empty()).then_some(c),
                    ))
                },
            )
            .unwrap_or((None, None, None))
        };

    // Outbox row is immediately due for the background EET worker (checkout does not block on EET).
    let uuid = Uuid::new_v4().to_string();
    let created_at = now_utc_iso();
    tx.execute(
        r#"INSERT INTO eet_outbox
               (message_uuid, sale_id, status, attempts, next_retry_at, created_at,
                eic, evidencni_jednotka, pokladni_zarizeni)
           VALUES (?1, ?2, 'pending', 0, ?3, ?4, ?5, ?6, ?7)"#,
        params![
            uuid,
            sale_id,
            created_at,
            created_at,
            id_eic,
            id_jednotka,
            id_pokl
        ],
    )?;

    // Persistent print & drawer job committed in the same transaction as the sale.
    let print_job = if print_spec.should_print || print_spec.should_kick_drawer {
        let kind = if input.is_storno { "storno" } else { "receipt" };
        let status = if print_spec.should_print { "pending" } else { "skipped" };
        let drawer_status = if print_spec.should_kick_drawer { "pending" } else { "none" };
        tx.execute(
            r#"INSERT INTO print_jobs
                   (sale_id, receipt_no, kind, status, attempts, drawer_status, created_at, updated_at)
               VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6, ?6)"#,
            params![sale_id, receipt_no, kind, status, drawer_status, created_at],
        )?;
        let job_id = tx.last_insert_rowid();
        Some(PrintJob {
            id: job_id,
            sale_id,
            receipt_no,
            kind: kind.to_string(),
            status: status.to_string(),
            spool_job_id: None,
            attempts: 0,
            last_error: None,
            drawer_status: drawer_status.to_string(),
            drawer_error: None,
        })
    } else {
        None
    };

    tx.commit()?;

    Ok((
        Sale {
            orig_total_hale: original.as_ref().map(|o| o.total_hale),
            id: sale_id,
            receipt_no,
            ts,
            payment_method: input.payment_method.clone(),
            total_hale: total,
            vat,
            buyer_ico: input.buyer_ico.clone(),
            buyer_dic: input.buyer_dic.clone(),
            buyer_name: input.buyer_name.clone(),
            buyer_address: input.buyer_address.clone(),
            storno_reason: input.storno_reason.clone(),
            refund_account: input.refund_account.clone(),
            cash_given_hale: input.cash_given_hale,
            is_storno: input.is_storno,
            kh_section: kh,
            pok_code: None,
            storno_of: input.storno_of,
            items: committed_items,
            stored_received_hale: Some(received),
            rate_pair,
            qr_vs,
            seller_json: input.seller_json.clone(),
        },
        false,
        print_job,
    ))
}

#[cfg(test)]
pub fn get_sale_by_checkout_id(conn: &Connection, checkout_id: &str) -> DbResult<Option<Sale>> {
    let Some(cid) = normalize_checkout_id(Some(checkout_id))? else {
        return Ok(None);
    };
    let receipt_no: Option<i64> = match conn.query_row(
        "SELECT receipt_no FROM sales WHERE checkout_id = ?1",
        params![cid],
        |r| r.get(0),
    ) {
        Ok(no) => Some(no),
        Err(rusqlite::Error::QueryReturnedNoRows) => None,
        Err(e) => return Err(e.into()),
    };
    match receipt_no {
        Some(no) => get_sale(conn, no),
        None => Ok(None),
    }
}

/// `SELECT` of one `Sale` row. `sale_from_row` reads these columns by position.
fn sale_select() -> String {
    format!(
        r#"SELECT id, receipt_no, ts, {METHOD_SQL}, total_hale,
                  zaklad21_hale, dph21_hale, zaklad12_hale, dph12_hale, osvobozeno0_hale,
                  buyer_ico, buyer_dic, is_storno, kh_section, pok_code,
                  COALESCE(storno_of, storno_of_archived),
                  buyer_name, buyer_address, storno_reason, cash_given_hale,
                  (SELECT o.total_hale FROM sales o WHERE o.receipt_no = sales.storno_of),
                  refund_account, received_hale, vat_basic_rate, vat_reduced_rate, qr_vs, seller_json
           FROM sales"#
    )
}

fn sale_item_from_row(r: &rusqlite::Row) -> rusqlite::Result<SaleItemInput> {
    let rate_raw: i64 = r.get(2)?;
    Ok(SaleItemInput {
        position: r.get(0)?,
        label: r.get(1)?,
        vat_rate: u8::try_from(rate_raw).unwrap_or(0),
        qty: r.get(3)?,
        line_hale: r.get(4)?,
        orig_item_id: r.get(5)?,
        recycling_fee_hale: r.get(6)?,
        discount_hale: r.get(7)?,
        discount_label: r.get(8)?,
        zaklad_hale: r.get(9)?,
        dph_hale: r.get(10)?,
        is_addon: r.get::<_, i64>(11)? != 0,
    })
}

fn sale_from_row(row: &rusqlite::Row, items: Vec<SaleItemInput>) -> rusqlite::Result<Sale> {
    let vat = VatSummary {
        zaklad_basic: row.get(5)?,
        dph_basic: row.get(6)?,
        zaklad_reduced: row.get(7)?,
        dph_reduced: row.get(8)?,
        osvobozeno: row.get(9)?,
        celkem: row.get(4)?,
    };
    let stored_basic: Option<i64> = row.get(23)?;
    let stored_reduced: Option<i64> = row.get(24)?;
    let rate_pair = if stored_basic.is_none() && stored_reduced.is_none() {
        derive_rate_pair(&items, &vat)
    } else {
        RatePair {
            basic: stored_basic.and_then(|r| u8::try_from(r).ok()),
            reduced: stored_reduced.and_then(|r| u8::try_from(r).ok()),
        }
    };
    Ok(Sale {
        orig_total_hale: row.get(20)?,
        id: row.get(0)?,
        receipt_no: row.get(1)?,
        ts: row.get(2)?,
        payment_method: row.get(3)?,
        total_hale: row.get(4)?,
        vat,
        buyer_ico: row.get(10)?,
        buyer_dic: row.get(11)?,
        is_storno: row.get::<_, i64>(12)? == 1,
        kh_section: row.get(13)?,
        pok_code: row.get(14)?,
        storno_of: row.get(15)?,
        buyer_name: row.get(16)?,
        buyer_address: row.get(17)?,
        storno_reason: row.get(18)?,
        refund_account: row.get(21)?,
        cash_given_hale: row.get(19)?,
        items,
        stored_received_hale: row.get(22)?,
        rate_pair,
        qr_vs: row.get(25)?,
        seller_json: row.get(26)?,
    })
}

pub fn get_sale(conn: &Connection, receipt_no: i64) -> DbResult<Option<Sale>> {
    let mut stmt = conn.prepare(&format!("{} WHERE receipt_no = ?1", sale_select()))?;
    let mut rows = stmt.query(params![receipt_no])?;
    let Some(row) = rows.next()? else { return Ok(None) };
    let id: i64 = row.get(0)?;
    let mut istmt = conn.prepare(
        "SELECT position, label, vat_rate, qty, line_hale, orig_item_id, recycling_fee_hale, discount_hale, discount_label, zaklad_hale, dph_hale, is_addon FROM sale_items WHERE sale_id=?1 ORDER BY id",
    )?;
    let items = istmt
        .query_map(params![id], sale_item_from_row)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Some(sale_from_row(row, items)?))
}

/// Receipts of one Czech calendar month; `?1` is the month as "YYYY-MM".
const IN_MONTH: &str = "substr(ts,1,10) BETWEEN ?1 || '-01' AND ?1 || '-31'";

/// Every sale of one Czech calendar month ("YYYY-MM"), oldest receipt first, each
/// with its items. Two queries for the whole month, where `get_sale` per receipt
/// would cost two queries each.
pub fn sales_in_month(conn: &Connection, ym: &str) -> DbResult<Vec<Sale>> {
    let mut items: std::collections::HashMap<i64, Vec<SaleItemInput>> = std::collections::HashMap::new();
    {
        let mut stmt = conn.prepare(&format!(
            "SELECT position, label, vat_rate, qty, line_hale, orig_item_id, recycling_fee_hale, discount_hale, discount_label, zaklad_hale, dph_hale, is_addon, sale_id FROM sale_items \
             WHERE sale_id IN (SELECT id FROM sales WHERE {IN_MONTH}) ORDER BY sale_id, id"
        ))?;
        let mut rows = stmt.query(params![ym])?;
        while let Some(row) = rows.next()? {
            let sale_id: i64 = row.get(12)?;
            items.entry(sale_id).or_default().push(sale_item_from_row(row)?);
        }
    }
    let mut stmt = conn.prepare(&format!("{} WHERE {IN_MONTH} ORDER BY receipt_no", sale_select()))?;
    let mut rows = stmt.query(params![ym])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let id: i64 = row.get(0)?;
        out.push(sale_from_row(row, items.remove(&id).unwrap_or_default())?);
    }
    Ok(out)
}

/// Whether a seller snapshot (`sales.seller_json`) was a VAT-registered seller, i.e.
/// had a DIČ. `None` when the snapshot cannot be read.
pub fn seller_vat_registered(seller_json: &str) -> Option<bool> {
    #[derive(serde::Deserialize)]
    struct SellerDic {
        #[serde(default)]
        dic: String,
    }
    serde_json::from_str::<SellerDic>(seller_json)
        .ok()
        .map(|seller| !seller.dic.trim().is_empty())
}

/// The VAT status a receipt was booked with, from its own seller snapshot. A storno
/// follows the receipt it reverses, so a refund is never split from the VAT of its
/// original sale. `None` when no snapshot is known (receipts before schema v25).
pub fn booked_vat_registered(
    conn: &Connection,
    seller_json: Option<&str>,
    storno_of: Option<i64>,
) -> DbResult<Option<bool>> {
    use rusqlite::OptionalExtension;
    if let Some(original) = storno_of {
        let original_json: Option<Option<String>> = conn
            .query_row(
                "SELECT seller_json FROM sales WHERE receipt_no = ?1",
                params![original],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(Some(json)) = original_json {
            if let Some(vat) = seller_vat_registered(&json) {
                return Ok(Some(vat));
            }
        }
    }
    Ok(seller_json.and_then(seller_vat_registered))
}

/// VAT status a reporting period was booked with. `Some(true)` when any receipt of
/// the months was booked by a VAT-registered seller, `Some(false)` when the receipts
/// have snapshots and none was. `None` when there is nothing to read (no receipts, or
/// only pre-v25 rows), and the caller falls back to the current setting.
pub fn period_vat_registered(conn: &Connection, months: &[(i32, u8)]) -> DbResult<Option<bool>> {
    let mut seen_unregistered = false;
    for &(year, month) in months {
        let ym = format!("{year:04}-{month:02}");
        let mut stmt = conn.prepare(&format!("SELECT seller_json, storno_of FROM sales WHERE {IN_MONTH}"))?;
        let rows = stmt.query_map(params![ym], |r| {
            Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<i64>>(1)?))
        })?;
        for row in rows {
            let (seller_json, storno_of) = row?;
            match booked_vat_registered(conn, seller_json.as_deref(), storno_of)? {
                Some(true) => return Ok(Some(true)),
                Some(false) => seen_unregistered = true,
                None => {}
            }
        }
    }
    Ok(seen_unregistered.then_some(false))
}

/// Seller snapshot of a reporting period: the `seller_json` of its latest booked sale
/// that has one (a storno only when there is no sale: it keeps the VAT status of the receipt it corrects), `None` when no receipt of the months has a snapshot.
pub fn period_seller_json(conn: &Connection, months: &[(i32, u8)]) -> DbResult<Option<String>> {
    use rusqlite::OptionalExtension;
    let mut latest = None;
    for &(year, month) in months {
        let ym = format!("{year:04}-{month:02}");
        let json = conn
            .query_row(
                &format!(
                    "SELECT seller_json FROM sales WHERE {IN_MONTH} AND seller_json IS NOT NULL \
                     ORDER BY is_storno, receipt_no DESC LIMIT 1"
                ),
                params![ym],
                |r| r.get::<_, String>(0),
            )
            .optional()?;
        latest = json.or(latest);
    }
    Ok(latest)
}

pub fn get_sale_by_id(conn: &Connection, id: i64) -> DbResult<Option<Sale>> {
    let mut stmt = conn.prepare(
        r#"SELECT receipt_no FROM sales WHERE id=?1"#,
    )?;
    let mut rows = stmt.query(params![id])?;
    let Some(row) = rows.next()? else { return Ok(None) };
    let receipt_no: i64 = row.get(0)?;
    drop(rows);
    drop(stmt);
    get_sale(conn, receipt_no)
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct VatRateBucket {
    pub rate: u8,
    pub zaklad_hale: i64,
    pub dph_hale: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct DailyReport {
    pub date: String,
    pub sale_count: i64,
    pub storno_count: i64,
    /// Subset of `storno_count`: anonymous walk-in returns without an original receipt (§ 42(4)(b) ZDPH).
    pub unlinked_return_count: i64,
    pub unlinked_return_hale: i64,
    pub first_receipt_no: Option<i64>,
    pub last_receipt_no: Option<i64>,
    pub cash_sales_hale: i64,
    pub cash_storno_hale: i64,
    pub cash_net_hale: i64,
    /// Sum of cash rounding to whole koruna; drawer = cash_net + cash_rounding.
    pub cash_rounding_hale: i64,
    pub card_sales_hale: i64,
    pub card_storno_hale: i64,
    pub card_net_hale: i64,
    /// QR payments (bank transfers), refunds included. Not part of the card sums,
    /// so those match the card terminal.
    pub qr_net_hale: i64,
    pub total_net_hale: i64,
    pub vat: VatSummary,
    /// VAT totals grouped by the exact rates stored on each sale (P2-4), sorted
    /// descending by rate so historical closures never show today's rate label.
    pub vat_by_rate: Vec<VatRateBucket>,
    pub eet_sent_count: i64,
    pub eet_pending_count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ReceiptSummary {
    pub receipt_no: i64,
    pub ts: String,
    pub payment_method: String,
    pub total_hale: i64,
    pub is_storno: bool,
    pub storno_of: Option<i64>,
    pub already_stornoed: bool,
    pub pok_code: Option<String>,
    pub eet_status: String,
    pub eet_outbox_id: Option<i64>,
    pub eet_reason: Option<String>,
    pub item_summary: String,
}

/// Validate a `"YYYY-MM-DD"` Czech calendar date string.
pub fn validate_ymd(ymd: &str) -> Result<(), String> {
    let bytes = ymd.as_bytes();
    if bytes.len() != 10 || bytes.get(4) != Some(&b'-') || bytes.get(7) != Some(&b'-') {
        return Err("datum musí být ve formátu RRRR-MM-DD".into());
    }
    let y: i32 = ymd.get(0..4).ok_or("neplatný rok")?.parse().map_err(|_| "neplatný rok".to_string())?;
    let m: u8 = ymd.get(5..7).ok_or("neplatný měsíc")?.parse().map_err(|_| "neplatný měsíc".to_string())?;
    let d: u8 = ymd.get(8..10).ok_or("neplatný den")?.parse().map_err(|_| "neplatný den".to_string())?;
    let month = time::Month::try_from(m).map_err(|_| "neplatný měsíc".to_string())?;
    time::Date::from_calendar_date(y, month, d).map_err(|_| "neplatné datum".to_string())?;
    Ok(())
}

/// Compute the Daily Closure / Z-Report ("Denní uzávěrka") for one Czech
/// calendar date (`"YYYY-MM-DD"`). Relies on `substr(ts, 1, 10)` being the
/// Prague local date (guaranteed by `format_prague_rfc3339`).
pub fn daily_report(conn: &Connection, ymd: &str) -> DbResult<DailyReport> {
    validate_ymd(ymd).map_err(DbError::Invalid)?;
    period_report(conn, 10, ymd)
}

/// Compute the Monthly Summary ("Měsíční uzávěrka") for one Czech calendar
/// month (`"YYYY-MM"`). Aggregates every sale and refund booked in that month.
pub fn monthly_report(conn: &Connection, ym: &str) -> DbResult<DailyReport> {
    let b = ym.as_bytes();
    let ok = b.len() == 7
        && b.get(4) == Some(&b'-')
        && b.get(..4).is_some_and(|s| s.iter().all(u8::is_ascii_digit))
        && b.get(5..).is_some_and(|s| s.iter().all(u8::is_ascii_digit))
        && ym
            .get(5..7)
            .and_then(|s| s.parse::<u32>().ok())
            .is_some_and(|m| (1..=12).contains(&m));
    if !ok {
        return Err(DbError::Invalid("měsíc musí být ve formátu RRRR-MM".into()));
    }
    period_report(conn, 7, ym)
}

fn period_report(conn: &Connection, prefix_len: usize, period: &str) -> DbResult<DailyReport> {
    let row = conn.query_row(
        &format!(r#"SELECT
            COALESCE(SUM(CASE WHEN is_storno = 0 THEN 1 ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN is_storno = 1 THEN 1 ELSE 0 END), 0),
            MIN(receipt_no),
            MAX(receipt_no),
            COALESCE(SUM(CASE WHEN payment_method = 'cash' AND is_storno = 0 THEN total_hale ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN payment_method = 'cash' AND is_storno = 1 THEN total_hale ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN payment_method = 'card' AND is_qr = 0 AND is_storno = 0 THEN total_hale ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN payment_method = 'card' AND is_qr = 0 AND is_storno = 1 THEN total_hale ELSE 0 END), 0),
            COALESCE(SUM(zaklad21_hale), 0),
            COALESCE(SUM(dph21_hale), 0),
            COALESCE(SUM(zaklad12_hale), 0),
            COALESCE(SUM(dph12_hale), 0),
            COALESCE(SUM(osvobozeno0_hale), 0),
            COALESCE(SUM(total_hale), 0),
            COALESCE(SUM(CASE WHEN pok_code IS NOT NULL AND pok_code != '' THEN 1 ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN pok_code IS NULL OR pok_code = '' THEN 1 ELSE 0 END), 0),
            COALESCE(SUM({CASH_ROUNDING_SQL}), 0),
            COALESCE(SUM(CASE WHEN is_qr = 1 THEN total_hale ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN is_storno = 1 AND storno_of IS NULL AND storno_of_archived IS NULL THEN 1 ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN is_storno = 1 AND storno_of IS NULL AND storno_of_archived IS NULL THEN total_hale ELSE 0 END), 0)
           FROM sales
           WHERE substr(ts, 1, {prefix_len}) = ?1"#),
        params![period],
        |r| {
            let cash_sales: i64 = r.get(4)?;
            let cash_storno: i64 = r.get(5)?;
            let card_sales: i64 = r.get(6)?;
            let card_storno: i64 = r.get(7)?;
            let total_net: i64 = r.get(13)?;
            Ok(DailyReport {
                date: period.to_string(),
                sale_count: r.get(0)?,
                storno_count: r.get(1)?,
                unlinked_return_count: r.get(18)?,
                unlinked_return_hale: r.get(19)?,
                first_receipt_no: r.get(2)?,
                last_receipt_no: r.get(3)?,
                cash_sales_hale: cash_sales,
                cash_storno_hale: cash_storno,
                cash_net_hale: cash_sales + cash_storno,
                cash_rounding_hale: r.get(16)?,
                card_sales_hale: card_sales,
                card_storno_hale: card_storno,
                card_net_hale: card_sales + card_storno,
                qr_net_hale: r.get(17)?,
                total_net_hale: total_net,
                vat: VatSummary {
                    zaklad_basic: r.get(8)?,
                    dph_basic: r.get(9)?,
                    zaklad_reduced: r.get(10)?,
                    dph_reduced: r.get(11)?,
                    osvobozeno: r.get(12)?,
                    celkem: total_net,
                },
                vat_by_rate: Vec::new(),
                eet_sent_count: r.get(14)?,
                eet_pending_count: r.get(15)?,
            })
        },
    )?;
    let mut by_rate: std::collections::BTreeMap<u8, (i64, i64)> = std::collections::BTreeMap::new();
    for (rate_col, z_col, d_col, default_rate) in [
        ("vat_basic_rate", "zaklad21_hale", "dph21_hale", 21i64),
        ("vat_reduced_rate", "zaklad12_hale", "dph12_hale", 12i64),
    ] {
        let mut stmt = conn.prepare(&format!(
            "SELECT COALESCE({rate_col}, {default_rate}), COALESCE(SUM({z_col}), 0), COALESCE(SUM({d_col}), 0) \
             FROM sales WHERE substr(ts, 1, {prefix_len}) = ?1 AND ({z_col} != 0 OR {d_col} != 0) \
             GROUP BY COALESCE({rate_col}, {default_rate})"
        ))?;
        let rows = stmt.query_map(params![period], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?))
        })?;
        for r in rows {
            let (rate_raw, z, d) = r?;
            if let Ok(rate) = u8::try_from(rate_raw) {
                let entry = by_rate.entry(rate).or_insert((0, 0));
                entry.0 = entry.0.saturating_add(z);
                entry.1 = entry.1.saturating_add(d);
            }
        }
    }
    let mut report = row;
    report.vat_by_rate = by_rate
        .into_iter()
        .rev()
        .filter(|(_, (z, d))| *z != 0 || *d != 0)
        .map(|(rate, (zaklad_hale, dph_hale))| VatRateBucket { rate, zaklad_hale, dph_hale })
        .collect();
    Ok(report)
}

/// Calendar days (newest first) that still have a receipt to give money back for.
pub fn refundable_days(conn: &Connection) -> DbResult<Vec<String>> {
    let mut stmt = conn.prepare(
        r#"SELECT DISTINCT substr(s.ts, 1, 10)
           FROM sales s
           WHERE s.is_storno = 0
             AND s.total_hale + COALESCE((SELECT SUM(s2.total_hale) FROM sales s2 WHERE s2.storno_of = s.receipt_no), 0) > 0
           ORDER BY 1 DESC"#,
    )?;
    let rows = stmt.query_map([], |r| r.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Recent receipts list (newest first), optionally filtered to one Prague
/// calendar date (`"YYYY-MM-DD"`). Includes `already_stornoed` so UIs disable
/// double-storno cleanly and `item_summary` for instant human recognition.
pub fn list_receipts(
    conn: &Connection,
    date_filter: Option<&str>,
    limit: usize,
) -> DbResult<Vec<ReceiptSummary>> {
    if let Some(d) = date_filter {
        validate_ymd(d).map_err(DbError::Invalid)?;
    }
    let lim = limit.clamp(1, 10_000) as i64;
    let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<ReceiptSummary> {
        let pok_code: Option<String> = r.get(7)?;
        let outbox_id: Option<i64> = r.get(9)?;
        let outbox_status: Option<String> = r.get(10)?;
        let outbox_error: Option<String> = r.get(11)?;
        let has_pok = pok_code.as_deref().is_some_and(|p| !p.trim().is_empty());
        let eet_status = if has_pok || outbox_status.as_deref() == Some("sent") {
            "sent"
        } else {
            match outbox_status.as_deref() {
                Some("failed") => "failed",
                Some("resolved") => "resolved",
                _ => "pending",
            }
        }
        .to_string();
        let eet_reason = match (eet_status.as_str(), outbox_status.as_deref()) {
            ("failed", _) => Some(crate::eet::worker::operator_reason(
                outbox_error.as_deref().unwrap_or(""),
            )),
            ("pending", Some("waiting_for_cert")) => Some(crate::eet::worker::operator_reason(
                "no certificate loaded",
            )),
            _ => None,
        };
        Ok(ReceiptSummary {
            receipt_no: r.get(0)?,
            ts: r.get(1)?,
            payment_method: r.get(2)?,
            total_hale: r.get(3)?,
            is_storno: r.get::<_, i64>(4)? != 0,
            storno_of: r.get(5)?,
            already_stornoed: r.get::<_, i64>(6)? != 0,
            pok_code,
            eet_status,
            eet_outbox_id: outbox_id,
            eet_reason,
            item_summary: r.get(8)?,
        })
    };
    if let Some(ymd) = date_filter {
        let mut stmt = conn.prepare(&format!(
            r#"SELECT s.receipt_no, s.ts, {METHOD_SQL}, s.total_hale, s.is_storno,
                      COALESCE(s.storno_of, s.storno_of_archived),
                      (s.is_storno = 0 AND s.total_hale + COALESCE((SELECT SUM(s2.total_hale) FROM sales s2 WHERE s2.storno_of = s.receipt_no), 0) <= 0),
                      s.pok_code,
                      COALESCE((SELECT GROUP_CONCAT(label, ', ') FROM sale_items WHERE sale_id = s.id), ''),
                      o.id, o.status, o.last_error
               FROM sales s
               LEFT JOIN eet_outbox o ON o.id = (SELECT o2.id FROM eet_outbox o2 WHERE o2.sale_id = s.id ORDER BY o2.id DESC LIMIT 1)
               WHERE substr(s.ts, 1, 10) = ?1
               ORDER BY s.receipt_no DESC
               LIMIT ?2"#,
        ))?;
        let rows = stmt.query_map(params![ymd, lim], map_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    } else {
        let mut stmt = conn.prepare(&format!(
            r#"SELECT s.receipt_no, s.ts, {METHOD_SQL}, s.total_hale, s.is_storno,
                      COALESCE(s.storno_of, s.storno_of_archived),
                      (s.is_storno = 0 AND s.total_hale + COALESCE((SELECT SUM(s2.total_hale) FROM sales s2 WHERE s2.storno_of = s.receipt_no), 0) <= 0),
                      s.pok_code,
                      COALESCE((SELECT GROUP_CONCAT(label, ', ') FROM sale_items WHERE sale_id = s.id), ''),
                      o.id, o.status, o.last_error
               FROM sales s
               LEFT JOIN eet_outbox o ON o.id = (SELECT o2.id FROM eet_outbox o2 WHERE o2.sale_id = s.id ORDER BY o2.id DESC LIMIT 1)
               ORDER BY s.receipt_no DESC
               LIMIT ?1"#,
        ))?;
        let rows = stmt.query_map(params![lim], map_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

/// Daily online backup via VACUUM INTO; keeps last 30 dated copies.
pub fn daily_backup(conn: &Connection, backup_dir: &Path, today: &str) -> DbResult<()> {
    std::fs::create_dir_all(backup_dir)?;
    let target = backup_dir.join(format!("pos_{today}.db"));
    if target.exists() {
        return Ok(());
    }
    let escaped = target.to_string_lossy().replace('\'', "''");
    conn.execute_batch(&format!("VACUUM INTO '{escaped}'"))?;
    prune_old_backups(backup_dir)?;
    Ok(())
}

/// Online backup via `VACUUM INTO` into a temporary file, integrity-verified
/// with `PRAGMA quick_check == "ok"`, then atomically promoted to
/// `pos_{tag}.db` (overwriting any earlier snapshot for the same tag so
/// intraday uptime refreshes stay up to date).
pub fn verified_backup_to(
    conn: &Connection,
    backup_dir: &Path,
    tag: &str,
) -> Result<std::path::PathBuf, String> {
    std::fs::create_dir_all(backup_dir).map_err(|e| e.to_string())?;
    let target = backup_dir.join(format!("pos_{tag}.db.zip"));
    let tmp = backup_dir.join(format!("pos_{tag}.db.tmp"));
    let _ = std::fs::remove_file(&tmp);
    let escaped = tmp.to_string_lossy().replace('\'', "''");
    conn.execute_batch(&format!("VACUUM INTO '{escaped}'"))
        .map_err(|e| format!("VACUUM INTO selhal: {e}"))?;

    let verify_res = (|| -> Result<(), String> {
        let verify_conn = Connection::open_with_flags(
            &tmp,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .map_err(|e| format!("otevření zálohy k ověření selhalo: {e}"))?;
        let qc: String = verify_conn
            .query_row("PRAGMA quick_check", [], |r| r.get(0))
            .map_err(|e| format!("PRAGMA quick_check na záloze selhal: {e}"))?;
        if qc != "ok" {
            return Err(format!("kontrola integrity zálohy selhala (quick_check={qc})"));
        }
        Ok(())
    })();
    if let Err(e) = verify_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }

    // P2-2: stream directly from disk to disk instead of loading the entire DB into RAM.
    let part = backup_dir.join(format!("pos_{tag}.db.part"));
    let written = crate::archive::zip_file(&format!("pos_{tag}.db"), &tmp, &part);
    let _ = std::fs::remove_file(&tmp);
    written
        .and_then(|_| std::fs::rename(&part, &target).map_err(|e| e.to_string()))
        .map_err(|e| {
            let _ = std::fs::remove_file(&part);
            format!("přesun ověřené zálohy selhal: {e}")
        })?;
    let _ = prune_old_backups(backup_dir);
    Ok(target)
}

fn backup_bucket_and_limit(name: &str) -> (&'static str, usize) {
    if name.starts_with("pos_production_") {
        ("production", 14)
    } else if name.starts_with("pos_playground_") {
        ("playground", 14)
    } else if name.starts_with("pos_pre_restore_") {
        ("pre_restore", 10)
    } else if name.starts_with("pos_pre_archive_") {
        ("pre_archive", 3)
    } else if name.starts_with("pos_pre_update_") {
        ("pre_update", 10)
    } else {
        ("other", 30)
    }
}

fn prune_old_backups(backup_dir: &Path) -> DbResult<()> {
    let mut buckets: std::collections::HashMap<&'static str, (usize, Vec<String>)> =
        std::collections::HashMap::new();
    for entry in std::fs::read_dir(backup_dir)?.filter_map(|e| e.ok()) {
        let name = entry.file_name().to_string_lossy().to_string();
        if !(name.starts_with("pos_") && (name.ends_with(".db") || name.ends_with(".db.zip"))) {
            continue;
        }
        let (bucket, limit) = backup_bucket_and_limit(&name);
        buckets.entry(bucket).or_insert_with(|| (limit, Vec::new())).1.push(name);
    }
    for (_, (limit, mut entries)) in buckets {
        entries.sort();
        while entries.len() > limit {
            let old = entries.remove(0);
            let _ = std::fs::remove_file(backup_dir.join(old));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::format_description::well_known::Rfc3339;

    fn utc(s: &str) -> OffsetDateTime {
        OffsetDateTime::parse(s, &Rfc3339).unwrap()
    }

    #[test]
    fn button_pictures_are_saved_kept_removed_and_checked() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate(&conn).unwrap();
        let rates = VatRates::default();
        seed_buttons(&conn, &rates, "P", 5000).unwrap();
        let mut b = list_all_buttons(&conn).unwrap()[0].clone();
        let pic = "data:image/jpeg;base64,AAAA".to_string();
        b.image = Some(pic.clone());
        bulk_update_buttons(&mut conn, &[b.clone()], &rates).unwrap();
        b.image = None; // a save that says nothing about the picture keeps it
        bulk_update_buttons(&mut conn, &[b.clone()], &rates).unwrap();
        assert_eq!(list_buttons(&conn).unwrap()[0].image.as_deref(), Some(pic.as_str()));
        b.image = Some("data:text/html;base64,AAAA".into());
        assert!(bulk_update_buttons(&mut conn, &[b.clone()], &rates).is_err());
        b.image = Some(String::new());
        bulk_update_buttons(&mut conn, &[b], &rates).unwrap();
        assert_eq!(list_buttons(&conn).unwrap()[0].image, None);
    }

    #[test]
    fn prague_offset_winter_and_summer() {
        assert_eq!(
            prague_offset(utc("2026-01-15T10:00:00Z")),
            time::UtcOffset::from_hms(1, 0, 0).unwrap()
        );
        assert_eq!(
            prague_offset(utc("2026-07-15T10:00:00Z")),
            time::UtcOffset::from_hms(2, 0, 0).unwrap()
        );
    }

    #[test]
    fn prague_offset_dst_boundaries() {
        // CEST starts last Sunday of March at 01:00 UTC (2026-03-29).
        assert_eq!(
            prague_offset(utc("2026-03-29T00:59:59Z")),
            time::UtcOffset::from_hms(1, 0, 0).unwrap()
        );
        assert_eq!(
            prague_offset(utc("2026-03-29T01:00:00Z")),
            time::UtcOffset::from_hms(2, 0, 0).unwrap()
        );
        // CEST ends last Sunday of October at 01:00 UTC (2026-10-25).
        assert_eq!(
            prague_offset(utc("2026-10-25T00:59:59Z")),
            time::UtcOffset::from_hms(2, 0, 0).unwrap()
        );
        assert_eq!(
            prague_offset(utc("2026-10-25T01:00:00Z")),
            time::UtcOffset::from_hms(1, 0, 0).unwrap()
        );
    }

    #[test]
    fn format_prague_rfc3339_gives_local_calendar_date() {
        assert_eq!(
            format_prague_rfc3339(utc("2026-01-15T10:00:00Z")),
            "2026-01-15T11:00:00+01:00"
        );
        assert_eq!(
            format_prague_rfc3339(utc("2026-07-15T10:00:00Z")),
            "2026-07-15T12:00:00+02:00"
        );
        // Late-evening UTC rolls over to the next Prague calendar date.
        let late = format_prague_rfc3339(utc("2026-07-15T22:30:00Z"));
        let date_part: String = late.chars().take(10).collect();
        assert_eq!(date_part, "2026-07-16");
        assert!(late.ends_with("+02:00"));
    }

    #[test]
    fn format_utc_iso_is_fixed_width() {
        assert_eq!(
            format_utc_iso(utc("2026-07-15T14:30:00+02:00")),
            "2026-07-15T12:30:00Z"
        );
        assert_eq!(now_utc_iso().len(), 20);
    }

    fn test_conn() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        migrate(&conn).unwrap();
        conn
    }

    fn sale_input(line_hale: i64) -> SaleInput {
        SaleInput {
            items: vec![SaleItemInput {
                position: 1,
                label: "Položka 01".into(),
                vat_rate: 21,
                qty: 1,
                line_hale,
                recycling_fee_hale: 0,
                orig_item_id: None,
                ..Default::default()
            }],
            payment_method: "cash".into(),
            buyer_ico: None,
            buyer_dic: None,
            buyer_name: None,
            buyer_address: None,
            storno_reason: None,
            refund_account: None,
            cash_given_hale: None,
            is_storno: false,
            storno_of: None,
            checkout_id: None,
            ..Default::default()
        }
    }

    #[test]
    fn commit_sale_rejects_empty_items() {
        let mut conn = test_conn();
        let rates = VatRates::default();
        let mut input = sale_input(12_100);
        input.items.clear();
        assert!(matches!(
            commit_sale(&mut conn, &input, &rates),
            Err(DbError::Invalid(_))
        ));
    }

    #[test]
    fn commit_sale_rejects_bad_payment_method() {
        let mut conn = test_conn();
        let rates = VatRates::default();
        let mut input = sale_input(12_100);
        input.payment_method = "voucher".into();
        assert!(matches!(
            commit_sale(&mut conn, &input, &rates),
            Err(DbError::Invalid(_))
        ));
    }

    #[test]
    fn storno_links_original_and_blocks_double_storno() {
        let mut conn = test_conn();
        let rates = VatRates::default();

        let s1 = commit_sale(&mut conn, &sale_input(121_000), &rates).unwrap();
        assert_eq!(s1.receipt_no, 1);
        assert_eq!(s1.storno_of, None);

        // Storno of sale #1 creates #2 linked via storno_of.
        let mut st = sale_input(-121_000);
        st.is_storno = true;
        st.storno_of = Some(1);
        let s2 = commit_sale(&mut conn, &st, &rates).unwrap();
        assert_eq!(s2.receipt_no, 2);
        assert_eq!(s2.storno_of, Some(1));
        assert!(s2.is_storno);
        assert_eq!(s2.total_hale, -121_000);

        // get_sale round-trips storno_of.
        let fetched = get_sale(&conn, 2).unwrap().expect("sale 2 exists");
        assert_eq!(fetched.storno_of, Some(1));
        let orig = get_sale(&conn, 1).unwrap().expect("sale 1 exists");
        assert_eq!(orig.storno_of, None);

        // Second storno of #1 is rejected.
        assert!(matches!(
            commit_sale(&mut conn, &st, &rates),
            Err(DbError::Invalid(_))
        ));

        // Storno of the storno #2 is rejected.
        let mut st2 = sale_input(-121_000);
        st2.is_storno = true;
        st2.storno_of = Some(2);
        assert!(matches!(
            commit_sale(&mut conn, &st2, &rates),
            Err(DbError::Invalid(_))
        ));

        // Storno of a nonexistent receipt is rejected.
        let mut st3 = sale_input(-121_000);
        st3.is_storno = true;
        st3.storno_of = Some(99);
        assert!(matches!(
            commit_sale(&mut conn, &st3, &rates),
            Err(DbError::Invalid(_))
        ));

        // Storno without storno_of is rejected.
        let mut st4 = sale_input(-121_000);
        st4.is_storno = true;
        assert!(matches!(
            commit_sale(&mut conn, &st4, &rates),
            Err(DbError::Invalid(_))
        ));

        // Nothing but the two valid sales was written.
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM sales", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 2);
    }

    #[test]
    fn kh_section_requires_amount_dic_and_full_document() {
        let dic = Some("CZ12345678".to_string());
        assert_eq!(kh_section(1_500_000, &dic, true), "A.4");
        assert_eq!(kh_section(-1_210_000, &dic, true), "A.4", "large refund");
        assert_eq!(kh_section(-121_000, &dic, true), "A.5", "small refund of a large sale");
        assert_eq!(kh_section(1_500_000, &dic, false), "A.5", "not a full document");
        assert_eq!(kh_section(1_500_000, &None, true), "A.5");
        assert_eq!(kh_section(1_500_000, &Some("   ".into()), true), "A.5");
        // Exactly 10 000,00 is not over the limit; 10 000,01 is (before rounding).
        assert_eq!(kh_section(1_000_000, &dic, true), "A.5");
        assert_eq!(kh_section(1_000_001, &dic, true), "A.4");
    }

    #[test]
    fn vat_rate_change_keeps_old_stornos_exact_and_moves_buttons() {
        let mut conn = test_conn();
        let old = VatRates::default(); // 21 / 12
        seed_buttons(&conn, &old, "Položka", 5000).unwrap();
        assert!(!apply_vat_rate_change(&conn, &old).unwrap()); // first start: only remembers
        let mut sale = sale_input(4_990);
        sale.items[0].vat_rate = 12;
        let s1 = commit_sale(&mut conn, &sale, &old).unwrap();

        let new = VatRates { basic: 21, reduced: 15, exempt: 0 };
        assert!(apply_vat_rate_change(&conn, &new).unwrap());
        assert!(!apply_vat_rate_change(&conn, &new).unwrap()); // second start: nothing to do
        let on_old: i64 = conn
            .query_row("SELECT COUNT(*) FROM buttons WHERE vat_rate = 12", [], |r| r.get(0))
            .unwrap();
        assert_eq!(on_old, 0);

        // The old sale can still be cancelled, with exactly the booked VAT.
        let mut st = sale.clone();
        st.items[0].line_hale = -4_990;
        st.is_storno = true;
        st.storno_of = Some(s1.receipt_no);
        let s2 = commit_sale(&mut conn, &st, &new).unwrap();
        assert_eq!(s2.vat, s1.vat.negated());
    }

    #[test]
    fn partial_refunds_add_up_and_never_exceed_the_receipt() {
        let mut conn = test_conn();
        let rates = VatRates::default();
        let mut firm = sale_input(1_512_500);
        firm.buyer_dic = Some("CZ87654321".into());
        firm.buyer_name = Some("ALFA STAVBY s.r.o.".into());
        firm.buyer_address = Some("Dlouhá 1, Praha".into());
        let orig = commit_sale(&mut conn, &firm, &rates).unwrap();
        assert_eq!(orig.kh_section, "A.4");
        let id = refundable_items(&conn, 1).unwrap()[0].item_id;
        let mut part = |hale: i64, rates: &VatRates| {
            let mut r = sale_input(hale);
            r.items[0].orig_item_id = Some(id);
            r.is_storno = true;
            r.storno_of = Some(1);
            commit_sale(&mut conn, &r, rates)
        };
        let r1 = part(-121_000, &rates).unwrap();
        assert_eq!((r1.vat.zaklad_basic, r1.vat.dph_basic), (-100_000, -21_000));
        assert_eq!(r1.kh_section, "A.5", "a refund is judged by its own amount");
        assert_eq!(r1.orig_total_hale, Some(1_512_500));
        assert!(part(-1_500_000, &rates).is_err(), "more than the rest");
        assert!(part(100, &rates).is_err(), "a refund must be negative");
        // A VAT change in between must not matter.
        let new_rates = VatRates { basic: 23, reduced: 12, exempt: 0 };
        let r2 = part(-33_333, &new_rates).unwrap();
        let r3 = part(-1_358_167, &new_rates).unwrap();
        let sum = r1.vat.minus(&r2.vat.negated()).minus(&r3.vat.negated());
        assert_eq!(sum, orig.vat.negated(), "refunds cancel the receipt to the haléř");
        assert!(part(-1, &rates).is_err(), "nothing left");
        assert!(list_receipts(&conn, None, 10).unwrap().iter().find(|r| r.receipt_no == 1).unwrap().already_stornoed);
    }

    #[test]
    fn received_amount_follows_the_official_eet_rounding_examples() {
        let mut conn = test_conn();
        let rates = VatRates::default();
        // EET_popis_polozek, item 12: 81,60 Kč paid in cash is reported as 82 Kč.
        let s = commit_sale(&mut conn, &sale_input(8_160), &rates).unwrap();
        assert_eq!(s.received_hale(), 8_200);
        // Paid by card it is reported exactly.
        let mut card = sale_input(8_160);
        card.payment_method = "card".into();
        let c = commit_sale(&mut conn, &card, &rates).unwrap();
        assert_eq!(c.received_hale(), 8_160);
    }

    fn cash_sale(conn: &mut Connection, hale: i64) -> Sale {
        commit_sale(conn, &sale_input(hale), &VatRates::default()).unwrap()
    }

    fn refund_input(conn: &Connection, orig: i64, exact_hale: i64, checkout: Option<&str>) -> SaleInput {
        let original = get_sale(conn, orig).unwrap().unwrap();
        let mut r = sale_input(exact_hale);
        r.payment_method = original.payment_method.clone();
        r.items[0].orig_item_id = Some(refundable_items(conn, orig).unwrap()[0].item_id);
        r.is_storno = true;
        r.storno_of = Some(orig);
        r.checkout_id = checkout.map(str::to_string);
        r
    }

    fn refund(conn: &mut Connection, orig: i64, exact_hale: i64) -> Sale {
        let input = refund_input(conn, orig, exact_hale, None);
        commit_sale(conn, &input, &VatRates::default()).unwrap()
    }

    /// Cash in the drawer from today's receipts: sales minus refunds, by Z-report.
    fn drawer_today(conn: &Connection) -> i64 {
        let rep = daily_report(conn, &prague_today_ymd()).unwrap();
        rep.cash_net_hale + rep.cash_rounding_hale
    }

    #[test]
    fn cash_refund_of_a_100_49_sale_returns_51_then_49() {
        let mut conn = test_conn();
        assert_eq!(cash_sale(&mut conn, 10_049).received_hale(), 10_000);
        assert_eq!(refund(&mut conn, 1, -5_050).received_hale(), -5_100);
        assert_eq!(refund(&mut conn, 1, -4_999).received_hale(), -4_900);
        assert_eq!(get_sale(&conn, 2).unwrap().unwrap().received_hale(), -5_100, "read back from the ledger");
        let rep = daily_report(&conn, &prague_today_ymd()).unwrap();
        assert_eq!((rep.cash_net_hale, rep.cash_rounding_hale), (0, 0));
        assert_eq!(drawer_today(&conn), 0);
    }

    #[test]
    fn reverse_order_refunds_return_50_and_50() {
        let mut conn = test_conn();
        cash_sale(&mut conn, 10_049);
        assert_eq!(refund(&mut conn, 1, -4_999).received_hale(), -5_000);
        assert_eq!(refund(&mut conn, 1, -5_050).received_hale(), -5_000);
        assert_eq!(drawer_today(&conn), 0);
    }

    #[test]
    fn single_full_refund_returns_exactly_what_was_collected() {
        let mut conn = test_conn();
        cash_sale(&mut conn, 10_049);
        assert_eq!(refund(&mut conn, 1, -10_049).received_hale(), -10_000);
        assert_eq!(drawer_today(&conn), 0);
    }

    #[test]
    fn original_that_rounds_up_pays_out_its_rounded_total() {
        let mut conn = test_conn();
        assert_eq!(cash_sale(&mut conn, 10_050).received_hale(), 10_100);
        assert_eq!(refund(&mut conn, 1, -5_025).received_hale(), -5_000);
        assert_eq!(refund(&mut conn, 1, -5_025).received_hale(), -5_100);
        assert_eq!(drawer_today(&conn), 0);
    }

    #[test]
    fn small_partial_refund_can_move_no_cash_and_the_rest_still_balances() {
        let mut conn = test_conn();
        cash_sale(&mut conn, 10_049);
        assert_eq!(refund(&mut conn, 1, -4_000).received_hale(), -4_000);
        let zero = refund(&mut conn, 1, -40);
        assert_eq!((zero.total_hale, zero.received_hale()), (-40, 0));
        assert_eq!(refund(&mut conn, 1, -6_009).received_hale(), -6_000);
        assert_eq!(drawer_today(&conn), 0);
    }

    #[test]
    fn every_split_of_a_cash_receipt_returns_exactly_what_was_collected() {
        for total in 1..=400i64 {
            let collected = round_to_koruna_hale(total);
            for first in 1..total {
                let rest = total - first;
                let a = cash_for_next_refund(collected, 0, 0, first).unwrap();
                let b = cash_for_next_refund(collected, first, a, rest).unwrap();
                assert_eq!(a + b, collected, "total {total}, first {first}");
                assert!((0..=collected).contains(&a), "total {total}, first {first}");
                let c = cash_for_next_refund(collected, 0, 0, rest).unwrap();
                let d = cash_for_next_refund(collected, rest, c, first).unwrap();
                assert_eq!(c + d, collected, "reverse: total {total}, first {first}");
            }
        }
    }

    #[test]
    fn three_way_splits_never_pay_more_than_was_collected() {
        for total in 3..=200i64 {
            let collected = round_to_koruna_hale(total);
            for a_hale in 1..total {
                for b_hale in 1..total - a_hale {
                    let c_hale = total - a_hale - b_hale;
                    let x = cash_for_next_refund(collected, 0, 0, a_hale).unwrap();
                    let y = cash_for_next_refund(collected, a_hale, x, b_hale).unwrap();
                    let z = cash_for_next_refund(collected, a_hale + b_hale, x + y, c_hale).unwrap();
                    assert_eq!(x + y + z, collected, "total {total} split {a_hale}+{b_hale}+{c_hale}");
                    assert!(x + y <= collected && z >= 0);
                }
            }
        }
    }

    #[test]
    fn card_and_qr_refunds_stay_exact() {
        let mut conn = test_conn();
        for method in ["card", "qr"] {
            let mut sale = sale_input(10_049);
            sale.payment_method = method.into();
            let s = commit_sale(&mut conn, &sale, &VatRates::default()).unwrap();
            assert_eq!(s.received_hale(), 10_049, "{method} sale");
            let n = s.receipt_no;
            assert_eq!(refund(&mut conn, n, -5_050).received_hale(), -5_050, "{method}");
            assert_eq!(refund(&mut conn, n, -4_999).received_hale(), -4_999, "{method}");
        }
    }

    #[test]
    fn vat_of_split_cash_refunds_cancels_the_sale_to_the_haler() {
        let mut conn = test_conn();
        let sale = cash_sale(&mut conn, 10_049);
        let r1 = refund(&mut conn, 1, -5_050);
        let r2 = refund(&mut conn, 1, -4_999);
        assert_eq!(r1.vat.celkem + r2.vat.celkem, -sale.vat.celkem);
        assert_eq!(r1.vat.zaklad_basic + r2.vat.zaklad_basic, -sale.vat.zaklad_basic);
        assert_eq!(r1.vat.dph_basic + r2.vat.dph_basic, -sale.vat.dph_basic);
    }

    #[test]
    fn a_retried_refund_with_the_same_checkout_id_is_recorded_once() {
        let mut conn = test_conn();
        cash_sale(&mut conn, 10_049);
        let input = refund_input(&conn, 1, -5_050, Some("refund-retry-1"));
        let (first, dup_first) = commit_sale_idempotent(&mut conn, &input, &VatRates::default()).unwrap();
        let (again, dup_again) = commit_sale_idempotent(&mut conn, &input, &VatRates::default()).unwrap();
        assert!(!dup_first && dup_again);
        assert_eq!(again.receipt_no, first.receipt_no);
        assert_eq!(again.received_hale(), -5_100);
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM sales WHERE storno_of = 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1);
        assert_eq!(drawer_today(&conn), 4_900);
    }

    #[test]
    fn a_preview_taken_before_another_refund_does_not_match_the_payout_any_more() {
        let mut conn = test_conn();
        cash_sale(&mut conn, 10_049);
        let before = get_sale(&conn, 1).unwrap().unwrap();
        assert_eq!(refund_received_hale(&conn, &before, -4_999).unwrap(), -5_000);
        refund(&mut conn, 1, -5_050);
        let after = get_sale(&conn, 1).unwrap().unwrap();
        assert_eq!(refund_received_hale(&conn, &after, -4_999).unwrap(), -4_900);
    }

    #[test]
    fn legacy_partial_refund_keeps_its_cash_and_the_rest_balances() {
        let mut conn = test_conn();
        cash_sale(&mut conn, 10_049);
        refund(&mut conn, 1, -5_050);
        conn.execute("UPDATE sales SET received_hale = NULL WHERE receipt_no = 2", []).unwrap();
        assert_eq!(get_sale(&conn, 2).unwrap().unwrap().received_hale(), -5_100, "historic rounding");
        assert_eq!(refund(&mut conn, 1, -4_999).received_hale(), -4_900);
        assert_eq!(drawer_today(&conn), 0);
    }

    #[test]
    fn legacy_over_return_blocks_further_cash_refunds_and_keeps_the_records() {
        let mut conn = test_conn();
        cash_sale(&mut conn, 15_049);
        refund(&mut conn, 1, -5_050);
        refund(&mut conn, 1, -5_050);
        conn.execute("UPDATE sales SET received_hale = NULL WHERE storno_of = 1", []).unwrap();
        let input = refund_input(&conn, 1, -4_000, None);
        match commit_sale_idempotent(&mut conn, &input, &VatRates::default()) {
            Err(DbError::Invalid(msg)) => assert!(msg.contains("Vrácení v hotovosti je zablokováno"), "{msg}"),
            other => panic!("expected a reconciliation refusal, got {:?}", other.map(|(s, _)| s.receipt_no)),
        }
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM sales WHERE storno_of = 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 2, "no refund was added");
        assert_eq!(get_sale(&conn, 3).unwrap().unwrap().received_hale(), -5_100, "record kept as it was");
    }

    #[test]
    fn schema_v17_adds_a_nullable_column_and_keeps_existing_rows() {
        let mut conn = test_conn();
        cash_sale(&mut conn, 10_049);
        conn.execute_batch(
            "ALTER TABLE sales DROP COLUMN vat_basic_rate; ALTER TABLE sales DROP COLUMN vat_reduced_rate;
             ALTER TABLE sales DROP COLUMN received_hale; PRAGMA user_version = 16;",
        )
        .unwrap();
        migrate(&conn).unwrap();
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(version, 27);
        let stored: Option<i64> = conn
            .query_row("SELECT received_hale FROM sales WHERE receipt_no = 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(stored, None);
        assert_eq!(get_sale(&conn, 1).unwrap().unwrap().received_hale(), 10_000);
    }

    #[test]
    fn a_day_is_offered_for_refunds_until_everything_from_it_is_returned() {
        let mut conn = test_conn();
        let rates = VatRates::default();
        commit_sale(&mut conn, &sale_input(10_000), &rates).unwrap();
        let item = refundable_items(&conn, 1).unwrap()[0].item_id;
        let mut back = |hale: i64| {
            let mut st = sale_input(-hale);
            st.items[0].orig_item_id = Some(item);
            st.is_storno = true;
            st.storno_of = Some(1);
            commit_sale(&mut conn, &st, &rates).unwrap();
            refundable_days(&conn).unwrap()
        };
        assert_eq!(back(4_000), vec![prague_today_ymd()], "part of it is still there to return");
        assert!(back(6_000).is_empty());
    }

    #[test]
    fn daily_report_sql_rounding_matches_rust_rounding() {
        let mut conn = test_conn();
        let rates = VatRates::default();
        let mut expected = 0;
        for (i, hale) in [12_345, 4_950, 4_949, 100, 1].into_iter().enumerate() {
            commit_sale(&mut conn, &sale_input(hale), &rates).unwrap();
            expected += crate::vat::cash_rounding_hale(hale, "cash");
            if i == 0 {
                let mut st = sale_input(-hale);
                st.is_storno = true;
                st.storno_of = Some(1);
                commit_sale(&mut conn, &st, &rates).unwrap();
                expected += crate::vat::cash_rounding_hale(-hale, "cash");
            }
        }
        let rep = daily_report(&conn, &prague_today_ymd()).unwrap();
        assert_eq!(rep.cash_rounding_hale, expected);
        assert_eq!((rep.cash_net_hale + rep.cash_rounding_hale) % 100, 0);
    }

    #[test]
    fn failed_migration_step_leaves_no_trace() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE t (a INTEGER); PRAGMA user_version = 5;").unwrap();
        // Second statement fails -> the first one must be rolled back too.
        let res = run_migration(
            &conn,
            "ALTER TABLE t ADD COLUMN b TEXT; CREATE TABLE t (x INTEGER); PRAGMA user_version = 6;",
        );
        assert!(res.is_err());
        let cols: i64 = conn
            .query_row("SELECT COUNT(*) FROM pragma_table_info('t')", [], |r| r.get(0))
            .unwrap();
        assert_eq!(cols, 1, "column b must not survive a failed step");
        let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v, 5);
        // And the connection is usable afterwards (no open transaction).
        run_migration(&conn, "ALTER TABLE t ADD COLUMN b TEXT; PRAGMA user_version = 6;").unwrap();
    }

    #[test]
    fn a_register_that_got_sixty_buttons_as_v15_still_gets_the_sale_queue() {
        let conn = Connection::open_in_memory().unwrap();
        migrate(&conn).unwrap();
        conn.execute_batch(
            "DROP TRIGGER cloud_queue_new; DROP TRIGGER cloud_queue_eet; DROP TABLE cloud_queue;
             ALTER TABLE sales DROP COLUMN vat_basic_rate;
             ALTER TABLE sales DROP COLUMN vat_reduced_rate;
             ALTER TABLE sales DROP COLUMN received_hale;
             PRAGMA user_version = 15;",
        )
        .unwrap();
        migrate(&conn).unwrap();
        conn.execute("INSERT INTO sales (receipt_no, ts, payment_method, total_hale) VALUES (1,'x','cash',1)", []).unwrap();
        let queued: i64 = conn.query_row("SELECT COUNT(*) FROM cloud_queue", [], |r| r.get(0)).unwrap();
        assert_eq!(queued, 1);
    }

    #[test]
    fn migration_v4_adds_storno_of_and_failed_status() {
        // Fresh DB reaches latest schema (v12) with storno_of + barcodes + checkout_id + outbox lease/identity + pending_reports.
        let conn = test_conn();
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 27);
        let cols: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('sales') WHERE name='storno_of'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(cols, 1);
        // 'failed' is now an allowed outbox status.
        conn.execute(
            "INSERT INTO sales (receipt_no, ts, payment_method, total_hale) VALUES (1, '2026-07-15T10:00:00+02:00', 'cash', 100)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO eet_outbox (message_uuid, sale_id, status, next_retry_at, created_at) VALUES ('u1', 1, 'failed', '2026-07-15T10:00:00Z', '2026-07-15T10:00:00Z')",
            [],
        )
        .unwrap();
    }

    #[test]
    fn migration_from_version_3_preserves_outbox_rows() {
        // Simulate a v3 database: old-schema tables, user_version = 3.
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE sales (
                id              INTEGER PRIMARY KEY AUTOINCREMENT,
                receipt_no      INTEGER NOT NULL UNIQUE,
                ts              TEXT NOT NULL,
                payment_method  TEXT NOT NULL CHECK (payment_method IN ('cash','card')),
                total_hale      INTEGER NOT NULL,
                zaklad21_hale   INTEGER NOT NULL DEFAULT 0,
                dph21_hale      INTEGER NOT NULL DEFAULT 0,
                zaklad12_hale   INTEGER NOT NULL DEFAULT 0,
                dph12_hale      INTEGER NOT NULL DEFAULT 0,
                osvobozeno0_hale INTEGER NOT NULL DEFAULT 0,
                buyer_ico       TEXT,
                buyer_dic       TEXT,
                is_storno       INTEGER NOT NULL DEFAULT 0,
                kh_section      TEXT NOT NULL DEFAULT 'A.5',
                pok_code        TEXT
            );
            CREATE TABLE eet_outbox (
                id            INTEGER PRIMARY KEY AUTOINCREMENT,
                message_uuid  TEXT NOT NULL UNIQUE,
                sale_id       INTEGER NOT NULL REFERENCES sales(id),
                status        TEXT NOT NULL DEFAULT 'pending'
                    CHECK (status IN ('pending','sent','retry','waiting_for_cert')),
                attempts      INTEGER NOT NULL DEFAULT 0,
                next_retry_at TEXT NOT NULL,
                last_error    TEXT,
                pok_code      TEXT,
                sent_at       TEXT,
                created_at    TEXT NOT NULL
            );
            INSERT INTO sales (receipt_no, ts, payment_method, total_hale) VALUES (1, '2026-07-15T10:00:00+02:00', 'cash', 100);
            INSERT INTO eet_outbox (message_uuid, sale_id, status, next_retry_at, created_at)
                VALUES ('uuid-1', 1, 'pending', '2026-07-15T10:00:00Z', '2026-07-15T10:00:00Z');
            PRAGMA user_version = 3;
            "#,
        )
        .unwrap();
        migrate(&conn).unwrap();
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 27);
        // Outbox row survived the rebuild with its id and payload intact.
        let (id, uuid, status): (i64, String, String) = conn
            .query_row(
                "SELECT id, message_uuid, status FROM eet_outbox",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!((id, uuid.as_str(), status.as_str()), (1, "uuid-1", "pending"));
        // storno_of column exists and is NULL for the pre-existing sale.
        let storno_of: Option<i64> = conn
            .query_row("SELECT storno_of FROM sales WHERE receipt_no=1", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(storno_of, None);
    }

    #[test]
    fn barcodes_upsert_lookup_list_delete() {
        let conn = test_conn();
        let rates = VatRates::default();
        let p = BarcodeProduct {
            code: "8594001234567".into(),
            label: "Coca-Cola 0,5l".into(),
            vat_rate: 12,
            price_hale: Some(3500),
            button_position: 21,
            recycling_fee_hale: 0,
            addon_id: None,
        };
        upsert_barcode(&conn, &p, &rates).unwrap();
        assert_eq!(lookup_barcode(&conn, "8594001234567").unwrap(), Some(p.clone()));
        assert_eq!(list_barcodes(&conn).unwrap().len(), 1);
        assert!(delete_barcode(&conn, "8594001234567").unwrap());
        assert_eq!(lookup_barcode(&conn, "8594001234567").unwrap(), None);
        // Unknown VAT rate is rejected.
        let bad = BarcodeProduct { vat_rate: 99, ..p };
        assert!(upsert_barcode(&conn, &bad, &rates).is_err());
    }

    #[test]
    fn goods_from_test_mode_move_to_real_mode_without_sales() {
        let dir = std::env::temp_dir().join(format!("pos-goods-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let rates = VatRates { basic: 21, reduced: 12, exempt: 0 };
        let test_path = dir.join("test.db");
        let mut test = open(&test_path).unwrap();
        migrate(&test).unwrap();
        seed_buttons(&test, &rates, "Položka", 5000).unwrap();
        let mut all = list_all_buttons(&test).unwrap();
        assert!(all.iter().all(|b| b.vat_rate == 21), "nothing starts with a lower VAT");
        all[2] = AdminButton { label: "Kalhoty".into(), group: Some("Oblečení".into()), ..all[2].clone() };
        bulk_update_buttons(&mut test, &all, &rates).unwrap();
        test.execute_batch(
            "INSERT INTO barcodes (code, label, vat_rate, price_hale, button_position) VALUES ('859', 'Mýdlo', 21, 2500, 3);
             INSERT INTO sales (receipt_no, ts, payment_method, total_hale) VALUES (1, '2026-07-15T10:00:00+02:00', 'cash', 100);",
        )
        .unwrap();

        let real = open(&dir.join("real.db")).unwrap();
        migrate(&real).unwrap();
        assert!(take_goods_from_test_db(&real, &test_path).unwrap());
        seed_buttons(&real, &rates, "Položka", 5000).unwrap();
        let moved = list_all_buttons(&real).unwrap();
        assert_eq!((moved[2].label.as_str(), moved[2].group.as_deref()), ("Kalhoty", Some("Oblečení")));
        assert_eq!(list_barcodes(&real).unwrap().len(), 1);
        let sales: i64 = real.query_row("SELECT COUNT(*) FROM sales", [], |r| r.get(0)).unwrap();
        assert_eq!(sales, 0);
        // Only the very first start: later edits in test mode change nothing.
        assert!(!take_goods_from_test_db(&real, &test_path).unwrap());
        assert!(!take_goods_from_test_db(&open(&dir.join("x.db")).and_then(|c| { migrate(&c)?; Ok(c) }).unwrap(), &dir.join("missing.db")).unwrap());

        // A database from an older version: only untouched buttons are corrected.
        real.execute_batch(
            "DELETE FROM app_meta WHERE key = 'basic_rate_placeholders';
             UPDATE buttons SET vat_rate = 0 WHERE position IN (26, 27);
             UPDATE buttons SET label = 'Knihy' WHERE position = 27;",
        )
        .unwrap();
        seed_buttons(&real, &rates, "Položka", 5000).unwrap();
        let fixed = list_all_buttons(&real).unwrap();
        assert_eq!((fixed[25].vat_rate, fixed[26].vat_rate), (21, 0));
        drop((test, real));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn arranged_goods_keep_their_numbers_and_respect_group_limits() {
        let mut conn = test_conn();
        seed_buttons(&conn, &VatRates::default(), "Položka", 5000).unwrap();
        let positions = |conn: &Connection| list_buttons(conn).unwrap().iter().map(|b| b.position).collect::<Vec<_>>();

        arrange_buttons(&mut conn, &[3, 1, 2], None).unwrap();
        // Arranged ones first, the rest (added or never moved) after them.
        assert_eq!(positions(&conn)[..5], [3, 1, 2, 4, 5]);
        assert_eq!(list_all_buttons(&conn).unwrap()[0].label, "Položka 03");
        assert!(arrange_buttons(&mut conn, &[1, 1], None).is_err());
        assert!(arrange_buttons(&mut conn, &[999], None).is_err());

        let mut groups: BTreeMap<i64, String> = (1..=15).map(|p| (p, "Plná".to_string())).collect();
        groups.insert(16, "Jiná".into());
        set_meta(&conn, "button_groups", &serde_json::to_string(&groups).unwrap()).unwrap();
        let order = positions(&conn);
        assert!(arrange_buttons(&mut conn, &order, Some((16, "Plná"))).is_err(), "a full group takes no more");
        assert!(arrange_buttons(&mut conn, &order, Some((16, "Neznámá"))).is_err());
        assert_eq!(button_groups(&conn).unwrap()[&16], "Jiná");
        arrange_buttons(&mut conn, &order, Some((1, "Jiná"))).unwrap();
        assert_eq!(button_groups(&conn).unwrap()[&1], "Jiná");

        // Practice mode gets the goods in the same order as the real register.
        let dir = std::env::temp_dir().join(format!("pos-arrange-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("real.db");
        let _ = std::fs::remove_file(&path);
        conn.execute("VACUUM INTO ?1", params![path.to_string_lossy()]).unwrap();
        let practice = test_conn();
        replace_goods(&practice, &path).unwrap();
        assert_eq!(positions(&practice), positions(&conn));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn bulk_update_buttons_validates_and_persists() {
        let mut conn = test_conn();
        let rates = VatRates::default();
        seed_buttons(&conn, &rates, "Položka", 5000).unwrap();

        let edits = vec![
            AdminButton {
                position: 1,
                label: "Pečivo".into(),
                vat_rate: 12,
                typical_max_czk: 800,
                active: true,
                group: None,
                image: None,
                recycling_fee_hale: None,
                addon_id: None,
            },
            AdminButton {
                position: 30,
                label: "Skrytá položka".into(),
                vat_rate: 0,
                typical_max_czk: 500,
                active: false,
                group: None,
                image: None,
                recycling_fee_hale: None,
                addon_id: None,
            },
        ];
        assert_eq!(bulk_update_buttons(&mut conn, &edits, &rates).unwrap(), 2);
        let all = list_all_buttons(&conn).unwrap();
        assert_eq!(all.len(), 30);
        assert_eq!(all[0].label, "Pečivo");
        assert_eq!(all[0].vat_rate, 12);
        assert!(!all[29].active);
        // Active-only list excludes deactivated button 30.
        assert_eq!(list_buttons(&conn).unwrap().len(), 29);

        // Invalid VAT rate rejects the whole batch atomically.
        let bad = vec![AdminButton {
            position: 1,
            label: "Špatná DPH".into(),
            vat_rate: 15,
            typical_max_czk: 500,
            active: true,
            group: None,
            image: None,
            recycling_fee_hale: None,
            addon_id: None,
        }];
        assert!(bulk_update_buttons(&mut conn, &bad, &rates).is_err());
        assert_eq!(list_all_buttons(&conn).unwrap()[0].label, "Pečivo");

        // Position <= 0 is rejected, while positions beyond 60 are freely allowed.
        let bad_pos = vec![AdminButton { position: 0, label: "Nula".into(), vat_rate: 21, typical_max_czk: 500, active: true, group: None, image: None, recycling_fee_hale: None, addon_id: None }];
        assert!(bulk_update_buttons(&mut conn, &bad_pos, &rates).is_err());
        let beyond60 = vec![AdminButton { position: 75, label: "Speciální zboží".into(), vat_rate: 21, typical_max_czk: 500, active: true, group: None, image: None, recycling_fee_hale: None, addon_id: None }];
        bulk_update_buttons(&mut conn, &beyond60, &rates).unwrap();
        assert!(list_all_buttons(&conn).unwrap().iter().any(|b| b.position == 75 && b.label == "Speciální zboží"));

        // Goods groups: none at first, made by the shop, up to 8 groups.
        let of = |conn: &Connection, pos: i64| {
            list_all_buttons(conn).unwrap().into_iter().find(|b| b.position == pos).unwrap().group.unwrap()
        };
        assert_eq!(of(&conn, 8), "");
        let mut all = list_all_buttons(&conn).unwrap();
        all[8].group = Some(" Oblečení ".into());
        bulk_update_buttons(&mut conn, &all, &rates).unwrap();
        assert_eq!((of(&conn, 8), of(&conn, 9)), (String::new(), "Oblečení".into()));
        for b in &mut all {
            b.group = None; // a request without groups keeps them
        }
        bulk_update_buttons(&mut conn, &all, &rates).unwrap();
        assert_eq!(of(&conn, 9), "Oblečení");
        // 8 distinct groups succeed (positions 1..=8, clearing 9's group).
        for b in &mut all { b.group = Some(String::new()); }
        for (i, b) in all.iter_mut().take(8).enumerate() {
            b.group = Some(format!("Skupina {i}"));
        }
        bulk_update_buttons(&mut conn, &all, &rates).unwrap();
        assert_eq!(of(&conn, 8), "Skupina 7");
        // A 9th group is rejected.
        all[8].group = Some("Skupina 8".into());
        assert!(bulk_update_buttons(&mut conn, &all, &rates).is_err(), "too many groups");
    }

    #[test]
    fn barcodes_csv_import_and_export_roundtrip() {
        let mut conn = test_conn();
        let rates = VatRates::default();
        let csv = "\u{FEFF}code;label;vat_rate;price_czk;button_position\r\n\
                   8594001234567;\"Coca-Cola; 0,5l\";12;35,50;21\r\n\
                   4006381333931;Rohlík;;4,90;22\r\n\
                   12;Příliš krátký kód;21;10;1\r\n\
                   8590000000001;Špatná DPH;99;10;1\r\n";
        let res = import_barcodes_csv(&mut conn, csv, &rates).unwrap();
        assert_eq!(res.imported, 2);
        assert_eq!(res.skipped, 2);
        assert_eq!(res.errors.len(), 2);

        let cola = lookup_barcode(&conn, "8594001234567").unwrap().unwrap();
        assert_eq!(cola.label, "Coca-Cola; 0,5l");
        assert_eq!(cola.vat_rate, 12);
        assert_eq!(cola.price_hale, Some(3550));
        assert_eq!(cola.button_position, 21);

        let rohlik = lookup_barcode(&conn, "4006381333931").unwrap().unwrap();
        assert_eq!(rohlik.vat_rate, 21); // omitted vat_rate defaults to basic
        assert_eq!(rohlik.price_hale, Some(490));

        let exported = export_barcodes_csv(&conn).unwrap();
        assert!(exported.starts_with('\u{FEFF}'));
        assert!(exported.contains("\"Coca-Cola; 0,5l\";12;35,50;21"));
        assert!(exported.contains("4006381333931;Rohlík;21;4,90;22"));
    }

    #[test]
    fn daily_report_and_receipt_list_account_for_cash_card_and_storno() {
        let mut conn = test_conn();
        let rates = VatRates::default();
        let today = prague_today_ymd();

        let s1 = commit_sale(
            &mut conn,
            &SaleInput {
                items: vec![SaleItemInput { position: 1, label: "Pečivo".into(), vat_rate: 12, qty: 1, line_hale: 10_000, ..Default::default() }],
                payment_method: "cash".into(),
                buyer_ico: None,
                buyer_dic: None,
                buyer_name: None,
                buyer_address: None,
                storno_reason: None,
                refund_account: None,
                cash_given_hale: None,
                is_storno: false,
                storno_of: None,
                checkout_id: None,
                ..Default::default()
            },
            &rates,
        )
        .unwrap();
        let _s2 = commit_sale(
            &mut conn,
            &SaleInput {
                items: vec![SaleItemInput { position: 2, label: "Káva".into(), vat_rate: 21, qty: 1, line_hale: 5_000, ..Default::default() }],
                payment_method: "card".into(),
                buyer_ico: None,
                buyer_dic: None,
                buyer_name: None,
                buyer_address: None,
                storno_reason: None,
                refund_account: None,
                cash_given_hale: None,
                is_storno: false,
                storno_of: None,
                checkout_id: None,
                ..Default::default()
            },
            &rates,
        )
        .unwrap();
        // Storno the cash sale s1
        let _s3 = commit_sale(
            &mut conn,
            &SaleInput {
                items: vec![SaleItemInput { position: 1, label: "Pečivo".into(), vat_rate: 12, qty: 1, line_hale: -10_000, ..Default::default() }],
                payment_method: "cash".into(),
                buyer_ico: None,
                buyer_dic: None,
                buyer_name: None,
                buyer_address: None,
                storno_reason: None,
                refund_account: None,
                cash_given_hale: None,
                is_storno: true,
                storno_of: Some(s1.receipt_no),
                checkout_id: None,
                ..Default::default()
            },
            &rates,
        )
        .unwrap();

        let rep = daily_report(&conn, &today).unwrap();
        assert_eq!(rep.sale_count, 2);
        assert_eq!(rep.storno_count, 1);
        assert_eq!(rep.cash_sales_hale, 10_000);
        assert_eq!(rep.cash_storno_hale, -10_000);
        assert_eq!(rep.cash_net_hale, 0);
        assert_eq!(rep.card_net_hale, 5_000);
        assert_eq!(rep.total_net_hale, 5_000);
        assert_eq!(rep.first_receipt_no, Some(1));
        assert_eq!(rep.last_receipt_no, Some(3));

        let list = list_receipts(&conn, Some(&today), 50).unwrap();
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].receipt_no, 3); // newest first
        assert!(list[0].is_storno);
        assert_eq!(list[2].receipt_no, 1);
        assert!(list[2].already_stornoed);
        assert!(!list[1].already_stornoed);
        assert_eq!(list[1].item_summary, "Káva");
    }

    #[test]
    fn list_receipts_reports_eet_status_and_plain_reason_per_receipt() {
        let mut conn = test_conn();
        let rates = VatRates::default();
        let s1 = commit_sale(&mut conn, &sale_input(10_000), &rates).unwrap();
        let s2 = commit_sale(&mut conn, &sale_input(20_000), &rates).unwrap();
        let s3 = commit_sale(&mut conn, &sale_input(30_000), &rates).unwrap();
        let s4 = commit_sale(&mut conn, &sale_input(40_000), &rates).unwrap();

        conn.execute("UPDATE sales SET pok_code = 'pok-ok-1' WHERE id = ?1", params![s1.id]).unwrap();
        conn.execute("UPDATE eet_outbox SET status = 'sent', pok_code = 'pok-ok-1' WHERE sale_id = ?1", params![s1.id]).unwrap();
        conn.execute(
            "UPDATE eet_outbox SET status = 'failed', last_error = 'EET chyba 4: Neplatny podpis SOAP zpravy' WHERE sale_id = ?1",
            params![s2.id],
        ).unwrap();
        conn.execute(
            "UPDATE eet_outbox SET status = 'waiting_for_cert', last_error = 'no certificate loaded' WHERE sale_id = ?1",
            params![s3.id],
        ).unwrap();
        conn.execute(
            "UPDATE eet_outbox SET status = 'resolved', last_error = 'RESOLVED: účetní' WHERE sale_id = ?1",
            params![s4.id],
        ).unwrap();

        let list = list_receipts(&conn, None, 20).unwrap();
        let by_no = |no: i64| list.iter().find(|r| r.receipt_no == no).unwrap();

        assert_eq!(by_no(s1.receipt_no).eet_status, "sent");
        assert_eq!(by_no(s1.receipt_no).eet_reason, None);

        assert_eq!(by_no(s2.receipt_no).eet_status, "failed");
        assert!(by_no(s2.receipt_no).eet_outbox_id.is_some());
        assert!(by_no(s2.receipt_no).eet_reason.as_deref().unwrap().contains("certifikát"));

        assert_eq!(by_no(s3.receipt_no).eet_status, "pending");
        assert!(by_no(s3.receipt_no).eet_reason.as_deref().unwrap().contains("Chybí certifikát"));

        assert_eq!(by_no(s4.receipt_no).eet_status, "resolved");
        assert_eq!(by_no(s4.receipt_no).eet_reason, None);
    }

    #[test]
    fn commit_sale_idempotent_deduplicates_same_checkout_id() {
        let mut conn = test_conn();
        let rates = VatRates::default();
        let mut input = sale_input(25_000);
        input.checkout_id = Some("chk-12345678-abcd".into());

        let (first, dup1) = commit_sale_idempotent(&mut conn, &input, &rates).unwrap();
        assert!(!dup1);
        assert_eq!(first.receipt_no, 1);

        // Retrying the exact same checkout_id after a lost response must return
        // the original receipt without creating a second sale or outbox row.
        let (second, dup2) = commit_sale_idempotent(&mut conn, &input, &rates).unwrap();
        assert!(dup2);
        assert_eq!(second.receipt_no, first.receipt_no);
        assert_eq!(second.id, first.id);

        let sales_count: i64 = conn.query_row("SELECT COUNT(*) FROM sales", [], |r| r.get(0)).unwrap();
        let outbox_count: i64 = conn.query_row("SELECT COUNT(*) FROM eet_outbox", [], |r| r.get(0)).unwrap();
        assert_eq!(sales_count, 1);
        assert_eq!(outbox_count, 1);

        // Lookup by checkout_id recovers the saved receipt.
        let found = get_sale_by_checkout_id(&conn, "chk-12345678-abcd").unwrap().unwrap();
        assert_eq!(found.receipt_no, 1);
        assert!(get_sale_by_checkout_id(&conn, "chk-nonexistent").unwrap().is_none());

        // Distinct checkout_id records a new sale normally.
        input.checkout_id = Some("chk-other".into());
        let (third, dup3) = commit_sale_idempotent(&mut conn, &input, &rates).unwrap();
        assert!(!dup3);
        assert_eq!(third.receipt_no, 2);
    }

    #[test]
    fn receipt_no_floor_prevents_numbering_regression() {
        let mut conn = test_conn();
        let rates = VatRates::default();
        set_meta(&conn, "receipt_no_floor", "42").unwrap();
        let s = commit_sale(&mut conn, &sale_input(10_000), &rates).unwrap();
        assert_eq!(s.receipt_no, 43);
    }

    #[test]
    fn prune_old_backups_scopes_retention_by_prefix() {
        let dir = std::env::temp_dir().join(format!(
            "pos_prune_test_{}_{}",
            std::process::id(),
            OffsetDateTime::now_utc().unix_timestamp_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        for i in 1..=35 {
            std::fs::write(dir.join(format!("pos_production_2026-07-{i:02}.db")), b"").unwrap();
        }
        for i in 1..=3 {
            std::fs::write(dir.join(format!("pos_playground_2026-07-{i:02}.db")), b"").unwrap();
        }
        for i in 1..=12 {
            std::fs::write(dir.join(format!("pos_pre_restore_202607{i:02}.db")), b"").unwrap();
        }
        for i in 1..=2 {
            std::fs::write(dir.join(format!("pos_pre_update_v0.3.{i}.db")), b"").unwrap();
        }

        prune_old_backups(&dir).unwrap();

        let remaining: std::collections::BTreeSet<String> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();

        let count_prefix = |p: &str| remaining.iter().filter(|n| n.starts_with(p)).count();
        assert_eq!(count_prefix("pos_production_"), 14);
        assert!(!remaining.contains("pos_production_2026-07-21.db"));
        assert!(remaining.contains("pos_production_2026-07-22.db"));
        assert!(remaining.contains("pos_production_2026-07-35.db"));

        assert_eq!(count_prefix("pos_playground_"), 3);
        assert_eq!(count_prefix("pos_pre_restore_"), 10);
        assert!(!remaining.contains("pos_pre_restore_20260702.db"));
        assert!(remaining.contains("pos_pre_restore_20260703.db"));
        assert_eq!(count_prefix("pos_pre_update_"), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_group_takes_ten_goods_and_practice_gets_the_real_ones() {
        let dir = std::env::temp_dir().join(format!("pos_goods_copy_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let real_path = dir.join("real.db");
        let _ = std::fs::remove_file(&real_path);
        let rates = VatRates::default();
        let mut real = open(&real_path).unwrap();
        migrate(&real).unwrap();
        seed_buttons(&real, &rates, "Položka", 5000).unwrap();
        let button = |position: i64| AdminButton {
            position,
            label: format!("Zboží {position}"),
            vat_rate: rates.basic,
            typical_max_czk: 500,
            active: true,
            group: Some("Hračky".into()),
            image: None,
            recycling_fee_hale: None,
            addon_id: None,
        };
        // Up to 15 active goods per group succeed; a 16th in the same group is rejected.
        let fifteen: Vec<_> = (31..=45).map(button).collect();
        bulk_update_buttons(&mut real, &fifteen, &rates).unwrap();
        assert!(bulk_update_buttons(&mut real, &[button(46)], &rates).is_err());
        // Adding a button beyond position 60 in another group works cleanly.
        bulk_update_buttons(&mut real, &[AdminButton { group: Some("Ostatní 2".into()), ..button(65) }], &rates).unwrap();
        // Renaming a full 15-item group is fine.
        let renamed: Vec<_> = (31..=45).map(|p| AdminButton { group: Some("Dárky".into()), ..button(p) }).collect();
        bulk_update_buttons(&mut real, &renamed, &rates).unwrap();

        let practice = Connection::open_in_memory().unwrap();
        migrate(&practice).unwrap();
        seed_buttons(&practice, &rates, "Stará", 5000).unwrap();
        replace_goods(&practice, &real_path).unwrap();
        assert_eq!(list_all_buttons(&practice).unwrap(), list_all_buttons(&real).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sales_in_month_matches_get_sale_receipt_by_receipt() {
        let mut conn = test_conn();
        let first = cash_sale(&mut conn, 10_000);
        cash_sale(&mut conn, 12_345);
        refund(&mut conn, first.receipt_no, -4_000);
        cash_sale(&mut conn, 7_000);
        let month = &first.ts[..7];
        let bulk = sales_in_month(&conn, month).unwrap();
        assert_eq!(bulk.len(), 4);
        assert!(bulk.iter().any(|s| s.is_storno), "the refund is part of the month");
        for sale in &bulk {
            let single = get_sale(&conn, sale.receipt_no).unwrap().unwrap();
            assert_eq!(format!("{sale:?}"), format!("{single:?}"), "receipt {}", sale.receipt_no);
        }
        assert!(sales_in_month(&conn, "1999-01").unwrap().is_empty());
    }

    #[test]
    fn read_only_snapshot_sees_committed_rows_and_cannot_write() {
        let dir = std::env::temp_dir().join(format!("pos_ro_snapshot_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("pos.db");
        let mut live = open(&path).unwrap();
        migrate(&live).unwrap();
        cash_sale(&mut live, 10_000);

        let ro = open_read_only(&path).unwrap();
        let count = |c: &Connection| c.query_row("SELECT COUNT(*) FROM sales", [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(count(&ro), 1);
        assert!(ro.execute("DELETE FROM sales", []).is_err());
        assert_eq!(count(&live), 1, "a refused write changes nothing");
        let copy = dir.join("copy.db");
        ro.execute_batch(&format!("VACUUM INTO '{}'", copy.display())).unwrap();
        assert!(copy.is_file(), "archive copies are taken from the snapshot");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn barcode_page_filters_and_counts_every_match() {
        let conn = test_conn();
        let rates = VatRates::default();
        for i in 0..25 {
            let label = if i % 5 == 0 { format!("Mýdlo {i}") } else { format!("Zboží {i}") };
            let item = BarcodeProduct {
                code: format!("859000{i:04}"),
                label,
                vat_rate: rates.basic,
                price_hale: Some(1000),
                button_position: 1,
                recycling_fee_hale: 0,
                addon_id: None,
            };
            upsert_barcode(&conn, &item, &rates).unwrap();
        }
        let (first, total) = list_barcodes_page(&conn, "", 10, 0).unwrap();
        assert_eq!((first.len(), total), (10, 25));
        let (last, _) = list_barcodes_page(&conn, "", 10, 20).unwrap();
        assert_eq!(last.len(), 5);
        let all = list_barcodes(&conn).unwrap();
        assert_eq!(first[0], all[0], "same order as the full list");
        let (found, total) = list_barcodes_page(&conn, "Mýdlo", 10, 0).unwrap();
        assert_eq!((found.len(), total), (5, 5));
        let (by_code, total) = list_barcodes_page(&conn, "859000001", 50, 0).unwrap();
        assert_eq!(total, 10, "codes 8590000010 to 8590000019");
        assert_eq!(by_code.len(), 10);
        assert_eq!(list_barcodes_page(&conn, "%", 10, 0).unwrap().1, 0, "% is literal, not a wildcard");
        assert_eq!(list_barcodes_page(&conn, "_", 10, 0).unwrap().1, 0, "_ is literal, not a wildcard");
    }

    #[test]
    fn calendar_dates_follow_the_gregorian_leap_rule_past_2100() {
        assert!(validate_ymd("2096-02-29").is_ok());
        assert!(validate_ymd("2100-02-29").is_err(), "2100 is not a leap year");
        assert!(validate_ymd("2400-02-29").is_ok(), "2400 is a leap year");
        assert!(validate_ymd("2101-02-29").is_err());
        assert!(validate_ymd("2100-12-31").is_ok());
        assert!(validate_ymd("2101-01-01").is_ok());
    }

    #[test]
    fn monthly_report_aggregates_all_days_in_month_and_excludes_others() {
        let mut conn = test_conn();
        let s1 = cash_sale(&mut conn, 10_000);
        let s2 = cash_sale(&mut conn, 25_000);
        let s3 = cash_sale(&mut conn, 99_900);
        conn.execute("UPDATE sales SET ts = '2026-11-02T10:00:00+01:00' WHERE receipt_no = ?1", params![s1.receipt_no]).unwrap();
        conn.execute("UPDATE sales SET ts = '2026-11-29T18:30:00+01:00' WHERE receipt_no = ?1", params![s2.receipt_no]).unwrap();
        conn.execute("UPDATE sales SET ts = '2026-12-01T09:00:00+01:00' WHERE receipt_no = ?1", params![s3.receipt_no]).unwrap();

        let nov = monthly_report(&conn, "2026-11").unwrap();
        assert_eq!(nov.date, "2026-11");
        assert_eq!(nov.sale_count, 2);
        assert_eq!(nov.total_net_hale, 35_000);
        assert_eq!(nov.first_receipt_no, Some(s1.receipt_no));
        assert_eq!(nov.last_receipt_no, Some(s2.receipt_no));

        assert!(monthly_report(&conn, "2026-13").is_err());
        assert!(monthly_report(&conn, "2026-11-01").is_err());
    }

    #[test]
    fn split_refund_of_8_haler_line_never_books_positive_vat() {
        let mut conn = test_conn();
        let rates = VatRates::default();
        // 8 haléře at 21% -> original books 1 haléř VAT (zaklad=7, dph=1).
        let orig = cash_sale(&mut conn, 8);
        assert_eq!((orig.vat.zaklad_basic, orig.vat.dph_basic), (7, 1));
        let item_id = refundable_items(&conn, orig.receipt_no).unwrap()[0].item_id;

        // Forward split: 3 + 3 + 2
        let r1 = refund(&mut conn, orig.receipt_no, -3);
        let r2 = refund(&mut conn, orig.receipt_no, -3);
        let r3 = refund(&mut conn, orig.receipt_no, -2);
        for (idx, r) in [r1.clone(), r2.clone(), r3.clone()].into_iter().enumerate() {
            assert!(r.vat.dph_basic <= 0, "refund {} booked positive VAT: {:?}", idx + 1, r.vat);
            assert!(r.vat.zaklad_basic <= 0, "refund {} booked positive base: {:?}", idx + 1, r.vat);
            assert!(r.vat.is_consistent());
        }
        assert_eq!(r1.vat.dph_basic + r2.vat.dph_basic + r3.vat.dph_basic, -1);
        assert_eq!(r1.vat.zaklad_basic + r2.vat.zaklad_basic + r3.vat.zaklad_basic, -7);
        assert_eq!(r1.vat.celkem + r2.vat.celkem + r3.vat.celkem, -8);

        // Reverse split on a fresh receipt: 2 + 3 + 3
        let orig2 = cash_sale(&mut conn, 8);
        let _ = item_id;
        let a1 = refund(&mut conn, orig2.receipt_no, -2);
        let a2 = refund(&mut conn, orig2.receipt_no, -3);
        let a3 = refund(&mut conn, orig2.receipt_no, -3);
        for r in [&a1, &a2, &a3] {
            assert!(r.vat.dph_basic <= 0);
            assert!(r.vat.zaklad_basic <= 0);
            assert!(r.vat.is_consistent());
        }
        assert_eq!(a1.vat.dph_basic + a2.vat.dph_basic + a3.vat.dph_basic, -1);
        assert_eq!(a1.vat.zaklad_basic + a2.vat.zaklad_basic + a3.vat.zaklad_basic, -7);
        let _ = rates;
    }

    #[test]
    fn split_refund_of_recycling_fee_reverses_exact_original_fee() {
        let mut conn = test_conn();
        let rates = VatRates::default();
        let mut input = sale_input(300);
        input.payment_method = "card".into();
        input.items[0].recycling_fee_hale = 200;
        let orig = commit_sale(&mut conn, &input, &rates).unwrap();
        let item_id = refundable_items(&conn, orig.receipt_no).unwrap()[0].item_id;

        let mut total_fee_back = 0i64;
        for _ in 0..3 {
            let q = quote_refund(
                &conn,
                orig.receipt_no,
                &RefundSelection::Parts(vec![RefundPartInput { item_id, amount_hale: 100 }]),
                &rates,
            )
            .unwrap();
            let mut r_in = SaleInput {
                items: q.items,
                payment_method: "card".into(),
                is_storno: true,
                storno_of: Some(orig.receipt_no),
                ..Default::default()
            };
            r_in.checkout_id = None;
            let booked = commit_sale(&mut conn, &r_in, &rates).unwrap();
            assert!(booked.items[0].recycling_fee_hale <= 0);
            total_fee_back += booked.items[0].recycling_fee_hale;
        }
        assert_eq!(total_fee_back, -200, "3x100 refund must reverse exactly 200 hale fee, never 201");
    }

    #[test]
    fn historical_vat_over_allocation_refuses_further_refund_instead_of_reversing_sign() {
        let mut conn = test_conn();
        let rates = VatRates::default();
        let orig = cash_sale(&mut conn, 8);
        let orig_item_id = refundable_items(&conn, orig.receipt_no).unwrap()[0].item_id;
        // Simulate legacy pre-v22 over-allocation: two 3-haléř refunds that each booked -1 haléř DPH.
        conn.execute(
            "INSERT INTO sales (receipt_no, ts, payment_method, total_hale, zaklad21_hale, dph21_hale, is_storno, storno_of) VALUES (2, '2026-07-15T10:01:00+02:00', 'cash', -6, -4, -2, 1, 1)",
            [],
        )
        .unwrap();
        let s2 = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO sale_items (sale_id, position, label, vat_rate, qty, line_hale, orig_item_id, zaklad_hale, dph_hale) VALUES (?1, 1, 'Položka 01 (část)', 21, 1, -6, ?2, -4, -2)",
            params![s2, orig_item_id],
        )
        .unwrap();

        let err = quote_refund(
            &conn,
            orig.receipt_no,
            &RefundSelection::Parts(vec![RefundPartInput { item_id: orig_item_id, amount_hale: 2 }]),
            &rates,
        )
        .unwrap_err();
        assert!(matches!(err, DbError::Conflict(_)), "expected Conflict on historical over-allocation, got {err:?}");
    }

    #[test]
    fn refund_quote_rejects_duplicate_unknown_and_overflowing_inputs() {
        let mut conn = test_conn();
        let rates = VatRates::default();
        let orig = cash_sale(&mut conn, 1_000);
        let item_id = refundable_items(&conn, orig.receipt_no).unwrap()[0].item_id;

        assert!(quote_refund(
            &conn,
            orig.receipt_no,
            &RefundSelection::Parts(vec![
                RefundPartInput { item_id, amount_hale: 100 },
                RefundPartInput { item_id, amount_hale: 100 },
            ]),
            &rates,
        )
        .is_err());
        assert!(quote_refund(
            &conn,
            orig.receipt_no,
            &RefundSelection::Parts(vec![RefundPartInput { item_id: 99999, amount_hale: 100 }]),
            &rates,
        )
        .is_err());
        assert!(quote_refund(
            &conn,
            orig.receipt_no,
            &RefundSelection::Parts(vec![RefundPartInput { item_id, amount_hale: i64::MAX }]),
            &rates,
        )
        .is_err());
        assert!(quote_refund(
            &conn,
            orig.receipt_no,
            &RefundSelection::Parts(vec![RefundPartInput { item_id, amount_hale: -50 }]),
            &rates,
        )
        .is_err());
    }

    #[test]
    fn qr_reservation_allocates_unique_vs_and_enforces_exact_amount_and_single_use() {
        let mut conn = test_conn();
        let rates = VatRates::default();
        let vs1 = reserve_qr_vs(&mut conn, 3_540).unwrap();
        let vs2 = reserve_qr_vs(&mut conn, 3_540).unwrap();
        assert_ne!(vs1, vs2);
        assert!(vs2 > vs1);

        // Wrong amount for reserved VS -> Conflict.
        let mut wrong = sale_input(5_000);
        wrong.payment_method = "qr".into();
        wrong.qr_vs = Some(vs1);
        assert!(matches!(commit_sale(&mut conn, &wrong, &rates), Err(DbError::Conflict(_))));

        // Exact amount commits and records qr_vs on the sale.
        let mut ok_in = sale_input(3_540);
        ok_in.payment_method = "qr".into();
        ok_in.qr_vs = Some(vs1);
        let booked = commit_sale(&mut conn, &ok_in, &rates).unwrap();
        assert_eq!(booked.qr_vs, Some(vs1));
        assert_eq!(get_sale(&conn, booked.receipt_no).unwrap().unwrap().qr_vs, Some(vs1));

        // Reusing vs1 on another sale -> Conflict.
        assert!(matches!(commit_sale(&mut conn, &ok_in, &rates), Err(DbError::Conflict(_))));
    }

    #[test]
    fn print_job_persists_with_sale_and_marks_interrupted_jobs_unknown_after_restart() {
        let mut conn = test_conn();
        let rates = VatRates::default();
        let input = sale_input(2_500);
        let (sale, dup, job) = commit_sale_with_print_job(
            &mut conn,
            &input,
            &rates,
            None,
            PrintJobSpec { should_print: true, should_kick_drawer: true },
        )
        .unwrap();
        assert!(!dup);
        let job = job.expect("print job committed with sale");
        assert_eq!(job.status, "pending");
        assert_eq!(job.drawer_status, "pending");

        // Simulate worker claiming the print job (status -> submitted) then PC losing power before completion.
        let claimed = claim_next_print_job(&mut conn).unwrap().unwrap();
        assert_eq!(claimed.id, job.id);
        assert_eq!(claimed.status, "submitted");

        let (prints, drawers) = mark_interrupted_print_jobs_unknown(&mut conn).unwrap();
        assert_eq!((prints, drawers), (1, 1));
        let reloaded = get_print_job_by_sale_id(&conn, sale.id).unwrap().unwrap();
        assert_eq!(reloaded.status, "unknown");
        assert_eq!(reloaded.drawer_status, "unknown");
        // Drawer must NOT be claimed for auto-replay after restart.
        assert!(claim_next_drawer_job(&mut conn).unwrap().is_none());
        // Recovery screen sees the interrupted job.
        let attn = list_attention_print_jobs(&conn, 10).unwrap();
        assert_eq!(attn.len(), 1);
        assert_eq!(attn[0].receipt_no, sale.receipt_no);
    }

    #[test]
    fn clock_behind_last_sale_never_blocks_selling() {
        let mut conn = test_conn();
        let rates = VatRates::default();
        let sale = commit_sale(&mut conn, &sale_input(10_000), &rates).unwrap();
        // Move last sale far into the future to simulate CMOS battery clock reset.
        conn.execute(
            "UPDATE sales SET ts = '2099-01-01T12:00:00+01:00' WHERE id = ?1",
            params![sale.id],
        )
        .unwrap();
        let next = commit_sale(&mut conn, &sale_input(5_000), &rates).unwrap();
        assert_eq!(next.receipt_no, sale.receipt_no + 1);
    }

    #[test]
    fn partial_refund_after_null_dph_prior_refund_computes_vat_correctly_p2_13() {
        let mut conn = test_conn();
        let rates = VatRates::default();
        // Original card sale: 121.00 Kč at 21% (VAT = 21.00 Kč).
        let mut orig_in = sale_input(12_100);
        orig_in.payment_method = "card".into();
        let orig = commit_sale(&mut conn, &orig_in, &rates).unwrap();
        let item_id: i64 = conn
            .query_row("SELECT id FROM sale_items WHERE sale_id = ?1", params![orig.id], |r| r.get(0))
            .unwrap();
        // First half refund: 60.50 Kč.
        let q1 = quote_refund(
            &conn,
            orig.receipt_no,
            &RefundSelection::Parts(vec![RefundPartInput { item_id, amount_hale: 6_050 }]),
            &rates,
        )
        .unwrap();
        let r1 = commit_sale(
            &mut conn,
            &SaleInput {
                items: q1.items,
                payment_method: "card".into(),
                is_storno: true,
                storno_of: Some(orig.receipt_no),
                ..Default::default()
            },
            &rates,
        )
        .unwrap();
        // Simulate rollback to pre-v23 leaving NULL dph_hale on the first refund line.
        conn.execute("UPDATE sale_items SET dph_hale = NULL WHERE sale_id = ?1", params![r1.id])
            .unwrap();
        // Second half refund: 60.50 Kč must refund 10.50 Kč VAT, not 21.00 Kč.
        let q2 = quote_refund(
            &conn,
            orig.receipt_no,
            &RefundSelection::Parts(vec![RefundPartInput { item_id, amount_hale: 6_050 }]),
            &rates,
        )
        .unwrap();
        assert_eq!(q2.vat.dph_basic, -1_050);
    }

    #[test]
    fn addons_crud_and_unlink_on_delete() {
        let mut conn = test_conn();
        let rates = VatRates::default();
        seed_buttons(&conn, &rates, "Položka", 5000).unwrap();

        let dep = upsert_addon(&conn, None, "Záloha láhev", 300, 0, false, &rates).unwrap();
        let rp = upsert_addon(&conn, None, "Recyklační příspěvek", 400, 21, true, &rates).unwrap();
        assert_eq!(list_addons(&conn).unwrap().len(), 2);

        // Update existing addon.
        let dep2 = upsert_addon(&conn, Some(dep.id), "Záloha sklo", 500, 0, false, &rates).unwrap();
        assert_eq!(dep2.name, "Záloha sklo");
        assert_eq!(dep2.price_hale, 500);

        // Link to button 1 and barcode.
        let mut btns = list_all_buttons(&conn).unwrap();
        btns[0].addon_id = Some(Some(dep.id));
        bulk_update_buttons(&mut conn, &[btns[0].clone()], &rates).unwrap();
        assert_eq!(list_buttons(&conn).unwrap()[0].addon_id, Some(dep.id));

        let bc = BarcodeProduct {
            code: "8594000000001".into(),
            label: "Sluchátka".into(),
            vat_rate: 21,
            price_hale: Some(30_000),
            button_position: 2,
            recycling_fee_hale: 0,
            addon_id: Some(rp.id),
        };
        upsert_barcode(&conn, &bc, &rates).unwrap();
        assert_eq!(lookup_barcode(&conn, "8594000000001").unwrap().unwrap().addon_id, Some(rp.id));

        // Deleting an add-on unlinks it from buttons and barcodes cleanly.
        assert!(delete_addon(&mut conn, dep.id).unwrap());
        assert_eq!(list_buttons(&conn).unwrap()[0].addon_id, None);
        assert!(delete_addon(&mut conn, rp.id).unwrap());
        assert_eq!(lookup_barcode(&conn, "8594000000001").unwrap().unwrap().addon_id, None);
    }

    #[test]
    fn schema_v26_migrates_existing_recycling_fees_to_addons() {
        let conn = Connection::open_in_memory().unwrap();
        migrate(&conn).unwrap();
        let rates = VatRates::default();
        seed_buttons(&conn, &rates, "Položka", 5000).unwrap();

        // Simulate a v25 database with legacy recycling_fee_hale on buttons & barcodes.
        conn.execute_batch(
            r#"
            UPDATE buttons SET recycling_fee_hale = 400, addon_id = NULL WHERE position IN (1, 2);
            UPDATE buttons SET recycling_fee_hale = 150, addon_id = NULL WHERE position = 3;
            INSERT INTO barcodes (code, label, vat_rate, price_hale, button_position, recycling_fee_hale, addon_id)
                VALUES ('8590000000001', 'Lampička', 21, 25000, 1, 400, NULL);
            DELETE FROM addons;
            PRAGMA user_version = 25;
            "#,
        )
        .unwrap();

        migrate(&conn).unwrap();

        let addons = list_addons(&conn).unwrap();
        assert_eq!(addons.len(), 2, "distinct (fee, vat_rate) pairs deduplicated");
        let a400 = addons.iter().find(|a| a.price_hale == 400).unwrap();
        assert_eq!(a400.name, "Recyklační příspěvek");
        assert_eq!(a400.vat_rate, 21);
        assert!(a400.included_in_price);

        let a150 = addons.iter().find(|a| a.price_hale == 150).unwrap();
        assert_eq!(a150.vat_rate, 21);
        assert!(a150.included_in_price);

        // Legacy columns keep their values so a rolled-back v0.5.2 still reads the fees.
        let btns = list_buttons(&conn).unwrap();
        assert_eq!(btns[0].addon_id, Some(a400.id));
        assert_eq!(btns[0].recycling_fee_hale, 400);
        assert_eq!(btns[1].addon_id, Some(a400.id));
        assert_eq!(btns[1].recycling_fee_hale, 400);
        assert_eq!(btns[2].addon_id, Some(a150.id));
        assert_eq!(btns[2].recycling_fee_hale, 150);

        let bc = lookup_barcode(&conn, "8590000000001").unwrap().unwrap();
        assert_eq!(bc.addon_id, Some(a400.id));
        assert_eq!(bc.recycling_fee_hale, 400);
    }

    fn sample_barcode(code: &str, addon_id: Option<i64>) -> BarcodeProduct {
        BarcodeProduct {
            code: code.into(),
            label: "Cola".into(),
            vat_rate: 21,
            price_hale: Some(3550),
            button_position: 1,
            recycling_fee_hale: 0,
            addon_id,
        }
    }

    #[test]
    fn barcode_csv_export_reimport_keeps_addon_identity() {
        let mut conn = test_conn();
        let rates = VatRates::default();
        let rp = upsert_addon(&conn, None, "Recyklační příspěvek", 400, 21, true, &rates).unwrap();
        upsert_barcode(&conn, &sample_barcode("8594001234567", Some(rp.id)), &rates).unwrap();

        let exported = export_barcodes_csv(&conn).unwrap();
        assert!(exported.contains(";recycling_fee_czk;addon_name\r\n"));
        assert!(exported.contains("8594001234567;Cola;21;35,50;1;;Recyklační příspěvek\r\n"));

        let res = import_barcodes_csv(&mut conn, &exported, &rates).unwrap();
        assert_eq!((res.imported, res.skipped), (1, 0));
        assert_eq!(lookup_barcode(&conn, "8594001234567").unwrap().unwrap().addon_id, Some(rp.id));
    }

    #[test]
    fn barcode_csv_addon_name_links_the_same_add_on_on_another_register() {
        let shop1 = test_conn();
        let rates = VatRates::default();
        let dep1 = upsert_addon(&shop1, None, "Záloha láhev", 300, 0, false, &rates).unwrap();
        upsert_barcode(&shop1, &sample_barcode("8594001234567", Some(dep1.id)), &rates).unwrap();
        let exported = export_barcodes_csv(&shop1).unwrap();

        // Shop 2 numbers its add-ons differently: id 1 is another fee.
        let mut shop2 = test_conn();
        let rp2 = upsert_addon(&shop2, None, "Recyklační příspěvek", 400, 21, true, &rates).unwrap();
        let dep2 = upsert_addon(&shop2, None, "Záloha láhev", 300, 0, false, &rates).unwrap();
        assert_eq!((dep1.id, rp2.id, dep2.id), (1, 1, 2));

        let res = import_barcodes_csv(&mut shop2, &exported, &rates).unwrap();
        assert_eq!((res.imported, res.skipped), (1, 0), "{:?}", res.errors);
        assert_eq!(lookup_barcode(&shop2, "8594001234567").unwrap().unwrap().addon_id, Some(dep2.id));
    }

    #[test]
    fn barcode_csv_unknown_addon_name_skips_row_and_keeps_link() {
        let mut conn = test_conn();
        let rates = VatRates::default();
        let dep = upsert_addon(&conn, None, "Záloha láhev", 300, 0, false, &rates).unwrap();
        upsert_barcode(&conn, &sample_barcode("8594001234567", Some(dep.id)), &rates).unwrap();

        let csv = "code;label;vat_rate;price_czk;button_position;recycling_fee_czk;addon_name\r\n\
                   8594001234567;Cola;21;35,50;1;;Recyklační příspěvek\r\n";
        let res = import_barcodes_csv(&mut conn, csv, &rates).unwrap();
        assert_eq!((res.imported, res.skipped), (0, 1));
        assert_eq!(res.errors, vec!["řádek 2: neznámý příplatek 'Recyklační příspěvek'".to_string()]);
        assert_eq!(lookup_barcode(&conn, "8594001234567").unwrap().unwrap().addon_id, Some(dep.id));
    }

    #[test]
    fn barcode_csv_ambiguous_addon_name_skips_row_and_keeps_link() {
        let mut conn = test_conn();
        let rates = VatRates::default();
        let dep = upsert_addon(&conn, None, "Záloha láhev", 300, 0, false, &rates).unwrap();
        upsert_addon(&conn, None, "Záloha láhev", 500, 0, false, &rates).unwrap();
        upsert_barcode(&conn, &sample_barcode("8594001234567", Some(dep.id)), &rates).unwrap();

        let csv = "code;label;vat_rate;price_czk;button_position;recycling_fee_czk;addon_name\r\n\
                   8594001234567;Cola;21;35,50;1;;Záloha láhev\r\n";
        let res = import_barcodes_csv(&mut conn, csv, &rates).unwrap();
        assert_eq!((res.imported, res.skipped), (0, 1));
        assert_eq!(res.errors, vec!["řádek 2: více příplatků má stejný název 'Záloha láhev'".to_string()]);
        assert_eq!(lookup_barcode(&conn, "8594001234567").unwrap().unwrap().addon_id, Some(dep.id));
    }

    #[test]
    fn barcode_csv_blank_addon_name_clears_the_link() {
        let mut conn = test_conn();
        let rates = VatRates::default();
        let dep = upsert_addon(&conn, None, "Záloha láhev", 300, 0, false, &rates).unwrap();
        upsert_barcode(&conn, &sample_barcode("8594001234567", Some(dep.id)), &rates).unwrap();

        let csv = "code;label;vat_rate;price_czk;button_position;recycling_fee_czk;addon_name\r\n\
                   8594001234567;Cola;21;35,50;1;;\r\n";
        let res = import_barcodes_csv(&mut conn, csv, &rates).unwrap();
        assert_eq!((res.imported, res.skipped), (1, 0));
        assert_eq!(lookup_barcode(&conn, "8594001234567").unwrap().unwrap().addon_id, None);
    }

    #[test]
    fn barcode_csv_without_addon_column_keeps_existing_addon() {
        let mut conn = test_conn();
        let rates = VatRates::default();
        let dep = upsert_addon(&conn, None, "Záloha láhev", 300, 0, false, &rates).unwrap();
        upsert_barcode(&conn, &sample_barcode("8594001234567", Some(dep.id)), &rates).unwrap();

        let older = "code;label;vat_rate;price_czk;button_position;recycling_fee_czk\r\n\
                     8594001234567;Cola;21;36,00;2;\r\n\
                     8594009999999;Nová;21;10;1;\r\n";
        let res = import_barcodes_csv(&mut conn, older, &rates).unwrap();
        assert_eq!((res.imported, res.skipped), (2, 0));

        let updated = lookup_barcode(&conn, "8594001234567").unwrap().unwrap();
        assert_eq!(updated.price_hale, Some(3600));
        assert_eq!(updated.button_position, 2);
        assert_eq!(updated.addon_id, Some(dep.id), "older CSV must not clear the add-on");
        assert_eq!(lookup_barcode(&conn, "8594009999999").unwrap().unwrap().addon_id, None);
    }

    #[test]
    fn barcode_csv_addon_column_sets_clears_and_rejects_unknown_ids() {
        let mut conn = test_conn();
        let rates = VatRates::default();
        let dep = upsert_addon(&conn, None, "Záloha láhev", 300, 0, false, &rates).unwrap();
        let rp = upsert_addon(&conn, None, "Recyklační příspěvek", 400, 21, true, &rates).unwrap();
        upsert_barcode(&conn, &sample_barcode("8594001234567", Some(dep.id)), &rates).unwrap();
        let addon_of = |conn: &Connection| lookup_barcode(conn, "8594001234567").unwrap().unwrap().addon_id;

        let header = "code;label;vat_rate;price_czk;button_position;recycling_fee_czk;addon_id\r\n";
        let cleared = format!("{header}8594001234567;Cola;21;35,50;1;;\r\n");
        assert_eq!(import_barcodes_csv(&mut conn, &cleared, &rates).unwrap().imported, 1);
        assert_eq!(addon_of(&conn), None, "explicit empty add-on cell clears the link");

        let switched = format!("{header}8594001234567;Cola;21;35,50;1;;{}\r\n", rp.id);
        assert_eq!(import_barcodes_csv(&mut conn, &switched, &rates).unwrap().imported, 1);
        assert_eq!(addon_of(&conn), Some(rp.id));

        let unknown = format!("{header}8594001234567;Cola;21;35,50;1;;9999\r\n8594001234567;Cola;21;35,50;1;;abc\r\n");
        let res = import_barcodes_csv(&mut conn, &unknown, &rates).unwrap();
        assert_eq!((res.imported, res.skipped), (0, 2));
        assert_eq!(res.errors.len(), 2);
        assert_eq!(addon_of(&conn), Some(rp.id), "rejected rows leave the saved link alone");
    }

    #[test]
    fn barcode_csv_addon_names_with_leading_formula_chars_round_trip_exactly() {
        let mut conn = test_conn();
        let rates = VatRates::default();
        let plain = upsert_addon(&conn, None, "Záloha", 300, 0, false, &rates).unwrap();
        let minus = upsert_addon(&conn, None, "-Záloha", 300, 0, false, &rates).unwrap();
        let plus = upsert_addon(&conn, None, "+ Sklenice", 200, 0, false, &rates).unwrap();
        let equals = upsert_addon(&conn, None, "=Kaucia", 500, 0, false, &rates).unwrap();
        upsert_barcode(&conn, &sample_barcode("8594000000001", Some(plain.id)), &rates).unwrap();
        upsert_barcode(&conn, &sample_barcode("8594000000002", Some(minus.id)), &rates).unwrap();
        upsert_barcode(&conn, &sample_barcode("8594000000003", Some(plus.id)), &rates).unwrap();
        upsert_barcode(&conn, &sample_barcode("8594000000004", Some(equals.id)), &rates).unwrap();

        let exported = export_barcodes_csv(&conn).unwrap();
        assert!(exported.contains(";-Záloha\r\n"));
        assert!(exported.contains(";+ Sklenice\r\n"));
        assert!(exported.contains(";=Kaucia\r\n"));

        let res = import_barcodes_csv(&mut conn, &exported, &rates).unwrap();
        assert_eq!((res.imported, res.skipped), (4, 0), "{:?}", res.errors);
        let addon_of = |code: &str| lookup_barcode(&conn, code).unwrap().unwrap().addon_id;
        assert_eq!(addon_of("8594000000001"), Some(plain.id));
        assert_eq!(addon_of("8594000000002"), Some(minus.id));
        assert_eq!(addon_of("8594000000003"), Some(plus.id));
        assert_eq!(addon_of("8594000000004"), Some(equals.id));
    }

    #[test]
    fn barcode_csv_short_addon_row_is_skipped_and_keeps_link() {
        let mut conn = test_conn();
        let rates = VatRates::default();
        let dep = upsert_addon(&conn, None, "Záloha láhev", 300, 0, false, &rates).unwrap();
        upsert_barcode(&conn, &sample_barcode("8594001234567", Some(dep.id)), &rates).unwrap();
        let addon_of = |conn: &Connection| lookup_barcode(conn, "8594001234567").unwrap().unwrap().addon_id;

        for header_col in ["addon_name", "addon_id"] {
            let csv = format!(
                "code;label;vat_rate;price_czk;button_position;recycling_fee_czk;{header_col}\r\n\
                 8594001234567;Cola;21;35,50;1;\r\n"
            );
            let res = import_barcodes_csv(&mut conn, &csv, &rates).unwrap();
            assert_eq!((res.imported, res.skipped), (0, 1), "{header_col}");
            assert_eq!(res.errors, vec!["řádek 2: chybí sloupec příplatku".to_string()], "{header_col}");
            assert_eq!(addon_of(&conn), Some(dep.id), "short {header_col} row must not clear the link");
        }
    }

    #[test]
    fn barcode_csv_addon_name_found_after_comment_and_blank_lines() {
        let mut conn = test_conn();
        let rates = VatRates::default();
        let dep = upsert_addon(&conn, None, "Záloha láhev", 300, 0, false, &rates).unwrap();

        let csv = "# Export z pokladny, 2026\r\n\
                   \r\n\
                   code;label;vat_rate;price_czk;button_position;recycling_fee_czk;addon_name\r\n\
                   8594001234567;Cola;21;35,50;1;;Záloha láhev\r\n";
        let res = import_barcodes_csv(&mut conn, csv, &rates).unwrap();
        assert_eq!((res.imported, res.skipped), (1, 0), "{:?}", res.errors);
        assert_eq!(lookup_barcode(&conn, "8594001234567").unwrap().unwrap().addon_id, Some(dep.id));
    }

    #[test]
    fn unlinking_or_deleting_an_addon_drops_its_legacy_fee() {
        let mut conn = test_conn();
        let rates = VatRates::default();
        seed_buttons(&conn, &rates, "Zboží", 500).unwrap();
        let rp = upsert_addon(&conn, None, "Recyklační příspěvek", 400, 21, true, &rates).unwrap();
        conn.execute(
            "UPDATE buttons SET recycling_fee_hale = 400, addon_id = ?1 WHERE position IN (1, 2)",
            params![rp.id],
        )
        .unwrap();
        upsert_barcode(&conn, &sample_barcode("8594001234567", Some(rp.id)), &rates).unwrap();
        conn.execute("UPDATE barcodes SET recycling_fee_hale = 400", []).unwrap();

        // A save that leaves the add-on alone keeps the legacy fee for rollback.
        let mut btns = list_all_buttons(&conn).unwrap();
        let mut keep = btns[0].clone();
        keep.recycling_fee_hale = None;
        bulk_update_buttons(&mut conn, &[keep], &rates).unwrap();
        assert_eq!(list_buttons(&conn).unwrap()[0].recycling_fee_hale, 400);

        // Unlinking the add-on removes the fee it replaced, unless the save sets one.
        btns[0].addon_id = Some(None);
        btns[0].recycling_fee_hale = None;
        bulk_update_buttons(&mut conn, &[btns[0].clone()], &rates).unwrap();
        let unlinked = list_buttons(&conn).unwrap().into_iter().find(|b| b.position == 1).unwrap();
        assert_eq!((unlinked.addon_id, unlinked.recycling_fee_hale), (None, 0));

        // Deleting the add-on clears the fee on every product that still carried it.
        assert!(delete_addon(&mut conn, rp.id).unwrap());
        let second = list_buttons(&conn).unwrap().into_iter().find(|b| b.position == 2).unwrap();
        assert_eq!((second.addon_id, second.recycling_fee_hale), (None, 0));
        let bc = lookup_barcode(&conn, "8594001234567").unwrap().unwrap();
        assert_eq!((bc.addon_id, bc.recycling_fee_hale), (None, 0));
    }

    #[test]
    fn barcode_save_keeps_legacy_fee_unless_it_unlinks_the_addon() {
        let conn = test_conn();
        let rates = VatRates::default();
        let rp = upsert_addon(&conn, None, "Recyklační příspěvek", 400, 21, true, &rates).unwrap();
        let mut bc = sample_barcode("8594001234567", Some(rp.id));
        bc.recycling_fee_hale = 400;
        upsert_barcode(&conn, &bc, &rates).unwrap();

        assert_eq!(barcode_fee_for_save(&conn, "8594001234567", None, Some(rp.id)).unwrap(), 400);
        assert_eq!(barcode_fee_for_save(&conn, "8594001234567", Some(120), Some(rp.id)).unwrap(), 120);
        assert_eq!(barcode_fee_for_save(&conn, "8594001234567", None, None).unwrap(), 0);
        assert_eq!(barcode_fee_for_save(&conn, "8594009999999", None, None).unwrap(), 0);
    }

    #[test]
    fn unlinked_return_commits_negative_vat_eet_and_daily_report_breakout() {
        let mut conn = test_conn();
        let rates = VatRates::default();
        let eet = EetIdentity { eic: "CZ00000019".into(), evidencni_jednotka: "1".into(), pokladni_zarizeni: "1".into() };
        let mut ret = SaleInput {
            items: vec![SaleItemInput {
                position: 1,
                label: "Zboží 21%".into(),
                vat_rate: 21,
                qty: 1,
                line_hale: -10_049,
                ..Default::default()
            }],
            payment_method: "cash".into(),
            storno_reason: Some("Vrácení zboží".into()),
            is_storno: true,
            storno_of: None,
            unlinked_return: true,
            checkout_id: Some("ret-unit-1".into()),
            ..Default::default()
        };
        let (sale, dup, job) = commit_sale_with_print_job(
            &mut conn,
            &ret,
            &rates,
            Some(&eet),
            PrintJobSpec { should_print: true, should_kick_drawer: true },
        )
        .unwrap();
        assert!(!dup);
        assert!(sale.is_storno);
        assert_eq!(sale.storno_of, None);
        assert_eq!(sale.total_hale, -10_049);
        assert_eq!(sale.received_hale(), -10_000);
        assert_eq!(sale.rounding_hale(), 49);
        assert_eq!(sale.kh_section, "A.5");
        assert!(sale.vat.zaklad_basic < 0 && sale.vat.dph_basic < 0);
        assert_eq!(sale.vat.zaklad_basic + sale.vat.dph_basic, -10_049);
        assert!(job.is_some());

        let rep = daily_report(&conn, &sale.ts[..10]).unwrap();
        assert_eq!(rep.sale_count, 0);
        assert_eq!(rep.storno_count, 1);
        assert_eq!(rep.unlinked_return_count, 1);
        assert_eq!(rep.unlinked_return_hale, -10_049);
        assert_eq!(rep.cash_storno_hale, -10_049);
        assert_eq!(rep.cash_rounding_hale, 49);

        // Over 10 000 Kč must be refused.
        ret.checkout_id = Some("ret-unit-over".into());
        ret.items[0].line_hale = -1_000_001;
        let err = commit_sale_with_print_job(&mut conn, &ret, &rates, None, PrintJobSpec::default()).unwrap_err();
        assert!(err.to_string().contains("10 000"), "{err}");

        // B2B buyer must be refused.
        ret.checkout_id = Some("ret-unit-b2b".into());
        ret.items[0].line_hale = -10_000;
        ret.buyer_ico = Some("12345678".into());
        let err = commit_sale_with_print_job(&mut conn, &ret, &rates, None, PrintJobSpec::default()).unwrap_err();
        assert!(err.to_string().contains("Storno"), "{err}");

        // Positive-only unlinked return must be refused (net total must be negative).
        ret.buyer_ico = None;
        ret.items[0].line_hale = 10_000;
        assert!(commit_sale_with_print_job(&mut conn, &ret, &rates, None, PrintJobSpec::default()).is_err());

        // QR payout must be refused.
        ret.items[0].line_hale = -10_000;
        ret.payment_method = "qr".into();
        assert!(commit_sale_with_print_job(&mut conn, &ret, &rates, None, PrintJobSpec::default()).is_err());
    }

    #[test]
    fn mixed_positive_sale_and_subsequent_full_and_partial_storno() {
        let mut conn = test_conn();
        let rates = VatRates::default();
        // Same-visit exchange: +300 Kč (21%) and -100 Kč (21%) -> net +200 Kč
        let mixed = SaleInput {
            items: vec![
                SaleItemInput {
                    position: 1,
                    label: "Nové zboží".into(),
                    vat_rate: 21,
                    qty: 1,
                    line_hale: 30_000,
                    ..Default::default()
                },
                SaleItemInput {
                    position: 2,
                    label: "Vrácené zboží".into(),
                    vat_rate: 21,
                    qty: 1,
                    line_hale: -10_000,
                    ..Default::default()
                },
            ],
            payment_method: "cash".into(),
            checkout_id: Some("mixed-pos-1".into()),
            ..Default::default()
        };
        let (sale, _, _) = commit_sale_with_print_job(&mut conn, &mixed, &rates, None, PrintJobSpec::default()).unwrap();
        assert!(!sale.is_storno);
        assert_eq!(sale.total_hale, 20_000);
        assert_eq!(sale.received_hale(), 20_000);
        assert!(sale.vat.is_consistent());

        // Partial storno of 80 Kč on the positive line, followed by full storno of the remaining 120 Kč.
        let ritems = refundable_items(&conn, sale.receipt_no).unwrap();
        assert_eq!(ritems.len(), 2);
        assert_eq!(ritems[0].remaining_hale, 30_000);
        assert_eq!(ritems[1].remaining_hale, -10_000);

        let q1 = quote_refund(
            &conn,
            sale.receipt_no,
            &RefundSelection::Parts(vec![RefundPartInput { item_id: ritems[0].item_id, amount_hale: 8_000 }]),
            &rates,
        )
        .unwrap();
        assert_eq!(q1.total_hale, -8_000);
        let storno1 = SaleInput {
            items: q1.items,
            payment_method: "cash".into(),
            is_storno: true,
            storno_of: Some(sale.receipt_no),
            storno_reason: Some("Vrácení zboží".into()),
            checkout_id: Some("mixed-storno-1".into()),
            ..Default::default()
        };
        let (s1, _, _) = commit_sale_with_print_job(&mut conn, &storno1, &rates, None, PrintJobSpec::default()).unwrap();
        assert_eq!(s1.total_hale, -8_000);

        // Full storno of the rest reverses remaining +220 and -100 -> net -120, exact remaining VAT!
        let q2 = quote_refund(&conn, sale.receipt_no, &RefundSelection::All, &rates).unwrap();
        assert_eq!(q2.total_hale, -12_000);
        assert_eq!(q2.received_hale, -12_000);
        let storno2 = SaleInput {
            items: q2.items,
            payment_method: "cash".into(),
            is_storno: true,
            storno_of: Some(sale.receipt_no),
            storno_reason: Some("Vrácení zboží".into()),
            checkout_id: Some("mixed-storno-2".into()),
            ..Default::default()
        };
        let (s2, _, _) = commit_sale_with_print_job(&mut conn, &storno2, &rates, None, PrintJobSpec::default()).unwrap();
        assert_eq!(s2.total_hale, -12_000);
        assert_eq!(s1.vat.zaklad_basic + s2.vat.zaklad_basic, -sale.vat.zaklad_basic);
        assert_eq!(s1.vat.dph_basic + s2.vat.dph_basic, -sale.vat.dph_basic);
        assert_eq!(s1.total_hale + s2.total_hale, -sale.total_hale);

        // Nothing left to refund.
        assert!(quote_refund(&conn, sale.receipt_no, &RefundSelection::All, &rates).is_err());

        // Exact 0 Kč normal sale is refused.
        let zero = SaleInput {
            items: vec![
                SaleItemInput { position: 1, label: "A".into(), vat_rate: 21, qty: 1, line_hale: 10_000, ..Default::default() },
                SaleItemInput { position: 1, label: "B".into(), vat_rate: 21, qty: 1, line_hale: -10_000, ..Default::default() },
            ],
            payment_method: "cash".into(),
            checkout_id: Some("mixed-zero".into()),
            ..Default::default()
        };
        assert!(commit_sale_with_print_job(&mut conn, &zero, &rates, None, PrintJobSpec::default()).is_err());

        // Mixed net-negative (+50 and -100 = -50) commits cleanly as unlinked return.
        let mix_neg = SaleInput {
            items: vec![
                SaleItemInput { position: 1, label: "Nové".into(), vat_rate: 21, qty: 1, line_hale: 5_000, ..Default::default() },
                SaleItemInput { position: 2, label: "Vrácené".into(), vat_rate: 21, qty: 1, line_hale: -10_000, ..Default::default() },
            ],
            payment_method: "cash".into(),
            storno_reason: Some("Vrácení zboží".into()),
            is_storno: true,
            storno_of: None,
            unlinked_return: true,
            checkout_id: Some("mixed-neg-1".into()),
            ..Default::default()
        };
        let (mn, _, _) = commit_sale_with_print_job(&mut conn, &mix_neg, &rates, None, PrintJobSpec::default()).unwrap();
        assert!(mn.is_storno && mn.storno_of.is_none());
        assert_eq!(mn.total_hale, -5_000);
    }
}
