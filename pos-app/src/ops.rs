//! Structured diagnostics (brief 01): every background failure gets a stable
//! machine-readable error code persisted in SQLite (ops_events ring buffer +
//! ops_status last-known-state table), so /admin can show health and events
//! via /api/admin/ops and /api/admin/ops/events.
//!
//! All writes go through the existing `state.db` mutex, synchronous and tiny
//! (single INSERT / UPSERT), so they can never block checkout meaningfully.

use crate::db::now_rfc3339;
use crate::AppState;
use rusqlite::params;
use serde_json::{json, Value};
use std::sync::Arc;
use time::OffsetDateTime;

/// True when POS_LOWSPEC is a truthy value (weak-hardware profile, brief 06).
/// Read once per process.
pub fn lowspec() -> bool {
    static LOWSPEC: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *LOWSPEC.get_or_init(|| {
        std::env::var("POS_LOWSPEC")
            .map(|v| parse_truthy(&v))
            .unwrap_or(false)
    })
}

fn parse_truthy(v: &str) -> bool {
    matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes")
}

/// Parse "HH:MM" into minutes since midnight. Malformed input -> None.
fn parse_hhmm(s: &str) -> Option<u32> {
    let (h, m) = s.trim().split_once(':')?;
    let h: u32 = h.parse().ok()?;
    let m: u32 = m.parse().ok()?;
    if h > 23 || m > 59 {
        return None;
    }
    Some(h * 60 + m)
}

/// True when local time-of-day is inside [start, end) (end exclusive).
/// Handles overnight windows (e.g. 23:00–02:00). Malformed strings -> false.
pub fn in_maintenance_window(now_local: OffsetDateTime, start: &str, end: &str) -> bool {
    let (Some(s), Some(e)) = (parse_hhmm(start), parse_hhmm(end)) else {
        return false;
    };
    let t = now_local.hour() as u32 * 60 + now_local.minute() as u32;
    if s == e {
        return false; // empty window
    }
    if s < e {
        s <= t && t < e
    } else {
        // overnight wrap: 23:00-02:00 covers t >= 23:00 or t < 02:00
        t >= s || t < e
    }
}

/// Free bytes on the volume holding `path`, or None when it cannot be determined.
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
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut avail = 0u64;
    let ok = unsafe {
        GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, std::ptr::null_mut(), std::ptr::null_mut())
    };
    (ok != 0).then_some(avail)
}

#[cfg(not(windows))]
fn free_space_bytes(path: &std::path::Path) -> Option<u64> {
    let path_str = path.to_string_lossy().to_string();
    let out = std::process::Command::new("df")
        .args(["-k", &path_str])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().nth(1)?;
    // df -k: Filesystem 1K-blocks Used Available Use% Mounted
    let avail_kb: u64 = line.split_whitespace().nth(3)?.parse().ok()?;
    Some(avail_kb * 1024)
}

