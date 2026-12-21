# Brief 07 — Master CTO Audit & Bug-Fix Hardening Specification (`sahado`)

> **Audience:** Literal AI executor (e.g. Mistral Vibe). Follow every instruction
> **literally and in exact order**. Do not improvise, redesign, invent features,
> add crates, or skip unit tests. If anything contradicts the actual codebase,
> **STOP** and report the conflict before guessing.

---

## 0. Global Hard Rules (Violating Any Rule Is a Regression)

1. **Radical Simplicity & Offline-First Checkout:** This cash register is operated daily by non-technical shopkeepers. Checkout MUST stay dead-simple and MUST NEVER block or crash if internet, EET, printer, pole display, SMTP, or Cloudflare is offline. Users never hand-edit `config.toml`.
2. **Pure Rust Only — NO New Crates:** Every Rust change MUST pass `cargo test -p pos` AND cross-compile to Windows (`cargo xwin build --release --target x86_64-pc-windows-msvc`) with zero native C/OpenSSL dependencies and **zero new crates added to `Cargo.toml`**.
3. **Zero Runtime Panics:** `[profile.release]` in root `Cargo.toml` sets `panic = "abort"`. Any panic kills `pos.exe` mid-checkout. NEVER slice UTF-8 strings by byte index (`&s[..n]`), NEVER leave `assert!` in request/DB/VAT code paths, and NEVER `.unwrap()` on user input, DB rows, file I/O, or network payloads.
4. **Execute Wave by Wave (Wave 1 → Wave 2 → Wave 3 → Wave 4):** After each Wave, run the Wave's verification commands until 100% green with **zero compiler warnings**, then commit that Wave cleanly before starting the next.
5. **`cloud.auto_update` Stays `false` by Default:** Never change the default in `config.toml` or `CloudCfg::default()`.
6. **UI Language Is Czech:** All user-facing UI labels, toasts, and error messages stay in plain Czech.

---

## 1. Master Findings Inventory (51 Verified Items: 41 Original + 10 CTO Additions)

### Critical (`C-1`..`C-11` + `N-1`..`N-4`)
- **C-1 (`pos-app/src/cloud.rs` — `restore_latest`):** `std::fs::rename` over an open SQLite WAL `pos.db` fails on Windows (`ERROR_SHARING_VIOLATION` os error 32) and corrupts Unix WAL/SHM state; `std::fs::copy` on a live WAL file misses uncheckpointed frames.
- **C-2 (`pos-app/src/config.rs` — `save_overrides`):** Writes `/admin` overrides without `validate()`, so one invalid field bricks the next boot. Also mutates `server.mode` / `mock_hardware` in RAM without reopening `state.db`, causing split-brain where Production EET writes into `pos_playground.db`.
- **C-3 (`pos-app/src/cloud.rs` — `encrypt_db_snapshot`):** Holds global `state.db.lock()` across `Backup::run_to_completion(5, 50ms)` (freezing checkout ~10 s per 4 MB) and runs synchronous SQLite backup + 64 MiB Argon2id directly on an async Tokio worker thread without `spawn_blocking`.
- **C-4 (`pos-app/src/receipt.rs` — `render_receipt`):** Byte-slices `&it.label[..20]` on UTF-8 Czech text (panics and aborts `pos.exe` mid-checkout when a 2-byte Czech char straddles byte 20); uses `s.len()` in `center()` and Unicode `…` (missing in CP852).
- **C-5 (`pos-app/src/mailer.rs` — `build_prehled_dph_csv`):** Filters `WHERE ... AND is_storno=0`, so stornos never deduct from cash, card, VAT bases, VAT amounts, or total (overstating monthly VAT liability), drops storno-only days, and emits a trailing `;` (14 columns vs 13 headers).
- **C-6 (`pos-app/src/receipt.rs`, `db.rs`, `mailer.rs`):**
  - **C-6a:** `pretty_ts` formats UTC onto receipts instead of Prague local time (off by 1–2 h).
  - **C-6b:** `render_receipt` prints `Zjednodušený daňový doklad` for receipts `> 10 000 Kč` incl. VAT (violates § 30 ZDPH; must be `Daňový doklad`, or `Opravný daňový doklad (STORNO)` for stornos).
  - **C-6c:** `substr(ts, 1, 10)` slices UTC dates while comparing against local dates, shifting `00:00`–`02:00` CET/CEST sales into the previous day.
  - **C-6d:** `kh_section` marks consumer sales `> 10 000 Kč` *without* `buyer_dic` as `'A.4'` (Czech KH Section A.4 requires `dic_odb`; consumer >10k without DIČ belongs in `'A.5'`), and `build_doklady_a4_csv` omits `Osvobozeno_0` and `Puvodni_doklad`.
- **C-7 (`pos-app/src/main.rs`):** Never sets CWD to `exe_dir()` before `Config::load_with_overrides()`. Windows background tasks/services start in `C:\Windows\System32`, breaking relative `data_dir` and `cert_path`.
- **C-8 (`pos-app/src/web/mod.rs`, `eet/worker.rs`, `eet/xml.rs`):**
  - **C-8a:** `api_sale` and `api_storno` render the receipt *before* refreshing `sale.pok_code`, printing `"offline fronta"` even when online EET succeeded (and `api_storno` always returns `"pok": null`).
  - **C-8b:** `eet/xml.rs` hardcodes `prvni_zaslani="true"` and `worker.rs` reuses `message_uuid` on retries, violating EET 2.0 v4 (retries require `prvni_zaslani="false"` and a fresh `uuid_zpravy`).
  - **C-8c:** `commit_sale` sets `next_retry_at = ts` (immediately due), letting `run_outbox_worker` race with `api_sale` fast-path send; AND `run_outbox_worker` calls `mark_failed()` after `NoSigner`, overwriting `'waiting_for_cert'` back to `'retry'` and double-incrementing `attempts`!
- **C-9 (`pos-app/src/web/mod.rs`, `config.rs`):** Split-brain EET config: `api_post_settings` writes `eic`/`evidencni_jednotka`/`pokladni_zarizeni` only to SQLite while `send_outbox_row` & `api_upload_cert` read `AppState.config.eet`, and `.p12` password is only kept in RAM (lost on every restart).
- **C-10 (`pos-app/src/web/mod.rs`, `db.rs` — `api_storno`):** Nothing blocks stornoing an existing storno or stornoing the same `receipt_no` twice.
- **C-11 (`pos-app/src/hardware/windows_shop.rs`, `web/mod.rs`):**
  - **C-11a:** `print_receipt` unconditionally appends `drawer_kick_bytes()`, popping the cash drawer on Card sales, Stornos, and Reprints (and pulsing twice on Cash sales).
  - **C-11b:** Sends raw UTF-8 to ESC/POS printer and pole display without `ESC @`, `ESC t` CP852/Win1250 encoding, or feed lines before `GS V` cut.
  - **C-11c:** `POST /api/print/{receipt_no}` calls `db::get_sale_by_id(&db, no)` (`WHERE id=?1`) instead of `db::get_sale(&db, no)` (`WHERE receipt_no=?1`).
- **N-1 (`pos-app/src/vat.rs`):** `split_vat_inclusive` has `assert!(rate <= 99)` (aborts in release), and `parse_czk` accepts values up to `i64::MAX` (can overflow `i64` in `VatSummary::from_lines` and violate EET v4 `CastkaType` `< 100 000 000 Kč`).
- **N-2 (`pos-app/src/web/static/admin.html:376`):** `setInterval(refresh, 10000)` overwrites every admin form `<input>` every 10 seconds while the user is typing!
- **N-3 (`deploy/install.ps1`, `deploy/uninstall.ps1`):** `sc.exe create POS` runs `pos.exe --service` directly under Windows SCM without a SCM dispatcher, causing **Windows Error 1053** kill after 30 s!
- **N-4 (`pos-app/src/db.rs`, `receipt.rs`, `mailer.rs`):** `time::OffsetDateTime::now_local()` / `UtcOffset::current_local_offset()` ALWAYS return `Err(IndeterminateOffset)` in multi-threaded Tokio and `cargo test` on Unix (macOS/Linux), silently falling back to UTC or wrong winter-only `+01:00` in summer CEST!

### High (`H-1`..`H-14` + `N-5`..`N-8`)
- **H-1 (`pos-app/src/eet/p12val.rs`):** `p12 = "0.6"` cannot parse modern OpenSSL 3 / Windows 11 PBES2 (`AES-256-CBC` + `HMAC-SHA-256`) `.p12` files; must detect PBES2 OID `1.2.840.113549.1.5.13` and return an actionable Czech instruction (while keeping `p12 = "0.6"` — zero new crates — since GFŘ CA EET issues legacy 3DES/RC2/SHA-1 `.p12` files).
- **H-2 (`pos-app/src/cloud.rs` — `daily_summary`):** Sends haléře inside `*_czk` fields (`100×` inflation) and filters `WHEN is_storno=0` (ignoring stornos).
- **H-3 (`pos-app/src/config.rs`):** Relative paths (`data_dir`, `db_path`, `backup_dir`, `log_dir`, `overrides_path`, `cert_path`) rely on process CWD instead of `Config.base_dir`.
- **H-4 (`pos-app/src/config.rs` — `apply_override_json`):** Empty-string `""` overrides can clobber `POS_*` env-var secrets, and `mail`/`cloud` lookups share a single `.or_else` loop.
- **H-5 (`.cargo/config.toml`):** Missing `+crt-static` for `x86_64-pc-windows-msvc` (risks `VCRUNTIME140.dll` missing error on clean Windows PCs).
- **H-6 (`pos-app/src/main.rs` — `build_http_client`, `mailer.rs` — `build_transport`):** HTTP client has `connect_timeout(2000ms)` and **no overall `.timeout(...)`**; SMTP transport has no timeout.
- **H-7 (`pos-app/src/ops.rs`, `cloud.rs`, `updater.rs`):** `ops::run_ops_loop` ignores `auto_update = false`; duplicate `maybe_auto_update` in `cloud.rs` bypasses maintenance window; private GitHub repos 404 without optional `POS_GITHUB_TOKEN`; no `--version` smoke test or pre-swap DB backup; `.or_else(|| assets.first())` could download `SHA256SUMS` as `.exe`.
- **H-8 (`pos-app/src/mailer.rs`, `main.rs`):** `cert_expiry_check` uses exact `[30, 14, 3].contains(&days_left)` (missed if PC is off that day); `upsert_eet_config` uses `ON CONFLICT DO NOTHING` and boot doesn't clear stale `cert_not_after`.
- **H-9 (`pos-app/src/ops.rs` — `free_space_bytes`):** `fsutil` parser breaks on Czech locale thousands spaces (`45 123 456 789` -> `45` bytes -> permanent false disk warning) and requires Admin privileges.
- **H-10 (`pos-app/src/web/mod.rs`):** `POST /api/admin/test-sale` runs in `production` mode (pollutes live DB & Finanční správa!), and `POST /api/*` routes lack CSRF protection.
- **H-11 (`pos-app/src/eet/worker.rs`, `xml.rs`):** `eet_datetime` appends `Z` without `.to_offset(UtcOffset::UTC)`; `extract_error` misses non-`v4:` prefixes and SOAP `<Fault>`; permanent GFŘ errors retry forever instead of moving to `'failed'`.
- **H-12 (`cloud-helper/src/index.js` — `GET /`):** HTML dashboard publicly exposes daily revenue, cash totals, and device health with zero auth.
- **H-13 (`cloud-helper/src/index.js`):** Stores haléře as `*_czk` (`100×` error on dashboard).
- **H-14 (`cloud-helper/src/index.js`):** `handleBackupLatest` uses unpaginated `BACKUPS_BUCKET.list()` instead of D1 `backups`, and never prunes old R2 backups.
- **N-5 (`pos-app/src/ops.rs:237`):** `std::process::exit(0)` after OTA binary swap prevents Windows Scheduled Task / SCM auto-restart (must exit non-zero, e.g. `42`).
- **N-6 (`pos-app/src/web/mod.rs` — `api_storno`):** Prints unconditionally ignoring `printer_enabled`, skips `HwPrintFail` logging, and never updates pole display.
- **N-7 (`pos-app/Cargo.toml`):** Duplicate `[profile.release]` in workspace member causes a Cargo warning on every build/test.
- **N-8 (`pos-app/src/eet/worker.rs`, `ops.rs`, `web/mod.rs`, `admin.html`):** Duplicate outbox `ops_status` refresh logic, and neither surfaces `eet_failed` count to `/admin` or cloud health!

