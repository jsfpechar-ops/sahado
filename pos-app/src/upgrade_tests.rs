//! Upgrade-compatibility tests across every released POS version.
//!
//! Ensures that a shop PC still running an older release (`v0.2.0`, `v0.3.1`,
//! `v0.4.0`, `v0.4.1`, `v0.4.2`) can upgrade straight to the current binary
//! without breaking config loading, SQLite schema migration, historical receipt
//! reprints, refunds of pre-upgrade sales, or new checkouts.

use crate::config::{Config, VatRates, DEFAULT_WORKER_URL};
use crate::db::{
    self, PrintJobSpec, RefundPartInput, RefundSelection, SaleInput, SaleItemInput,
};
use crate::receipt;
use crate::updater;
use crate::vat;
use rusqlite::Connection;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Exact `config.toml` shipped in `v0.2.0` (no `[hardware]`, has `backup_passphrase`,
/// empty `cloud.worker_url`).
const CONFIG_V0_2_0: &str = r#"
config_version = 1

[server]
mode = "playground"
bind = "127.0.0.1"
port = 8080
mock_hardware = true

[paths]
data_dir = "."
db_playground = "pos_playground.db"
db_production = "pos.db"
backup_dir = "backups"
log_dir = "logs"
cert_dir = "certs"

[shop]
name = "TEST PROVOZOVNA (PLAYGROUND)"
address = "Testovaci 1, 100 00 Praha"
ico = "00000019"
dic = "CZ00000019"
default_typical_max_czk = 5000

[vat]
basic_rate = 21
reduced_rate = 12

[ui]
button_label_prefix = "Položka"

[eet]
playground_url = "https://pg.trzbyeet.gov.cz/eet/services/EETServiceSOAP/v4"
production_url = "https://trzbyeet.gov.cz/eet/services/EETServiceSOAP/v4"
eic = "CZ00000019"
evidencni_jednotka = "181"
pokladni_zarizeni = "POS-01"
cert_path = "certs/CA_EET-Playground-CZ00000019.p12"
cert_password = "aaaa1111"
send_timeout_ms = 2000

[mail]
enabled = false
report_period = "monthly"
smtp_host = "smtp.seznam.cz"
smtp_port = 465
smtp_user = ""
smtp_password = ""
accountant_email = ""
test_recipient_email = ""

[cloud]
enabled = false
worker_url = ""
device_id = "pos-01"
device_key = ""
backup_passphrase = ""
push_sales = true
health_interval_secs = 300
auto_update = false

[ops]
maintenance_window_start = "03:00"
maintenance_window_end   = "05:00"
check_interval_secs = 60
"#;

/// Exact `config.toml` shipped in `v0.3.1` and `v0.4.0` (adds `[hardware]` with
/// `scanner_mode = "keyboard_wedge"`, still has `backup_passphrase`, empty `worker_url`).
const CONFIG_V0_4_0: &str = r#"
config_version = 1

[server]
mode = "playground"
bind = "127.0.0.1"
port = 80
mock_hardware = true

[paths]
data_dir = "."
db_playground = "pos_playground.db"
db_production = "pos.db"
backup_dir = "backups"
log_dir = "logs"
cert_dir = "certs"

[shop]
name = "TEST PROVOZOVNA (PLAYGROUND)"
address = "Testovaci 1, 100 00 Praha"
ico = "00000019"
dic = "CZ00000019"
default_typical_max_czk = 5000

[vat]
basic_rate = 21
reduced_rate = 12

[ui]
button_label_prefix = "Položka"

[eet]
playground_url = "https://pg.trzbyeet.gov.cz/eet/services/EETServiceSOAP/v4"
production_url = "https://trzbyeet.gov.cz/eet/services/EETServiceSOAP/v4"
eic = "CZ00000019"
evidencni_jednotka = "181"
pokladni_zarizeni = "POS-01"
cert_path = "certs/CA_EET-Playground-CZ00000019.p12"
cert_password = "aaaa1111"
send_timeout_ms = 2000

[mail]
enabled = false
report_period = "monthly"
smtp_host = "smtp.seznam.cz"
smtp_port = 465
smtp_user = ""
smtp_password = ""
accountant_email = ""
test_recipient_email = ""

[cloud]
enabled = false
worker_url = ""
device_id = "pos-01"
device_key = ""
backup_passphrase = "old-unused-passphrase"
push_sales = true
health_interval_secs = 300
auto_update = true

[ops]
maintenance_window_start = "03:00"
maintenance_window_end   = "05:00"
check_interval_secs = 60

[hardware]
printer_transport = "serial"
printer_port      = "COM3"
printer_baud      = 9600
printer_cols      = 32
codepage          = "cp852"
drawer_mode       = "printer_rj11"
drawer_pin        = 0
pole_transport    = "serial"
pole_port         = "COM4"
pole_baud         = 9600
pole_protocol     = "epson"
pole_codepage     = ""
scanner_mode      = "keyboard_wedge"
scanner_port      = ""
scanner_baud      = 9600
"#;

/// Exact `config.toml` shipped in `v0.4.2` (no `backup_passphrase`, default `worker_url` still empty).
const CONFIG_V0_4_2: &str = r#"
config_version = 1

[server]
mode = "playground"
bind = "127.0.0.1"
port = 80
mock_hardware = false

[paths]
data_dir = "."
db_playground = "pos_playground.db"
db_production = "pos.db"
backup_dir = "backups"
log_dir = "logs"
cert_dir = "certs"

[shop]
name = "TEST PROVOZOVNA (PLAYGROUND)"
address = "Testovaci 1, 100 00 Praha"
ico = "00000019"
dic = "CZ00000019"
default_typical_max_czk = 5000

[vat]
basic_rate = 21
reduced_rate = 12

[ui]
button_label_prefix = "Položka"

[eet]
playground_url = "https://pg.trzbyeet.gov.cz/eet/services/EETServiceSOAP/v4"
production_url = "https://trzbyeet.gov.cz/eet/services/EETServiceSOAP/v4"
eic = "CZ00000019"
evidencni_jednotka = "181"
pokladni_zarizeni = "POS-01"
cert_path = "certs/CA_EET-Playground-CZ00000019.p12"
cert_password = "aaaa1111"
send_timeout_ms = 2000

[mail]
enabled = false
report_period = "monthly"
smtp_host = "smtp.seznam.cz"
smtp_port = 465
smtp_user = ""
smtp_password = ""
accountant_email = ""
test_recipient_email = ""

[cloud]
enabled = false
worker_url = ""
device_id = "pos-01"
device_key = ""
push_sales = true
health_interval_secs = 300
auto_update = true

[ops]
maintenance_window_start = "03:00"
maintenance_window_end   = "05:00"
check_interval_secs = 60

[hardware]
printer_transport = "windows_spooler"
printer_port      = "EPSON TM-T20III Receipt"
printer_baud      = 9600
printer_cols      = 42
codepage          = "cp852"
drawer_mode       = "printer_rj11"
drawer_pin        = 0
pole_transport    = "none"
pole_port         = ""
pole_baud         = 9600
pole_protocol     = "epson"
pole_codepage     = ""
scanner_mode      = "keyboard_wedge"
scanner_port      = ""
scanner_baud      = 9600
"#;

fn unique_temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pos_upgrade_test_{tag}_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Snapshot of every user table and its sorted column names, so we can assert
/// that upgrading any older schema reaches the exact same schema as a fresh DB.
fn schema_fingerprint(conn: &Connection) -> BTreeMap<String, Vec<String>> {
    let mut stmt = conn
        .prepare(
            "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
        )
        .unwrap();
    let tables: Vec<String> = stmt
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let mut out = BTreeMap::new();
    for tbl in tables {
        let mut cstmt = conn
            .prepare(&format!("PRAGMA table_info('{tbl}')"))
            .unwrap();
        let mut cols: Vec<String> = cstmt
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        cols.sort();
        out.insert(tbl, cols);
    }
    out
}

fn fresh_schema_fingerprint() -> (i64, BTreeMap<String, Vec<String>>) {
    let conn = Connection::open_in_memory().unwrap();
    db::migrate(&conn).unwrap();
    let ver: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    (ver, schema_fingerprint(&conn))
}

/// Build a database matching the exact `v0.2.0` release schema (`user_version = 3`).
fn seed_v0_2_0_db(conn: &Connection) {
    conn.execute_batch(
        r#"
        CREATE TABLE buttons (
            position        INTEGER PRIMARY KEY CHECK (position BETWEEN 1 AND 30),
            label           TEXT NOT NULL,
            vat_rate        INTEGER NOT NULL,
            typical_max_czk INTEGER NOT NULL DEFAULT 5000,
            active          INTEGER NOT NULL DEFAULT 1
        );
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
        CREATE TABLE sale_items (
            id          INTEGER PRIMARY KEY AUTOINCREMENT,
            sale_id     INTEGER NOT NULL REFERENCES sales(id),
            position    INTEGER NOT NULL,
            label       TEXT NOT NULL,
            vat_rate    INTEGER NOT NULL,
            qty         INTEGER NOT NULL DEFAULT 1,
            line_hale   INTEGER NOT NULL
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
        CREATE TABLE eet_config (
            id                 INTEGER PRIMARY KEY CHECK (id = 1),
            eic                TEXT NOT NULL,
            evidencni_jednotka TEXT NOT NULL,
            pokladni_zarizeni  TEXT NOT NULL,
            cert_path          TEXT NOT NULL,
            cert_not_after     TEXT,
            cert_updated_at    TEXT
        );
        CREATE TABLE sent_reports (
            report_key  TEXT PRIMARY KEY,
            sent_at     TEXT NOT NULL,
            recipient   TEXT NOT NULL
        );
        CREATE TABLE ops_status (
            key        TEXT PRIMARY KEY,
            level      TEXT NOT NULL,
            code       TEXT,
            message    TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE TABLE ops_events (
            id         INTEGER PRIMARY KEY AUTOINCREMENT,
            ts         TEXT NOT NULL,
            level      TEXT NOT NULL,
            code       TEXT NOT NULL,
            subsystem  TEXT NOT NULL,
            message    TEXT NOT NULL
        );
        INSERT INTO buttons (position, label, vat_rate, typical_max_czk, active)
            VALUES (1, 'Rohlík', 12, 500, 1), (2, 'Káva', 21, 500, 1);
        INSERT INTO sales (id, receipt_no, ts, payment_method, total_hale, zaklad21_hale, dph21_hale, zaklad12_hale, dph12_hale, osvobozeno0_hale, is_storno, kh_section, pok_code)
            VALUES (1, 1, '2026-12-01T09:15:00+01:00', 'cash', 12100, 10000, 2100, 0, 0, 0, 0, 'A.5', 'POK-V020-1');
        INSERT INTO sale_items (id, sale_id, position, label, vat_rate, qty, line_hale)
            VALUES (1, 1, 2, 'Káva', 21, 1, 12100);
        INSERT INTO eet_outbox (message_uuid, sale_id, status, attempts, next_retry_at, pok_code, sent_at, created_at)
            VALUES ('uuid-v020-1', 1, 'sent', 1, '2026-12-01T09:15:00Z', 'POK-V020-1', '2026-12-01T09:15:01Z', '2026-12-01T09:15:00Z');
        PRAGMA user_version = 3;
        "#,
    )
    .unwrap();
}

/// Build a database matching the exact `v0.3.1` / `v0.4.0` release schema (`user_version = 14`).
fn seed_v0_4_0_db(conn: &Connection) {
    conn.execute_batch(
        r#"
        CREATE TABLE buttons (
            position        INTEGER PRIMARY KEY CHECK (position BETWEEN 1 AND 30),
            label           TEXT NOT NULL,
            vat_rate        INTEGER NOT NULL,
            typical_max_czk INTEGER NOT NULL DEFAULT 5000,
            active          INTEGER NOT NULL DEFAULT 1
        );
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
            pok_code        TEXT,
            storno_of       INTEGER REFERENCES sales(receipt_no),
            checkout_id     TEXT,
            buyer_name      TEXT,
            buyer_address   TEXT,
            storno_reason   TEXT,
            cash_given_hale INTEGER,
            is_qr           INTEGER NOT NULL DEFAULT 0,
            refund_account  TEXT
        );
        CREATE INDEX idx_sales_storno_of ON sales(storno_of) WHERE storno_of IS NOT NULL;
        CREATE UNIQUE INDEX idx_sales_checkout_id ON sales(checkout_id) WHERE checkout_id IS NOT NULL;
        CREATE INDEX idx_sales_day ON sales(substr(ts, 1, 10));

        CREATE TABLE sale_items (
            id           INTEGER PRIMARY KEY AUTOINCREMENT,
            sale_id      INTEGER NOT NULL REFERENCES sales(id),
            position     INTEGER NOT NULL,
            label        TEXT NOT NULL,
            vat_rate     INTEGER NOT NULL,
            qty          INTEGER NOT NULL DEFAULT 1,
            line_hale    INTEGER NOT NULL,
            orig_item_id INTEGER
        );
        CREATE INDEX idx_sale_items_sale_id ON sale_items(sale_id);
        CREATE INDEX idx_sale_items_orig ON sale_items(orig_item_id) WHERE orig_item_id IS NOT NULL;

        CREATE TABLE eet_outbox (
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
        CREATE INDEX idx_outbox_status ON eet_outbox(status, next_retry_at);
        CREATE INDEX idx_outbox_sale_id ON eet_outbox(sale_id);

        CREATE TABLE eet_config (
            id                 INTEGER PRIMARY KEY CHECK (id = 1),
            eic                TEXT NOT NULL,
            evidencni_jednotka TEXT NOT NULL,
            pokladni_zarizeni  TEXT NOT NULL,
            cert_path          TEXT NOT NULL,
            cert_not_after     TEXT,
            cert_updated_at    TEXT
        );
        CREATE TABLE sent_reports (
            report_key  TEXT PRIMARY KEY,
            sent_at     TEXT NOT NULL,
            recipient   TEXT NOT NULL
        );
        CREATE TABLE ops_status (
            key        TEXT PRIMARY KEY,
            level      TEXT NOT NULL,
            code       TEXT,
            message    TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE TABLE ops_events (
            id         INTEGER PRIMARY KEY AUTOINCREMENT,
            ts         TEXT NOT NULL,
            level      TEXT NOT NULL,
            code       TEXT NOT NULL,
            subsystem  TEXT NOT NULL,
            message    TEXT NOT NULL
        );
        CREATE INDEX idx_ops_events_ts ON ops_events(ts);
        CREATE TABLE barcodes (
            code            TEXT PRIMARY KEY,
            label           TEXT NOT NULL,
            vat_rate        INTEGER NOT NULL,
            price_hale      INTEGER,
            button_position INTEGER NOT NULL DEFAULT 1
        );
        CREATE TABLE app_meta (
            key   TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );
        CREATE TABLE pending_reports (
            report_key       TEXT PRIMARY KEY,
            subject          TEXT NOT NULL,
            body             TEXT NOT NULL,
            attachments_json TEXT NOT NULL,
            created_at       TEXT NOT NULL,
            attempts         INTEGER NOT NULL DEFAULT 0,
            last_error       TEXT,
            next_retry_at    TEXT NOT NULL
        );
        CREATE INDEX idx_pending_reports_retry ON pending_reports(next_retry_at);

        INSERT INTO buttons (position, label, vat_rate, typical_max_czk, active)
            VALUES (1, 'Chléb', 12, 500, 1), (2, 'Sluchátka', 21, 5000, 1), (30, 'Ostatní', 21, 5000, 1);
        INSERT INTO barcodes (code, label, vat_rate, price_hale, button_position)
            VALUES ('8590000000012', 'Minerálka 1.5L', 12, 2490, 1);

        -- Sale #1: cash sale with two VAT rates (21% + 12%)
        INSERT INTO sales (id, receipt_no, ts, payment_method, total_hale, zaklad21_hale, dph21_hale, zaklad12_hale, dph12_hale, osvobozeno0_hale, is_storno, kh_section, pok_code, checkout_id, cash_given_hale, is_qr)
            VALUES (1, 1, '2026-12-23T10:00:00+01:00', 'cash', 35400, 20000, 4200, 10000, 1200, 0, 0, 'A.5', 'POK-V040-1', 'chk-v040-1', 40000, 0);
        INSERT INTO sale_items (id, sale_id, position, label, vat_rate, qty, line_hale)
            VALUES (1, 1, 2, 'Sluchátka', 21, 1, 24200),
                   (2, 1, 1, 'Chléb', 12, 1, 11200);
        INSERT INTO eet_outbox (message_uuid, sale_id, status, attempts, next_retry_at, pok_code, sent_at, created_at, eic, evidencni_jednotka, pokladni_zarizeni)
            VALUES ('uuid-v040-1', 1, 'sent', 1, '2026-12-23T10:00:00Z', 'POK-V040-1', '2026-12-23T10:00:01Z', '2026-12-23T10:00:00Z', 'CZ00000019', '181', 'POS-01');

        -- Sale #2: QR payment still pending in EET outbox
        INSERT INTO sales (id, receipt_no, ts, payment_method, total_hale, zaklad21_hale, dph21_hale, is_storno, kh_section, checkout_id, is_qr)
            VALUES (2, 2, '2026-12-23T11:30:00+01:00', 'card', 12100, 10000, 2100, 0, 'A.5', 'chk-v040-2', 1);
        INSERT INTO sale_items (id, sale_id, position, label, vat_rate, qty, line_hale)
            VALUES (3, 2, 2, 'Sluchátka', 21, 1, 12100);
        INSERT INTO eet_outbox (message_uuid, sale_id, status, attempts, next_retry_at, created_at, eic, evidencni_jednotka, pokladni_zarizeni)
            VALUES ('uuid-v040-2', 2, 'pending', 0, '2026-12-23T11:30:00Z', '2026-12-23T11:30:00Z', 'CZ00000019', '181', 'POS-01');

        PRAGMA user_version = 14;
        "#,
    )
    .unwrap();
}

/// Build the historical edge-case v15 database (60 buttons without `cloud_queue`),
/// which `db::migrate`'s v16 step specifically handles.
fn seed_v15_60btn_without_cloud_queue_db(conn: &Connection) {
    seed_v0_4_0_db(conn);
    conn.execute_batch(
        r#"
        CREATE TABLE buttons_v15 (
            position        INTEGER PRIMARY KEY CHECK (position BETWEEN 1 AND 60),
            label           TEXT NOT NULL,
            vat_rate        INTEGER NOT NULL,
            typical_max_czk INTEGER NOT NULL DEFAULT 5000,
            active          INTEGER NOT NULL DEFAULT 1
        );
        INSERT INTO buttons_v15 SELECT position, label, vat_rate, typical_max_czk, active FROM buttons;
        DROP TABLE buttons;
        ALTER TABLE buttons_v15 RENAME TO buttons;
        INSERT INTO buttons (position, label, vat_rate, typical_max_czk, active)
            VALUES (60, 'Skupina 6 položka 10', 21, 5000, 1);
        PRAGMA user_version = 15;
        "#,
    )
    .unwrap();
}

/// Build a database matching the exact `v0.4.1` release schema (`user_version = 19`).
fn seed_v0_4_1_db(conn: &Connection) {
    seed_v15_60btn_without_cloud_queue_db(conn);
    conn.execute_batch(
        r#"
        CREATE TABLE cloud_queue (
            seq     INTEGER PRIMARY KEY AUTOINCREMENT,
            sale_id INTEGER NOT NULL UNIQUE
        );
        CREATE TRIGGER cloud_queue_new AFTER INSERT ON sales BEGIN
            INSERT OR REPLACE INTO cloud_queue (sale_id) VALUES (NEW.id);
        END;
        CREATE TRIGGER cloud_queue_eet AFTER UPDATE OF status ON eet_outbox BEGIN
            INSERT OR REPLACE INTO cloud_queue (sale_id) VALUES (NEW.sale_id);
        END;
        ALTER TABLE sales ADD COLUMN received_hale INTEGER;
        ALTER TABLE sales ADD COLUMN vat_basic_rate INTEGER;
        ALTER TABLE sales ADD COLUMN vat_reduced_rate INTEGER;
        CREATE INDEX idx_eet_outbox_actionable_due
            ON eet_outbox(next_retry_at, id) WHERE status IN ('pending','retry','waiting_for_cert');
        CREATE INDEX idx_eet_outbox_unconfirmed_oldest
            ON eet_outbox(created_at, id) WHERE status IN ('pending','retry','waiting_for_cert');
        UPDATE sales SET received_hale = total_hale, vat_basic_rate = 21, vat_reduced_rate = 12 WHERE id = 1;
        PRAGMA user_version = 19;
        "#,
    )
    .unwrap();
}

/// Build a database matching the exact `v0.4.2` release schema (`user_version = 20`).
fn seed_v0_4_2_db(conn: &Connection) {
    seed_v0_4_1_db(conn);
    conn.execute_batch(
        r#"
        ALTER TABLE buttons ADD COLUMN recycling_fee_hale INTEGER NOT NULL DEFAULT 0;
        ALTER TABLE barcodes ADD COLUMN recycling_fee_hale INTEGER NOT NULL DEFAULT 0;
        ALTER TABLE sale_items ADD COLUMN recycling_fee_hale INTEGER NOT NULL DEFAULT 0;
        UPDATE buttons SET recycling_fee_hale = 500 WHERE position = 2;
        UPDATE sale_items SET recycling_fee_hale = 500 WHERE id = 1;
        PRAGMA user_version = 20;
        "#,
    )
    .unwrap();
}

/// Run the full post-upgrade verification suite against a migrated DB:
/// - pre-update backup passes `PRAGMA quick_check`
/// - `db::migrate` reaches the exact latest version and matches a fresh DB's schema
/// - running `db::migrate` again is a clean no-op
/// - existing sales, buttons, outbox rows, daily/monthly reports, and receipt reprints work
/// - backfilled `sale_items.zaklad_hale` / `dph_hale` are populated
/// - refunding a pre-upgrade sale succeeds with valid VAT math
/// - committing a brand-new sale (with discount + recycling fee) succeeds gap-free
/// - lifting the 60-button ceiling allows positions > 60
fn verify_full_db_upgrade(label: &str, seed: impl FnOnce(&Connection), expected_last_receipt: i64) {
    let dir = unique_temp_dir(label);
    let db_path = dir.join("pos.db");
    let backup_dir = dir.join("backups");
    let mut conn = db::open(&db_path).unwrap();
    seed(&conn);

    // 1. Pre-update backup must succeed on the legacy DB before migration.
    let pre_bkp = updater::create_verified_pre_update_backup(&conn, &backup_dir, "v0.4.5").unwrap();
    assert!(pre_bkp.exists(), "{label}: pre-update backup missing");

    // 2. Migrate to latest schema and assert exact parity with a fresh DB.
    db::migrate(&conn).unwrap();
    let (latest_ver, fresh_fp) = fresh_schema_fingerprint();
    let upgraded_ver: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(upgraded_ver, latest_ver, "{label}: did not reach latest schema");
    assert_eq!(
        schema_fingerprint(&conn),
        fresh_fp,
        "{label}: upgraded schema diverges from fresh schema"
    );

    // 3. Re-running migrate is a clean idempotent no-op.
    db::migrate(&conn).unwrap();
    let sale1 = db::get_sale(&conn, 1)
        .unwrap()
        .expect("historical sale #1 must survive upgrade");
    assert!(sale1.total_hale > 0);
    for item in &sale1.items {
        assert!(
            item.zaklad_hale.is_some() && item.dph_hale.is_some(),
            "{label}: sale_items.zaklad_hale/dph_hale must be backfilled for historical line {}",
            item.label
        );
        let (exp_z, exp_d) = vat::split_vat_inclusive(item.line_hale, item.vat_rate);
        assert_eq!(item.zaklad_hale, Some(exp_z));
        assert_eq!(item.dph_hale, Some(exp_d));
    }

    // 4. Historical receipt reprint + daily/monthly reports must work cleanly.
    let cfg: Config = toml::from_str(CONFIG_V0_4_0).unwrap();
    let reprinted = receipt::render_receipt_copy(&cfg, &sale1);
    assert!(
        reprinted.contains("KOPIE") || reprinted.contains("Kopie") || !reprinted.is_empty(),
        "{label}: reprinted historical receipt is empty"
    );
    let sale_day = &sale1.ts[..10];
    let sale_month = &sale1.ts[..7];
    let daily = db::daily_report(&conn, sale_day).unwrap();
    assert!(daily.sale_count >= 1, "{label}: daily_report missed pre-upgrade sale");
    let monthly = db::monthly_report(&conn, sale_month).unwrap();
    assert!(monthly.sale_count >= 1, "{label}: monthly_report missed pre-upgrade sale");
    assert!(!db::list_buttons(&conn).unwrap().is_empty());

    // 5. Refunding a pre-upgrade sale (even one written before v17/v20/v21/v23) must work.
    let rates = VatRates::from_cfg(&cfg.vat).unwrap();
    let refundable = db::refundable_items(&conn, 1).unwrap();
    assert!(!refundable.is_empty(), "{label}: pre-upgrade sale #1 should be refundable");
    let first_line = &refundable[0];
    let refund_amount = (first_line.remaining_hale / 2).max(100);
    let quote = db::quote_refund(
        &conn,
        1,
        &RefundSelection::Parts(vec![RefundPartInput {
            item_id: first_line.item_id,
            amount_hale: refund_amount,
        }]),
        &rates,
    )
    .unwrap();
    assert_eq!(quote.total_hale, -refund_amount);

    let refund_input = SaleInput {
        items: quote.items,
        payment_method: sale1.payment_method.clone(),
        is_storno: true,
        storno_of: Some(1),
        storno_reason: Some("Upgrade test refund".into()),
        checkout_id: Some(format!("refund-{label}-1")),
        ..Default::default()
    };
    let (refund_sale, replayed, print_job) = db::commit_sale_with_print_job(
        &mut conn,
        &refund_input,
        &rates,
        None,
        PrintJobSpec {
            should_print: true,
            should_kick_drawer: true,
        },
    )
    .unwrap();
    assert!(!replayed);
    assert_eq!(refund_sale.receipt_no, expected_last_receipt + 1);
    assert_eq!(refund_sale.total_hale, -refund_amount);
    assert!(print_job.is_some(), "{label}: refund must create a print_job");

    // 6. Committing a brand-new sale (with discount + recycling fee) advances receipt_no gap-free.
    let new_sale_input = SaleInput {
        items: vec![SaleItemInput {
            position: 2,
            label: "Nové zboží".into(),
            vat_rate: 21,
            qty: 1,
            line_hale: 9680,
            recycling_fee_hale: 200,
            discount_hale: 2420,
            discount_label: "20 %".into(),
            orig_item_id: None,
            zaklad_hale: None,
            dph_hale: None,
            is_addon: false,
        }],
        payment_method: "cash".into(),
        cash_given_hale: Some(10000),
        checkout_id: Some(format!("sale-{label}-new")),
        ..Default::default()
    };
    let (new_sale, replayed, new_job) = db::commit_sale_with_print_job(
        &mut conn,
        &new_sale_input,
        &rates,
        None,
        PrintJobSpec {
            should_print: true,
            should_kick_drawer: true,
        },
    )
    .unwrap();
    assert!(!replayed);
    assert!(new_job.is_some(), "{label}: new sale must create a print_job");
    assert_eq!(new_sale.receipt_no, expected_last_receipt + 2);
    assert_eq!(new_sale.total_hale, 9680);

    // Cloud queue trigger must have queued the new sale.
    let queued: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM cloud_queue WHERE sale_id = ?1",
            [new_sale.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(queued, 1, "{label}: cloud_queue trigger did not fire on upgraded DB");

    // 7. Unlimited buttons (> 60) must work after v22 rebuild.
    conn.execute(
        "INSERT INTO buttons (position, label, vat_rate, typical_max_czk, active, recycling_fee_hale) VALUES (65, 'Extra SKU', 21, 5000, 1, 0)",
        [],
    )
    .unwrap();

    drop(conn);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn upgrade_db_from_v0_2_0_schema_v3() {
    verify_full_db_upgrade("v0_2_0", seed_v0_2_0_db, 1);
}

#[test]
fn upgrade_db_from_v0_3_1_and_v0_4_0_schema_v14() {
    verify_full_db_upgrade("v0_4_0", seed_v0_4_0_db, 2);
}

#[test]
fn upgrade_db_from_v15_60btn_without_cloud_queue() {
    verify_full_db_upgrade("v15_60btn", seed_v15_60btn_without_cloud_queue_db, 2);
}

#[test]
fn upgrade_db_from_v0_4_1_schema_v19() {
    verify_full_db_upgrade("v0_4_1", seed_v0_4_1_db, 2);
}

#[test]
fn upgrade_db_from_v0_4_2_schema_v20() {
    verify_full_db_upgrade("v0_4_2", seed_v0_4_2_db, 2);

    // Also verify that button 2's legacy recycling_fee_hale = 500 was cleanly
    // migrated into a unified add-on with included_in_price = true while old
    // sale_items.recycling_fee_hale remains intact.
    let dir = unique_temp_dir("v0_4_2_addon_mig");
    let conn = db::open(&dir.join("pos.db")).unwrap();
    seed_v0_4_2_db(&conn);
    db::migrate(&conn).unwrap();
    let addons = db::list_addons(&conn).unwrap();
    assert_eq!(addons.len(), 1);
    assert_eq!(addons[0].name, "Recyklační příspěvek");
    assert_eq!(addons[0].price_hale, 500);
    assert!(addons[0].included_in_price);
    let b2 = db::list_buttons(&conn).unwrap().into_iter().find(|b| b.position == 2).unwrap();
    assert_eq!(b2.addon_id, Some(addons[0].id));
    assert_eq!(b2.recycling_fee_hale, 500, "legacy fee stays for a rolled-back v0.5.2");
    let old_sale = db::get_sale(&conn, 1).unwrap().unwrap();
    assert_eq!(old_sale.items[0].recycling_fee_hale, 500);
    drop(conn);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Sale lines as the v0.5.2 binary reads them. Its query has no `is_addon` column.
fn v052_sale_lines(conn: &Connection, sale_id: i64) -> Vec<(String, i64, i64)> {
    let mut stmt = conn
        .prepare(
            "SELECT position, label, vat_rate, qty, line_hale, orig_item_id, recycling_fee_hale, \
             discount_hale, discount_label, zaklad_hale, dph_hale FROM sale_items WHERE sale_id=?1 ORDER BY id",
        )
        .unwrap();
    stmt.query_map(rusqlite::params![sale_id], |r| {
        Ok((r.get::<_, String>(1)?, r.get::<_, i64>(4)?, r.get::<_, i64>(6)?))
    })
    .unwrap()
    .collect::<Result<_, _>>()
    .unwrap()
}

/// A v0.5.2 database (schema 25) is upgraded, sells a product with its add-on, and is then
/// read by v0.5.2 again. The legacy fee columns must keep their values and every receipt
/// must stay readable before and after the sale.
#[test]
fn rollback_to_v0_5_2_keeps_legacy_fees_and_receipts_readable() {
    let dir = unique_temp_dir("v0_5_2_rollback");
    let mut conn = db::open(&dir.join("pos.db")).unwrap();
    let rates = VatRates::default();
    let cfg: Config = toml::from_str(CONFIG_V0_4_0).unwrap();

    db::migrate(&conn).unwrap();
    db::seed_buttons(&conn, &rates, "Zboží", 5000).unwrap();
    conn.execute_batch(
        r#"
        UPDATE buttons SET recycling_fee_hale = 400 WHERE position = 1;
        INSERT INTO barcodes (code, label, vat_rate, price_hale, button_position, recycling_fee_hale)
            VALUES ('8590000000001', 'Pivo', 21, 10000, 1, 150);
        "#,
    )
    .unwrap();
    let historical = db::commit_sale(
        &mut conn,
        &SaleInput {
            items: vec![SaleItemInput {
                position: 1,
                label: "Pivo".into(),
                vat_rate: 21,
                qty: 1,
                line_hale: 10000,
                recycling_fee_hale: 400,
                ..Default::default()
            }],
            payment_method: "cash".into(),
            cash_given_hale: Some(10000),
            checkout_id: Some("v052-sale-1".into()),
            ..Default::default()
        },
        &rates,
    )
    .unwrap();
    let before = db::get_sale(&conn, historical.receipt_no).unwrap().unwrap();
    assert!(receipt::render_receipt_copy(&cfg, &before).contains("Pivo"));
    // Schema 25 is the current layout without the v26 additions.
    conn.execute_batch(
        r#"
        DROP TABLE addons;
        ALTER TABLE buttons DROP COLUMN addon_id;
        ALTER TABLE barcodes DROP COLUMN addon_id;
        ALTER TABLE sale_items DROP COLUMN is_addon;
        PRAGMA user_version = 25;
        "#,
    )
    .unwrap();

    db::migrate(&conn).unwrap();
    let btn = db::list_buttons(&conn).unwrap().into_iter().find(|b| b.position == 1).unwrap();
    let addon_id = btn.addon_id.expect("the legacy fee must be linked to an add-on");
    assert_eq!(btn.recycling_fee_hale, 400);
    let bc = db::lookup_barcode(&conn, "8590000000001").unwrap().unwrap();
    assert_eq!(bc.recycling_fee_hale, 150);
    let addon = db::get_addon(&conn, addon_id).unwrap().unwrap();

    let with_addon = db::commit_sale(
        &mut conn,
        &SaleInput {
            items: vec![
                SaleItemInput {
                    position: 1,
                    label: "Pivo".into(),
                    vat_rate: 21,
                    qty: 1,
                    line_hale: 9600,
                    recycling_fee_hale: 0,
                    ..Default::default()
                },
                SaleItemInput {
                    position: 0,
                    label: addon.name.clone(),
                    vat_rate: 21,
                    qty: 1,
                    line_hale: 400,
                    recycling_fee_hale: 0,
                    is_addon: true,
                    ..Default::default()
                },
            ],
            payment_method: "cash".into(),
            cash_given_hale: Some(10000),
            checkout_id: Some("v26-sale-addon-1".into()),
            ..Default::default()
        },
        &rates,
    )
    .unwrap();

    // v0.5.2 reads after the rollback.
    let legacy_fees: (i64, i64) = conn
        .query_row(
            "SELECT (SELECT recycling_fee_hale FROM buttons WHERE position = 1), \
             (SELECT recycling_fee_hale FROM barcodes WHERE code = '8590000000001')",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(legacy_fees, (400, 150));
    assert_eq!(v052_sale_lines(&conn, historical.id), vec![("Pivo".to_string(), 10000, 400)]);
    assert_eq!(v052_sale_lines(&conn, with_addon.id).len(), 2);
    let after = db::get_sale(&conn, with_addon.receipt_no).unwrap().unwrap();
    assert!(receipt::render_receipt_copy(&cfg, &after).contains(&addon.name));
    assert!(receipt::render_receipt_copy(&cfg, &before).contains("Pivo"));
    drop(conn);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn upgrade_config_from_all_released_versions_with_legacy_overrides() {
    for (label, raw) in [
        ("v0.2.0", CONFIG_V0_2_0),
        ("v0.3.1/v0.4.0", CONFIG_V0_4_0),
        ("v0.4.2", CONFIG_V0_4_2),
    ] {
        let dir = unique_temp_dir(&format!("cfg_{}", label.replace(['.', '/'], "_")));
        let mut cfg: Config = toml::from_str(raw)
            .unwrap_or_else(|e| panic!("{label}: config.toml failed to parse: {e}"));
        cfg.base_dir = dir.clone();
        if cfg.cloud.worker_url.trim().is_empty() {
            cfg.cloud.worker_url = DEFAULT_WORKER_URL.into();
        }

        // Plain legacy config.toml must validate and pass VAT self-check.
        cfg.validate()
            .unwrap_or_else(|e| panic!("{label}: plain config failed validate(): {e}"));
        let rates = VatRates::from_cfg(&cfg.vat).unwrap();
        vat::self_check(&rates).unwrap();

        // Now simulate a real production shop's settings_overrides.json written by an
        // older release (including removed keys like cloud.backup_passphrase).
        let overrides = serde_json::json!({
            "server": { "mode": "production", "mock_hardware": false },
            "shop": {
                "name": "Potraviny U Nováků",
                "address": "Hlavní 12, 110 00 Praha 1",
                "ico": "27082440",
                "dic": "CZ27082440"
            },
            "eet": {
                "eic": "CZ27082440",
                "evidencni_jednotka": "11",
                "pokladni_zarizeni": "POKLADNA-1"
            },
            "mail": {
                "enabled": true,
                "report_period": "monthly",
                "smtp_user": "obchod@seznam.cz",
                "accountant_email": "ucetni@example.cz"
            },
            "cloud": {
                "enabled": true,
                "device_id": "shop-01",
                "device_key": "secret-device-key",
                "backup_passphrase": "legacy-removed-field",
                "auto_update": true
            },
            "hardware": {
                "printer_transport": "windows_spooler",
                "printer_port": "EPSON TM-T20III Receipt",
                "printer_cols": 42,
                "drawer_mode": "printer_rj11",
                "pole_transport": "none",
                "scanner_mode": "keyboard_wedge"
            }
        });
        std::fs::write(
            cfg.overrides_path(),
            serde_json::to_string_pretty(&overrides).unwrap(),
        )
        .unwrap();

        cfg.apply_overrides_file();
        assert!(!cfg.settings_lost, "{label}: settings_overrides.json marked lost");
        assert!(
            cfg.settings_problem.is_none(),
            "{label}: unexpected settings_problem: {:?}",
            cfg.settings_problem
        );
        cfg.validate()
            .unwrap_or_else(|e| panic!("{label}: production overrides failed validate(): {e}"));
        assert_eq!(cfg.shop.name, "Potraviny U Nováků");
        assert_eq!(cfg.shop.ico, "27082440");
        assert_eq!(cfg.cloud.worker_url, DEFAULT_WORKER_URL);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
