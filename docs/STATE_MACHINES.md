# Implicit State Machines & Invariants

This document records every stateful workflow in `sahado`, where its state is
stored, what transitions are valid, and the invariants that future changes must
not violate.

Core rule: **checkout and EET sending must remain isolated from every background
task.** A failure in cloud backups, mail, updates, or archiving may warn on
`/admin`, never block selling.

## 0. Hard OS-Level Process Isolation (`pos.exe` Core vs `pos.exe --ops-worker`)

Because release builds use `panic = "abort"`, background automations do **not**
share an OS process with POS checkout or EET sending (`pos-app/src/supervisor.rs`):

- **Core process (`pos.exe`):** Owns HTTP (`web::router`), POS checkout, VAT §37,
  SQLite boot migrations, physical shop hardware (`hardware::worker`,
  `watch_hardware`, auto-Z printing), the EET 2.0 outbox (`eet::worker`),
  Core RSS monitoring, and the ops supervisor (`supervisor::run_ops_supervisor`).
  Logs to `pos.log`.
- **Isolated Ops process (`pos.exe --ops-worker`):** Spawned and supervised by
  Core as a separate OS process (separate PID, heap, Tokio runtime, SQLite WAL
  connection with `busy_timeout = 10000`, `NullHardware` stub that never opens
  COM/USB/Winspool ports, logs to `pos-ops.log`). Owns NTP clock checks, local &
  cloud backups, per-sale cloud replay (`salelog`), accountant mail scheduler,
  yearly zip archiving, OTA download/apply, overnight wake detection, and
  automatic EET certificate renewal.
