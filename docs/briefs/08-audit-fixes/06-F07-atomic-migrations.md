# 06 · F07 (P1) — Power cut during an upgrade makes the register unable to start

## Problem

Database upgrades run several statements without a transaction. If the power goes out in the middle, the next start repeats a finished statement, gets "duplicate column name", and crashes every time.

## Result

Every upgrade step runs in one transaction: it happens completely or not at all.

## Before you start

- Brief 05 is finished and committed.
- `git status --short` prints nothing.

## Files

- `pos-app/src/db.rs`

## Step 1 — make the 9 edits

Easiest way (check first, then apply):

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F07
```

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F07 --apply
```

If Python is not available, do the edits by hand, exactly as listed under **Edits** at the end of this file. If anything prints `STOP`, stop and report it.

## Step 2 — run the checks

```bash
cargo test -p pos
```

Expected: `test result: ok. 141 passed; 0 failed`. (Linux needs the package `libudev-dev`.)

## Step 3 — commit

```bash
git add -A
```

```bash
git commit -m "Fix F07: Power cut during an upgrade makes the register unable to start"
```

## Do NOT

- Do not change any other file, and do not "clean up" nearby code.
- Do not change the SQL inside the steps. Only the call around it changes.
- Do not edit, skip or delete a failing test. If a test fails, stop and report its full output.

---

## Edits

Each FIND text occurs exactly once in the file. Copy every character, including spaces.

#### Edit 1 — `pos-app/src/db.rs`

FIND:

`````text
    Ok(conn)
}

pub fn migrate(conn: &Connection) -> DbResult<()> {
    conn.execute_batch(
        r#"
`````

REPLACE WITH:

`````text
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
`````

#### Edit 2 — `pos-app/src/db.rs`

FIND:

`````text
    // VAT rates come from config instead of being hardcoded in the schema.
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 2 {
        conn.execute_batch(
            r#"
            CREATE TABLE buttons_v2 (
                position        INTEGER PRIMARY KEY CHECK (position BETWEEN 1 AND 30),
`````

REPLACE WITH:

`````text
    // VAT rates come from config instead of being hardcoded in the schema.
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 2 {
        run_migration(
            conn,
            r#"
            CREATE TABLE buttons_v2 (
                position        INTEGER PRIMARY KEY CHECK (position BETWEEN 1 AND 30),
`````

#### Edit 3 — `pos-app/src/db.rs`

FIND:

`````text
    // subsystem (ops_status) and a ring buffer of diagnostic events (ops_events).
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 3 {
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS ops_status (
                key        TEXT PRIMARY KEY,           -- e.g. "eet_outbox", "last_backup", "last_health"
`````

REPLACE WITH:

`````text
    // subsystem (ops_status) and a ring buffer of diagnostic events (ops_events).
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 3 {
        run_migration(
            conn,
            r#"
            CREATE TABLE IF NOT EXISTS ops_status (
                key        TEXT PRIMARY KEY,           -- e.g. "eet_outbox", "last_backup", "last_health"
`````

#### Edit 4 — `pos-app/src/db.rs`

FIND:

`````text
    // adding it here only, so fresh DBs never hit "duplicate column name".
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 4 {
        conn.execute_batch(
            r#"
            ALTER TABLE sales ADD COLUMN storno_of INTEGER REFERENCES sales(receipt_no);
            CREATE UNIQUE INDEX IF NOT EXISTS idx_sales_storno_of
`````

REPLACE WITH:

`````text
    // adding it here only, so fresh DBs never hit "duplicate column name".
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 4 {
        run_migration(
            conn,
            r#"
            ALTER TABLE sales ADD COLUMN storno_of INTEGER REFERENCES sales(receipt_no);
            CREATE UNIQUE INDEX IF NOT EXISTS idx_sales_storno_of
`````

#### Edit 5 — `pos-app/src/db.rs`

FIND:

`````text
    // Schema v5: barcode catalog for USB HID / serial laser barcode scanners.
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 5 {
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS barcodes (
                code            TEXT PRIMARY KEY,
`````

REPLACE WITH:

`````text
    // Schema v5: barcode catalog for USB HID / serial laser barcode scanners.
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 5 {
        run_migration(
            conn,
            r#"
            CREATE TABLE IF NOT EXISTS barcodes (
                code            TEXT PRIMARY KEY,
`````

#### Edit 6 — `pos-app/src/db.rs`

FIND:

`````text
    // non-secret config snapshot for safe restore).
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 6 {
        conn.execute_batch(
            r#"
            ALTER TABLE sales ADD COLUMN checkout_id TEXT;
            CREATE UNIQUE INDEX IF NOT EXISTS idx_sales_checkout_id
`````

REPLACE WITH:

`````text
    // non-secret config snapshot for safe restore).
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 6 {
        run_migration(
            conn,
            r#"
            ALTER TABLE sales ADD COLUMN checkout_id TEXT;
            CREATE UNIQUE INDEX IF NOT EXISTS idx_sales_checkout_id
`````

#### Edit 7 — `pos-app/src/db.rs`

FIND:

`````text
    // ('resolved' status + resolved_at / resolution_note).
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 7 {
        conn.execute_batch(
            r#"
            CREATE TABLE eet_outbox_v7 (
                id                  INTEGER PRIMARY KEY AUTOINCREMENT,
`````

REPLACE WITH:

`````text
    // ('resolved' status + resolved_at / resolution_note).
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 7 {
        run_migration(
            conn,
            r#"
            CREATE TABLE eet_outbox_v7 (
                id                  INTEGER PRIMARY KEY AUTOINCREMENT,
`````

#### Edit 8 — `pos-app/src/db.rs`

FIND:

`````text
    // powered-off days or multi-day SMTP outages never drop reports.
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 8 {
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS pending_reports (
                report_key       TEXT PRIMARY KEY,
`````

REPLACE WITH:

`````text
    // powered-off days or multi-day SMTP outages never drop reports.
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 8 {
        run_migration(
            conn,
            r#"
            CREATE TABLE IF NOT EXISTS pending_reports (
                report_key       TEXT PRIMARY KEY,
`````

#### Edit 9 — `pos-app/src/db.rs`

FIND:

`````text
        assert_eq!(kh_section(1_000_000, &dic), "A.5");
    }

    #[test]
    fn migration_v4_adds_storno_of_and_failed_status() {
        // Fresh DB reaches latest schema (v8) with storno_of + barcodes + checkout_id + outbox lease/identity + pending_reports.
`````

REPLACE WITH:

`````text
        assert_eq!(kh_section(1_000_000, &dic), "A.5");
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
    fn migration_v4_adds_storno_of_and_failed_status() {
        // Fresh DB reaches latest schema (v8) with storno_of + barcodes + checkout_id + outbox lease/identity + pending_reports.
`````