/// Boot self-checks (brief 03): DB integrity, EET cert present + expiry, free
/// disk space. Every failure becomes an ops_status row + ops_events record —
/// never a crash of the web server.
pub fn boot_self_check(state: &Arc<AppState>) {
    // 1. DB integrity: PRAGMA quick_check must return exactly "ok".
    //    (guard dropped before set_status/record — they lock the same mutex)
    {
        let res: rusqlite::Result<String> = {
            let db = state.db.lock().unwrap();
            db.query_row("PRAGMA quick_check", [], |r| r.get(0))
        };
        match res {
            Ok(v) if v == "ok" => {
                tracing::info!("boot self-check: db quick_check ok");
                set_status(state, "db", "ok", None, "quick_check OK");
            }
            other => {
                let msg = format!("quick_check: {:?}", other);
                tracing::error!("boot self-check: db quick_check FAILED: {msg}");
                set_status(state, "db", "error", Some(Code::OpsBootCheckFail.as_str()), &msg);
                record(state, "error", Code::OpsBootCheckFail.as_str(), "db", &format!("boot self-check selhal: {msg}"));
            }
        }
    }

    // 2. EET cert: missing signer -> EET_CERT_MISSING; expiring < 30 days -> warn.
    {
        let signer_present = state.signer.read().unwrap().is_some();
        if !signer_present {
            tracing::warn!("boot self-check: no EET signer loaded (EET_CERT_MISSING)");
            set_status(state, "eet_signer", "error", Some(Code::EetCertMissing.as_str()), "nebyl načten žádný platný EET certifikát");
            record(state, "error", Code::EetCertMissing.as_str(), "eet", "boot self-check: žádný platný EET certifikát není načten");
        } else {
            let cert_not_after: Option<String> = {
                let db = state.db.lock().unwrap();
                db.query_row("SELECT cert_not_after FROM eet_config WHERE id=1", [], |r| r.get(0)).unwrap_or(None)
            };
            if let Some(na) = cert_not_after {
                if let Ok(d) = OffsetDateTime::parse(&na, &time::format_description::well_known::Rfc3339) {
                    let days_left = (d.unix_timestamp() - OffsetDateTime::now_utc().unix_timestamp()) / 86400;
                    if days_left < 30 {
                        let msg = format!("EET certifikát expiruje za {days_left} dní");
                        tracing::warn!("boot self-check: {msg}");
                        set_status(state, "eet_signer", "warn", Some(Code::EetCertExpiry.as_str()), &msg);
                        record(state, "warn", Code::EetCertExpiry.as_str(), "eet", &format!("boot self-check: {msg}"));
                    } else {
                        tracing::info!("boot self-check: EET cert valid ({days_left} days left)");
                        set_status(state, "eet_signer", "ok", None, &format!("certifikát platný ({days_left} dní do expirace)"));
                    }
                }
            }
        }
    }

    // 3. Free disk space on the data_dir volume: warn below 500 MB.
    {
        let data_dir = {
            let cfg = state.cfg();
            cfg.resolve_path(&cfg.paths.data_dir)
        };
        match free_space_bytes(&data_dir) {
            Some(free) if free < 500 * 1024 * 1024 => {
                let mb = free / (1024 * 1024);
                let msg = format!("málo místa na disku: {mb} MB volných (< 500 MB)");
                tracing::warn!("boot self-check: {msg}");
                set_status(state, "disk", "warn", Some(Code::OpsBootCheckFail.as_str()), &msg);
                record(state, "warn", Code::OpsBootCheckFail.as_str(), "disk", &format!("boot self-check: {msg}"));
            }
            Some(free) => {
                let mb = free / (1024 * 1024);
                tracing::info!("boot self-check: free disk space {mb} MB");
                set_status(state, "disk", "ok", None, &format!("{mb} MB volno"));
            }
            None => {
                tracing::info!("boot self-check: free disk space unknown — skipped");
                set_status(state, "disk", "ok", None, "volné místo nezjištěno (přeskočeno)");
            }
        }
    }
}

/// Consolidated ops loop (brief 03): periodic health refresh + the
/// maintenance-window update logic. Downloads and sha256-verifies updates in
/// the background, but swaps the binary ONLY inside the maintenance window.
pub async fn run_ops_loop(state: Arc<AppState>) {
    let interval_secs = {
        let cfg = state.cfg();
        if lowspec() { 300 } else { cfg.ops.check_interval_secs.max(1) }
    };
    tracing::info!("ops loop started (check interval {interval_secs}s)");
    let mut last_update_check = 0i64;
    let mut first_tick = true;
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(interval_secs)).await;

        // 1. refresh eet outbox counts into ops_status (shared implementation
        //    with the outbox worker — N-8, includes the eet_failed count)
        crate::eet::worker::refresh_outbox_ops_status(&state);
        let auto_update = state.cfg().cloud.auto_update;

        // 2. update check every 6h: download + sha256-verify into <exe>.new
        //    (staging only — no swap outside the maintenance window).
        let now = OffsetDateTime::now_utc().unix_timestamp();
        if auto_update && now - last_update_check >= 6 * 3600 {
            last_update_check = now;
            match crate::updater::download_staged(&state).await {
                Ok(tag) => {
                    if crate::updater::has_staged() {
                        set_status(
                            &state,
                            "update_staged",
                            "ok",
                            None,
                            &format!("aktualizace {tag} připravena, aplikuje se v 03:00–05:00"),
                        );
                    }
                }
                Err(e) => {
                    tracing::warn!("ops loop: staged update download failed: {e}");
                    record(&state, "warn", Code::UpdateDownloadFail.as_str(), "update", &format!("stažení aktualizace selhalo: {e}"));
                }
            }
        }

        // 3. apply the staged, verified update inside the maintenance window,
        //    or on the first tick when no sales exist yet today.
        if auto_update && crate::updater::has_staged() {
            let (start, end) = {
                let cfg = state.cfg();
                (cfg.ops.maintenance_window_start.clone(), cfg.ops.maintenance_window_end.clone())
            };
            let now_local = crate::db::prague_now();
            let today_ymd = format!(
                "{:04}-{:02}-{:02}",
                now_local.year(),
                now_local.month() as u8,
                now_local.day()
            );
            let today_sales: i64 = {
                let db = state.db.lock().unwrap();
                db.query_row(
                    "SELECT COUNT(*) FROM sales WHERE substr(ts,1,10)=?1",
                    params![today_ymd],
                    |r| r.get(0),
                )
                .unwrap_or(1)
            };
            if in_maintenance_window(now_local, &start, &end) || (first_tick && today_sales == 0) {
                tracing::info!("ops loop: applying staged update");
                match crate::updater::apply_staged(&state).await {
                    Ok(msg) => {
                        record(&state, "info", "UPDATE_APPLIED", "update", &msg);
                        set_status(&state, "update_staged", "ok", None, &format!("{msg} — restartuji proces"));
                        tracing::info!("staged update applied ({msg}); exiting so the service restarts the new binary");
                        std::process::exit(42);
                    }
                    Err(e) => {
                        tracing::error!("ops loop: apply staged update failed: {e}");
                        record(&state, "error", Code::UpdateApplyFail.as_str(), "update", &format!("aplikace aktualizace selhala: {e}"));
                        set_status(&state, "update_staged", "error", Some(Code::UpdateApplyFail.as_str()), &e);
                    }
                }
            }
        }
        first_tick = false;
    }
}