- **Zero-orphan lifecycle:** On Windows, Core attaches `--ops-worker` to a
  Win32 Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`), and on all OSes
  `--ops-worker` exits immediately on stdin pipe EOF when Core closes or dies.
- **Crash isolation & planned restarts:**
  - Any unexpected exit/panic/OOM in `--ops-worker` is absorbed by Core's
    supervisor: Core keeps selling and sending EET uninterrupted, logs
    `OPS_WORKER_EXITED`, and respawns `--ops-worker` with backoff
    (`5s → 15s → 60s → 300s`, reset after 60 s healthy runtime).
  - Exit code `42` from `--ops-worker` signals a completed OTA binary swap:
    Core checkpoints SQLite WAL (`PRAGMA wal_checkpoint(TRUNCATE)`) and exits
    `42` so `watchdog.ps1` starts the new `pos.exe`.
- **Cross-process state (SQLite WAL + atomic files, zero extra sockets):**
  - Core passes `--core-mode`, `--core-mock-hardware`, and `--core-db` on every
    `--ops-worker` spawn; the worker applies and verifies them before opening
    SQLite so a respawned worker can never switch DBs while Core stays on its
    boot mode.
  - `settings_overrides.json` mtime watcher in `--ops-worker` reloads live
    `/admin` changes while preserving **all** restart-only fields (`server.mode`,
    `server.mock_hardware`, `server.bind`, `server.port`, `vat`).
  - `app_meta.eet_cert_updated_seq` tells Core's supervisor to hot-reload
    **only** certificate fields (`reload_cert_only`) + EET signer — never
    activating pending VAT rates or mode changes mid-shift.
  - Certificate writes (`install_cert`, `install_renewed_cert`, `api_rollback_cert`)
    share a cross-process `<cert_dir>/.cert.lock`; automatic renewal re-verifies
    both the on-disk active certificate DER and `app_meta.eet_renewal` under the
    lock so an in-flight renewal can never overwrite a manual rollback.
  - OTA operations (`download_staged`, `apply_staged`, `apply_update`, `rollback`)
    share a cross-process `update.lock`, and `swap_staged_at` uses an atomic
    write-ahead `swapped=true` marker before renaming binaries so every crash
    point is recoverable by `watchdog.ps1`.
  - `archive::remove_archived_year` deletes archived rows in bounded batches of
    200 sales per short `IMMEDIATE` transaction so Ops never holds SQLite's
    write lock long enough to stall Core checkout.
  - `app_meta.cloud_status_json` shares cloud loop status with Core's `/admin`.
  - `app_meta.restore_preview_until` pauses `--ops-worker` OTA swaps and cloud
    backups while an operator holds a restore preview in Core.
  - `app_meta.eet_server_trouble` shares EET server-outage state from Core's
    outbox worker to `--ops-worker`'s connectivity probe.
  - `cloud::JobDir` uses PID-scoped temp folders (`<pid>_<token>`) and only
    prunes stale directories (>2 h old) so Core and Ops never delete each
    other's active working directory.

Every PR (`.github/workflows/ci.yml`) and every release (`.github/workflows/release.yml`,
directly against the exact `dist/pos.exe` before hashing/publishing) is gated by
`pos-app/e2e/core-pos-eet.test.cjs`, which proves:
1. `pos.exe` boots cleanly and serves `/api/ready` + the cashier screen.
2. Online cash sale commits, signs a valid EET 2.0 SOAP v4 envelope (`ds:Signature`, `BinarySecurityToken`, `eic_popl`, `uuid_zpravy`), and persists `pok_code`.
3. Offline EET never blocks checkout; the sale commits and stays queued in `eet_outbox`.
4. Storno commits and sends its signed negative EET 2.0 SOAP v4 message with persisted `pok_code`.
5. Forcefully killing (`SIGKILL`) the isolated `--ops-worker` OS process does **not** interrupt Core POS checkout or EET sending, and Core's supervisor automatically respawns a fresh `--ops-worker`.
6. All receipts and `pok_code`s survive a full process restart on the same DB directory.

Never weaken or bypass this release gate.

---

## 1. EET Outbox (`pos-app/src/eet/worker.rs`, `eet_outbox` table)

- **Persisted state:** `status` in `('pending', 'retry', 'waiting_for_cert', 'sent', 'failed', 'resolved')`, plus `attempts`, `message_uuid`, `next_retry_at`, `claim_token`, `claim_expires_at`, `pok_code`, and snapshotted EET identity (`eic`, `evidencni_jednotka`, `pokladni_zarizeni`).
- **Transitions:**
  - Sale commit inserts `pending` (or `waiting_for_cert` if no signer is loaded) in the same DB transaction as `sales`.
  - `claim_outbox_row` acquires an exclusive lease (`claim_token` + `claim_expires_at`) inside an `IMMEDIATE` transaction, increments `attempts`, and sets `status = 'retry'`.
  - On retry (`attempts > 0`), `prvni_zaslani` **must** be `false` and `message_uuid` **must** be a fresh UUID v4 (statutory EET 2.0 rule).
  - `commit_outbox_ack` updates `eet_outbox.status = 'sent'` and `sales.pok_code` in **one** `IMMEDIATE` transaction, verifying `claim_token`.
  - Permanent EET rejections move to `failed`; support can either re-queue (`pending`, preserving `attempts`) or close as `resolved` with an audit note.
- **Invariants:**
  - Never clear `attempts` on retry of a `failed` row.
  - Backoff exponent is clamped (`attempts.clamp(0, 7)`) so release `panic = "abort"` can never overflow.

---

## 2. Receipt Printing & Cash Drawer (`pos-app/src/hardware/worker.rs`, `print_jobs`)

- **Persisted state:** `print_jobs` rows (`pending` → `printed` / `failed`) and separate drawer kick jobs.
- **Transitions:** Printer and cash drawer run in **independent concurrent loops** so a hung printer never blocks opening the cash drawer. Every hardware call runs in `spawn_blocking` under a 15 s timeout.
- **Pole display:** Single latest-value coalescing slot (`pole_slot`), never a FIFO queue.

---

## 3. Practice ↔ Live Mode (`pos-app/src/config.rs`, `pos-app/src/web/mod.rs`)

- **Persisted state:** `server.mode` (`"playground"` | `"production"`) and `server.mock_hardware` in `settings_overrides.json`, vs the active in-RAM `Config` loaded at boot, plus `settings_lost` when both `settings_overrides.json` and `.json.bak` are unreadable.
- **Rules:**
  - `save_overrides` intentionally keeps `server.mode` and `server.mock_hardware` unchanged in RAM until restart so a running process never mixes playground and production DBs or EET endpoints mid-process.
  - `go_live_when_ready` automatically writes `server.mode = "production"` once company, cert, and real hardware are saved (unless the user explicitly chose a mode in `/admin`). Callers return `restart_required: true` and record `MODE_PENDING_RESTART` in ops events.
  - When `settings_lost == true`, `save_overrides` refuses writes and checkout is blocked until `/recovery`.

---

## 4. OTA Updates & Watchdog (`pos-app/src/updater.rs`, `pos-app/src/ops.rs`, `deploy/watchdog.ps1`)

- **Persisted state (files next to `pos.exe` + `app_meta`):**
  - `pos.exe.new` (staged, SHA-256 + Authenticode + `--version` verified)
  - `pos.exe.old` (previous binary kept for rollback)
  - `update_pending.json` (`swapped: false` while staged, `swapped: true` once swapped)
  - `update_trial.json` (`tag`, UTC `since`, `crashes` counter for 3-day / 3-crash rollback)
  - `update_quarantine.json` (banned tags that failed startup or crashed 3 times)
  - `app_meta.morning_update_attempt` (`"<YYYY-MM-DD> <tag>"`, at most one morning attempt per day per tag)
- **Invariants:**
  - `apply_staged` is serialized by `APPLY_LOCK` and re-checks `has_staged()` under the lock.
  - `swap_staged_at` **must** roll back `cur -> staged` and `old -> cur` if writing `swapped: true` to `update_pending.json` fails. Never leave a swapped binary without `swapped: true`.
  - Discarding `pos.exe.new` (up-to-date, quarantined, or failed publisher check) removes `update_pending.json` **only** when `swapped != true`.
  - `watch_for_morning_wake` only triggers on a >30 min gap **across a Prague calendar day boundary** (`today != last_day`), never on a same-day sleep or NTP forward step.
  - Planned restarts exit with code `42` (watchdog restarts in 2 s without counting a crash or rolling back).
  - Watchdog confirms a `swapped: true` update only after `/api/ready` + cashier UI pass with matching version, then deletes `update_pending.json` and starts the UTC-dated 3-day trial.

---

## 5. Backups, Admin Restore & Emergency Recovery (`pos-app/src/cloud.rs`, `pos-app/src/recovery.rs`)

- **Admin restore (two-phase):**
  - Preview (`preview_latest_restore` / `preview_local_restore`) runs under `cloud_jobs` mutex, verifies `PRAGMA quick_check`, migrates staging DB, merges cloud `salelog` copies (for internet restore), checks mode, and stores a 5-minute RAM-only `PendingRestore` token.
  - Commit (`commit_staged_restore`) runs under `cloud_jobs` + `state.db` locks:
    1. Computes `receipt_no_floor = max(live, snapshot, existing_floor, snapshot_floor, qr_reservations)` and writes + verifies it inside the **staged** DB before activation.
    2. Writes `pos_pre_restore_<mode>_<ts>.db`.
    3. Copies staged → live via `rusqlite::backup::Backup` (single SQLite write transaction; rolls back atomically on power loss).
- **Emergency recovery (`/recovery` when boot fails):**
  - Uses a journaled file swap (`pos.db.restore` + `pos.db.restore-journal` + `.damaged-<ts>`) resumed at boot by `resume_interrupted_restore`.
  - `POST /api/recovery/restore` is guarded by `Recovery::restoring` (`AtomicBool`): concurrent calls get `409 Conflict` and never race on the staging/journal files.
  - Advances `receipt_no_floor` by `+1000` so damaged-DB receipts cannot collide with new ones.

---

## 6. Accountant Mail Scheduler (`pos-app/src/mailer.rs`, `pos-app/src/web/mod.rs`)

- **Persisted state:** `sent_reports`, `pending_reports` (`report_key`, `attachments_json`, `attempts`, `next_retry_at`), and `app_meta.mailer_activated_date`.
- **Invariants:**
  - `mailer_activated_date` is set **once** on first enable (`!was_enabled && cfg.mail.enabled` when meta is absent). Toggling mail off and back on must **not** overwrite it, or closed periods during the pause would be silently skipped.
  - Switching `report_period` between `monthly` and `quarterly` deduplicates across key families (`monthly_YYYY-MM` vs `quarterly_YYYY-Qn`) so already-sent months/quarters are never re-mailed.
  - Corrupt `pending_reports.attachments_json` **must** record a delivery failure and skip sending — never fall back to an empty attachment list and mark the period sent.
  - Periods with no sales are never mailed.

---

## 7. EET Certificate Swap, Renewal & Rollback (`pos-app/src/eet/p12val.rs`, `pos-app/src/eet/renewal.rs`, `pos-app/src/web/mod.rs`)

- **Persisted state:** `eet.cert_path` / `prev_cert_path` in `settings_overrides.json`, `eet_config` table, and `app_meta.eet_renewal` (JSON keyed by active cert thumbprint).
- **Invariants:**
  - Every upload, renewal, boot reload, and rollback verifies the RSA private key matches a non-CA leaf certificate, KeyUsage allows digital signatures, validity window `[notBefore, notAfter)` covers now, CN matches EIČ, and the certificate cryptographically chains to the embedded official EET 2.0 CA (`docs/eet2/ca_eet-root_prod.pem` / `ca_eet-sub_prod.pem` for production; Playground CA permitted only in playground mode; self-signed and foreign CAs always rejected).
  - Local CA EET certificate verification (`real_cert`, `cert_trust`, `local_check_ok`) is surfaced separately from Finanční správa submission acknowledgement (`eet_gfr_acknowledged`, `last_pok`).
  - New `.p12` is written and verified before `save_overrides`; if validation or `save_overrides` fails, the working certificate and config remain untouched.
  - Rolling back to the previous cert (`api_rollback_cert`) re-validates the previous cert, clears `app_meta.eet_renewal` so the renewal loop never resumes polling a stale CA `req_id`, and re-queues `waiting_for_cert` outbox rows as `pending`.

---

## 8. Yearly Archive & Per-Sale Cloud Replay (`pos-app/src/archive.rs`, `pos-app/src/salelog.rs`)

- **Persisted state:** Live DB holds `this_year` and the 2 prior years; older years move into `backups/archive/archive_<mode>_<year>.db.zip`. `cloud_queue` holds pending per-sale copies for D1.
- **Invariants:**
  - A year with any `eet_outbox` row in `('pending', 'retry', 'waiting_for_cert', 'failed')` is blocked from archiving until `sent` or `resolved`.
  - Archive deletion and existing-archive reuse only proceed after verifying exact `Fingerprint` equality, including a canonical SHA-256 (`content_sha256`) over every persisted accounting and fiscal column of `sales`, `sale_items`, and `eet_outbox`.
  - Resuming an interrupted removal or exporting a marked year (`with_month`) requires a recorded `archive_deleting_sha256_<year>`, matching ZIP SHA-256, `PRAGMA quick_check == "ok"`, and exact full-field parity for every surviving live sale, its items, and its EET outbox rows.
  - Legacy markers without `archive_deleting_sha256_<year>` are never auto-deleted or exported: live rows and markers are preserved and recovery runs explicitly via `/api/admin/archive/recover` using the verified `pos_pre_archive_<mode>_<year>.db.zip` backup.
  - Sales already moved to a yearly archive are skipped by `salelog::waiting` and covered by the yearly `cloud_archive` zip upload.

---

## 9. Cross-Cutting Rules

- **Release profile (`Cargo.toml`):** `panic = "abort"` is enabled to keep `pos.exe` small; non-test code enforces `#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::indexing_slicing))]`. Never introduce `.unwrap()`, `.expect()`, or unchecked `slice[i]` in production code.
- **Lock discipline:** Never hold `state.lock_db()` across `.await` points or network/hardware I/O; use `tokio::task::spawn_blocking` for heavy SQLite or disk work.
