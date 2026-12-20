//! Cloud sidecar client: encrypted offsite backup (R2), health pings and
//! totals-only sales summaries (D1) against the Cloudflare Worker.
//!
//! Hard rule: the database leaves the machine ONLY as AES-256-GCM ciphertext
//! (see crypto.rs). Sales summaries contain daily totals, never line items.
//! All cloud work happens in this background task — checkout never awaits it.

use crate::crypto;
use crate::db;
use crate::AppState;
use rusqlite::Connection;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use time::OffsetDateTime;

fn cloud_enabled(state: &AppState) -> bool {
    let c = state.cfg();
    c.cloud.enabled && !c.cloud.worker_url.is_empty() && !c.cloud.device_key.is_empty()
}

fn auth_headers(state: &AppState) -> Vec<(String, String)> {
    let c = state.cfg();
    vec![
        ("X-Device-Id".into(), c.cloud.device_id.clone()),
        ("X-Device-Key".into(), c.cloud.device_key.clone()),
    ]
}

fn ymd(d: time::Date) -> String {
    format!("{:04}-{:02}-{:02}", d.year(), d.month() as u8, d.day())
}

/// Totals-only daily summary (no line items, no buyer data) for remote visibility.
pub fn daily_summary(conn: &Connection, date: &str) -> Value {
    let row = conn
        .query_row(
            r#"SELECT COUNT(*),
                      COALESCE(SUM(CASE WHEN is_storno=0 THEN total_hale ELSE 0 END),0),
                      COALESCE(SUM(CASE WHEN is_storno=0 AND payment_method='cash' THEN total_hale ELSE 0 END),0),
                      COALESCE(SUM(CASE WHEN is_storno=0 AND payment_method='card' THEN total_hale ELSE 0 END),0),
                      COALESCE(SUM(CASE WHEN is_storno=1 THEN -total_hale ELSE 0 END),0),
                      COALESCE(SUM(CASE WHEN is_storno=0 THEN dph21_hale+dph12_hale ELSE 0 END),0)
               FROM sales WHERE substr(ts,1,10)=?1"#,
            [date],
            |r| {
                Ok(json!({
                    "date": date,
                    "receipts": r.get::<_, i64>(0)?,
                    "gross_czk": r.get::<_, i64>(1)?,
                    "cash_czk": r.get::<_, i64>(2)?,
                    "card_czk": r.get::<_, i64>(3)?,
                    "storno_czk": r.get::<_, i64>(4)?,
                    "vat_czk": r.get::<_, i64>(5)?,
                }))
            },
        )
        .unwrap_or(json!({"date": date}));
    row
}

/// Consistent snapshot of the live WAL database into a temp file, then
/// client-side encryption. Returns (ciphertext, suggested object name).
pub fn encrypt_db_snapshot(state: &AppState) -> Result<(Vec<u8>, String), String> {
    if state.cfg().cloud.backup_passphrase.is_empty() {
        return Err("cloud.backup_passphrase is empty".into());
    }
    let tmp = state.cfg().backup_dir().join("snapshot_tmp.db");
    {
        let src = state.db.lock().unwrap();
        let mut dst = Connection::open(&tmp).map_err(|e| e.to_string())?;
        let backup = rusqlite::backup::Backup::new(&src, &mut dst).map_err(|e| e.to_string())?;
        backup.run_to_completion(5, std::time::Duration::from_millis(50), None).map_err(|e| e.to_string())?;
    }
    let plain = std::fs::read(&tmp).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&tmp);
    let pass = state.cfg().cloud.backup_passphrase.clone();
    let blob = crypto::encrypt(&plain, &pass);
    let today = OffsetDateTime::now_local()
        .unwrap_or_else(|_| OffsetDateTime::now_utc())
        .date();
    let name = format!("{}_{}.posbackup", state.cfg().cloud.device_id, ymd(today));
    Ok((blob, name))
}

pub async fn upload_backup(state: &Arc<AppState>) -> Result<Value, String> {
    let (blob, name) = encrypt_db_snapshot(state)?;
    let url = format!("{}/api/backup?name={}", state.cfg().cloud.worker_url.trim_end_matches('/'), name);
    let mut req = state.http_client().post(&url)
        .header("Content-Type", "application/octet-stream")
        .body(blob);
    for (k, v) in auth_headers(state) {
        req = req.header(k, v);
    }
    let resp = req.send().await.map_err(|e| e.to_string())?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!("worker {status}: {body}"));
    }
    Ok(json!({"uploaded": name, "bytes": body.len()}))
}

