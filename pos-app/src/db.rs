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

    // Schema v4 (brief 07 Wave 1): storno linkage on sales + eet_outbox 'failed'
    // status. storno_of is deliberately NOT in the CREATE TABLE block above —
    // adding it here only, so fresh DBs never hit "duplicate column name".
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 4 {
        conn.execute_batch(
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
        conn.execute_batch(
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
}

pub fn list_buttons(conn: &Connection) -> DbResult<Vec<Button>> {
    let mut stmt = conn.prepare(
        "SELECT position, label, vat_rate, typical_max_czk FROM buttons WHERE active=1 ORDER BY position",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(Button {
            position: r.get(0)?,
            label: r.get(1)?,
            vat_rate: r.get(2)?,
            typical_max_czk: r.get(3)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct BarcodeProduct {
    pub code: String,
    pub label: String,
    pub vat_rate: u8,
    pub price_hale: Option<i64>,
    pub button_position: i64,
}

pub fn lookup_barcode(conn: &Connection, code: &str) -> DbResult<Option<BarcodeProduct>> {
    let clean = code.trim();
    if clean.is_empty() {
        return Ok(None);
    }
    match conn.query_row(
        "SELECT code, label, vat_rate, price_hale, button_position FROM barcodes WHERE code=?1",
        params![clean],
        |r| {
            Ok(BarcodeProduct {
                code: r.get(0)?,
                label: r.get(1)?,
                vat_rate: r.get::<_, i64>(2)? as u8,
                price_hale: r.get(3)?,
                button_position: r.get(4)?,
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
        "SELECT code, label, vat_rate, price_hale, button_position FROM barcodes ORDER BY label, code",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(BarcodeProduct {
            code: r.get(0)?,
            label: r.get(1)?,
            vat_rate: r.get::<_, i64>(2)? as u8,
            price_hale: r.get(3)?,
            button_position: r.get(4)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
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
    let pos = item.button_position.clamp(1, 30);
    conn.execute(
        r#"INSERT INTO barcodes (code, label, vat_rate, price_hale, button_position)
           VALUES (?1, ?2, ?3, ?4, ?5)
           ON CONFLICT(code) DO UPDATE SET
               label = excluded.label,
               vat_rate = excluded.vat_rate,
               price_hale = excluded.price_hale,
               button_position = excluded.button_position"#,
        params![code, label, item.vat_rate as i64, item.price_hale, pos],
    )?;
    Ok(())
}

pub fn delete_barcode(conn: &Connection, code: &str) -> DbResult<bool> {
    let n = conn.execute("DELETE FROM barcodes WHERE code=?1", params![code.trim()])?;
    Ok(n > 0)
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
    pub storno_of: Option<i64>, // receipt_no of the original sale (stornos only)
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
    pub storno_of: Option<i64>,
    pub items: Vec<SaleItemInput>,
}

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

/// KH rule (Czech Kontrolní hlášení): section A.4 requires BOTH > 10 000 Kč
/// incl. VAT AND a non-empty buyer DIČ (dic_odb); everything else is A.5.
pub fn kh_section(total_hale: i64, buyer_dic: &Option<String>) -> String {
    let has_dic = buyer_dic
        .as_deref()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    if total_hale.abs() > 1_000_000 && has_dic {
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
    if input.items.is_empty() {
        return Err(DbError::Invalid("prázdný nákup".into()));
    }
    if input.payment_method != "cash" && input.payment_method != "card" {
        return Err(DbError::Invalid("neplatný způsob platby".into()));
    }

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

    // Double-storno guard: the original must exist, must not itself be a
    // storno, and must not already have been stornoed.
    if input.is_storno {
        let orig_no = input
            .storno_of
            .ok_or_else(|| DbError::Invalid("chybí číslo stornované účtenky".into()))?;
        let orig_is_storno: Option<i64> = tx
            .query_row(
                "SELECT is_storno FROM sales WHERE receipt_no = ?1",
                params![orig_no],
                |r| r.get(0),
            )
            .ok();
        match orig_is_storno {
            None => return Err(DbError::Invalid("původní účtenka neexistuje".into())),
            Some(v) if v != 0 => {
                return Err(DbError::Invalid("nelze stornovat storno doklad".into()))
            }
            Some(_) => {}
        }
        let already: i64 = tx.query_row(
            "SELECT COUNT(*) FROM sales WHERE storno_of = ?1",
            params![orig_no],
            |r| r.get(0),
        )?;
        if already > 0 {
            return Err(DbError::Invalid("tato účtenka již byla stornována".into()));
        }
    }

    let receipt_no: i64 =
        tx.query_row("SELECT COALESCE(MAX(receipt_no), 0) + 1 FROM sales", [], |r| {
            r.get(0)
        })?;
    let ts = now_rfc3339();

    let lines: Vec<(i64, u8)> = input.items.iter().map(|i| (i.line_hale, i.vat_rate)).collect();
    let vat = VatSummary::from_lines(&lines, rates).map_err(DbError::Invalid)?;
    if !vat.is_consistent() {
        return Err(DbError::Invalid("interní chyba výpočtu DPH".into()));
    }
    let total = vat.celkem;
    let kh = kh_section(total, &input.buyer_dic);

    tx.execute(
        r#"INSERT INTO sales
           (receipt_no, ts, payment_method, total_hale,
            zaklad21_hale, dph21_hale, zaklad12_hale, dph12_hale, osvobozeno0_hale,
            buyer_ico, buyer_dic, is_storno, kh_section, storno_of)
           VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)"#,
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
            input.storno_of,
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
    // next_retry_at is 10 s in the future (fixed UTC ISO format) so the background
    // worker cannot race the api_sale/api_storno fast-path send.
    let uuid = Uuid::new_v4().to_string();
    let created_at = now_utc_iso();
    let next_retry_at = format_utc_iso(OffsetDateTime::now_utc() + time::Duration::seconds(10));
    tx.execute(
        r#"INSERT INTO eet_outbox (message_uuid, sale_id, status, attempts, next_retry_at, created_at)
           VALUES (?1, ?2, 'pending', 0, ?3, ?4)"#,
        params![uuid, sale_id, next_retry_at, created_at],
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
        storno_of: input.storno_of,
        items: input.items.clone(),
    })
}

pub fn get_sale(conn: &Connection, receipt_no: i64) -> DbResult<Option<Sale>> {
    let mut stmt = conn.prepare(
        r#"SELECT id, receipt_no, ts, payment_method, total_hale,
                  zaklad21_hale, dph21_hale, zaklad12_hale, dph12_hale, osvobozeno0_hale,
                  buyer_ico, buyer_dic, is_storno, kh_section, pok_code, storno_of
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
        storno_of: row.get(15)?,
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

#[cfg(test)]
mod tests {
    use super::*;
    use time::format_description::well_known::Rfc3339;

    fn utc(s: &str) -> OffsetDateTime {
        OffsetDateTime::parse(s, &Rfc3339).unwrap()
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
            }],
            payment_method: "cash".into(),
            buyer_ico: None,
            buyer_dic: None,
            is_storno: false,
            storno_of: None,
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
    fn kh_section_requires_amount_and_dic() {
        let dic = Some("CZ12345678".to_string());
        assert_eq!(kh_section(1_500_000, &dic), "A.4");
        assert_eq!(kh_section(1_500_000, &None), "A.5");
        assert_eq!(kh_section(500_000, &dic), "A.5");
        // Whitespace-only DIČ does not count.
        let blank = Some("   ".to_string());
        assert_eq!(kh_section(1_500_000, &blank), "A.5");
        // Exactly 10 000 Kč is not over the limit.
        assert_eq!(kh_section(1_000_000, &dic), "A.5");
    }

    #[test]
    fn migration_v4_adds_storno_of_and_failed_status() {
        // Fresh DB reaches latest schema (v5) with storno_of + barcodes present.
        let conn = test_conn();
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 5);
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
        assert_eq!(version, 5);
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
}