### Medium (`M-1`..`M-11` + `N-9`, `N-10`)
- **M-1 (`pos-app/src/cloud.rs` — `run_cloud_loop`):** Marks `last_daily = today` *before* upload succeeds and only pushes `yesterday` (missing weekend/offline days).
- **M-2 (`pos-app/src/cloud.rs` — `daily_summary`):** Slices UTC `ts` against local dates (resolved together with `C-6c` / `N-4`).
- **M-3 (`pos-app/src/logfile.rs`):** Splits writes at exact byte `max_bytes`, slicing log lines and multi-byte UTF-8 chars across rotated files.
- **M-4 (`pos-app/src/ops.rs` — `lowspec`):** `.is_ok()` treats `POS_LOWSPEC=0` or `false` as enabled.
- **M-5 (`pos-app/src/db.rs` — `commit_sale`):** Uses `assert!(vat.is_consistent())` (panics in release) and lacks DB-layer empty-items check.
- **M-6 (`pos-app/src/eet/p12val.rs`, `signer.rs`):** Blindly picks `certs.first()` instead of matching the leaf certificate to the private key (`!cert.is_ca()`).
- **M-7 (`pos-app/src/web/mod.rs`):** `buyer_ico`/`buyer_dic` not validated as `[A-Za-z0-9]` (CSV `;`/newline injection), and `api_resend_month` doesn't validate `(1..=12).contains(&m)`.
- **M-8 (`cloud-helper/src/index.js` — `authenticate`):** `X-Device-Id` not validated against `SAFE_NAME_RE` or `<= 64` chars.
- **M-9 (`cloud-helper/src/index.js` — `scheduled`, `handleHealth`):** Fires `stale` alert 30 min after evening shutdown and never auto-acknowledges recovered alerts.
- **M-10 (`cloud-helper/src/index.js`):** Unused `GET /api/update/manifest` diverges from `updater.rs`.
- **M-11 (`pos-app/src/web/mod.rs`, `index.html`, `setup.html`):** `setup_completeness` requires `mail_ok == true`, blocking cashier use before SMTP setup.
- **N-9 (`pos-app/src/web/mod.rs` — `api_sale`):** Whitespace-only `buyer_ico`/`buyer_dic` (`"   "`) pass `.filter(|v| !v.is_empty())` and get stored as non-empty.
- **N-10 (`pos-app/src/web/static/app.js`):** `btn-add` allows `NaN`/`<=0` prices (e.g. clicking `,` alone); `commitSale` lacks `try/catch` and `inFlight` lock; `#pay-confirm` / `#storno-confirm` can be double-clicked; no desktop keyboard numpad listener (`0-9`, `,`, `Backspace`, `Enter`).