pub async fn fetch_latest_backup(state: &AppState) -> Result<Vec<u8>, String> {
    let url = format!("{}/api/backup/latest", state.cfg().cloud.worker_url.trim_end_matches('/'));
    let mut req = state.http_client().get(&url);
    for (k, v) in auth_headers(state) {
        req = req.header(k, v);
    }
    let resp = req.send().await.map_err(|e| e.to_string())?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("worker {status}"));
    }
    resp.bytes().await.map(|b| b.to_vec()).map_err(|e| e.to_string())
}

/// Decrypt a downloaded ciphertext blob and atomically replace the live db.
pub async fn restore_latest(state: &AppState, passphrase: &str) -> Result<String, String> {
    let blob = fetch_latest_backup(state).await?;
    let plain = crypto::decrypt(&blob, passphrase).map_err(|e| e.to_string())?;
    // sanity: must look like a SQLite db
    if plain.len() < 16 || &plain[..15] != b"SQLite format 3" {
        return Err("decrypted blob is not a SQLite database (wrong passphrase?)".into());
    }
    let db_path: PathBuf = state.cfg().db_path();
    let staging = db_path.with_extension("db.restore");
    std::fs::write(&staging, &plain).map_err(|e| e.to_string())?;
    // verify the restored db opens and migrates cleanly before swapping
    {
        let conn = Connection::open(&staging).map_err(|e| e.to_string())?;
        db::migrate(&conn).map_err(|e| e.to_string())?;
    }
    let backup_of_current = db_path.with_extension("db.pre-restore");
    if db_path.exists() {
        std::fs::copy(&db_path, &backup_of_current).map_err(|e| e.to_string())?;
    }
    std::fs::rename(&staging, &db_path).map_err(|e| e.to_string())?;
    Ok(format!("restored into {}", db_path.display()))
}

pub async fn push_sales_summary(state: &Arc<AppState>, date: &str) -> Result<(), String> {
    let summary = {
        let db = state.db.lock().unwrap();
        daily_summary(&db, date)
    };
    let url = format!("{}/api/sales/summary", state.cfg().cloud.worker_url.trim_end_matches('/'));
    let mut req = state.http_client().post(&url).json(&summary);
    for (k, v) in auth_headers(state) {
        req = req.header(k, v);
    }
    let resp = req.send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("worker {}", resp.status()));
    }
    Ok(())
}

pub async fn push_health(state: &Arc<AppState>) -> Result<(), String> {
    let (pending, retry, waiting, last_pok, cert_days, mode, version) = {
        let db = state.db.lock().unwrap();
        let q = |sql: &str| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap_or(0);
        let last_pok: Option<String> = db
            .query_row("SELECT pok_code FROM eet_outbox WHERE status='sent' ORDER BY sent_at DESC LIMIT 1", [], |r| r.get(0))
            .unwrap_or(None);
        let cert_not_after: Option<String> = db
            .query_row("SELECT cert_not_after FROM eet_config WHERE id=1", [], |r| r.get(0))
            .unwrap_or(None);
        let days = cert_not_after
            .and_then(|na| time::OffsetDateTime::parse(&na, &time::format_description::well_known::Rfc3339).ok())
            .map(|d| (d.unix_timestamp() - OffsetDateTime::now_utc().unix_timestamp()) / 86400);
        (q("SELECT COUNT(*) FROM eet_outbox WHERE status='pending'"),
         q("SELECT COUNT(*) FROM eet_outbox WHERE status='retry'"),
         q("SELECT COUNT(*) FROM eet_outbox WHERE status='waiting_for_cert'"),
         last_pok, days, state.cfg().server.mode.clone(), env!("CARGO_PKG_VERSION").to_string())
    };
    let body = json!({
        "version": version, "mode": mode,
        "outbox_pending": pending, "outbox_retry": retry, "outbox_waiting_for_cert": waiting,
        "last_pok": last_pok, "cert_days_left": cert_days,
        "ts": OffsetDateTime::now_utc().format(&time::format_description::well_known::Rfc3339).unwrap(),
    });
    let url = format!("{}/api/health", state.cfg().cloud.worker_url.trim_end_matches('/'));
    let mut req = state.http_client().post(&url).json(&body);
    for (k, v) in auth_headers(state) {
        req = req.header(k, v);
    }
    let resp = req.send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("worker {}", resp.status()));
    }
    Ok(())
}

fn record_status(state: &AppState, key: &str, value: Value) {
    let mut st = state.cloud_status.write().unwrap();
    st[key] = value;
}

