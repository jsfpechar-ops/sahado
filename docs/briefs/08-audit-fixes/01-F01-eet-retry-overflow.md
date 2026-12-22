# 01 · F01 (P0) — Register crashes forever after a long internet outage

## Problem

The retry delay is `30 * 2^attempts`. At the 59th attempt the number overflows, the program panics, and the release build aborts. The attempt is never saved, so it crashes again after every restart, even when the internet is back.

## Result

The delay is capped, so any number of attempts gives at most 1 hour.

## Before you start

- You are on a new branch made from commit `6211403` or later.
- `git status --short` prints nothing.

## Files

- `pos-app/src/eet/worker.rs`

## Step 1 — make the 2 edits

Easiest way (check first, then apply):

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F01
```

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F01 --apply
```

If Python is not available, do the edits by hand, exactly as listed under **Edits** at the end of this file. If anything prints `STOP`, stop and report it.

## Step 2 — run the checks

```bash
cargo test -p pos
```

Expected: `test result: ok. 139 passed; 0 failed`. (Linux needs the package `libudev-dev`.)

## Step 3 — commit

```bash
git add -A
```

```bash
git commit -m "Fix F01: Register crashes forever after a long internet outage"
```

## Do NOT

- Do not change any other file, and do not "clean up" nearby code.
- Do not edit, skip or delete a failing test. If a test fails, stop and report its full output.

---

## Edits

Each FIND text occurs exactly once in the file. Copy every character, including spaces.

#### Edit 1 — `pos-app/src/eet/worker.rs`

FIND:

`````text
}

fn backoff_seconds(attempts: i64) -> i64 {
    let base = 30i64 * 2i64.saturating_pow(attempts.max(0) as u32);
    base.min(3600)
}
`````

REPLACE WITH:

`````text
}

fn backoff_seconds(attempts: i64) -> i64 {
    // Cap the exponent: 30 * 2^7 = 3840 s already exceeds the 1 h ceiling.
    // Without the cap the multiplication overflows from attempt 59 and aborts
    // the whole register (release profile uses panic=abort).
    let base = 30i64 * 2i64.pow(attempts.clamp(0, 7) as u32);
    base.min(3600)
}
`````

#### Edit 2 — `pos-app/src/eet/worker.rs`

FIND:

`````text
        self, commit_sale_idempotent_with_identity, EetIdentity, SaleInput, SaleItemInput,
    };

    fn test_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        db::migrate(&conn).unwrap();
`````

REPLACE WITH:

`````text
        self, commit_sale_idempotent_with_identity, EetIdentity, SaleInput, SaleItemInput,
    };

    #[test]
    fn backoff_never_overflows_for_any_attempt_count() {
        assert_eq!(backoff_seconds(0), 30);
        assert_eq!(backoff_seconds(1), 60);
        assert_eq!(backoff_seconds(6), 1920);
        for attempts in [7, 58, 59, 60, 61, 62, 63, 64, 1_000, i64::MAX] {
            assert_eq!(backoff_seconds(attempts), 3600, "attempts={attempts}");
            // The exact computation claim_outbox_row does must stay in range.
            let _ = OffsetDateTime::now_utc() + time::Duration::seconds(backoff_seconds(attempts));
        }
        assert_eq!(backoff_seconds(-5), 30);
    }

    fn test_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        db::migrate(&conn).unwrap();
`````