### Low (`L-1`..`L-5`)
- **L-1 (`pos-app/src/ops.rs`):** `03:00–05:00` maintenance window never triggers if shop powers off PC at night (add first-tick cold-morning-boot apply when `auto_update == true` and today's sales == `0`).
- **L-2 (`pos-app/src/cloud.rs` — `upload_backup`):** Reports Worker response `body.len()` instead of uploaded ciphertext `blob.len()`.
- **L-3 (`pos-app/src/main.rs`, `config.rs`, `config.toml`):** Hardcodes `"COM4"`/`"COM3"` instead of reading `[hardware]` config.
- **L-4 (`pos-app/src/hardware/mock.rs`):** `hardware_mock.log` never rotates.
- **L-5 (`cloud-helper/src/index.js` — `handleBackupPost`):** No 50 MB size guard before buffering `arrayBuffer()`.

---

## 2. Implementation Plan — 4 Sequential Waves

---

# WAVE 1 — Core Correctness, Prague Clock, VAT/Receipt Safety, DB Schema v4 & Accountant Reports
**Tasks 1, 5, 6** (`vat.rs`, `db.rs`, `receipt.rs`, `mailer.rs`, plus `ops.rs` migration test update and `web/mod.rs` `SaleInput` compile sync).

### TASK 1: Prague Timezone Helper, VAT Bounds, UTF-8 Receipt Safety & § 30 ZDPH Titles (`C-4`, `C-6a`, `C-6b`, `C-6c`, `N-1`, `N-4`)

#### 1A. `pos-app/src/db.rs` — Deterministic Pure-Rust Prague Clock (`N-4`, `C-6c`)
Add these public helpers to `pos-app/src/db.rs` (do NOT use `OffsetDateTime::now_local()` directly because it returns `Err(IndeterminateOffset)` in multi-threaded Tokio and `cargo test` on Unix!):

```rust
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
```

#### 1B. `pos-app/src/vat.rs` — Remove Release `assert!` & Guard Overflow (`N-1`)
1. In `split_vat_inclusive(celkem_hale: i64, rate: u8) -> (i64, i64)`:
   - Replace `assert!(rate <= 99, "unsupported VAT rate {rate}");` with `if rate == 0 || rate > 99 || celkem_hale == 0 { return (celkem_hale, 0); }` (note: `VatSummary::from_lines` already rejects any rate not in `rates`, which validates `1..=99`).
2. Add constant `pub const MAX_AMOUNT_HALE: i64 = 99_999_999_99;` (99 999 999,99 Kč — strictly below EET v4 `CastkaType` maxExclusive `100000000` and prevents `i64` overflow).
3. In `parse_czk(input: &str) -> Option<i64>`:
   - Reject values `> MAX_AMOUNT_HALE` (return `None`).
4. In `VatSummary::from_lines`:
   - Use checked additions (`checked_add`) or validate `total.abs() <= MAX_AMOUNT_HALE` and `s.celkem.abs() <= MAX_AMOUNT_HALE`, returning `Err("částka přesahuje povolený limit".into())` on overflow.
5. **Unit tests (`vat.rs`):**
   - `parse_czk("100000000")` -> `None`; `parse_czk("99999999.99")` -> `Some(9_999_999_999)`.
   - `split_vat_inclusive(10_000, 100)` does not panic.

#### 1C. `pos-app/src/receipt.rs` — UTF-8 Safe Truncation, Prague Clock & § 30 ZDPH Titles (`C-4`, `C-6a`, `C-6b`)
1. Replace `&it.label[..20]` with char-boundary-safe truncation + ASCII `"..."`:
   ```rust
   let name = if it.label.chars().count() > 20 {
       let truncated: String = it.label.chars().take(17).collect();
       format!("{truncated}...")
   } else {
       it.label.clone()
   };
   ```
2. In `center(s: &str, w: usize)`:
   ```rust
   let len = s.chars().count();
   if len >= w {
       return s.to_string();
   }
   let pad = (w - len) / 2;
   format!("{}{}", " ".repeat(pad), s)
   ```
3. Fix document title in `render_receipt`:
   ```rust
   if sale.is_storno {
       out.push_str("Opravný daňový doklad (STORNO)\n");
   } else if sale.total_hale.abs() > 1_000_000
       || sale.buyer_ico.is_some()
       || sale.buyer_dic.is_some()
   {
       out.push_str("Daňový doklad\n");
   } else {
       out.push_str("Zjednodušený daňový doklad\n");
   }
   ```
   Also, when `sale.is_storno` and `sale.storno_of.is_some()`, print `format!("K účtence č.: {}\n", orig)` right after `Účtenka č.: ...`!
4. Fix `pretty_ts(rfc3339: &str)`:
   ```rust
   fn pretty_ts(rfc3339: &str) -> String {
       use time::format_description::well_known::Rfc3339;
       match time::OffsetDateTime::parse(rfc3339, &Rfc3339) {
           Ok(dt) => crate::db::to_prague(dt)
               .format(&time::macros::format_description!(
                   "[day].[month].[year] [hour]:[minute]:[second]"
               ))
               .unwrap_or_else(|_| rfc3339.to_string()),
           Err(_) => rfc3339.to_string(),
       }
   }
   ```
5. **Unit tests (`receipt.rs`):**
   - Item labeled `"Čerstvé pečivo slané velké"` (multi-byte Czech char straddling byte 20) renders without panic and ends with `"..."` (no Unicode `…`).
   - `center("Účtenka", 11)` pads by char count (`"  Účtenka"`), not byte length.
   - `total_hale = 1_500_000` -> contains `"Daňový doklad\n"` and NOT `"Zjednodušený"`; `total_hale = 25_000` (no buyer ICO/DIC) -> contains `"Zjednodušený daňový doklad"`; `is_storno = true` -> contains `"Opravný daňový doklad (STORNO)"`.
   - `pretty_ts("2026-01-15T10:00:00Z") == "15.01.2026 11:00:00"` (CET +01:00) and `pretty_ts("2026-07-15T10:00:00Z") == "15.07.2026 12:00:00"` (CEST +02:00).

---

### TASK 5: DB Schema v4, Double-Storno Guard, KH A.4 Rules & Remove Release `assert!` (`C-6d`, `C-10`, `M-5`)

**Files:** `pos-app/src/db.rs`, `pos-app/src/web/mod.rs` (caller updates), `pos-app/src/ops.rs` (update `assert_eq!(version, 4)` in existing migration test)

1. **Migration v4 (`pos-app/src/db.rs` — `migrate`):**
   - **DO NOT** add `storno_of` to the initial `CREATE TABLE IF NOT EXISTS sales` block at the top of `migrate()` (otherwise fresh DBs crash on `ALTER TABLE` with `duplicate column name: storno_of`).
   - After the `if version < 3` block, read `version` again and add:
     ```rust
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
     ```
   - Update `pos-app/src/ops.rs` test `migration_from_user_version_2_creates_ops_tables`: change `assert_eq!(version, 3);` to `assert_eq!(version, 4);`.
2. **Add `pub storno_of: Option<i64>`** to `SaleInput` and `Sale`.
   - Update `get_sale` SQL to `SELECT ..., pok_code, storno_of FROM sales WHERE receipt_no = ?1` and populate `storno_of: row.get(15)?`.
   - Update `SaleInput` callers in `pos-app/src/web/mod.rs`: `api_sale` (`storno_of: None`), `api_storno` (`storno_of: Some(original.receipt_no)`), `api_test_sale` (`storno_of: None`).
3. **Fix `kh_section` (`C-6d`):**
   - Czech *Kontrolní hlášení* Section A.4 strictly requires `> 10 000 Kč` incl. VAT AND a non-empty buyer `DIČ` (`dic_odb`):
     ```rust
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
     ```
   - Call `kh_section(total, &input.buyer_dic)` in `commit_sale`.
4. **Harden `commit_sale` (`C-10`, `M-5`, `C-8c`):**
   - Before starting writes, check:
     ```rust
     if input.items.is_empty() {
         return Err(DbError::Invalid("prázdný nákup".into()));
     }
     if input.payment_method != "cash" && input.payment_method != "card" {
         return Err(DbError::Invalid("neplatný způsob platby".into()));
     }
     ```
   - Replace `assert!(vat.is_consistent());` with:
     ```rust
     if !vat.is_consistent() {
         return Err(DbError::Invalid("interní chyba výpočtu DPH".into()));
     }
     ```
   - Inside the `Immediate` transaction, if `input.is_storno`:
     ```rust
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
     ```
   - Persist `storno_of` in `INSERT INTO sales (..., storno_of) VALUES (..., ?14)`.
   - For the `eet_outbox` row (`C-8c`), set:
     ```rust
     let created_at = now_utc_iso();
     let next_retry_at = format_utc_iso(OffsetDateTime::now_utc() + time::Duration::seconds(10));
     ```
     and insert `next_retry_at, created_at` so `api_sale`/`api_storno` has a 10-second fast-path window without racing `run_outbox_worker`.
5. **In `api_storno` (`pos-app/src/web/mod.rs`):**
   - Return `StatusCode::CONFLICT` (`409`) when `commit_sale` returns `Err(DbError::Invalid(msg))`.
6. **Add Unit Tests (`pos-app/src/db.rs`):**
   - `prague_offset` winter (`2026-01-15T10:00:00Z` -> `+01:00`) and summer (`2026-07-15T10:00:00Z` -> `+02:00`), plus DST boundaries `2026-03-29T00:59:59Z` (`+01:00`) vs `2026-03-29T01:00:00Z` (`+02:00`).
   - Empty `items` returns `Err(DbError::Invalid(_))`.
   - Storno of sale `#1` creates `#2` with `storno_of == Some(1)`; second storno of `#1` returns `Err(DbError::Invalid(_))`; storno of `#2` (storno-of-storno) returns `Err(DbError::Invalid(_))`.
   - `kh_section`: `1_500_000` with `Some("CZ12345678")` -> `"A.4"`; `1_500_000` with `None` -> `"A.5"`; `500_000` with `Some("CZ12345678")` -> `"A.5"`.

---

### TASK 6: Fix Accountant VAT CSV Math, KH A.4 Export, Cert Expiry Thresholds & SMTP Timeout (`C-5`, `C-6c`, `C-6d`, `H-6`, `H-8a`)

**File:** `pos-app/src/mailer.rs`

1. **Fix `build_prehled_dph_csv` (`C-5`):**
   - Delete `AND is_storno=0` and delete `storno_stmt` / `storno_map`. Use one query summing ALL sales (including negative stornos):
     ```sql
     SELECT substr(ts,1,10) AS den,
            MIN(receipt_no), MAX(receipt_no), COUNT(*),
            COALESCE(SUM(CASE WHEN payment_method='cash' THEN total_hale ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN payment_method='card' THEN total_hale ELSE 0 END), 0),
            COALESCE(SUM(zaklad21_hale), 0), COALESCE(SUM(dph21_hale), 0),
            COALESCE(SUM(zaklad12_hale), 0), COALESCE(SUM(dph12_hale), 0),
            COALESCE(SUM(osvobozeno0_hale), 0),
            COALESCE(SUM(CASE WHEN is_storno=1 THEN total_hale ELSE 0 END), 0),
            COALESCE(SUM(total_hale), 0),
            COALESCE(SUM(CASE WHEN kh_section='A.4' THEN 1 ELSE 0 END), 0)
     FROM sales
     WHERE substr(ts,1,7) = ?1
     GROUP BY den ORDER BY den
     ```
   - Use column `11` directly as `storno` (no second query!).
   - **Remove the trailing semicolon before `\r\n`** on BOTH daily rows and `CELKEM_MESIC` so every line has **exactly 13 columns (12 semicolons)**:
     ```rust
     out.push_str(&format!(
         "{den};{od}-{do_};{pocet};{};{};{};{};{};{};{};{};{};{}\r\n",
         csv_hale(hot), csv_hale(kar), csv_hale(z21), csv_hale(d21), csv_hale(z12),
         csv_hale(d12), csv_hale(o0), csv_hale(storno), csv_hale(celk), nad,
     ));
     ```
     and:
     ```rust
     out.push_str(&format!(
         "CELKEM_MESIC;;{};{};{};{};{};{};{};{};{};{};{}\r\n",
         tot.0, csv_hale(tot.1), csv_hale(tot.2), csv_hale(tot.3), csv_hale(tot.4),
         csv_hale(tot.5), csv_hale(tot.6), csv_hale(tot.7), csv_hale(tot.8), csv_hale(tot.9), tot.10,
     ));
     ```
2. **Fix `build_doklady_a4_csv` (`C-6d`):**
   - Header (14 columns, 13 semicolons):
     `Cislo_dokladu;Datum_cas;Odberatel_ICO;Odberatel_DIC;Zpusob_platby;Zaklad_21;DPH_21;Zaklad_12;DPH_12;Osvobozeno_0;Celkem_s_DPH;KH_sekce;Typ_dokladu;Puvodni_doklad\r\n`
   - Query:
     ```sql
     SELECT receipt_no, ts, COALESCE(buyer_ico,''), COALESCE(buyer_dic,''),
            payment_method, zaklad21_hale, dph21_hale, zaklad12_hale, dph12_hale,
            osvobozeno0_hale, total_hale, kh_section,
            CASE WHEN is_storno=1 THEN 'STORNO' ELSE 'PRODEJ' END,
            COALESCE(CAST(storno_of AS TEXT), '')
     FROM sales
     WHERE substr(ts,1,7)=?1
       AND (ABS(total_hale) > 1000000 OR COALESCE(buyer_ico,'') != '' OR COALESCE(buyer_dic,'') != '' OR is_storno = 1)
     ORDER BY receipt_no
     ```
3. **Add SMTP Timeout (`H-6`):**
   - In `build_transport`: chain `.timeout(Some(Duration::from_secs(20)))` before `.build()`.
4. **Use Prague local date in `catch_up` & `run_mail_scheduler` (`N-4`):**
   - Replace `OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc()).date()` with `crate::db::prague_now().date()`.
5. **Fix `cert_expiry_check` (`H-8a`):**
   - Replace `if ![30, 14, 3].contains(&days_left)` with threshold buckets:
     ```rust
     let bucket = if days_left <= 3 {
         3
     } else if days_left <= 14 {
         14
     } else if days_left <= 30 {
         30
     } else {
         return;
     };
     let alert_key = format!("cert_alert_{eic}_{not_after}_{bucket}d");
     ```
6. **Update & Add Unit Tests (`pos-app/src/mailer.rs`):**
   - Update `add_sale` test helper to accept `buyer_dic: Option<&str>` and `storno_of: Option<i64>`.
   - Update `a4_csv_lists_only_b2b_and_storno`: test (a) `125_000` consumer (excluded), (b) `1_500_000` with `buyer_dic: Some("CZ12345678")` (included, `KH_sekce = A.4`), (c) `1_500_000` without `buyer_dic` (included, `KH_sekce = A.5`), (d) storno of `#1` (`storno_of: Some(1)`, `Typ_dokladu = STORNO`, `Puvodni_doklad = 1`).
   - Add test: sale `121_000` (21% VAT) + storno `-121_000` on same day -> `CELKEM_MESIC` has `Zaklad_21 = 0,00`, `DPH_21 = 0,00`, `Storna_celkem = -1210,00`, `Trzba_celkem_s_DPH = 0,00`, and EVERY non-empty line in `build_prehled_dph_csv` has `line.split(';').count() == 13`.
   - Add test: storno-only day (`2026-07-16` with storno of sale from `2026-07-15`) appears as its own `2026-07-16` row and deducts from `CELKEM_MESIC`.

**Wave 1 Verification Gate:** Run `cargo test -p pos` — must pass 100% with zero warnings, then commit Wave 1.

---

# WAVE 2 — Windows Service, Config Unification, EET 2.0 Protocol/Certs & Real Hardware Encoding
**Tasks 2, 3, 4, 7, 11**

### TASK 2: Static CRT, Workspace Warning Cleanup, `exe_dir` Anchoring, Scheduled Task Installer, `[hardware]` Config & HTTP Timeouts (`C-7`, `H-3`, `H-5`, `H-6`, `H-8b`, `L-3`, `N-7`, `N-3`)

1. **Create `/workspace/.cargo/config.toml` (`H-5`):**
   ```toml
   [target.x86_64-pc-windows-msvc]
   rustflags = ["-C", "target-feature=+crt-static"]
   ```
   (Single file at workspace root; Cargo inherits it inside `pos-app/` too.)
2. **Remove duplicate `[profile.release]` from `pos-app/Cargo.toml` (`N-7`):**
   - Delete lines `[profile.release]` through `panic = "abort"` from `pos-app/Cargo.toml` (the workspace root `Cargo.toml` already defines `[profile.release]`). This eliminates Cargo's profile-ignored warning.
3. **Add `HardwareCfg` & `base_dir` Path Resolution (`pos-app/src/config.rs`, `pos-app/config.toml`) (`H-3`, `L-3`):**
   - Add to `pos-app/src/config.rs`:
     ```rust
     #[derive(Debug, Clone, Deserialize)]
     #[serde(default)]
     pub struct HardwareCfg {
         pub pole_port: String,
         pub pole_baud: u32,
         pub printer_port: String,
         pub printer_baud: u32,
         /// "cp852" | "win1250"
         pub codepage: String,
     }

     impl Default for HardwareCfg {
         fn default() -> Self {
             HardwareCfg {
                 pole_port: "COM4".into(),
                 pole_baud: 9600,
                 printer_port: "COM3".into(),
                 printer_baud: 9600,
                 codepage: "cp852".into(),
             }
         }
     }
     ```
   - Add `#[serde(default)] pub hardware: HardwareCfg,` and `#[serde(skip, default = "default_base_dir")] pub base_dir: PathBuf,` (`fn default_base_dir() -> PathBuf { PathBuf::from(".") }`) to `Config`.
   - Add `[hardware]` section with defaults to `pos-app/config.toml`.
   - In `Config::load()`: when `candidate` (`exe_dir.join("config.toml")` or `PathBuf::from("config.toml")`) is found, set:
     ```rust
     let parent = candidate.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));
     c.base_dir = parent.to_path_buf();
     ```
   - Add `pub fn resolve_path(&self, p: &str) -> PathBuf`:
     ```rust
     pub fn resolve_path(&self, p: &str) -> PathBuf {
         let pb = PathBuf::from(p);
         if pb.is_absolute() { pb } else { self.base_dir.join(pb) }
     }
     ```
   - Update `db_path`, `backup_dir`, `log_dir`, `overrides_path`, and `validate()` (for `self.eet.cert_path`) to use `self.resolve_path(...)`!
   - Also update `reload_signer`, boot cert inspection in `main.rs`, `setup_completeness`, and `api_upload_cert` in `web/mod.rs` to resolve `cert_path` via `cfg.resolve_path(&cfg.eet.cert_path)`.
   - **Important:** Because `base_dir` defaults to `"."` when deserializing from TOML in unit tests, existing unit tests (`Cargo.toml`, `docs/eet2/...`) stay green!
4. **Update `pos-app/src/main.rs` (`C-7`, `H-6`, `H-8b`, `L-3`):**
   - At the VERY TOP of `fn main()` (before `--service` or `Config::load_with_overrides()`):
     ```rust
     if std::env::args().any(|a| a == "--version" || a == "-V") {
         println!("pos {}", env!("CARGO_PKG_VERSION"));
         return;
     }
     if let Ok(exe) = std::env::current_exe() {
         if let Some(dir) = exe.parent() {
             let _ = std::env::set_current_dir(dir);
         }
     }
     ```
   - In `build_http_client`: set `.connect_timeout(std::time::Duration::from_secs(5))` AND `.timeout(std::time::Duration::from_secs(30))` (note: per-request `.timeout(Duration::from_millis(timeout_ms))` in `eet/worker.rs` still overrides it for fast checkout EET sends!).
   - In `upsert_eet_config`: change `ON CONFLICT(id) DO NOTHING` to:
     ```sql
     ON CONFLICT(id) DO UPDATE SET
         eic = excluded.eic,
         evidencni_jednotka = excluded.evidencni_jednotka,
         pokladni_zarizeni = excluded.pokladni_zarizeni,
         cert_path = excluded.cert_path
     ```
   - In boot cert inspection (`main.rs`): if `info` is `None`, run `UPDATE eet_config SET cert_not_after = NULL WHERE id = 1` so stale expiry dates are cleared.
   - Replace `OffsetDateTime::now_local()...` for `today` with `db::prague_now()`.
   - Construct `WindowsShopHardware::new(&config.hardware)` (matching Task 7's updated constructor).
5. **Fix Windows Background Service Installation (`deploy/install.ps1` & `deploy/uninstall.ps1`) (`C-7`, `N-3`):**
   - **Do NOT use `sc.exe create POS`**, because `pos.exe --service` has no Windows SCM dispatcher and SCM kills it after 30 s with Error 1053.
   - In `deploy/install.ps1`:
     - Clean up any legacy `sc.exe` service first (ignore errors if absent):
       ```powershell
       sc.exe stop POS 2>$null | Out-Null
       sc.exe delete POS 2>$null | Out-Null
       Unregister-ScheduledTask -TaskName "POS" -Confirm:$false -ErrorAction SilentlyContinue
       ```
     - Register a Windows Scheduled Task `POS` running at startup with explicit `-WorkingDirectory "C:\POS"` and auto-restart on non-zero exit:
       ```powershell
       $action    = New-ScheduledTaskAction -Execute $exe -Argument "--service" -WorkingDirectory "C:\POS"
       $trigger   = New-ScheduledTaskTrigger -AtStartup
       $principal = New-ScheduledTaskPrincipal -UserId "NT AUTHORITY\SYSTEM" -LogonType ServiceAccount -RunLevel Highest
       $settings  = New-ScheduledTaskSettingsSet `
           -AllowStartIfOnBatteries `
           -DontStopIfGoingOnBatteries `
           -ExecutionTimeLimit (New-TimeSpan -Seconds 0) `
           -RestartCount 999 `
           -RestartInterval (New-TimeSpan -Minutes 1) `
           -MultipleInstances IgnoreNew
       Register-ScheduledTask -TaskName "POS" -Action $action -Trigger $trigger -Principal $principal -Settings $settings -Description "POS místní pokladna" | Out-Null
       Start-ScheduledTask -TaskName "POS"
       Get-ScheduledTask -TaskName "POS" | Select-Object TaskName, State
       ```
   - In `deploy/uninstall.ps1`: stop and unregister Scheduled Task `POS` AND stop/delete any legacy `sc.exe` service `POS`:
     ```powershell
     Stop-ScheduledTask -TaskName "POS" -ErrorAction SilentlyContinue
     Unregister-ScheduledTask -TaskName "POS" -Confirm:$false -ErrorAction SilentlyContinue
     sc.exe stop POS 2>$null | Out-Null
     sc.exe delete POS 2>$null | Out-Null
     ```

---

### TASK 3: Validate Overrides Atomically, Unify EET Config & Make Mail Optional in `/setup` (`C-2`, `C-9`, `H-4`, `M-11`)

**Files:** `pos-app/src/config.rs`, `pos-app/src/web/mod.rs`

1. **`pos-app/src/config.rs` (`apply_override_json`):**
   - Split `mail` and `cloud` into separate loops (never share `.or_else`).
   - Add `"eet"` overrides (`eic`, `evidencni_jednotka`, `pokladni_zarizeni`, `cert_path`, `cert_password`).
   - Add `"hardware"` overrides (`pole_port`, `pole_baud`, `printer_port`, `printer_baud`, `codepage`).
   - **Secret empty-string guard (`H-4`):** For `mail.smtp_password`, `cloud.device_key`, `cloud.backup_passphrase`, and `eet.cert_password`, ignore `""` (only overwrite when `!s.is_empty()`).
   - **Validate `eet.eic`** when non-empty in `validate()`? Wait: check existing tests in `config.rs:525` (`eic = "CZ00000019"`). Validate `eet.eic` format (`CZ` + 8..=10 digits) only if `!self.eet.eic.is_empty()`, OR validate in `api_post_settings` / `api_upload_cert` so existing minimal tests stay happy.
2. **`pos-app/src/config.rs` (`save_overrides`):**
   - Read existing `overrides_path()` JSON (default `{}`), `merge_json(&mut cur, patch)`.
   - Strip empty strings for the four secret keys from `patch` before merging so `settings_overrides.json` never stores `""` over a previously saved secret.
   - Clone `let mut candidate = self.clone();`, call `apply_override_json(&mut candidate, &cur);`, and call **`candidate.validate()?;`** BEFORE writing anything to disk!
   - Write atomically: write to `let tmp = p.with_extension("json.tmp");` then `std::fs::rename(&tmp, &p)` (falling back to direct `std::fs::write(&p, ...)` + `let _ = std::fs::remove_file(&tmp);` if rename fails).
   - **Prevent mode/hardware split-brain in RAM (`C-2`):**
     ```rust
     let prev_mode = self.server.mode.clone();
     let prev_mock = self.server.mock_hardware;
     apply_override_json(self, &cur);
     self.server.mode = prev_mode;
     self.server.mock_hardware = prev_mock;
     ```
3. **`pos-app/src/web/mod.rs`:**
   - Helper `save_err_response(e: ConfigError) -> Response`: return `400 Bad Request` for `ConfigError::Validate(_)` and `500 Internal Server Error` for I/O errors. Use it in `api_post_settings`, `api_mail_post`, `api_cloud_post`, `api_mode_post`, `api_shop_post`.
   - `api_get_settings`: return `eic`, `evidencni_jednotka`, `pokladni_zarizeni`, `cert_path` from `s.cfg().eet` and `cert_not_after` from SQLite `eet_config`.
   - `api_post_settings`:
     - Trim `req.eic`, `req.evidencni_jednotka`, `req.pokladni_zarizeni`. Validate `eic` starts with `CZ` + 8..=10 ASCII digits (return `400` if invalid).
     - Build `patch = json!({"eet": {"eic": eic, "evidencni_jednotka": ej, "pokladni_zarizeni": pz}})` (adding `"cert_password"` if non-empty).
     - Persist via `cfg.save_overrides(&patch)` (returning `400` on validation error).
     - Sync SQLite `eet_config` (`INSERT ... ON CONFLICT(id) DO UPDATE SET eic=?1, evidencni_jednotka=?2, pokladni_zarizeni=?3, cert_path=?4`).
     - Call `crate::reload_signer(&s)`.
   - `api_upload_cert`:
     - Read multipart fields `"cert"`, `"password"`, and optional `"eic"`.
     - Choose `let eic = req_eic.filter(|v| !v.trim().is_empty()).unwrap_or_else(|| s.cfg().eet.eic.clone()).trim().to_string();`. Validate `eic` matches `CZ` + 8..=10 ASCII digits (safe filename + valid EET EIČ).
     - Run `crate::eet::p12val::validate_for_swap(&bytes, &pw, &eic, now)`.
     - Compute relative cert path `let rel_cert = format!("{}/eet_{}.p12", s.cfg().paths.cert_dir.trim_end_matches(['/', '\\']), eic);` and resolved path `let cert_path = s.cfg().resolve_path(&rel_cert);`.
     - Create parent dir, back up existing file at `cert_path` to `.p12.bak`, write `&bytes` to `cert_path`.
     - Persist `{"eet": {"eic": eic, "cert_path": rel_cert, "cert_password": pw}}` via `cfg.save_overrides(&patch)`.
     - Update `eet_config` (`eic`, `cert_path`, `cert_not_after`, `cert_updated_at`).
     - Call `crate::reload_signer(&s)`.
     - Reset any queued `waiting_for_cert` rows to `pending` immediately:
       `UPDATE eet_outbox SET status='pending', next_retry_at=?1 WHERE status='waiting_for_cert'` (using `db::now_utc_iso()`), and update `ops_status("eet_signer", "ok", None, ...)`!
   - `setup_completeness` (`M-11`):
     - Change `let complete = shop_identity_ok && eet_cert_ok && mail_ok;` to:
       `let complete = shop_identity_ok && eet_cert_ok;`
     - Resolve `cert_path` via `cfg.resolve_path(&cfg.eet.cert_path)`.
     - **Update existing unit test `setup_status_production_requires_accountant_email` in `web/mod.rs`:** keep testing `mail_ok == false` without `accountant_email` and `mail_ok == true` with it, while asserting `complete == true` (since `shop_identity_ok && eet_cert_ok` are both true and mail is now optional!).
4. **Add Unit Tests (`pos-app/src/config.rs`):**
   - `save_overrides` with invalid `shop.ico = "123"` returns `Err(ConfigError::Validate(_))` and does NOT create/corrupt `settings_overrides.json`.
   - `save_overrides` with `eet.eic` and `eet.cert_password` persists to disk and survives reload, while a subsequent patch with `cert_password: ""` does NOT erase the saved password.
   - `save_overrides` changing `server.mode` persists `"production"` to JSON (when valid) without mutating `cfg.server.mode` in RAM.

---

### TASK 4: Fix EET 2.0 `POK` Printing, `prvni_zaslani` / `uuid_zpravy` Retries, Permanent Failures & Worker Races (`C-8`, `H-11`, `N-8`)

**Files:** `pos-app/src/eet/xml.rs`, `pos-app/src/eet/worker.rs`, `pos-app/src/web/mod.rs`, `pos-app/src/ops.rs`

1. **`pos-app/src/eet/xml.rs`:**
   - Add `pub prvni_zaslani: bool` to `ReceiptData`.
   - In `hlavecka_xml` and `trzba_canonical_xml`, emit `prvni_zaslani="{}"` using `if d.prvni_zaslani { "true" } else { "false" }`.
   - Harden `extract_error(response_xml: &str) -> Option<(i64, String)>`:
     - Find `<v4:Chyba`, `:Chyba`, or `<Chyba` (locate the opening `<` of the tag containing `Chyba` followed by space/`>`).
     - Extract `kod="..."` parsed as `i64` and inner text up to `</` (closing tag of `Chyba`).
     - If no `Chyba` element is found, check for SOAP Fault (`<faultstring>` ... `</faultstring>` or `:Text>` ... `</`) and return `Some((-999, fault_text.trim().to_string()))`.
   - Update `xml.rs` test `sample()` with `prvni_zaslani: true`.
2. **`pos-app/src/eet/worker.rs`:**
   - Fix `eet_datetime(ts_rfc3339: &str)`:
     ```rust
     pub fn eet_datetime(ts_rfc3339: &str) -> String {
         use time::format_description::well_known::Rfc3339;
         match OffsetDateTime::parse(ts_rfc3339, &Rfc3339) {
             Ok(dt) => crate::db::format_utc_iso(dt),
             Err(_) => ts_rfc3339.to_string(),
         }
     }
     ```
   - Add `pub fn refresh_outbox_ops_status(state: &AppState)`:
     - Queries counts for `pending`, `retry`, `waiting_for_cert`, AND `failed` from `eet_outbox`.
     - Updates `ops::set_status` for `"eet_pending"`, `"eet_retry"`, `"eet_waiting"`, AND `"eet_failed"` (`if failed > 0 { "error" } else { "ok" }`, code `Some(Code::EetSendFail.as_str())`, message `format!("{failed} trvale odmítnuto EET")`).
     - Call `crate::eet::worker::refresh_outbox_ops_status(&state)` in BOTH `run_outbox_worker` and `ops::run_ops_loop` (removing the duplicate inline SQL in `ops.rs`).
   - Change `send_outbox_row` signature to:
     `pub async fn send_outbox_row(state: &AppState, outbox_id: i64) -> Result<String, crate::eet::EetError>`
     and implement the full state machine **inside `send_outbox_row`** (DELETE `mark_status` and `mark_failed` completely!):
     1. Check `let signer = state.signer.read().unwrap().clone();`. If `None`:
        - Under `state.db.lock().unwrap()`, execute:
          `UPDATE eet_outbox SET status='waiting_for_cert', next_retry_at=?1, last_error='no certificate loaded' WHERE id=?2 AND status NOT IN ('sent','failed')`
          (with `next_retry_at = format_utc_iso(now + 60s)` — **do NOT increment `attempts`**).
        - Record `EetCertMissing` in `ops` and return `Err(EetError::NoSigner)`.
     2. Under `state.db.lock().unwrap()` (claim before network I/O):
        - Read `(message_uuid, sale_id, attempts, status, pok_code)` for `id = outbox_id`.
        - If `status == "sent"`, return `Ok(pok_code.unwrap_or_default())`.
        - If `status == "failed"`, return `Err(EetError::Server(0, "permanent failure".into()))`.
        - `let prvni_zaslani = attempts == 0;`
        - `let active_uuid = if prvni_zaslani { message_uuid } else { uuid::Uuid::new_v4().to_string() };`
        - `let claim_until = crate::db::format_utc_iso(OffsetDateTime::now_utc() + time::Duration::seconds(backoff_seconds(attempts + 1)));`
        - Execute `UPDATE eet_outbox SET attempts = attempts + 1, message_uuid = ?1, next_retry_at = ?2, status = 'retry' WHERE id = ?3 AND status NOT IN ('sent','failed')`.
        - If `rows_affected == 0`, return `Err(EetError::Http("outbox row already claimed/sent".into()))`.
        - Load `sale = get_sale_by_id(&db, sale_id)?`.
     3. Build `xml::ReceiptData` using `uuid_zpravy: active_uuid`, `prvni_zaslani`, `dat_odesl: crate::db::now_utc_iso()`, `dat_trzby: eet_datetime(&sale.ts)`.
     4. Send SOAP POST with `.timeout(Duration::from_millis(timeout_ms))`.
        - If HTTP send or `.text()` fails: update `last_error` on `eet_outbox`, call `ops::record(..., EetSendFail, ...)`, return `Err(EetError::Http(msg))`. (`attempts` and `next_retry_at` were already updated at claim time!)
        - If `xml::extract_pok(&text)` returns `Some(pok)`:
          - Update `eet_outbox SET status='sent', sent_at=?1, last_error='', pok_code=?2 WHERE id=?3` (using `now_utc_iso()`).
          - Update `sales SET pok_code=?1 WHERE id=?2`.
          - Return `Ok(pok)`.
        - Else if `xml::extract_error(&text)` returns `Some((kod, msg))`:
          - `let is_transient = kod < 0 || (kod == 8 && attempts < 3);` (note: `attempts` was the pre-increment count, so `attempts < 3` allows up to 3 total tries for ambiguous error code 8 per EET 2.0 spec!).
          - `let err_text = format!("EET chyba {kod}: {msg}");`
          - If `is_transient`: keep `status = 'retry'`, update `last_error = err_text`, call `ops::record(..., "error", EetSendFail, ...)`.
          - Else (permanent GFŘ rejection, e.g., code 2, 3, 4, 6, 7): update `eet_outbox SET status='failed', last_error=?1 WHERE id=?2`, call `ops::record(..., "error", EetSendFail, ...)`, call `refresh_outbox_ops_status(state)`.
          - Return `Err(EetError::Server(kod, msg))`.
        - Else (unparseable response): keep `status = 'retry'`, update `last_error = "unparseable EET response"`, call `ops::record(..., EetSendFail, ...)`, return `Err(EetError::Http("unparseable EET response".into()))`.
   - Update `due_outbox_ids`: compare `next_retry_at <= ?1` using `crate::db::now_utc_iso()`!
   - Update `run_outbox_worker`:
     ```rust
     for id in due {
         match send_outbox_row(&state, id).await {
             Ok(pok) => tracing::info!("EET sent: outbox #{id} pok={pok}"),
             Err(e) => tracing::warn!("EET outbox #{id} failed: {e}"),
         }
     }
     refresh_outbox_ops_status(&state);
     ```
     **Do NOT call `mark_failed` in `run_outbox_worker`!**
3. **`pos-app/src/web/mod.rs` (`api_sale`, `api_storno`, `api_test_sale`, `api_outbox`):**
   - `api_sale`: make `let mut sale = ...;`. If `outbox_id > 0`, run `if let Ok(pok) = eet_worker::send_outbox_row(&s, outbox_id).await { sale.pok_code = Some(pok); }`. Call `let receipt = render_receipt(&s.cfg(), &sale);` **AFTER** populating `sale.pok_code`. Return `"pok": sale.pok_code`.
   - `api_storno`: same (`mut sale`, populate `sale.pok_code` from `send_outbox_row` BEFORE `render_receipt`, wrap `print_receipt` in `if s.cfg().server.printer_enabled` + log `HwPrintFail`, update `pole_display` with `Storno` + amount + log `HwPrintFail`, return `"pok": sale.pok_code` and `"receipt": receipt`). (`C-8a`, `N-6`)
   - `api_test_sale`: update `match eet_worker::send_outbox_row(&s, outbox_id).await` to match `Ok(pok)` -> return `Json(json!({"ok": true, "receipt_no": sale.receipt_no, "pok": pok, "endpoint": s.cfg().eet_endpoint()}))`, `Err(e)` -> `BAD_GATEWAY`.
   - `api_outbox`: also query `failed` count (`WHERE status='failed'`) and include `"failed": failed` in the JSON response.
4. **Add Unit Tests (`eet/xml.rs`, `eet/worker.rs`):**
   - `eet_datetime("2026-07-15T14:30:00+02:00") == "2026-07-15T12:30:00Z"`.
   - `trzba_xml` and `trzba_canonical_xml` render `prvni_zaslani="false"` when `prvni_zaslani == false`.
   - `extract_error` parses `<eet:Chyba kod="3">Neplatny podpis</eet:Chyba>`, `<Chyba kod="-1">Docasna</Chyba>`, and `<soapenv:Fault><faultstring>Server Error</faultstring></soapenv:Fault>` (`Some((-999, "Server Error"))`).

---

### TASK 7: Cash Drawer, Czech CP852/Win1250 Printer Encoding, Reprint Lookup & Mock Log Rotation (`C-11`, `L-3`, `L-4`)

**Files:** `pos-app/src/hardware/windows_shop.rs`, `pos-app/src/hardware/mock.rs`, `pos-app/src/web/mod.rs`

1. **`pos-app/src/hardware/windows_shop.rs`:**
   - Update `WindowsShopHardware` to accept `&crate::config::HardwareCfg` in `new(cfg: &crate::config::HardwareCfg) -> Self` and store `pub codepage: String`.
   - **Remove** `bytes.extend_from_slice(&drawer_kick_bytes());` from `print_receipt` (`C-11a`).
   - Add `pub fn encode_czech(text: &str, win1250: bool) -> Vec<u8>` mapping every Czech/Slovak/German diacritic char to its exact single-byte CP852 (`win1250 == false`) or Windows-1250 (`win1250 == true`) byte, keeping ASCII `0x09`, `0x0A`, `0x0D`, `0x20..=0x7E` verbatim, mapping `'—'`/`'–'` to `b'-'`, and replacing any unmapped non-ASCII char with `b'?'`.
     Exact byte tables (verify each code point carefully!):
     - **CP852:**
       `Á:0xB5, á:0xA0, Č:0xAC, č:0x9F, Ď:0xD2, ď:0xD4, É:0x90, é:0x82, Ě:0xB7, ě:0xD8, Í:0xD6, í:0xA1, Ň:0xD5, ň:0xE5, Ó:0xE0, ó:0xA2, Ř:0xFC, ř:0xFD, Š:0xE6, š:0xE7, Ť:0x9B, ť:0x9C, Ú:0xE9, ú:0xA3, Ů:0xDE, ů:0x85, Ý:0xED, ý:0xEC, Ž:0xA6, ž:0xA7, Ä:0x8E, ä:0x84, Ö:0x99, ö:0x94, Ü:0x9A, ü:0x81, Ĺ:0x91, ĺ:0x92, Ľ:0x95, ľ:0x96, Ô:0xE2, ô:0x93`
     - **Windows-1250:**
       `Á:0xC1, á:0xE1, Č:0xC8, č:0xE8, Ď:0xCF, ď:0xEF, É:0xC9, é:0xE9, Ě:0xCC, ě:0xEC, Í:0xCD, í:0xED, Ň:0xD2, ň:0xF2, Ó:0xD3, ó:0xF3, Ř:0xD8, ř:0xF8, Š:0x8A, š:0x9A, Ť:0x8D, ť:0x9D, Ú:0xDA, ú:0xFA, Ů:0xD9, ů:0xF9, Ý:0xDD, ý:0xFD, Ž:0x8E, ž:0x9E, Ä:0xC4, ä:0xE4, Ö:0xD6, ö:0xF6, Ü:0xDC, ü:0xFC, Ĺ:0xC5, ĺ:0xE5, Ľ:0xBC, ľ:0xBE, Ô:0xD4, ô:0xF4`
   - Add helper `pub fn build_receipt_bytes(receipt_text: &str, codepage: &str) -> Vec<u8>`:
     - `let is_win1250 = codepage.eq_ignore_ascii_case("win1250");`
     - Prepend `[ESC, 0x40]` (`ESC @` init) and `[ESC, b't', if is_win1250 { 16 } else { 18 }]` (codepage select).
     - Append `encode_czech(receipt_text, is_win1250)`.
     - Append `b"\n\n\n\n"` (paper feed before cut).
     - Append `cut_bytes()` (and NEVER `drawer_kick_bytes()`!).
   - Use `build_receipt_bytes(receipt_text, &self.codepage)` in `print_receipt`.
   - In `pole_display`: truncate `line1` and `line2` to 20 chars each (`s.chars().take(20).collect::<String>()`) and encode with `encode_czech(..., is_win1250)` so 2×20 displays never wrap or garble Czech text.
2. **`pos-app/src/web/mod.rs` (`api_print_receipt` — `C-11c`):**
   - Change `db::get_sale_by_id(&db, no)` to `db::get_sale(&db, no)`.
3. **`pos-app/src/hardware/mock.rs` (`append` — `L-4`):**
   - Before opening `self.log_path` for append, if `std::fs::metadata(&self.log_path).map(|m| m.len()).unwrap_or(0) > 2 * 1024 * 1024`, rotate `self.log_path` to `self.log_path.with_extension("1.log")` (`let _ = std::fs::rename(&self.log_path, &bak);`).
4. **Add Unit Tests (`windows_shop.rs`):**
   - `encode_czech("Účtenka č. 1 — Děkujeme! Kč", false).len() == "Účtenka č. 1 — Děkujeme! Kč".chars().count()`.
   - `build_receipt_bytes("Test Kč", "cp852")` starts with `[0x1B, 0x40, 0x1B, b't', 18]`, ends with `cut_bytes()`, and does NOT contain `drawer_kick_bytes()`.

---

### TASK 11: Leaf Certificate Matching & PBES2 Error Guidance (`H-1`, `M-6`)

**Files:** `pos-app/src/eet/p12val.rs`, `pos-app/src/eet/signer.rs` (NO changes to `Cargo.toml` — keep `p12 = "0.6"`!)

1. In `pos-app/src/eet/p12val.rs`, add a shared helper `pub fn extract_leaf_and_key(p12_bytes: &[u8], password: &str) -> Result<(Vec<u8>, Vec<u8>), EetError>`:
   - Helper `const PBES2_OID_DER: &[u8] = &[0x06, 0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x05, 0x0D];` (`1.2.840.113549.1.5.13`).
   - Helper `fn map_p12_err(p12_bytes: &[u8], e: impl std::fmt::Display) -> EetError`: if `p12_bytes.windows(PBES2_OID_DER.len()).any(|w| w == PBES2_OID_DER)`, return:
     `EetError::Cert("Certifikát .p12 používá moderní šifrování PBES2/AES, které není podporováno. Použijte originální soubor z portálu CA EET nebo jej znovu exportujte v režimu legacy (TripleDES/SHA-1, např. openssl pkcs12 -legacy).".into())`
     else return `EetError::P12(e.to_string())`.
   - Parse `p12::PFX::parse(p12_bytes).map_err(|e| map_p12_err(p12_bytes, e))?`, verify MAC (`if !pfx.verify_mac(password)` -> error), extract `certs = pfx.cert_bags(password)` and `keys = pfx.key_bags(password)`.
   - Match leaf cert to private key (`M-6`):
     - Parse first valid RSA private key via `rsa::pkcs8::DecodePrivateKey::from_pkcs8_der` -> derive `pub_spki = rsa::pkcs8::EncodePublicKey::to_public_key_der(&rsa::RsaPublicKey::from(&rsa_key))`.
     - Iterate all `certs`: parse with `X509Certificate::from_der`:
       1. First priority: `!cert.is_ca()` AND `cert.public_key().raw == pub_spki.as_bytes()`.
       2. Second priority: first cert with `!cert.is_ca()`.
       3. Fallback: `certs.first()`.
     - Return `Ok((leaf_cert_der, matched_key_der))`.
2. Use `extract_leaf_and_key` in BOTH `p12val::inspect` AND `Signer::from_p12` (`pos-app/src/eet/signer.rs`).
3. **Add Unit Test (`p12val.rs`):**
   - Synthetic bytes containing `PBES2_OID_DER` produce the explicit Czech PBES2 guidance message.
   - Existing playground `.p12` tests (`CA_EET-Playground-CZ00000019.p12`, which contains 3 bags: leaf + SubCA + RootCA) still extract leaf CN `CZ00000019` and sign identically.

**Wave 2 Verification Gate:** Run `cargo test -p pos` — must pass 100% with zero warnings, then commit Wave 2.

---

# WAVE 3 — Non-Blocking Cloud Backup/Restore, Unified OTA Updater, Win32 Disk Check & Log Rotation
**Tasks 8, 9, 10**

### TASK 8: Off-Thread Non-Blocking Backup, Windows-Safe Live Restore, `100×` Unit Fix & 7-Day Catch-Up (`C-1`, `C-3`, `H-2`, `M-1`, `M-2`, `L-2`)

**File:** `pos-app/src/cloud.rs`

1. **Fix `daily_summary` (`H-2`, `M-2`):**
   - Remove `WHEN is_storno=0` from gross, cash, card, and VAT sums (keep `WHEN is_storno=1 THEN -total_hale` for positive storno magnitude):
     ```sql
     SELECT COUNT(*),
            COALESCE(SUM(total_hale), 0),
            COALESCE(SUM(CASE WHEN payment_method='cash' THEN total_hale ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN payment_method='card' THEN total_hale ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN is_storno=1 THEN -total_hale ELSE 0 END), 0),
            COALESCE(SUM(dph21_hale + dph12_hale), 0)
     FROM sales WHERE substr(ts,1,10)=?1
     ```
   - Helper `let to_czk = |hale: i64| -> i64 { (hale as f64 / 100.0).round() as i64 };`
   - Emit BOTH exact `*_hale` AND whole `*_czk` fields:
     ```rust
     json!({
         "date": date,
         "receipts": receipts,
         "gross_hale": gross, "cash_hale": cash, "card_hale": card,
         "storno_hale": storno, "vat_hale": vat,
         "gross_czk": to_czk(gross), "cash_czk": to_czk(cash), "card_czk": to_czk(card),
         "storno_czk": to_czk(storno), "vat_czk": to_czk(vat),
     })
     ```
2. **Non-Blocking Off-Thread Encrypted Backup (`C-3`, `L-2`):**
   - In `upload_backup(state: &Arc<AppState>)`:
     - Clone `(db_path, backup_dir, pass, device_id, worker_url)` from `state.cfg()`. Reject if `pass.is_empty()`.
     - Run the entire SQLite snapshot + Argon2id/AES-GCM encryption inside `tokio::task::spawn_blocking(move || { ... }).await`:
       1. `std::fs::create_dir_all(&backup_dir)`
       2. `let tmp = backup_dir.join("snapshot_tmp.db");` and `let _ = std::fs::remove_file(&tmp);` (MANDATORY: `VACUUM INTO` fails if target exists!)
       3. Open a **separate** SQLite connection `let src = crate::db::open(&db_path)?;` (ZERO hold time on `state.db` mutex!)
       4. Execute `VACUUM INTO '<escaped tmp>'`
       5. Read `plain = std::fs::read(&tmp)`, always `let _ = std::fs::remove_file(&tmp);`
       6. `let blob = crypto::encrypt(&plain, &pass);`
       7. Timestamped object name (Prague time): `format!("{}_{}.posbackup", device_id, db::prague_now().format(... "[year]-[month]-[day]_[hour][minute][second]"))`
     - Record `let blob_len = blob.len();` BEFORE `.body(blob)` and return `Ok(json!({"uploaded": name, "bytes": blob_len}))` (`L-2`).
3. **Windows-Safe In-Place Live Restore (`C-1`):**
   - Change signature to `pub async fn restore_latest(state: &Arc<AppState>, passphrase: &str) -> Result<String, String>` (caller `api_restore_latest` already has `&s: &Arc<AppState>`).
   - Download `blob = fetch_latest_backup(state).await?`.
   - Clone `state_c = state.clone()`, `backup_dir = state.cfg().backup_dir()`, `pass = passphrase.to_string()`, and run inside `tokio::task::spawn_blocking(move || { ... }).await`:
     1. `let plain = crypto::decrypt(&blob, &pass).map_err(|e| e.to_string())?;`
     2. Check `plain.len() >= 16 && &plain[..15] == b"SQLite format 3"`.
     3. `std::fs::create_dir_all(&backup_dir)?;`
     4. `let staging = backup_dir.join("pos_restore_staging.db");` (`let _ = std::fs::remove_file(&staging);`)
     5. Write `&plain` to `staging`.
     6. Open `staging_conn = Connection::open(&staging)?`, verify `PRAGMA quick_check` == `"ok"`, run `db::migrate(&staging_conn)?`.
     7. Lock `let mut live = state_c.db.lock().unwrap();`.
     8. Save pre-restore backup via SQLite Online Backup API:
        `let pre_path = backup_dir.join(format!("pos_pre_restore_{}.db", db::prague_now().unix_timestamp()));`
        `let mut pre_conn = Connection::open(&pre_path)?;`
        `rusqlite::backup::Backup::new(&live, &mut pre_conn)?.run_to_completion(500, Duration::ZERO, None)?;`
     9. Copy `staging_conn` pages directly into `live` via SQLite Online Backup API (safe on Windows & WAL mode — no file rename over open handle!):
        `rusqlite::backup::Backup::new(&staging_conn, &mut live)?.run_to_completion(500, Duration::ZERO, None)?;`
     10. Drop `live`, drop `staging_conn`, remove `staging` (plus any `-wal`/`-shm` sidecars).
   - On failure in `api_restore_latest`, record `Code::CloudRestoreFail` in `ops`.
4. **Resilient Daily Retry & 7-Day Sales Catch-Up (`M-1`):**
   - In `run_cloud_loop`:
     - Replace single `last_daily` with `last_backup_date: String`, `last_backup_attempt: i64`, `last_sales_date: String`, `last_sales_attempt: i64`.
     - Update `last_backup_date = today` ONLY when `upload_backup` returns `Ok`; on `Err`, wait 900 s (15 min) before retrying.
     - For `push_sales`: query up to 7 distinct past local dates from `sales`:
       `SELECT DISTINCT substr(ts,1,10) FROM sales WHERE substr(ts,1,10) < ?1 ORDER BY 1 DESC LIMIT 7`
       Push each date; update `last_sales_date = today` ONLY when all succeed (15-min retry backoff on error).
     - Also include `"outbox_failed"` count in `push_health` JSON payload.
5. **Add Unit Tests (`cloud.rs`):**
   - `daily_summary` with sale `121_000` (cash, 21% VAT) + storno `-21_000` (cash, 21% VAT): `gross_hale == 100_000`, `gross_czk == 1000`, `storno_hale == 21_000`, `storno_czk == 210` (no `100×` inflation!).

---

### TASK 9: Unify OTA Auto-Updater, Respect `auto_update`, Support Private Repos & Safe Restart (`H-7`, `L-1`, `N-5`)

**Files:** `pos-app/src/cloud.rs`, `pos-app/src/ops.rs`, `pos-app/src/updater.rs`

1. **Remove duplicate updater path:**
   - Remove the `auto_update` block and `last_update_check` from `pos-app/src/cloud.rs` (`run_cloud_loop`).
   - Delete `maybe_auto_update` from `pos-app/src/updater.rs`.
2. **Harden `pos-app/src/updater.rs`:**
   - Helper `fn apply_github_auth(req: reqwest::RequestBuilder) -> reqwest::RequestBuilder`: if `std::env::var("POS_GITHUB_TOKEN").ok().filter(|s| !s.trim().is_empty())` is present, attach `.header("Authorization", format!("Bearer {}", tok.trim()))`. Use it on GitHub API, `SHA256SUMS`, and asset download requests.
   - In `check_latest`: remove `.or_else(|| assets.first())` so a release without a `pos*.exe` asset returns `Ok(None)` instead of downloading `SHA256SUMS` as an executable!
   - In `stage_release`:
     - On Windows (`#[cfg(windows)]`), after writing `&staged`, run `std::process::Command::new(&staged).arg("--version").output()`. If spawning fails, `!output.status.success()`, or `!String::from_utf8_lossy(&output.stdout).starts_with("pos ")`, remove `&staged` and return `Err("staged binary failed --version smoke test".into())`.
   - In `apply_staged(state: &Arc<AppState>)`:
     - Before `swap_staged`, create a pre-update DB backup:
       ```rust
       let safe_tag: String = release.tag.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' { c } else { '_' }).collect();
       let db = state.db.lock().unwrap();
       let _ = crate::db::daily_backup(&db, &state.cfg().backup_dir(), &format!("pre_update_{safe_tag}"));
       drop(db);
       ```
3. **Gate `ops::run_ops_loop` on `auto_update` + Cold-Morning Boot Apply + Non-Zero Exit (`H-7`, `L-1`, `N-5`):**
   - Check `let auto_update = state.cfg().cloud.auto_update;`.
   - Only run step 2 (`download_staged`) AND step 3 (`apply_staged`) when `auto_update == true`!
   - Track `let mut first_tick = true;` outside the loop (set `first_tick = false;` at end of loop).
   - For step 3 (when `auto_update && crate::updater::has_staged()`):
     - Compute `now_local = crate::db::prague_now();`.
     - Check `let today_sales: i64 = { let db = state.db.lock().unwrap(); db.query_row("SELECT COUNT(*) FROM sales WHERE substr(ts,1,10)=?1", params![today_ymd], |r| r.get(0)).unwrap_or(1) };`.
     - Allow apply if `in_maintenance_window(now_local, &start, &end) || (first_tick && today_sales == 0)`.
   - After `apply_staged` returns `Ok(msg)`: exit with **`std::process::exit(42);`** (NOT `0`!) so Windows Scheduled Task (`-RestartCount 999`) automatically restarts `pos.exe` into the new version within 1 minute!

---

### TASK 10: Fix Windows Disk Free Space (`GetDiskFreeSpaceExW`), `POS_LOWSPEC` & Line-Safe Log Rotation (`H-9`, `M-3`, `M-4`)

**Files:** `pos-app/src/ops.rs`, `pos-app/src/logfile.rs`

1. **`pos-app/src/ops.rs` (`free_space_bytes` — `H-9`):**
   - Split with `#[cfg(windows)]` and `#[cfg(not(windows))]`:
     ```rust
     #[cfg(windows)]
     fn free_space_bytes(path: &std::path::Path) -> Option<u64> {
         use std::os::windows::ffi::OsStrExt;
         #[link(name = "kernel32")]
         extern "system" {
             fn GetDiskFreeSpaceExW(
                 dir: *const u16,
                 avail: *mut u64,
                 total: *mut u64,
                 free: *mut u64,
             ) -> i32;
         }
         let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
         let mut avail = 0u64;
         let ok = unsafe {
             GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, std::ptr::null_mut(), std::ptr::null_mut())
         };
         (ok != 0).then_some(avail)
     }
     ```
     Keep the existing `df -k` implementation under `#[cfg(not(windows))]`.
   - In `boot_self_check`: resolve `data_dir` via `state.cfg().resolve_path(&state.cfg().paths.data_dir)`.
2. **`pos-app/src/ops.rs` (`lowspec` — `M-4`):**
   - Add pure helper `fn parse_truthy(v: &str) -> bool { matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes") }` and use it in `lowspec()`:
     `std::env::var("POS_LOWSPEC").map(|v| parse_truthy(&v)).unwrap_or(false)`.
   - Add unit test verifying `"1"`, `"true"`, `"YES"` -> `true` and `"0"`, `"false"`, `""` -> `false`.
3. **`pos-app/src/logfile.rs` (`RotatingWriter::write` — `M-3`):**
   - Keep lines and UTF-8 characters intact across rotation while STILL keeping `pos.log <= max_bytes` (so existing `rotation_keeps_size_cap_and_shifts_files` test stays 100% green!):
     ```rust
     fn write(&mut self, mut buf: &[u8]) -> io::Result<usize> {
         let total = buf.len();
         let mut st = self.state.lock().unwrap();
         // If this write fits in a fresh file but not the current file, rotate first
         // so normal log lines are never split across files.
         if st.written > 0 && st.written + (buf.len() as u64) > st.max_bytes {
             st.rotate()?;
         }
         while !buf.is_empty() {
             let room = st.max_bytes.saturating_sub(st.written);
             if room == 0 {
                 st.rotate()?;
                 continue;
             }
             let mut take = room.min(buf.len() as u64) as usize;
             // If we must split an oversized buffer, never split a multi-byte UTF-8 sequence.
             if take < buf.len() {
                 while take > 0 && (buf[take] & 0xC0) == 0x80 {
                     take -= 1;
                 }
                 if take == 0 {
                     take = room.min(buf.len() as u64) as usize;
                 }
             }
             let n = st.file.as_mut().expect("file handle").write(&buf[..take])?;
             if n == 0 {
                 return Err(io::Error::new(io::ErrorKind::WriteZero, "failed to write whole buffer"));
             }
             st.written += n as u64;
             buf = &buf[n..];
         }
         Ok(total)
     }
     ```
   - Add unit test in `logfile.rs`: write 10 Czech UTF-8 log lines (`"Účtenka č. 1 — úspěch\n"`, ~27 bytes each) with `max_bytes = 60` -> verify EVERY rotated file (`pos.log`, `pos.1.log`, ...) is valid UTF-8 (`std::fs::read_to_string` succeeds!) and every line ends with `\n`.

**Wave 3 Verification Gate:** Run `cargo test -p pos` — must pass 100% with zero warnings, then commit Wave 3.

---

# WAVE 4 — Web Security, Frontend UX Fixes, Cloudflare Worker Hardening & Repo Hygiene
**Tasks 12, 13, 14, 15, 16**

### TASK 12: Block Production Test-Sale, Add CSRF Middleware & Sanitize Inputs (`H-10`, `M-7`, `N-9`)

**File:** `pos-app/src/web/mod.rs`

1. **Block `api_test_sale` in Production (`H-10`):**
   - First lines of `api_test_sale`:
     ```rust
     if !s.cfg().is_playground() {
         return (
             StatusCode::FORBIDDEN,
             Json(json!({"error": "Testovací prodej lze spustit pouze v režimu PLAYGROUND"})),
         )
             .into_response();
     }
     ```
2. **Add CSRF Middleware on all `POST /api/*` routes (`H-10`):**
   - Use `axum::middleware::from_fn(csrf_guard)` attached via `.layer(axum::middleware::from_fn(csrf_guard))` on the router:
     ```rust
     async fn csrf_guard(
         req: axum::extract::Request,
         next: axum::middleware::Next,
     ) -> Response {
         if req.method() == axum::http::Method::POST && req.uri().path().starts_with("/api/") {
             let ok = req
                 .headers()
                 .get("x-requested-with")
                 .and_then(|v| v.to_str().ok())
                 .map(|v| v.eq_ignore_ascii_case("pos-ui"))
                 .unwrap_or(false);
             if !ok {
                 return (
                     StatusCode::FORBIDDEN,
                     Json(json!({"error": "chybí hlavička X-Requested-With: pos-ui"})),
                 )
                     .into_response();
             }
         }
         next.run(req).await
     }
     ```
   - **Do NOT** add `POS_ADMIN_PIN` (there is no PIN UI; localhost + CSRF guard keeps the UX zero-friction).
3. **Input Sanitization (`M-7`, `N-9`):**
   - Helper `fn sanitize_alnum_opt(raw: Option<String>, field: &str) -> Result<Option<String>, String>`:
     - Trim; if empty -> `Ok(None)`.
     - If any char is NOT `c.is_ascii_alphanumeric()` -> `Err(format!("{field} může obsahovat jen písmena a číslice"))`.
     - If len > 20 -> `Err(format!("{field} je příliš dlouhé"))`.
     - Return `Ok(Some(trimmed))`.
   - Use `sanitize_alnum_opt` for `req.buyer_ico` (`"IČO odběratele"`) and `req.buyer_dic` (`"DIČ odběratele"`) in `api_sale`, returning `400 Bad Request` on `Err`.
   - In `api_resend_month`: validate `(2020..=2100).contains(&y) && (1..=12).contains(&m)` (return `400` otherwise).
4. **Add Unit Tests (`web/mod.rs`):**
   - `sanitize_alnum_opt(Some("  ".into()), "IČO")` -> `Ok(None)`.
   - `sanitize_alnum_opt(Some("1234;evil".into()), "IČO")` -> `Err(_)`.
   - `sanitize_alnum_opt(Some("CZ12345678".into()), "DIČ")` -> `Ok(Some("CZ12345678".into()))`.

---

### TASK 13: Cloudflare Worker Auth, Device ID Validation, D1 Latest Backup, Safe Pruning, Units & Watchdog (`H-12`, `H-13`, `H-14`, `M-8`, `M-9`, `M-10`, `L-5`)

**Files:** `cloud-helper/src/index.js`, `cloud-helper/README.md`

1. **Protect `GET /` Dashboard with HTTP Basic Auth (`H-12`):**
   - Helper `async function authenticateDashboard(request, env)`:
     - Expected secret: `const expected = env.DASHBOARD_KEY || env.DEVICE_KEY;`
     - If `!expected`, fail closed (return `401` with `WWW-Authenticate: Basic realm="POS Helper", charset="UTF-8"`).
     - Accept `X-Device-Key` matching `expected` (via `timingSafeEqualStr`), OR `Authorization: Basic <b64>`:
       - Wrap `atob(b64)` in `try { ... } catch { return false; }`.
       - Extract password after the FIRST colon (`const idx = decoded.indexOf(":"); const pw = idx >= 0 ? decoded.slice(idx + 1) : decoded;`).
       - Compare with `await timingSafeEqualStr(pw, expected)`.
     - On failure return `new Response("Unauthorized", { status: 401, headers: { "WWW-Authenticate": 'Basic realm="POS Helper", charset="UTF-8"' } })`.
2. **Validate `X-Device-Id` (`M-8`):**
   - In `authenticate(request, env)`: reject with `400` if `!SAFE_NAME_RE.test(deviceId) || deviceId.length > 64`.
3. **Fix Backup Size Cap, D1 Latest Lookup & Safe R2 Pruning (`H-14`, `L-5`):**
   - `const MAX_BACKUP_BYTES = 50 * 1024 * 1024;`
   - In `handleBackupPost`:
     - Check `Content-Length` header if present (`Number(cl) > MAX_BACKUP_BYTES` -> `err(413, "backup exceeds 50 MB limit")`).
     - Read `ciphertext = await request.arrayBuffer()`; if `ciphertext.byteLength === 0` return `err(400, "empty backup")`; if `ciphertext.byteLength > MAX_BACKUP_BYTES` return `err(413, "backup exceeds 50 MB limit")`.
     - After `PUT` to R2 and `INSERT INTO backups`, prune backups beyond newest 60 for `deviceId`:
       - Query `SELECT id, name FROM backups WHERE device_id = ? ORDER BY id DESC`
       - `kept = rows.slice(0, 60)`, `stale = rows.slice(60)`
       - `keptNames = new Set(kept.map(r => r.name))`
       - For each `row` of `stale`: if `!keptNames.has(row.name)`, `await env.BACKUPS_BUCKET.delete(`${deviceId}/${row.name}`)`; then `await env.DB.prepare("DELETE FROM backups WHERE id = ?").bind(row.id).run()`.
   - In `handleBackupLatest`:
     - Query D1: `SELECT name, sha256 FROM backups WHERE device_id = ? ORDER BY id DESC LIMIT 1`.
     - If `!row`, return `err(404, "no backups for this device")`.
     - Fetch `env.BACKUPS_BUCKET.get(`${deviceId}/${row.name}`)`; return with `"Content-Type": OCTET_CT`, `"X-Backup-Name": row.name`, `"X-Backup-Sha256": row.sha256`.
4. **Fix Sales Summary Units (`H-13`):**
   - In `handleSalesSummaryPost`:
     ```js
     const toCzk = (hale, czk) =>
       typeof hale === "number" ? Math.round(hale / 100) : (typeof czk === "number" ? Math.round(czk) : 0);
     ```
     Bind `toCzk(body.gross_hale, body.gross_czk)`, `toCzk(body.cash_hale, body.cash_czk)`, `toCzk(body.card_hale, body.card_czk)`, `toCzk(body.storno_hale, body.storno_czk)`, `toCzk(body.vat_hale, body.vat_czk)`.
5. **Fix Watchdog Stale Threshold & Auto-Acknowledge on Recovery (`M-9`):**
   - In `handleHealth`:
     - Auto-ack `stale`: `UPDATE alerts SET acknowledged = 1 WHERE device_id = ? AND kind = 'stale' AND acknowledged = 0`.
     - If `(body.outbox_retry ?? 0) === 0 && (body.outbox_failed ?? 0) === 0`: auto-ack `outbox_stuck`.
     - If `typeof body.cert_days_left === "number" && body.cert_days_left >= 14`: auto-ack `cert_expiring`.
   - In `scheduled()`:
     - `const staleHours = Math.max(1, Number(env.STALE_HOURS || 18));`
     - `const staleMs = staleHours * 60 * 60 * 1000;`
     - Raise `stale` only when `now - lastSeenMs > staleMs` (detail: `last_seen ... (>${staleHours}h ago)`).
6. **Remove Unused `/api/update/manifest` (`M-10`):**
   - Delete `case "GET /api/update/manifest":` and `handleUpdateManifest(env)` from `cloud-helper/src/index.js`. Update `cloud-helper/README.md` to document `DASHBOARD_KEY` / Basic Auth on `GET /`, `STALE_HOURS`, and removal of `/api/update/manifest`.

---

### TASK 14: Frontend CSRF Headers, Admin Form-Wipe Fix, Double-Charge Guard, Numpad & Setup Simplicity (`M-11`, `N-2`, `N-8`, `N-10`)

**Files:** `pos-app/src/web/static/app.js`, `pos-app/src/web/static/index.html`, `pos-app/src/web/static/admin.html`, `pos-app/src/web/static/setup.html`

1. **CSRF Header on EVERY `POST` fetch:**
   - Add `"X-Requested-With": "pos-ui"` to EVERY `fetch(..., { method: "POST" ... })` across `app.js`, `admin.html`, and `setup.html`!
   - **Important for multipart upload (`POST /api/admin/cert`):** pass `headers: { "X-Requested-With": "pos-ui" }` alongside `body: fd`, and **DO NOT** set `Content-Type` manually on `FormData`!
2. **`pos-app/src/web/static/app.js` (`N-10`):**
   - Validate `btn-add`: `const hale = Math.round(parseFloat(state.price.replace(",", ".")) * 100); if (!Number.isFinite(hale) || hale <= 0) { toast("Zadejte platnou částku", true); return; }`.
   - Prevent double-charges with `let saleInFlight = false;` and `let stornoInFlight = false;`:
     - In `commitSale()`: if `saleInFlight` return; set `saleInFlight = true; $("pay-confirm").disabled = true; $("btn-cash").disabled = true; $("btn-card").disabled = true;`. Wrap `fetch("/api/sale", ...)` in `try { ... } catch (e) { toast("Chyba spojení s pokladnou", true); } finally { saleInFlight = false; state.pendingPay = null; $("pay-confirm").disabled = false; renderCart(); }`.
     - In `storno-confirm`: same `stornoInFlight` guard + `try/catch/finally` disabling `$("storno-confirm")` during the POST.
   - Add desktop keyboard numpad handler inside the `keydown` listener (when no modal is open and activeElement is not an `<input>`/`<textarea>`/`<select>`):
     - `0`–`9`: append digit to `state.price` and update `$("price-input").value`
     - `,` or `.`: append `,` if not already present
     - `Backspace`: remove last char from `state.price`
     - `Enter`: if `state.selected && state.price`, trigger `$("btn-add").click()`
   - Escape HTML in `loadButtons` / `renderCart` (use `textContent` / DOM nodes instead of raw `innerHTML` with labels).
3. **`pos-app/src/web/static/admin.html` (`N-2`, `N-8`):**
   - **FIX 10-SECOND FORM WIPE BUG (`N-2`):** Split `refresh()` into:
     - `loadForms()` — loads `/api/config`, `/api/admin/settings`, `/api/admin/modeset`, `/api/admin/mailset`, `/api/admin/cloudset`, `/api/admin/shop` into `<input>`/`<select>` fields. Called **ONCE** on page load!
     - `refreshLive()` — refreshes `refreshOps()`, `/api/admin/outbox`, `/api/dev/hardware-preview`, `/api/admin/cloud`. Called on page load AND in `setInterval(refreshLive, 10000)`.
   - Add `"eet_failed": "EET fronta — trvale odmítnuto"` to `OPS_KEY_LABELS` and show `failed: ${o.failed ?? 0}` in `#outbox` (`N-8`).
   - In `#btn-upload-cert`: also append `const eic = $("s-eic").value.trim(); if (eic) fd.append("eic", eic);` to `FormData`.
   - Hide or disable `#btn-test` when `!cfg.playground` (with tooltip `"Pouze v režimu Playground"`).
4. **`pos-app/src/web/static/index.html` & `pos-app/src/web/static/setup.html` (`M-11`):**
   - In `index.html`: change `#setup-notice` copy to `"Chybí povinné údaje (provozovatel, EET certifikát). Dokončete prosím prvotní nastavení."` (remove e-mail účetní from required list).
   - In `setup.html`:
     - Update `CHECK_ITEMS`:
       `["mail_ok", "E-mail účetní (volitelné — lze nastavit kdykoliv později)"]`
       `["cloud_ok", "Cloud zálohy (volitelné — lze nastavit kdykoliv později)"]`
     - Update `#btn-finish` missing filter to exclude BOTH `"cloud_ok"` AND `"mail_ok"`:
       `CHECK_ITEMS.filter(([k]) => k !== "cloud_ok" && k !== "mail_ok" && !st[k])`
     - In `#btn-upload-cert`: also append `const eic = $("s-eic").value.trim(); if (eic) fd.append("eic", eic);` to `FormData`.

---

### TASK 15: Repository Hygiene

**Files:** `.gitignore`, duplicate PDFs in `pos-app/docs/eet2/`
1. Ensure `.gitignore` includes:
   ```gitignore
   /target
   pos-app/settings_overrides.json
   settings_overrides.json
   update_pending.json
   pos-app/update_pending.json
   *.db
   *.db-shm
   *.db-wal
   *.p12.bak
   *.exe.new
   *.exe.old
   *.exe.failed
   .DS_Store
   backups/
   pos-app/backups/
   logs/
   pos-app/logs/
   *.log
   ```
2. Remove ONLY the two duplicate `(1).pdf` files via `git rm`:
   - `pos-app/docs/eet2/EET_popis_polozek_datove_zpravy (1).pdf`
   - `pos-app/docs/eet2/Import_evidencnich_ jednotek_popis_struk (1).pdf`
3. **Do NOT** delete or untrack `reference_repos/` (it is intentionally documented in `README.md`).

---

### TASK 16: Mandatory Final Verification Gate

Before declaring completion, run ALL checks and report exact command outputs:
1. `cargo test -p pos` -> **100% pass, ZERO compiler warnings**.
2. `cd cloud-helper && npm run check` (runs `node --check src/index.js`) -> **exit 0**.
3. If `cargo-xwin` is installed: `cargo xwin check --target x86_64-pc-windows-msvc` -> **exit 0** (verifies Win32 `GetDiskFreeSpaceExW` FFI + `+crt-static` + pure-Rust compilation).
4. Print a completion checklist mapping every Bug ID (`C-1`..`C-11`, `H-1`..`H-14`, `M-1`..`M-11`, `L-1`..`L-5`, `N-1`..`N-10`) to the exact files and tests updated.
