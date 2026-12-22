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
                      COALESCE(SUM(total_hale), 0),
                      COALESCE(SUM(CASE WHEN payment_method='cash' THEN total_hale ELSE 0 END), 0),
                      COALESCE(SUM(CASE WHEN payment_method='card' THEN total_hale ELSE 0 END), 0),
                      COALESCE(SUM(CASE WHEN is_storno=1 THEN -total_hale ELSE 0 END), 0),
                      COALESCE(SUM(dph21_hale + dph12_hale), 0)
               FROM sales WHERE substr(ts,1,10)=?1"#,
            [date],
            |r| {
                let receipts = r.get::<_, i64>(0)?;
                let gross = r.get::<_, i64>(1)?;
                let cash = r.get::<_, i64>(2)?;
                let card = r.get::<_, i64>(3)?;
                let storno = r.get::<_, i64>(4)?;
                let vat = r.get::<_, i64>(5)?;
                let to_czk = |hale: i64| -> i64 { (hale as f64 / 100.0).round() as i64 };
                Ok(json!({
                    "date": date,
                    "receipts": receipts,
                    "gross_hale": gross, "cash_hale": cash, "card_hale": card,
                    "storno_hale": storno, "vat_hale": vat,
                    "gross_czk": to_czk(gross), "cash_czk": to_czk(cash), "card_czk": to_czk(card),
                    "storno_czk": to_czk(storno), "vat_czk": to_czk(vat),
                }))
            },
        )
        .unwrap_or(json!({"date": date}));
    row
}

fn encrypt_db_snapshot(
    db_path: &std::path::Path,
    backup_dir: &std::path::Path,
    pass: &str,
    device_id: &str,
) -> Result<(Vec<u8>, String), String> {
    std::fs::create_dir_all(backup_dir).map_err(|e| e.to_string())?;
    let tmp = backup_dir.join("snapshot_tmp.db");
    let _ = std::fs::remove_file(&tmp);
    let src = db::open(db_path).map_err(|e| e.to_string())?;
    let escaped = tmp.to_string_lossy().replace('\'', "''");
    src.execute_batch(&format!("VACUUM INTO '{escaped}'"))
        .map_err(|e| e.to_string())?;
    drop(src);
    let plain = std::fs::read(&tmp);
    let _ = std::fs::remove_file(&tmp);
    let plain = plain.map_err(|e| e.to_string())?;
    let blob = crypto::encrypt(&plain, pass);
    let timestamp = db::prague_now()
        .format(&time::macros::format_description!(
            "[year]-[month]-[day]_[hour][minute][second]"
        ))
        .unwrap_or_default();
    let name = format!("{device_id}_{timestamp}.posbackup");
    Ok((blob, name))
}

