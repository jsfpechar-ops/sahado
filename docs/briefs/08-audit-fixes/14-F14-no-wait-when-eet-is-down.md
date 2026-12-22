# 14 · F14 (P2) — Every sale waits 2 seconds while EET is down

## Problem

Each sale tries to reach EET first and waits up to 2 seconds before printing, even when the previous attempt just failed.

## Result

After a network failure, checkout does not wait for the next 60 seconds. The background worker keeps sending, so no receipt is lost.

## Before you start

- Brief 13 is finished and committed.
- `git status --short` prints nothing.

## Files

- `pos-app/src/eet/worker.rs`
- `pos-app/src/web/mod.rs`

## Step 1 — make the 6 edits

Easiest way (check first, then apply):

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F14
```

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F14 --apply
```

If Python is not available, do the edits by hand, exactly as listed under **Edits** at the end of this file. If anything prints `STOP`, stop and report it.

## Step 2 — run the checks

```bash
cargo test -p pos
```

Expected: `test result: ok. 149 passed; 0 failed`. (Linux needs the package `libudev-dev`.)

## Step 3 — commit

```bash
git add -A
```

```bash
git commit -m "Fix F14: Every sale waits 2 seconds while EET is down"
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
}

fn backoff_seconds(attempts: i64) -> i64 {
    // Cap the exponent: 30 * 2^7 = 3840 s already exceeds the 1 h ceiling.
    // Without the cap the multiplication overflows from attempt 59 and aborts
`````

REPLACE WITH:

`````text
    }
}

/// Unix time until which checkout must not wait for EET, because the last
/// attempt failed on the network. The background worker keeps retrying.
static CHECKOUT_SKIP_UNTIL: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
const CHECKOUT_SKIP_SECS: i64 = 60;

/// May checkout wait (max `send_timeout_ms`) for the EET answer right now?
pub fn checkout_may_wait_for_eet() -> bool {
    OffsetDateTime::now_utc().unix_timestamp()
        >= CHECKOUT_SKIP_UNTIL.load(std::sync::atomic::Ordering::Relaxed)
}

fn note_eet_network_result(reachable: bool) {
    let until = if reachable {
        0
    } else {
        OffsetDateTime::now_utc().unix_timestamp() + CHECKOUT_SKIP_SECS
    };
    CHECKOUT_SKIP_UNTIL.store(until, std::sync::atomic::Ordering::Relaxed);
}

fn backoff_seconds(attempts: i64) -> i64 {
    // Cap the exponent: 30 * 2^7 = 3840 s already exceeds the 1 h ceiling.
    // Without the cap the multiplication overflows from attempt 59 and aborts
`````

#### Edit 2 — `pos-app/src/eet/worker.rs`

FIND:

`````text
        .await
    {
        Ok(resp) => match resp.text().await {
            Ok(t) => t,
            Err(e) => {
                let msg = e.to_string();
                {
                    let mut db = state.db.lock().unwrap();
`````

REPLACE WITH:

`````text
        .await
    {
        Ok(resp) => match resp.text().await {
            Ok(t) => {
                note_eet_network_result(true);
                t
            }
            Err(e) => {
                note_eet_network_result(false);
                let msg = e.to_string();
                {
                    let mut db = state.db.lock().unwrap();
`````

#### Edit 3 — `pos-app/src/eet/worker.rs`

FIND:

`````text
            }
        },
        Err(e) => {
            let msg = e.to_string();
            {
                let mut db = state.db.lock().unwrap();
`````

REPLACE WITH:

`````text
            }
        },
        Err(e) => {
            note_eet_network_result(false);
            let msg = e.to_string();
            {
                let mut db = state.db.lock().unwrap();
`````

#### Edit 4 — `pos-app/src/eet/worker.rs`

FIND:

`````text
        self, commit_sale_idempotent_with_identity, EetIdentity, SaleInput, SaleItemInput,
    };

    #[test]
    fn backoff_never_overflows_for_any_attempt_count() {
        assert_eq!(backoff_seconds(0), 30);
`````

REPLACE WITH:

`````text
        self, commit_sale_idempotent_with_identity, EetIdentity, SaleInput, SaleItemInput,
    };

    #[test]
    fn checkout_stops_waiting_after_network_failure_and_resumes_after_success() {
        note_eet_network_result(false);
        assert!(!checkout_may_wait_for_eet());
        note_eet_network_result(true);
        assert!(checkout_may_wait_for_eet());
    }

    #[test]
    fn backoff_never_overflows_for_any_attempt_count() {
        assert_eq!(backoff_seconds(0), 30);
`````

#### Edit 5 — `pos-app/src/web/mod.rs`

FIND:

`````text
        )
        .unwrap_or(0)
    };
    if outbox_id > 0 {
        if let Ok(pok) = eet_worker::send_outbox_row(&s, outbox_id).await {
            sale.pok_code = Some(pok);
        }
`````

REPLACE WITH:

`````text
        )
        .unwrap_or(0)
    };
    if outbox_id > 0 && eet_worker::checkout_may_wait_for_eet() {
        if let Ok(pok) = eet_worker::send_outbox_row(&s, outbox_id).await {
            sale.pok_code = Some(pok);
        }
`````

#### Edit 6 — `pos-app/src/web/mod.rs`

FIND:

`````text
        .unwrap_or(0)
    };
    // C-8a: POK before rendering (a storno now returns its real pok, not null).
    if outbox_id > 0 {
        if let Ok(pok) = eet_worker::send_outbox_row(&s, outbox_id).await {
            sale.pok_code = Some(pok);
        }
`````

REPLACE WITH:

`````text
        .unwrap_or(0)
    };
    // C-8a: POK before rendering (a storno now returns its real pok, not null).
    if outbox_id > 0 && eet_worker::checkout_may_wait_for_eet() {
        if let Ok(pok) = eet_worker::send_outbox_row(&s, outbox_id).await {
            sale.pok_code = Some(pok);
        }
`````
