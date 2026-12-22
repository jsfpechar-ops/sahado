# 07 · F25 (P3) — Receipt lists get slower every year

## Problem

The database has no index for finding the items of a sale, so it reads the whole table each time. At 150 000 sales every receipt list took about 0.2 s.

## Result

New database version 9 with three indexes. Three existing tests expect version 8 and are updated too.

## Before you start

- Brief 06 is finished and committed.
- `git status --short` prints nothing.

## Files

- `pos-app/src/db.rs`
- `pos-app/src/ops.rs`

## Step 1 — make the 4 edits

Easiest way (check first, then apply):

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F25
```

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F25 --apply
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
git commit -m "Fix F25: Receipt lists get slower every year"
```

## Do NOT

- Do not change any other file, and do not "clean up" nearby code.
- Do not edit, skip or delete a failing test. If a test fails, stop and report its full output.

---

## Edits

Each FIND text occurs exactly once in the file. Copy every character, including spaces.

#### Edit 1 — `pos-app/src/db.rs`

FIND:

`````text
            "#,
        )?;
    }
    Ok(())
}
`````

REPLACE WITH:

`````text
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
    Ok(())
}
`````

#### Edit 2 — `pos-app/src/db.rs`

FIND:

`````text
    #[test]
    fn migration_v4_adds_storno_of_and_failed_status() {
        // Fresh DB reaches latest schema (v8) with storno_of + barcodes + checkout_id + outbox lease/identity + pending_reports.
        let conn = test_conn();
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 8);
        let cols: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('sales') WHERE name='storno_of'",
`````

REPLACE WITH:

`````text
    #[test]
    fn migration_v4_adds_storno_of_and_failed_status() {
        // Fresh DB reaches latest schema (v9) with storno_of + barcodes + checkout_id + outbox lease/identity + pending_reports.
        let conn = test_conn();
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 9);
        let cols: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('sales') WHERE name='storno_of'",
`````

#### Edit 3 — `pos-app/src/db.rs`

FIND:

`````text
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 8);
        // Outbox row survived the rebuild with its id and payload intact.
        let (id, uuid, status): (i64, String, String) = conn
            .query_row(
`````

REPLACE WITH:

`````text
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 9);
        // Outbox row survived the rebuild with its id and payload intact.
        let (id, uuid, status): (i64, String, String) = conn
            .query_row(
`````

#### Edit 4 — `pos-app/src/ops.rs`

FIND:

`````text
        conn.execute_batch("PRAGMA user_version = 2;").unwrap();
        db::migrate(&conn).unwrap();
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(version, 8);
        for table in ["ops_status", "ops_events"] {
            let n: i64 = conn
                .query_row(
`````

REPLACE WITH:

`````text
        conn.execute_batch("PRAGMA user_version = 2;").unwrap();
        db::migrate(&conn).unwrap();
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(version, 9);
        for table in ["ops_status", "ops_events"] {
            let n: i64 = conn
                .query_row(
`````