pub async fn upload_backup(state: &Arc<AppState>) -> Result<Value, String> {
    let (db_path, backup_dir, pass, device_id, worker_url) = {
        let cfg = state.cfg();
        (
            cfg.db_path(),
            cfg.backup_dir(),
            cfg.cloud.backup_passphrase.clone(),
            cfg.cloud.device_id.clone(),
            cfg.cloud.worker_url.clone(),
        )
    };
    if pass.is_empty() {
        return Err("cloud.backup_passphrase is empty".into());
    }
    let (blob, name) = tokio::task::spawn_blocking(move || {
        encrypt_db_snapshot(&db_path, &backup_dir, &pass, &device_id)
    })
    .await
    .map_err(|e| e.to_string())??;
    let blob_len = blob.len();
    let url = format!("{}/api/backup?name={}", worker_url.trim_end_matches('/'), name);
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
    Ok(json!({"uploaded": name, "bytes": blob_len}))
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

pub async fn restore_latest(state: &Arc<AppState>, passphrase: &str) -> Result<String, String> {
    let blob = fetch_latest_backup(state).await?;
    let state_c = state.clone();
    let backup_dir = state.cfg().backup_dir();
    let pass = passphrase.to_string();
    tokio::task::spawn_blocking(move || -> Result<String, String> {
        let plain = crypto::decrypt(&blob, &pass).map_err(|e| e.to_string())?;
        if plain.len() < 16 || &plain[..15] != b"SQLite format 3" {
            return Err("decrypted blob is not a SQLite database (wrong passphrase?)".into());
        }
        std::fs::create_dir_all(&backup_dir).map_err(|e| e.to_string())?;
        let staging = backup_dir.join("pos_restore_staging.db");
        let staging_wal = staging.with_extension("db-wal");
        let staging_shm = staging.with_extension("db-shm");
        let _ = std::fs::remove_file(&staging);
        let _ = std::fs::remove_file(&staging_wal);
        let _ = std::fs::remove_file(&staging_shm);
        std::fs::write(&staging, &plain).map_err(|e| e.to_string())?;
        let staging_conn = Connection::open(&staging).map_err(|e| e.to_string())?;
        let quick_check: String = staging_conn
            .query_row("PRAGMA quick_check", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        if quick_check != "ok" {
            return Err(format!("restored database quick_check failed: {quick_check}"));
        }
        db::migrate(&staging_conn).map_err(|e| e.to_string())?;
        let mut live = state_c.db.lock().unwrap();
        let pre_path = backup_dir.join(format!(
            "pos_pre_restore_{}.db",
            db::prague_now().unix_timestamp()
        ));
        let mut pre_conn = Connection::open(&pre_path).map_err(|e| e.to_string())?;
        rusqlite::backup::Backup::new(&live, &mut pre_conn)
            .map_err(|e| e.to_string())?
            .run_to_completion(500, std::time::Duration::ZERO, None)
            .map_err(|e| e.to_string())?;
        rusqlite::backup::Backup::new(&staging_conn, &mut live)
            .map_err(|e| e.to_string())?
            .run_to_completion(500, std::time::Duration::ZERO, None)
            .map_err(|e| e.to_string())?;
        drop(live);
        drop(staging_conn);
        let _ = std::fs::remove_file(&staging);
        let _ = std::fs::remove_file(&staging_wal);
        let _ = std::fs::remove_file(&staging_shm);
        Ok(format!("restored into {}", state_c.cfg().db_path().display()))
    })
    .await
    .map_err(|e| e.to_string())?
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

/// Collect the secret-free health + subsystem status + recent warn/error ops
/// events payload pushed to `cloud-helper` on every heartbeat.
pub fn build_health_payload(state: &AppState) -> Value {
    let (pending, retry, waiting, failed, last_pok, cert_days, recent_events, mode, version) = {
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
        let recent_events: Vec<Value> = db
            .prepare(
                "SELECT ts, level, code, subsystem, message FROM ops_events \
                 WHERE level IN ('warn','error') ORDER BY id DESC LIMIT 25",
            )
            .ok()
            .and_then(|mut stmt| {
                stmt.query_map([], |r| {
                    Ok(json!({
                        "ts": r.get::<_, String>(0)?,
                        "level": r.get::<_, String>(1)?,
                        "code": r.get::<_, String>(2)?,
                        "subsystem": r.get::<_, String>(3)?,
                        "message": r.get::<_, String>(4)?,
                    }))
                })
                .ok()
                .map(|rows| rows.filter_map(Result::ok).collect())
            })
            .unwrap_or_default();
        (q("SELECT COUNT(*) FROM eet_outbox WHERE status='pending'"),
         q("SELECT COUNT(*) FROM eet_outbox WHERE status='retry'"),
         q("SELECT COUNT(*) FROM eet_outbox WHERE status='waiting_for_cert'"),
         q("SELECT COUNT(*) FROM eet_outbox WHERE status='failed'"),
         last_pok, days, recent_events, state.cfg().server.mode.clone(), env!("CARGO_PKG_VERSION").to_string())
    };
    let health = crate::ops::overall_health(state);
    let statuses = crate::ops::status_snapshot(state);
    let ram_mb = crate::ops::total_ram_bytes().map(|b| b / (1024 * 1024));
    json!({
        "version": version, "mode": mode,
        "health": health,
        "lowspec": crate::ops::lowspec(),
        "ram_mb": ram_mb,
        "has_rollback": crate::updater::has_rollback(),
        "outbox_pending": pending, "outbox_retry": retry, "outbox_waiting_for_cert": waiting,
        "outbox_failed": failed,
        "last_pok": last_pok, "cert_days_left": cert_days,
        "statuses": statuses,
        "recent_events": recent_events,
        "ts": OffsetDateTime::now_utc().format(&time::format_description::well_known::Rfc3339).unwrap(),
    })
}

pub async fn push_health(state: &Arc<AppState>) -> Result<(), String> {
    let body = build_health_payload(state);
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
    let mut last_backup_date = String::new();
    let mut last_backup_attempt = 0i64;
    let mut last_sales_date = String::new();
    let mut last_sales_attempt = 0i64;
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
            last_health = 0;
            last_backup_date.clear();
            last_backup_attempt = 0;
            last_sales_date.clear();
            last_sales_attempt = 0;
        }
        let now = OffsetDateTime::now_utc().unix_timestamp();
        let cfg = state.cfg().clone();
        let today = ymd(db::prague_now().date());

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

        if cfg.cloud.push_sales && last_sales_date != today && now - last_sales_attempt >= 900 {
            last_sales_attempt = now;
            let dates: Result<Vec<String>, String> = (|| {
                let db = state.db.lock().unwrap();
                let mut stmt = db
                    .prepare("SELECT DISTINCT substr(ts,1,10) FROM sales WHERE substr(ts,1,10) < ?1 ORDER BY 1 DESC LIMIT 7")
                    .map_err(|e| e.to_string())?;
                let rows = stmt
                    .query_map([&today], |r| r.get::<_, String>(0))
                    .map_err(|e| e.to_string())?;
                rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
            })();
            let sales_result = match dates {
                Ok(dates) => {
                    let mut result = Ok(());
                    for date in &dates {
                        if let Err(e) = push_sales_summary(&state, date).await {
                            result = Err(format!("{date}: {e}"));
                            break;
                        }
                    }
                    result.map(|_| dates)
                }
                Err(e) => Err(e),
            };
            match sales_result {
                Ok(dates) => {
                    last_sales_date = today.clone();
                    let days = dates.len();
                    record_status(&state, "last_sales_push", json!({"ok": true, "dates": dates}));
                    crate::ops::set_status(&state, "last_sales_push", "ok", None, &format!("souhrny prodeje odeslány ({days} dní)"));
                }
                Err(e) => {
                    tracing::warn!("sales summary push failed: {e}");
                    record_status(&state, "last_sales_push", json!({"ok": false, "error": e}));
                    crate::ops::record(&state, "error", crate::ops::Code::CloudSalesFail.as_str(), "cloud", &format!("sales summary push failed: {e}"));
                    crate::ops::set_status(&state, "last_sales_push", "error", Some(crate::ops::Code::CloudSalesFail.as_str()), &format!("souhrn prodeje selhal: {e}"));
                }
            }
        }

        if last_backup_date != today && now - last_backup_attempt >= 900 {
            last_backup_attempt = now;
            match upload_backup(&state).await {
                Ok(v) => {
                    last_backup_date = today.clone();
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::VatRates;
    use crate::db::{SaleInput, SaleItemInput};

    fn add_sale(conn: &mut Connection, total_hale: i64, storno_of: Option<i64>) {
        let rates = VatRates::default();
        db::commit_sale(
            conn,
            &SaleInput {
                items: vec![SaleItemInput {
                    position: 1,
                    label: "Položka".into(),
                    vat_rate: rates.basic,
                    qty: 1,
                    line_hale: total_hale,
                }],
                payment_method: "cash".into(),
                buyer_ico: None,
                buyer_dic: None,
                is_storno: storno_of.is_some(),
                storno_of,
                checkout_id: None,
            },
            &rates,
        )
        .unwrap();
    }

    #[test]
    fn daily_summary_includes_stornos_and_emits_hale_and_whole_czk() {
        let mut conn = Connection::open_in_memory().unwrap();
        db::migrate(&conn).unwrap();
        add_sale(&mut conn, 121_000, None);
        add_sale(&mut conn, -21_000, Some(1));
        conn.execute(
            "UPDATE sales SET ts='2026-07-15T12:00:00+02:00'",
            [],
        )
        .unwrap();

        let summary = daily_summary(&conn, "2026-07-15");
        assert_eq!(summary["gross_hale"], 100_000);
        assert_eq!(summary["gross_czk"], 1000);
        assert_eq!(summary["storno_hale"], 21_000);
        assert_eq!(summary["storno_czk"], 210);
    }
}
