//! SQLite storage: WAL mode, migrations, seeded 30-SKU grid,
//! atomic sale + EET-outbox commits, and daily backups.

use crate::config::VatRates;
use crate::vat::VatSummary;
use rusqlite::{params, Connection, TransactionBehavior};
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
    #[error("invalid input: {0}")]
    Invalid(String),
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
    conn.pragma_update(None, "busy_timeout", 5000)?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    // Brief 06 (POS_LOWSPEC=1, weak-hardware profile): bound the page cache
    // (~8 MB) and checkpoint the WAL more often to smooth I/O spikes.
    if crate::ops::lowspec() {
        conn.pragma_update(None, "cache_size", -8000i64)?; // ≈8 MB cap (negative = KiB)
        conn.pragma_update(None, "wal_autocheckpoint", 256)?;
    }
    Ok(conn)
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
            ts              TEXT NOT NULL,                    -- RFC3339 UTC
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
        conn.execute_batch(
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
        conn.execute_batch(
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
    Ok(())
}

/// Seed the 30-button grid with placeholder SKUs if the table is empty.
/// Rates and the label prefix come from config ([vat] / [ui]) — placeholder
/// layout: positions 1-20 basic rate, 21-25 reduced, 26-30 exempt (0%).
pub fn seed_buttons(conn: &Connection, rates: &VatRates, label_prefix: &str, default_max_czk: i64) -> DbResult<()> {
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM buttons", [], |r| r.get(0))?;
    if count > 0 {
        return Ok(());
    }
    for pos in 1..=30i64 {
        let vat = if pos <= 20 {
            rates.basic
        } else if pos <= 25 {
            rates.reduced
        } else {
            rates.exempt
        };
        conn.execute(
            "INSERT INTO buttons (position, label, vat_rate, typical_max_czk, active) VALUES (?1,?2,?3,?4,1)",
            params![pos, format!("{label_prefix} {pos:02}"), vat, default_max_czk],
        )?;
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct Button {
    pub position: i64,
    pub label: String,
    pub vat_rate: i64,
    pub typical_max_czk: i64,
    pub active: bool,
}

pub fn list_buttons(conn: &Connection) -> DbResult<Vec<Button>> {
    let mut stmt = conn.prepare(
        "SELECT position, label, vat_rate, typical_max_czk, active FROM buttons WHERE active=1 ORDER BY position",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(Button {
            position: r.get(0)?,
            label: r.get(1)?,
            vat_rate: r.get(2)?,
            typical_max_czk: r.get(3)?,
            active: r.get::<_, i64>(4)? == 1,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

#[derive(Debug, Clone)]
pub struct SaleItemInput {
    pub position: i64,
    pub label: String,
    pub vat_rate: u8,
    pub qty: i64,
    pub line_hale: i64, // VAT-inclusive, signed
}

#[derive(Debug, Clone)]
pub struct SaleInput {
    pub items: Vec<SaleItemInput>,
    pub payment_method: String, // "cash" | "card"
    pub buyer_ico: Option<String>,
    pub buyer_dic: Option<String>,
    pub is_storno: bool,
}

#[derive(Debug, Clone)]
pub struct Sale {
    pub id: i64,
    pub receipt_no: i64,
    pub ts: String,
    pub payment_method: String,
    pub total_hale: i64,
    pub vat: VatSummary,
    pub buyer_ico: Option<String>,
    pub buyer_dic: Option<String>,
    pub is_storno: bool,
    pub kh_section: String,
    pub pok_code: Option<String>,
    pub items: Vec<SaleItemInput>,
}

pub fn now_rfc3339() -> String {
    OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

/// KH rule: > 10 000 Kč incl. VAT or explicit B2B (IČO given) => A.4, else A.5.
pub fn kh_section(total_hale: i64, buyer_ico: &Option<String>, is_storno: bool) -> String {
    if is_storno {
        "storno".to_string()
    } else if total_hale.abs() > 1_000_000 || buyer_ico.is_some() {
        "A.4".to_string()
    } else {
        "A.5".to_string()
    }
}

/// Commit a sale and its EET outbox row in ONE SQLite transaction.
/// Receipt numbering is gap-free sequential per database (per mode).
/// `rates` are the configured VAT rates — an item with a rate outside the
/// configured set is rejected before anything is written.
pub fn commit_sale(conn: &mut Connection, input: &SaleInput, rates: &VatRates) -> DbResult<Sale> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

    let receipt_no: i64 =
        tx.query_row("SELECT COALESCE(MAX(receipt_no), 0) + 1 FROM sales", [], |r| {
            r.get(0)
        })?;
    let ts = now_rfc3339();

    let lines: Vec<(i64, u8)> = input.items.iter().map(|i| (i.line_hale, i.vat_rate)).collect();
    let vat = VatSummary::from_lines(&lines, rates).map_err(DbError::Invalid)?;
    assert!(vat.is_consistent());
    let total = vat.celkem;
    let kh = kh_section(total, &input.buyer_ico, input.is_storno);

    tx.execute(
        r#"INSERT INTO sales
           (receipt_no, ts, payment_method, total_hale,
            zaklad21_hale, dph21_hale, zaklad12_hale, dph12_hale, osvobozeno0_hale,
            buyer_ico, buyer_dic, is_storno, kh_section)
           VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)"#,
        params![
            receipt_no,
            ts,
            input.payment_method,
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
        ],
    )?;
    let sale_id = tx.last_insert_rowid();

    for item in &input.items {
        tx.execute(
            "INSERT INTO sale_items (sale_id, position, label, vat_rate, qty, line_hale) VALUES (?1,?2,?3,?4,?5,?6)",
            params![sale_id, item.position, item.label, item.vat_rate, item.qty, item.line_hale],
        )?;
    }

    // EET 2.0 outbox row — same transaction, so a sale can never exist unsent-unqueued.
    let uuid = Uuid::new_v4().to_string();
    tx.execute(
        r#"INSERT INTO eet_outbox (message_uuid, sale_id, status, attempts, next_retry_at, created_at)
           VALUES (?1, ?2, 'pending', 0, ?3, ?4)"#,
        params![uuid, sale_id, ts, ts],
    )?;

    tx.commit()?;

    Ok(Sale {
        id: sale_id,
        receipt_no,
        ts,
        payment_method: input.payment_method.clone(),
        total_hale: total,
        vat,
        buyer_ico: input.buyer_ico.clone(),
        buyer_dic: input.buyer_dic.clone(),
        is_storno: input.is_storno,
        kh_section: kh,
        pok_code: None,
        items: input.items.clone(),
    })
}

pub fn get_sale(conn: &Connection, receipt_no: i64) -> DbResult<Option<Sale>> {
    let mut stmt = conn.prepare(
        r#"SELECT id, receipt_no, ts, payment_method, total_hale,
                  zaklad21_hale, dph21_hale, zaklad12_hale, dph12_hale, osvobozeno0_hale,
                  buyer_ico, buyer_dic, is_storno, kh_section, pok_code
           FROM sales WHERE receipt_no = ?1"#,
    )?;
    let mut rows = stmt.query(params![receipt_no])?;
    let Some(row) = rows.next()? else { return Ok(None) };
    let id: i64 = row.get(0)?;
    let mut istmt = conn.prepare(
        "SELECT position, label, vat_rate, qty, line_hale FROM sale_items WHERE sale_id=?1 ORDER BY id",
    )?;
    let items = istmt
        .query_map(params![id], |r| {
            Ok(SaleItemInput {
                position: r.get(0)?,
                label: r.get(1)?,
                vat_rate: r.get::<_, i64>(2)? as u8,
                qty: r.get(3)?,
                line_hale: r.get(4)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Some(Sale {
        id,
        receipt_no: row.get(1)?,
        ts: row.get(2)?,
        payment_method: row.get(3)?,
        total_hale: row.get(4)?,
        vat: VatSummary {
            zaklad_basic: row.get(5)?,
            dph_basic: row.get(6)?,
            zaklad_reduced: row.get(7)?,
            dph_reduced: row.get(8)?,
            osvobozeno: row.get(9)?,
            celkem: row.get(4)?,
        },
        buyer_ico: row.get(10)?,
        buyer_dic: row.get(11)?,
        is_storno: row.get::<_, i64>(12)? == 1,
        kh_section: row.get(13)?,
        pok_code: row.get(14)?,
        items,
    }))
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

/// Daily online backup via VACUUM INTO; keeps last 30 dated copies.
pub fn daily_backup(conn: &Connection, backup_dir: &Path, today: &str) -> DbResult<()> {
    std::fs::create_dir_all(backup_dir)?;
    let target = backup_dir.join(format!("pos_{today}.db"));
    if target.exists() {
        return Ok(());
    }
    let escaped = target.to_string_lossy().replace('\'', "''");
    conn.execute_batch(&format!("VACUUM INTO '{escaped}'"))?;

    // prune: keep last 30 files matching pos_*.db
    let mut entries: Vec<_> = std::fs::read_dir(backup_dir)?
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.starts_with("pos_") && n.ends_with(".db"))
        .collect();
    entries.sort();
    while entries.len() > 30 {
        let old = entries.remove(0);
        let _ = std::fs::remove_file(backup_dir.join(old));
    }
    Ok(())
}