/// Background loop. Never blocks checkout: every fallible step is logged.
pub async fn run_cloud_loop(state: Arc<AppState>) {
    // NOTE: do not exit when disabled — the user can enable cloud at runtime
    // via /admin; re-check cloud_enabled() on every tick.
    let mut last_health = 0i64;
    let mut last_daily = String::new();
    let mut last_update_check = 0i64;
    let mut was_enabled = false;
    // Brief 06: 30 s tick normally, relaxed to 120 s under POS_LOWSPEC=1.
    let tick_secs = if crate::ops::lowspec() { 120 } else { 30 };
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(tick_secs)).await;
        if !cloud_enabled(&state) {
            was_enabled = false;
            continue;
        }
        if !was_enabled {
            tracing::info!("cloud sidecar enabled -> {}", state.cfg().cloud.worker_url);
            was_enabled = true;
            last_health = 0; // ping immediately after enabling
            last_daily.clear();
        }
        let now = OffsetDateTime::now_utc().unix_timestamp();
        let cfg = state.cfg().clone();
        let today = ymd(OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc()).date());

        if now - last_health >= cfg.cloud.health_interval_secs as i64 {
            last_health = now;
            match push_health(&state).await {
                Ok(()) => {
                    record_status(&state, "last_health", json!({"ok": true, "at": now}));
                    crate::ops::set_status(&state, "last_health", "ok", None, "health ping OK");
                }
                Err(e) => {
                    tracing::warn!("health ping failed: {e}");
                    record_status(&state, "last_health", json!({"ok": false, "error": e}));
                    crate::ops::record(&state, "error", crate::ops::Code::CloudHealthFail.as_str(), "cloud", &format!("health ping failed: {e}"));
                    crate::ops::set_status(&state, "last_health", "error", Some(crate::ops::Code::CloudHealthFail.as_str()), &format!("health ping selhal: {e}"));
                }
            }
        }

        // once per local day: yesterday's sales summary + encrypted backup
        if last_daily != today {
            last_daily = today.clone();
            if cfg.cloud.push_sales {
                let yesterday = OffsetDateTime::now_local()
                    .unwrap_or_else(|_| OffsetDateTime::now_utc()).date() - time::Duration::days(1);
                match push_sales_summary(&state, &ymd(yesterday)).await {
                    Ok(()) => {
                        record_status(&state, "last_sales_push", json!({"ok": true, "date": ymd(yesterday)}));
                        crate::ops::set_status(&state, "last_sales_push", "ok", None, &format!("souhrn prodeje {yesterday} odeslán", yesterday = ymd(yesterday)));
                    }
                    Err(e) => {
                        tracing::warn!("sales summary push failed: {e}");
                        record_status(&state, "last_sales_push", json!({"ok": false, "error": e}));
                        crate::ops::record(&state, "error", crate::ops::Code::CloudSalesFail.as_str(), "cloud", &format!("sales summary push failed: {e}"));
                        crate::ops::set_status(&state, "last_sales_push", "error", Some(crate::ops::Code::CloudSalesFail.as_str()), &format!("souhrn prodeje selhal: {e}"));
                    }
                }
            }
            match upload_backup(&state).await {
                Ok(v) => {
                    tracing::info!("encrypted backup uploaded");
                    record_status(&state, "last_backup", json!({"ok": true, "name": v["uploaded"]}));
                    crate::ops::set_status(&state, "last_backup", "ok", None, &format!("šifrovaná záloha nahrána: {}", v["uploaded"]));
                }
                Err(e) => {
                    tracing::warn!("backup upload failed: {e}");
                    record_status(&state, "last_backup", json!({"ok": false, "error": e}));
                    crate::ops::record(&state, "error", crate::ops::Code::CloudBackupFail.as_str(), "cloud", &format!("backup upload failed: {e}"));
                    crate::ops::set_status(&state, "last_backup", "error", Some(crate::ops::Code::CloudBackupFail.as_str()), &format!("záloha selhala: {e}"));
                }
            }
        }

        if cfg.cloud.auto_update && now - last_update_check >= 6 * 3600 {
            last_update_check = now;
            match crate::updater::maybe_auto_update(&state).await {
                Ok(msg) => {
                    record_status(&state, "last_update_check", json!({"ok": true, "msg": msg}));
                    crate::ops::set_status(&state, "last_update_check", "ok", None, &msg);
                }
                Err(e) => {
                    record_status(&state, "last_update_check", json!({"ok": false, "error": e}));
                    crate::ops::record(&state, "error", crate::ops::Code::UpdateCheckFail.as_str(), "update", &format!("update check failed: {e}"));
                    crate::ops::set_status(&state, "last_update_check", "error", Some(crate::ops::Code::UpdateCheckFail.as_str()), &format!("kontrola aktualizace selhala: {e}"));
                }
            }
        }
    }
}
