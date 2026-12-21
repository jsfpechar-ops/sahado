# Executor Kickoff Prompts for Brief 07 (Hardening & Bug-Fix Pack)

> **How to use:** Feed **Wave 1 → Wave 2 → Wave 3 → Wave 4** to the executor
> (e.g. Mistral Vibe) **one wave per session/turn**, waiting until `cargo test -p pos`
> is green and the wave is committed before starting the next wave. Splitting
> into 4 waves prevents a weaker model from losing context, skipping tests, or
> tangling unrelated edits.

---

## Prompt 1 — Wave 1 (Core Correctness, Prague Clock, VAT/Receipt Safety, DB v4 & Accountant CSVs)

```text
Read `docs/briefs/07-cto-bugfix-hardening.md` sections 0, 1, and **WAVE 1 (Tasks 1, 5, and 6 ONLY)** carefully before editing any file.

You are executing ONLY **Wave 1** (`pos-app/src/db.rs`, `pos-app/src/vat.rs`, `pos-app/src/receipt.rs`, `pos-app/src/mailer.rs`, plus the minimal caller/test updates in `pos-app/src/web/mod.rs` and `pos-app/src/ops.rs` specified in Task 5).

Strict rules:
1. Follow Tasks 1, 5, and 6 LITERALLY. Do not start Wave 2, 3, or 4.
2. Add ZERO new crates to `Cargo.toml`.
3. Never use byte-index slicing (`&s[..n]`), never leave `assert!` in runtime paths, and never use `OffsetDateTime::now_local()` directly (use the pure-Rust `db::prague_now()` / `db::to_prague()` helpers specified in Task 1A so tests pass identically on macOS/Linux/Windows).
4. In `db.rs` `migrate()`: do NOT add `storno_of` to the initial `CREATE TABLE IF NOT EXISTS sales` block — add it ONLY inside `if version < 4` so fresh DBs don't fail with `duplicate column name`. Remember to update `assert_eq!(version, 4)` in `pos-app/src/ops.rs` (`migration_from_user_version_2_creates_ops_tables`).
5. Add every unit test listed in Tasks 1, 5, and 6, and update `mailer.rs`'s existing `add_sale` / `a4_csv_lists_only_b2b_and_storno` test to match the new `storno_of` and KH A.4 DIČ rules.
6. Run `cargo test -p pos` and confirm 100% pass. Do not stop until every test passes cleanly.
7. Summarize all changed files, tests added/updated, and confirm Bug IDs `C-4`, `C-5`, `C-6a`–`C-6d`, `C-10`, `H-8a`, `M-5`, `N-1`, `N-4` are complete.
```

---

## Prompt 2 — Wave 2 (Windows Service, Config Unification, EET 2.0 Protocol/Certs & Printer Encoding)

```text
Read `docs/briefs/07-cto-bugfix-hardening.md` section 0 and **WAVE 2 (Tasks 2, 3, 4, 7, and 11 ONLY)** carefully before editing any file.

You are executing ONLY **Wave 2** (`.cargo/config.toml`, `pos-app/Cargo.toml`, `pos-app/config.toml`, `pos-app/src/main.rs`, `pos-app/src/config.rs`, `pos-app/src/eet/xml.rs`, `pos-app/src/eet/worker.rs`, `pos-app/src/eet/p12val.rs`, `pos-app/src/eet/signer.rs`, `pos-app/src/hardware/windows_shop.rs`, `pos-app/src/hardware/mock.rs`, `pos-app/src/web/mod.rs`, `pos-app/src/ops.rs`, `deploy/install.ps1`, `deploy/uninstall.ps1`).

Strict rules:
1. Follow Tasks 2, 3, 4, 7, and 11 LITERALLY. Do not start Wave 3 or 4.
2. Add ZERO new crates to `Cargo.toml`. Keep `p12 = "0.6"` (implement Task 11 leaf cert matching + PBES2 OID Czech error guidance exactly as written). Remove the duplicate `[profile.release]` block from `pos-app/Cargo.toml` so Cargo emits zero workspace profile warnings.
3. In `config.rs`: keep `base_dir` defaulting to `"."` when deserializing from TOML so all existing unit tests (`Cargo.toml`, `docs/eet2/...`) stay green. Preserve `prev_mode` and `prev_mock` in RAM inside `save_overrides` so live DB/endpoint never split-brain before restart.
4. In `eet/worker.rs`: delete `mark_status` and `mark_failed` completely and handle ALL status transitions (`waiting_for_cert`, `retry`, `failed`, `sent`) inside `send_outbox_row`. In `run_outbox_worker`, do NOT overwrite status after `send_outbox_row` returns `Err`. Update ALL three callers in `web/mod.rs` (`api_sale`, `api_storno`, `api_test_sale`) for the new `Result<String, EetError>` return type.
5. In `deploy/install.ps1` and `deploy/uninstall.ps1`: replace `sc.exe create POS` with the Windows Scheduled Task (`Register-ScheduledTask`) specified in Task 2 step 5 (while still cleaning up any legacy `sc.exe` POS service).
6. Update the existing test `setup_status_production_requires_accountant_email` in `web/mod.rs` for Task 3 (`complete = shop_identity_ok && eet_cert_ok`), and add every new unit test listed in Tasks 3, 4, 7, and 11.
7. Run `cargo test -p pos` and confirm 100% pass with ZERO compiler warnings.
8. Summarize changed files, tests added/updated, and confirm Bug IDs `C-2`, `C-7`, `C-8a`–`C-8c`, `C-9`, `C-11a`–`C-11c`, `H-1`, `H-3`, `H-4`, `H-5`, `H-6`, `H-8b`, `H-11`, `M-6`, `M-11`, `L-3`, `L-4`, `N-3`, `N-6`, `N-7`, `N-8` are complete.
```