/// Maximum number of rows kept in ops_events (ring buffer retention).
pub const EVENTS_RETENTION: i64 = 2000;

/// Stable machine-readable error codes. The STRING FORM is the contract —
/// never renumber/rename existing codes once shipped. The full taxonomy ships
/// now; variants not yet produced by any loop are wired by later briefs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Code {
    EetSendFail,
    EetCertMissing,
    EetCertExpiry,
    EetCertInvalid,
    MailSendFail,
    CloudHealthFail,
    CloudBackupFail,
    CloudSalesFail,
    CloudRestoreFail,
    UpdateCheckFail,
    UpdateDownloadFail,
    UpdateShaMismatch,
    UpdateApplyFail,
    DbBackupFail,
    DbOpenFail,
    HwPrintFail,
    OpsBootCheckFail,
}

impl Code {
    pub fn as_str(&self) -> &'static str {
        match self {
            Code::EetSendFail => "EET_SEND_FAIL",
            Code::EetCertMissing => "EET_CERT_MISSING",
            Code::EetCertExpiry => "EET_CERT_EXPIRY",
            Code::EetCertInvalid => "EET_CERT_INVALID",
            Code::MailSendFail => "MAIL_SEND_FAIL",
            Code::CloudHealthFail => "CLOUD_HEALTH_FAIL",
            Code::CloudBackupFail => "CLOUD_BACKUP_FAIL",
            Code::CloudSalesFail => "CLOUD_SALES_FAIL",
            Code::CloudRestoreFail => "CLOUD_RESTORE_FAIL",
            Code::UpdateCheckFail => "UPDATE_CHECK_FAIL",
            Code::UpdateDownloadFail => "UPDATE_DOWNLOAD_FAIL",
            Code::UpdateShaMismatch => "UPDATE_SHA_MISMATCH",
            Code::UpdateApplyFail => "UPDATE_APPLY_FAIL",
            Code::DbBackupFail => "DB_BACKUP_FAIL",
            Code::DbOpenFail => "DB_OPEN_FAIL",
            Code::HwPrintFail => "HW_PRINT_FAIL",
            Code::OpsBootCheckFail => "OPS_BOOT_CHECK_FAIL",
        }
    }
}

