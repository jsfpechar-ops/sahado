# Brief 03 — Consolidated ops loop, boot self-checks, maintenance-window updates

Depends on: brief 01 (uses `crate::ops::{record, set_status}`). Read
`docs/AGENTIC_OPS.md` first. Follow this brief literally — do not redesign.

## Goal

1. One ops scheduler task owns periodic health/self-checks and the
   maintenance-window update logic.
2. Boot self-checks extend beyond VAT: DB integrity, EET cert present +
   expiry, free disk space. Failures become `ops_status` rows + error codes,
   never a crash of the web server.
3. Updates are **downloaded and sha256-verified in the background**, but the
   binary swap happens ONLY inside the maintenance window 03:00–05:00 local
   time. Mid-day, the app never swaps its own binary (`auto_update` stays
   `false` — do not change that default).

## Files to create/change

- NEW `pos-app/src/ops.rs` — extend the module from brief 01 (keep its API).
- `pos-app/src/main.rs` — register `mod ops;`, spawn `ops::run_ops_loop`,
  call `ops::boot_self_check(&state)` after DB open.
- `pos-app/src/updater.rs` — add `download_staged()` (no swap) and
  `apply_staged()`; refactor `apply_update` to reuse them. Do NOT change
  `GITHUB_REPO`, sha256 enforcement, marker logic, or rollback.
- `pos-app/src/config.rs` — add optional `[ops]` section (all fields with
  serde defaults so existing config.toml keeps working):
  ```toml
  [ops]
  maintenance_window_start = "03:00"   # local time, HH:MM
  maintenance_window_end   = "05:00"
  check_interval_secs = 60
  ```
  Add `OpsCfg { maintenance_window_start: String, maintenance_window_end: String, check_interval_secs: u64 }`
  with `Default`, field `pub ops: OpsCfg` on `Config` with `#[serde(default)]`.

## Exact pieces to implement

### `ops.rs` additions

```rust
/// True when local time-of-day is inside [start, end) (handles overnight windows).
pub fn in_maintenance_window(now_local: time::OffsetDateTime, start: &str, end: &str) -> bool;

pub fn boot_self_check(state: &Arc<AppState>) {
    // DB: PRAGMA quick_check -> set_status("db", ...) / record OPS_BOOT_CHECK_FAIL on failure
    // cert: signer.is_none() -> EET_CERT_MISSING; cert_not_after < 30 days -> EET_CERT_EXPIRY warn
    // disk: free space on data_dir volume < 500 MB -> warn record
    // each check sets ops_status key and tracing::info/warn
}

pub async fn run_ops_loop(state: Arc<AppState>) {
    // loop { sleep(check_interval_secs)
    //   1. refresh eet outbox counts into ops_status (eet_pending/eet_retry/eet_waiting)
    //   2. if cloud enabled: nothing here (cloud.rs already does health/backup) — only update check:
    //      every 6h: updater::check_latest -> if newer: download_staged() (verify sha256, write <exe>.new + marker staged info in ops_status "update_staged")
    //      if in_maintenance_window(...) and staged file exists and verified: updater::apply_staged() -> record UPDATE_APPLY_FAIL on error
    //      NEVER call apply_update() outside the window.
    // }
}
```

### `updater.rs` additions (keep existing functions intact)

```rust
/// Download + sha256-verify into `<exe>.new` WITHOUT swapping. Returns Ok(tag) if staged.
pub async fn download_staged(state: &Arc<AppState>) -> Result<String, String>;

/// Swap staged `<exe>.new` over the running exe using the SAME marker+rename
/// logic as apply_update (current -> .old, staged -> current). Reuse code;
/// do not duplicate the swap.
pub async fn apply_staged(state: &Arc<AppState>) -> Result<String, String>;

/// Refactor apply_update to: check_latest -> download_staged -> apply_staged.
/// Keep its external behavior and error strings compatible.
```

### `main.rs` changes

- Add `mod ops;` (alphabetical, after `mod mailer;`).
- After `updater::finalize_pending_update();` and after the cert-expiry
  block, add: `ops::boot_self_check(&state);`
- After the three existing `tokio::spawn(...)` lines add:
  `tokio::spawn(ops::run_ops_loop(state.clone()));`
- Do NOT remove the existing eet/mailer/cloud loops — brief says consolidate
  *scheduling of new checks*, existing loops keep working. (If you find a clean
  way to move their status reporting into ops.rs without changing behavior,
  you may, but it is optional.)

## Maintenance-window rule (important)

- Window default 03:00–05:00 local. Parse "HH:MM". Handle wrap-around
  (e.g. 23:00–02:00) correctly — unit-test it.
- Outside the window: download/verify is allowed, swap is FORBIDDEN.
- The swap requires a restart to take effect — after `apply_staged` the
  process must exit gracefully so the Windows Service (brief 05) restarts
  it: implement as `record(...)` + `std::process::exit(0)` ONLY when the swap
  succeeded and we are inside the window. Log loudly before exiting.
- `/admin` shows "aktualizace připravena, aplikuje se v 03:00–05:00" via
  `ops_status["update_staged"]` — brief 02's dashboard reads ops_status, so
  just set the status; no admin.html change needed here.

## Tests (add to `ops.rs` / `updater.rs` test modules)

- `in_maintenance_window`: 03:30 inside 03:00–05:00 → true; 12:00 → false;
  23:30 inside 23:00–02:00 → true; 01:00 inside 23:00–02:00 → true;
  05:00 with 03:00–05:00 → false (end exclusive); malformed strings → false.
- `download_staged`/`apply_staged` are network/filesystem heavy — do NOT unit
  test the swap; test only that `apply_update` refactor keeps
  `parse_version` tests passing and that sha256 mismatch path refuses (feed a
  bad digest via a small helper if refactor allows; otherwise skip).
- Boot self-check on a temp DB: `boot_self_check` sets `db` status ok.

## Do NOT

- Do not set `auto_update = true` anywhere.
- Do not swap the exe outside the window, ever.
- Do not remove the sha256 verification.
- Do not change `GITHUB_REPO`.
- Do not touch sales/EET signing code paths.

## Acceptance

- `cargo test -p pos` green (old 28 + new).
- `cargo run -p pos`: logs show boot self-check lines; `/api/admin/ops`
  contains `eet_pending` etc. and `db` status ok.
- Simulate: set `[ops] maintenance_window_start/end` to a window covering
  "now" in playground with cloud pointing at the real worker → staged update
  downloads, sha256-verified, swaps, process exits 0. (Manual drill; not an
  automated test.)