---

## Prompt 3 — Wave 3 (Off-Thread Cloud Backup/Restore, Unified OTA Updater, Win32 Disk Check & Log Rotation)

```text
Read `docs/briefs/07-cto-bugfix-hardening.md` section 0 and **WAVE 3 (Tasks 8, 9, and 10 ONLY)** carefully before editing any file.

You are executing ONLY **Wave 3** (`pos-app/src/cloud.rs`, `pos-app/src/ops.rs`, `pos-app/src/updater.rs`, `pos-app/src/logfile.rs`, and `api_restore_latest` caller in `pos-app/src/web/mod.rs` if signature changed).

Strict rules:
1. Follow Tasks 8, 9, and 10 LITERALLY. Do not start Wave 4.
2. Add ZERO new crates to `Cargo.toml`. Keep `cloud.auto_update = false` by default.
3. In `cloud.rs`:
   - Run BOTH `upload_backup` snapshot+Argon2id encryption AND `restore_latest` decryption+SQLite Online Backup inside `tokio::task::spawn_blocking`.
   - Before `VACUUM INTO` in `upload_backup`, ALWAYS delete any leftover `snapshot_tmp.db` first and open a SEPARATE `db::open(&db_path)` connection (never lock `state.db` during snapshot).
   - In `restore_latest`, NEVER call `std::fs::rename` over live `pos.db` — overwrite `live` via `rusqlite::backup::Backup::new(&staging_conn, &mut live)`.
4. In `ops.rs` + `updater.rs`:
   - Delete `maybe_auto_update` from `updater.rs` and its call in `cloud.rs`.
   - Gate `ops::run_ops_loop` update download AND apply on `state.cfg().cloud.auto_update == true`.
   - Exit with `std::process::exit(42)` (NOT `0`) after `apply_staged` so Windows Scheduled Task auto-restarts `pos.exe`.
   - Replace `fsutil` on Windows with `GetDiskFreeSpaceExW` FFI under `#[cfg(windows)]`.
5. In `logfile.rs`: preserve the existing `rotation_keeps_size_cap_and_shifts_files` test while ensuring normal log lines and multi-byte UTF-8 chars are never sliced across rotations; add the new Czech UTF-8 rotation unit test.
6. Add every unit test listed in Tasks 8 and 10.
7. Run `cargo test -p pos` and confirm 100% pass with ZERO compiler warnings.
8. Summarize changed files, tests added/updated, and confirm Bug IDs `C-1`, `C-3`, `H-2`, `H-7`, `H-9`, `M-1`, `M-2`, `M-3`, `M-4`, `L-1`, `L-2`, `N-5` are complete.
```

---

## Prompt 4 — Wave 4 (Web Security, Frontend UX Fixes, Cloudflare Worker, Hygiene & Final Verification)

```text
Read `docs/briefs/07-cto-bugfix-hardening.md` section 0 and **WAVE 4 (Tasks 12, 13, 14, 15, and 16)** carefully before editing any file.

You are executing **Wave 4** (`pos-app/src/web/mod.rs`, `pos-app/src/web/static/app.js`, `pos-app/src/web/static/index.html`, `pos-app/src/web/static/admin.html`, `pos-app/src/web/static/setup.html`, `cloud-helper/src/index.js`, `cloud-helper/README.md`, `.gitignore`, and removing the two duplicate `(1).pdf` files).

Strict rules:
1. Follow Tasks 12, 13, 14, 15, and 16 LITERALLY.
2. In `web/mod.rs`: block `api_test_sale` in production (`403`), add `csrf_guard` middleware checking `X-Requested-With: pos-ui` on all `POST /api/*` routes (do NOT add `POS_ADMIN_PIN`), sanitize `buyer_ico`/`buyer_dic`, and validate `api_resend_month` range.
3. In `app.js`, `admin.html`, `setup.html`:
   - Add `"X-Requested-With": "pos-ui"` header to EVERY `POST` `fetch()` call (including `FormData` cert upload — do NOT manually set `Content-Type` on `FormData`).
   - Fix the 10-second form wipe bug in `admin.html` by splitting `loadForms()` (runs once on load) from `refreshLive()` (runs every 10s).
   - Add `inFlight` double-charge guards, `NaN`/`<=0` price check, and desktop numpad keyboard support (`0-9`, `,`/`.`, `Backspace`, `Enter`) in `app.js`.
   - Update `index.html` and `setup.html` so Mail and Cloud are clearly optional and don't block finishing `/setup`.
4. In `cloud-helper/src/index.js`: add fail-closed Basic Auth on `GET /` (with `try/catch` around `atob`), validate `X-Device-Id`, add 50 MB backup cap + D1 latest lookup + safe R2 pruning keeping 60 newest, accept `*_hale` -> `*_czk`, change stale threshold to 18h (`STALE_HOURS`) + auto-ack on recovery, and delete `GET /api/update/manifest`.
5. In Task 15: update `.gitignore` and `git rm` ONLY the two `(1).pdf` duplicates in `pos-app/docs/eet2/`. Do NOT touch `reference_repos/`.
6. Run the Task 16 Verification Gate:
   - `cargo test -p pos` (100% pass, ZERO compiler warnings)
   - `cd cloud-helper && npm run check` (exit 0)
   - `cargo xwin check --target x86_64-pc-windows-msvc` (if `cargo-xwin` is installed)
7. Output the final checklist confirming all 51 Bug IDs (`C-1`..`C-11`, `H-1`..`H-14`, `M-1`..`M-11`, `L-1`..`L-5`, and `N-1`..`N-10`) are resolved with exact files and test results.
```