impl std::fmt::Display for Code {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Append one event to the ops_events ring buffer (retention: most recent
/// EVENTS_RETENTION rows) and mirror warn/error to tracing.
pub fn record(state: &AppState, level: &str, code: &str, subsystem: &str, message: &str) {
    match level {
        "error" => tracing::error!("[{code}] {subsystem}: {message}"),
        "warn" => tracing::warn!("[{code}] {subsystem}: {message}"),
        _ => tracing::info!("[{code}] {subsystem}: {message}"),
    }
    let db = state.db.lock().unwrap();
    let now = now_rfc3339();
    let _ = db.execute(
        "INSERT INTO ops_events (ts, level, code, subsystem, message) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![now, level, code, subsystem, message],
    );
    // cheap batch retention: keep only the most recent EVENTS_RETENTION events
    let _ = db.execute(
        "DELETE FROM ops_events WHERE id NOT IN (SELECT id FROM ops_events ORDER BY id DESC LIMIT ?1)",
        params![EVENTS_RETENTION],
    );
}

/// Upsert the last-known state of one subsystem in ops_status.
pub fn set_status(state: &AppState, key: &str, level: &str, code: Option<&str>, message: &str) {
    let db = state.db.lock().unwrap();
    let _ = db.execute(
        r#"INSERT INTO ops_status (key, level, code, message, updated_at)
           VALUES (?1, ?2, ?3, ?4, ?5)
           ON CONFLICT(key) DO UPDATE SET level=?2, code=?3, message=?4, updated_at=?5"#,
        params![key, level, code, message, now_rfc3339()],
    );
}

/// All ops_status rows as a JSON array, ordered by key.
pub fn status_snapshot(state: &AppState) -> Value {
    let db = state.db.lock().unwrap();
    let mut stmt = match db.prepare(
        "SELECT key, level, code, message, updated_at FROM ops_status ORDER BY key",
    ) {
        Ok(s) => s,
        Err(_) => return json!([]),
    };
    let rows = stmt
        .query_map([], |r| {
            Ok(json!({
                "key": r.get::<_, String>(0)?,
                "level": r.get::<_, String>(1)?,
                "code": r.get::<_, Option<String>>(2)?,
                "message": r.get::<_, String>(3)?,
                "updated_at": r.get::<_, String>(4)?,
            }))
        })
        .map(|m| m.filter_map(|r| r.ok()).collect::<Vec<_>>())
        .unwrap_or_default();
    json!(rows)
}

/// Recent ops_events as a JSON array, newest first, optionally filtered by code.
pub fn events(state: &AppState, limit: usize, code_filter: Option<&str>) -> Value {
    let limit = (limit.clamp(1, EVENTS_RETENTION as usize)) as i64;
    let db = state.db.lock().unwrap();
    let map_row = |r: &rusqlite::Row| -> rusqlite::Result<Value> {
        Ok(json!({
            "id": r.get::<_, i64>(0)?,
            "ts": r.get::<_, String>(1)?,
            "level": r.get::<_, String>(2)?,
            "code": r.get::<_, String>(3)?,
            "subsystem": r.get::<_, String>(4)?,
            "message": r.get::<_, String>(5)?,
        }))
    };
    let rows: Vec<Value> = match code_filter {
        Some(code) => db
            .prepare("SELECT id, ts, level, code, subsystem, message FROM ops_events WHERE code=?1 ORDER BY id DESC LIMIT ?2")
            .and_then(|mut s| {
                s.query_map(params![code, limit], map_row)
                    .map(|m| m.filter_map(|r| r.ok()).collect::<Vec<_>>())
            })
            .unwrap_or_default(),
        None => db
            .prepare("SELECT id, ts, level, code, subsystem, message FROM ops_events ORDER BY id DESC LIMIT ?1")
            .and_then(|mut s| {
                s.query_map(params![limit], map_row)
                    .map(|m| m.filter_map(|r| r.ok()).collect::<Vec<_>>())
            })
            .unwrap_or_default(),
    };
    json!(rows)
}

/// Worst level across all ops_status rows: "error" > "warn" > "ok".
pub fn overall_health(state: &AppState) -> &'static str {
    let db = state.db.lock().unwrap();
    let mut stmt = match db.prepare("SELECT level FROM ops_status") {
        Ok(s) => s,
        Err(_) => return "ok",
    };
    let mut worst = "ok";
    if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
        for level in rows.flatten() {
            match level.as_str() {
                "error" => return "error",
                "warn" if worst == "ok" => worst = "warn",
                _ => {}
            }
        }
    }
    worst
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::db;
    use crate::hardware::mock::MockHardware;
    use rusqlite::Connection;
    use std::sync::{Arc, Mutex, RwLock};

    fn test_state() -> Arc<AppState> {
        let conn = Connection::open_in_memory().unwrap();
        db::migrate(&conn).unwrap();
        let cfg: Config = toml::from_str(include_str!("../config.toml")).expect("embedded config.toml parses");
        let hw = MockHardware::new(&std::env::temp_dir().join("pos_ops_test_logs")).unwrap();
        Arc::new(AppState {
            config: RwLock::new(cfg),
            db: Mutex::new(conn),
            hardware: Arc::new(hw),
            scanner: crate::hardware::scanner::ScannerHub::new(),
            signer: RwLock::new(None),
            cloud_status: RwLock::new(json!({})),
            http: reqwest::Client::new(),
        })
    }

    #[test]
    fn lowspec_parse_truthy_accepts_only_explicit_true_values() {
        for value in ["1", "true", "YES"] {
            assert!(parse_truthy(value), "{value} must enable lowspec");
        }
        for value in ["0", "false", ""] {
            assert!(!parse_truthy(value), "{value} must not enable lowspec");
        }
    }

    #[test]
    fn code_string_forms_are_stable() {
        assert_eq!(Code::EetSendFail.as_str(), "EET_SEND_FAIL");
        assert_eq!(Code::EetCertMissing.as_str(), "EET_CERT_MISSING");
        assert_eq!(Code::EetCertExpiry.as_str(), "EET_CERT_EXPIRY");
        assert_eq!(Code::EetCertInvalid.as_str(), "EET_CERT_INVALID");
        assert_eq!(Code::MailSendFail.as_str(), "MAIL_SEND_FAIL");
        assert_eq!(Code::CloudHealthFail.as_str(), "CLOUD_HEALTH_FAIL");
        assert_eq!(Code::CloudBackupFail.as_str(), "CLOUD_BACKUP_FAIL");
        assert_eq!(Code::CloudSalesFail.as_str(), "CLOUD_SALES_FAIL");
        assert_eq!(Code::CloudRestoreFail.as_str(), "CLOUD_RESTORE_FAIL");
        assert_eq!(Code::UpdateCheckFail.as_str(), "UPDATE_CHECK_FAIL");
        assert_eq!(Code::UpdateDownloadFail.as_str(), "UPDATE_DOWNLOAD_FAIL");
        assert_eq!(Code::UpdateShaMismatch.as_str(), "UPDATE_SHA_MISMATCH");
        assert_eq!(Code::UpdateApplyFail.as_str(), "UPDATE_APPLY_FAIL");
        assert_eq!(Code::DbBackupFail.as_str(), "DB_BACKUP_FAIL");
        assert_eq!(Code::DbOpenFail.as_str(), "DB_OPEN_FAIL");
        assert_eq!(Code::HwPrintFail.as_str(), "HW_PRINT_FAIL");
        assert_eq!(Code::OpsBootCheckFail.as_str(), "OPS_BOOT_CHECK_FAIL");
    }

    #[test]
    fn events_retention_trims_to_2000() {
        let state = test_state();
        for i in 0..(EVENTS_RETENTION + 5) {
            record(&state, "info", Code::EetSendFail.as_str(), "eet", &format!("event {i}"));
        }
        let db = state.db.lock().unwrap();
        let count: i64 = db
            .query_row("SELECT COUNT(*) FROM ops_events", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, EVENTS_RETENTION);
        // the oldest 5 were trimmed: remaining ids start at 6
        let min_id: i64 = db
            .query_row("SELECT MIN(id) FROM ops_events", [], |r| r.get(0))
            .unwrap();
        assert_eq!(min_id, 6);
    }

    #[test]
    fn overall_health_escalates_worst_status() {
        let state = test_state();
        assert_eq!(overall_health(&state), "ok");
        set_status(&state, "eet_pending", "ok", None, "0 čeká");
        assert_eq!(overall_health(&state), "ok");
        set_status(&state, "eet_signer", "warn", Some(Code::EetCertExpiry.as_str()), "expiruje za 20 dní");
        assert_eq!(overall_health(&state), "warn");
        set_status(&state, "last_health", "error", Some(Code::CloudHealthFail.as_str()), "ping selhal");
        assert_eq!(overall_health(&state), "error");
        // recovering one key does not clear the error from another key
        set_status(&state, "last_health", "ok", None, "OK");
        assert_eq!(overall_health(&state), "warn");
    }

    #[test]
    fn events_code_filter_and_newest_first() {
        let state = test_state();
        record(&state, "error", Code::EetSendFail.as_str(), "eet", "první");
        record(&state, "error", Code::CloudHealthFail.as_str(), "cloud", "druhá");
        record(&state, "error", Code::EetSendFail.as_str(), "eet", "třetí");
        let all = events(&state, 200, None);
        let arr = all.as_array().unwrap();
        assert_eq!(arr.len(), 3);
        assert_eq!(arr[0]["message"], "třetí"); // newest first
        let filtered = events(&state, 200, Some(Code::EetSendFail.as_str()));
        let farr = filtered.as_array().unwrap();
        assert_eq!(farr.len(), 2);
        assert!(farr.iter().all(|e| e["code"] == "EET_SEND_FAIL"));
        assert_eq!(farr[0]["message"], "třetí");
        // limit is honored
        let limited = events(&state, 1, None);
        assert_eq!(limited.as_array().unwrap().len(), 1);
    }

    #[test]
    fn migration_from_user_version_2_creates_ops_tables() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA user_version = 2;").unwrap();
        db::migrate(&conn).unwrap();
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(version, 5);
        for table in ["ops_status", "ops_events"] {
            let n: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
                    params![table],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(n, 1, "table {table} must exist after v2 -> v4 migration");
        }
        let idx: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name='idx_ops_events_ts'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(idx, 1);
    }

    fn at(hour: u8, minute: u8) -> OffsetDateTime {
        OffsetDateTime::now_utc()
            .replace_hour(hour)
            .unwrap()
            .replace_minute(minute)
            .unwrap()
            .replace_second(0)
            .unwrap()
    }

    #[test]
    fn maintenance_window_basic() {
        assert!(in_maintenance_window(at(3, 30), "03:00", "05:00"));
        assert!(in_maintenance_window(at(3, 0), "03:00", "05:00")); // start inclusive
        assert!(!in_maintenance_window(at(12, 0), "03:00", "05:00"));
        assert!(!in_maintenance_window(at(5, 0), "03:00", "05:00")); // end exclusive
        assert!(!in_maintenance_window(at(2, 59), "03:00", "05:00"));
    }

    #[test]
    fn maintenance_window_overnight_wrap() {
        assert!(in_maintenance_window(at(23, 30), "23:00", "02:00"));
        assert!(in_maintenance_window(at(1, 0), "23:00", "02:00"));
        assert!(in_maintenance_window(at(23, 0), "23:00", "02:00"));
        assert!(!in_maintenance_window(at(2, 0), "23:00", "02:00")); // end exclusive
        assert!(!in_maintenance_window(at(12, 0), "23:00", "02:00"));
    }

    #[test]
    fn maintenance_window_malformed_is_false() {
        assert!(!in_maintenance_window(at(3, 30), "3-00", "05:00"));
        assert!(!in_maintenance_window(at(3, 30), "abc", "05:00"));
        assert!(!in_maintenance_window(at(3, 30), "03:00", "25:00"));
        assert!(!in_maintenance_window(at(3, 30), "03:00", "03:60"));
        assert!(!in_maintenance_window(at(3, 30), "", ""));
        assert!(!in_maintenance_window(at(3, 30), "03:00", "03:00")); // empty window
    }

    #[test]
    fn boot_self_check_sets_db_status_ok_on_temp_db() {
        let state = test_state();
        boot_self_check(&state);
        let snap = status_snapshot(&state);
        let arr = snap.as_array().unwrap();
        let db_row = arr.iter().find(|r| r["key"] == "db").expect("db status row present");
        assert_eq!(db_row["level"], "ok");
        assert_eq!(db_row["code"], Value::Null);
        // no signer in the test state -> EET_CERT_MISSING must be surfaced
        let signer_row = arr.iter().find(|r| r["key"] == "eet_signer").expect("eet_signer row present");
        assert_eq!(signer_row["level"], "error");
        assert_eq!(signer_row["code"], "EET_CERT_MISSING");
    }

    #[test]
    fn set_status_upserts_and_snapshot_lists_rows() {
        let state = test_state();
        set_status(&state, "last_backup", "ok", None, "záloha OK");
        set_status(&state, "last_backup", "error", Some(Code::CloudBackupFail.as_str()), "upload selhal");
        let snap = status_snapshot(&state);
        let arr = snap.as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["key"], "last_backup");
        assert_eq!(arr[0]["level"], "error");
        assert_eq!(arr[0]["code"], "CLOUD_BACKUP_FAIL");
    }
}
