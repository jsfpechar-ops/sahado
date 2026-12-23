//! Cloud sidecar client: offsite backup (R2), health pings and totals-only
//! sales summaries (D1) against the Cloudflare Worker.
//!
//! Backups are zipped, not encrypted: the shop has no password to remember or
//! lose. Only the shop's device key can read them back.
//! All cloud work happens in this background task — checkout never awaits it.

use crate::config::Config;
use crate::db;
use crate::AppState;
use rand::RngCore;
use rusqlite::Connection;
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use time::OffsetDateTime;

/// Maximum lifetime of a previewed restore session before a fresh preview is required.
const RESTORE_SESSION_TTL_SECS: i64 = 300;

pub fn backup_mode_tag(cfg: &Config) -> &'static str {
    if cfg.is_playground() {
        "playground"
    } else {
        "production"
    }
}

/// Non-secret shop configuration + COM/USB hardware bindings embedded inside
/// each SQLite backup so a spare PC can recover shop identity and
/// peripheral bindings without storing plaintext credentials in SQLite.
pub fn build_non_secret_config_snapshot(cfg: &Config) -> Value {
    json!({
        "shop": {
            "name": cfg.shop.name,
            "address": cfg.shop.address,
            "ico": cfg.shop.ico,
            "dic": cfg.shop.dic,
            "provozovatel": cfg.shop.provozovatel,
            "provozovna_cislo": cfg.shop.provozovna_cislo,
            "sidlo": cfg.shop.sidlo,
            "zapis_rejstrik": cfg.shop.zapis_rejstrik,
        },
        "hardware": cfg.hardware,
        "vat": {
            "basic_rate": cfg.vat.basic_rate,
            "reduced_rate": cfg.vat.reduced_rate,
        },
        "eet": {
            "eic": cfg.eet.eic,
            "evidencni_jednotka": cfg.eet.evidencni_jednotka,
            "pokladni_zarizeni": cfg.eet.pokladni_zarizeni,
        },
    })
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct DbSummary {
    pub sale_count: i64,
    pub last_receipt_no: i64,
    pub last_sale_ts: Option<String>,
    pub backup_mode: Option<String>,
    pub backup_created_at: Option<String>,
    pub has_config_snapshot: bool,
}

#[derive(Debug, Clone)]
pub struct PendingRestore {
    pub token: String,
    pub mode: String,
    pub backup_name: String,
    pub sha256: String,
    pub staging_path: PathBuf,
    pub snapshot: DbSummary,
    pub created_at: OffsetDateTime,
}

#[derive(Debug)]
pub struct RestoreCommitOptions {
    pub token: String,
    pub allow_data_loss: bool,
    pub restore_config: bool,
}

#[derive(Debug)]
pub struct RestoreApplyOutcome {
    pub pre_restore_path: PathBuf,
    pub receipt_no_floor: i64,
    pub snapshot: DbSummary,
    pub config_snapshot: Option<Value>,
}

#[derive(Debug)]
pub enum RestoreError {
    /// Snapshot is older than or missing sales present in the live database.
    DataLossBlocked(String),
    /// Invalid/expired session, cross-mode snapshot, or I/O error.
    Other(String),
}

impl std::fmt::Display for RestoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RestoreError::DataLossBlocked(m) | RestoreError::Other(m) => f.write_str(m),
        }
    }
}

pub fn inspect_db(conn: &Connection) -> Result<DbSummary, String> {
    let (sale_count, last_receipt_no, last_sale_ts): (i64, i64, Option<String>) = conn
        .query_row(
            "SELECT COUNT(*), COALESCE(MAX(receipt_no), 0), MAX(ts) FROM sales",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(|e| e.to_string())?;
    let backup_mode = db::get_meta(conn, "backup_mode").ok().flatten();
    let backup_created_at = db::get_meta(conn, "backup_created_at").ok().flatten();
    let has_config_snapshot = db::get_meta(conn, "config_snapshot")
        .ok()
        .flatten()
        .is_some();
    Ok(DbSummary {
        sale_count,
        last_receipt_no,
        last_sale_ts,
        backup_mode,
        backup_created_at,
        has_config_snapshot,
    })
}

pub fn would_lose_sales(live: &DbSummary, snapshot: &DbSummary) -> bool {
    if live.last_receipt_no > snapshot.last_receipt_no {
        return true;
    }
    if live.sale_count > snapshot.sale_count {
        return true;
    }
    match (&live.last_sale_ts, &snapshot.last_sale_ts) {
        (Some(l), Some(s)) => l > s,
        (Some(_), None) => true,
        _ => false,
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn random_token_hex() -> String {
    let mut buf = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut buf);
    let mut out = String::with_capacity(32);
    for b in buf {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn check_backup_name_mode(name: &str, expected_mode: &str) -> Result<(), String> {
    if expected_mode == "production" && name.contains("_playground_") {
        return Err(
            "Záloha patří do režimu playground — nelze ji obnovit do produkční pokladny.".into(),
        );
    }
    if expected_mode == "playground" && name.contains("_production_") {
        return Err(
            "Záloha patří do produkčního režimu — nelze ji obnovit do testovacího režimu (playground)."
                .into(),
        );
    }
    Ok(())
}

fn check_snapshot_mode(snapshot_mode: Option<&str>, expected_mode: &str) -> Result<(), String> {
    if let Some(m) = snapshot_mode {
        if m != expected_mode {
            return Err(format!(
                "Nesouhlasí režim zálohy (záloha: {m}, pokladna: {expected_mode}). Obnovení bylo odmítnuto."
            ));
        }
    }
    Ok(())
}

pub(crate) fn cloud_enabled(state: &AppState) -> bool {
    let c = state.cfg();
    c.cloud.enabled && !c.cloud.worker_url.is_empty() && !c.cloud.device_key.is_empty()
}

pub(crate) fn auth_headers(state: &AppState) -> Vec<(String, String)> {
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
/// `card` includes QR payments: everything that is not cash.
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

fn pack_db_snapshot(
    db_path: &Path,
    backup_dir: &Path,
    device_id: &str,
    install_id: &str,
    mode: &str,
    config_snapshot: &Value,
) -> Result<(Vec<u8>, String), String> {
    std::fs::create_dir_all(backup_dir).map_err(|e| e.to_string())?;
    let tmp = backup_dir.join(format!("snapshot_{mode}_tmp.db"));
    let _ = std::fs::remove_file(&tmp);
    let _ = std::fs::remove_file(tmp.with_extension("db-wal"));
    let _ = std::fs::remove_file(tmp.with_extension("db-shm"));
    let src = db::open(db_path).map_err(|e| e.to_string())?;
    let escaped = tmp.to_string_lossy().replace('\'', "''");
    src.execute_batch(&format!("VACUUM INTO '{escaped}'"))
        .map_err(|e| e.to_string())?;
    drop(src);

    // Stamp mode + non-secret shop/hardware snapshot into the isolated copy
    // (never touches the live DB) and fold back to DELETE journal mode so the
    // zipped file is a single self-contained SQLite image.
    let created_at = db::now_rfc3339();
    {
        let snap = Connection::open(&tmp).map_err(|e| e.to_string())?;
        db::migrate(&snap).map_err(|e| e.to_string())?;
        db::set_meta(&snap, "backup_mode", mode).map_err(|e| e.to_string())?;
        db::set_meta(&snap, "backup_created_at", &created_at).map_err(|e| e.to_string())?;
        db::set_meta(&snap, "config_snapshot", &config_snapshot.to_string())
            .map_err(|e| e.to_string())?;
        let _ = snap.execute_batch("PRAGMA journal_mode=DELETE;");
    }

    let plain = std::fs::read(&tmp);
    let _ = std::fs::remove_file(&tmp);
    let _ = std::fs::remove_file(tmp.with_extension("db-wal"));
    let _ = std::fs::remove_file(tmp.with_extension("db-shm"));
    let plain = plain.map_err(|e| e.to_string())?;
    let packed = crate::archive::zip_bytes("pos.db", &plain)?;
    // One object per day: later uploads of the day replace it, so the cloud
    // keeps days, not the last few hours. The install id keeps a replacement PC
    // from writing over the old PC's copies.
    let day = db::prague_today_ymd();
    let name = format!("{device_id}_{mode}_{day}_{install_id}.zip");
    Ok((packed, name))
}

/// Soft warning threshold before hitting the 50 MB Cloudflare Worker upload cap.
pub const BACKUP_WARN_BYTES: usize = 40 * 1024 * 1024;
/// Hard ceiling matching `MAX_BACKUP_BYTES` in `cloud-helper/src/index.js`.
pub const BACKUP_MAX_BYTES: usize = 50 * 1024 * 1024;

/// Classify backup size against the 40 MB warning and 50 MB hard cap.
pub fn classify_backup_size(bytes: usize) -> (&'static str, Option<&'static str>, String) {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    if bytes > BACKUP_MAX_BYTES {
        (
            "error",
            Some(crate::ops::Code::CloudBackupFail.as_str()),
            format!(
                "záloha má {mb:.1} MB a překračuje limit 50 MB — cloudové nahrání zastaveno; archivujte nebo zmenšete databázi"
            ),
        )
    } else if bytes >= BACKUP_WARN_BYTES {
        (
            "warn",
            Some(crate::ops::Code::CloudBackupFail.as_str()),
            format!("záloha má {mb:.1} MB (blízko limitu 50 MB — naplánujte údržbu/archivaci DB)"),
        )
    } else {
        (
            "ok",
            None,
            format!("velikost zálohy {mb:.2} MB (limit 50 MB)"),
        )
    }
}

/// While selling, a new backup this often.
const BACKUP_EVERY_SECS: i64 = 3600;

/// Decide whether a cloud backup should run during uptime:
/// - enforces a 15-minute retry cooldown after the last attempt
/// - runs immediately if no verified cloud backup has been recorded yet
/// - runs once per local calendar day
/// - runs again after 12 hours if newer sales exist since the last cloud backup
pub fn should_upload_cloud_backup(
    now_utc: OffsetDateTime,
    today_ymd: &str,
    last_cloud_ts: Option<&str>,
    latest_sale_ts: Option<&str>,
    last_attempt_unix: i64,
) -> bool {
    let now_unix = now_utc.unix_timestamp();
    if now_unix - last_attempt_unix < 900 {
        return false;
    }
    let Some(last_ts_str) = last_cloud_ts else {
        return true;
    };
    let Ok(last_dt) = OffsetDateTime::parse(last_ts_str, &time::format_description::well_known::Rfc3339) else {
        return true;
    };
    // Compare calendar date in Prague local time.
    let last_local_date = ymd(last_dt.to_offset(db::prague_offset(last_dt)).date());
    if last_local_date != today_ymd {
        return true;
    }
    // Same day: refresh during uptime if >= an hour passed and there are newer sales.
    if (now_utc - last_dt).whole_seconds() >= BACKUP_EVERY_SECS {
        if let Some(sale_ts) = latest_sale_ts {
            if let Ok(sale_dt) =
                OffsetDateTime::parse(sale_ts, &time::format_description::well_known::Rfc3339)
            {
                return sale_dt > last_dt;
            }
        }
    }
    false
}

/// Names this register's copies in the cloud. It is part of the database, so a
/// replacement PC takes it over with the restore.
pub(crate) fn install_id(conn: &Connection) -> Result<String, String> {
    if let Some(id) = db::get_meta(conn, "install_id").ok().flatten() {
        return Ok(id);
    }
    let id = random_token_hex()[..8].to_string();
    db::set_meta(conn, "install_id", &id).map_err(|e| e.to_string())?;
    Ok(id)
}

pub async fn upload_backup(state: &Arc<AppState>) -> Result<Value, String> {
    let (db_path, backup_dir, device_id, worker_url, mode, config_snapshot) = {
        let cfg = state.cfg();
        (
            cfg.db_path(),
            cfg.backup_dir(),
            cfg.cloud.device_id.clone(),
            cfg.cloud.worker_url.clone(),
            backup_mode_tag(&cfg).to_string(),
            build_non_secret_config_snapshot(&cfg),
        )
    };
    // Never send an empty register: on a replacement PC it would become the
    // "latest backup" and hide the real one.
    let install_id = {
        let db = state.db.lock().unwrap();
        if inspect_db(&db)?.sale_count == 0 {
            return Ok(json!({"uploaded": null}));
        }
        install_id(&db)?
    };
    let mode_for_url = mode.clone();
    let (blob, name) = tokio::task::spawn_blocking(move || {
        pack_db_snapshot(
            &db_path,
            &backup_dir,
            &device_id,
            &install_id,
            &mode,
            &config_snapshot,
        )
    })
    .await
    .map_err(|e| e.to_string())??;
    let blob_len = blob.len();
    let (size_level, size_code, size_msg) = classify_backup_size(blob_len);
    crate::ops::set_status(state, "backup_size", size_level, size_code, &size_msg);
    if size_level != "ok" {
        crate::ops::record(
            state,
            size_level,
            crate::ops::Code::CloudBackupFail.as_str(),
            "cloud",
            &size_msg,
        );
        let dedup_key = format!("backup_size_{}_{}", db::prague_today_ymd(), size_level);
        let subj = if size_level == "error" {
            "CHYBA: Záloha pokladny překročila limit 50 MB"
        } else {
            "POZOR: Záloha pokladny se blíží limitu 50 MB"
        };
        crate::mailer::send_owner_alert_once(state, &dedup_key, subj, &size_msg).await;
    }
    if blob_len > BACKUP_MAX_BYTES {
        return Err(size_msg);
    }
    let url = format!(
        "{}/api/backup?name={}&mode={}",
        worker_url.trim_end_matches('/'),
        name,
        mode_for_url
    );
    let mut req = state
        .http_client()
        .post(&url)
        .header("Content-Type", "application/octet-stream")
        .timeout(crate::BIG_TRANSFER_TIMEOUT)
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
    // Persist verified cloud backup timestamp for restore-point age monitoring.
    {
        let db = state.db.lock().unwrap();
        let now_ts = OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_default();
        let _ = db::set_meta(&db, "last_cloud_backup_ts", &now_ts);
        let _ = db::set_meta(&db, "last_cloud_backup_name", &name);
    }
    Ok(json!({"uploaded": name, "bytes": blob_len, "mode": mode_for_url}))
}

/// Yearly archives live beside the backups and are never pruned. Sends the ones
/// the cloud lacks and brings back the ones this PC lacks (a replaced computer).
pub async fn sync_archives(state: &Arc<AppState>) -> Result<(usize, usize), String> {
    let (worker_url, mode, dir) = {
        let cfg = state.cfg();
        (
            cfg.cloud.worker_url.trim_end_matches('/').to_string(),
            backup_mode_tag(&cfg).to_string(),
            cfg.backup_dir().join("archive"),
        )
    };
    let send = |mut req: reqwest::RequestBuilder| {
        for (k, v) in auth_headers(state) {
            req = req.header(k, v);
        }
        async move {
            let resp = req.timeout(crate::BIG_TRANSFER_TIMEOUT).send().await.map_err(|e| e.to_string())?;
            if !resp.status().is_success() {
                return Err(format!("worker {}", resp.status()));
            }
            resp.bytes().await.map(|b| b.to_vec()).map_err(|e| e.to_string())
        }
    };
    let client = state.http_client();
    let list: Value = serde_json::from_slice(&send(client.get(format!("{worker_url}/api/archives"))).await?)
        .map_err(|e| e.to_string())?;
    let prefix = format!("archive_{mode}_");
    let remote: Vec<String> = list["archives"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str())
        // Only plain archive names: this becomes a file name on the PC.
        .filter(|n| n.starts_with(&prefix) && n.ends_with(".db.zip") && !n.contains(['/', '\\']))
        .map(String::from)
        .collect();
    let local = crate::archive::archive_files(&dir, &mode);
    let (mut sent, mut fetched) = (0, 0);
    for name in local.iter().filter(|n| !remote.contains(n)) {
        let blob = std::fs::read(dir.join(name)).map_err(|e| e.to_string())?;
        send(client.post(format!("{worker_url}/api/archive?name={name}")).body(blob)).await?;
        sent += 1;
    }
    for name in remote.iter().filter(|n| !local.contains(n)) {
        let data = send(client.get(format!("{worker_url}/api/archive?name={name}"))).await?;
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        std::fs::write(dir.join(name), data).map_err(|e| e.to_string())?;
        fetched += 1;
    }
    Ok((sent, fetched))
}

pub async fn fetch_latest_backup(
    state: &AppState,
) -> Result<(Vec<u8>, Option<String>), String> {
    let (worker_url, mode) = {
        let cfg = state.cfg();
        (
            cfg.cloud.worker_url.trim_end_matches('/').to_string(),
            backup_mode_tag(&cfg),
        )
    };
    let url = format!("{worker_url}/api/backup/latest?mode={mode}");
    let mut req = state
        .http_client()
        .get(&url)
        .timeout(crate::BIG_TRANSFER_TIMEOUT);
    for (k, v) in auth_headers(state) {
        req = req.header(k, v);
    }
    let resp = req.send().await.map_err(|e| e.to_string())?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("worker {status}"));
    }
    let backup_name = resp
        .headers()
        .get("X-Backup-Name")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let bytes = resp
        .bytes()
        .await
        .map(|b| b.to_vec())
        .map_err(|e| e.to_string())?;
    Ok((bytes, backup_name))
}

fn cleanup_staging_files(staging: &Path) {
    let _ = std::fs::remove_file(staging);
    let _ = std::fs::remove_file(staging.with_extension("db-wal"));
    let _ = std::fs::remove_file(staging.with_extension("db-shm"));
}

/// Step 1 of explicit maintenance restore: download the latest
/// mode-scoped snapshot into a staging file, inspect its contents vs. the live
/// database, and return a short-lived `restore_token` for step 2.
pub async fn preview_latest_restore(
    state: &Arc<AppState>,
) -> Result<Value, String> {
    let (blob, header_name) = fetch_latest_backup(state).await?;
    let (backup_dir, expected_mode) = {
        let cfg = state.cfg();
        (cfg.backup_dir(), backup_mode_tag(&cfg).to_string())
    };
    let backup_name = header_name.unwrap_or_else(|| format!("latest_{expected_mode}.zip"));
    check_backup_name_mode(&backup_name, &expected_mode)?;

    let copies = sales_since_backup(state, &blob, &backup_dir).await?;
    let state_c = state.clone();
    tokio::task::spawn_blocking(move || -> Result<Value, String> {
        stage_restore(&state_c, blob, backup_name, expected_mode, backup_dir, &copies)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The sale copies to add to an internet backup: everything the same register
/// sent since a day before the backup was made (clocks differ).
async fn sales_since_backup(
    state: &AppState,
    blob: &[u8],
    backup_dir: &Path,
) -> Result<Vec<Value>, String> {
    let plain = if blob.starts_with(b"PK") { crate::archive::unzip_bytes(blob)? } else { blob.to_vec() };
    std::fs::create_dir_all(backup_dir).map_err(|e| e.to_string())?;
    let peek = backup_dir.join(format!("pos_restore_staging_{}.db", random_token_hex()));
    std::fs::write(&peek, plain).map_err(|e| e.to_string())?;
    let read = Connection::open(&peek).map_err(|e| e.to_string()).map(|conn| {
        let meta = |key| db::get_meta(&conn, key).ok().flatten();
        (meta("install_id"), meta("backup_created_at"))
    });
    cleanup_staging_files(&peek);
    let (Some(install), Some(created)) = read? else {
        return Ok(Vec::new());
    };
    let made = OffsetDateTime::parse(&created, &time::format_description::well_known::Rfc3339)
        .map_err(|e| e.to_string())?;
    let since = (made - time::Duration::days(1))
        .to_offset(time::UtcOffset::UTC)
        .format(&time::format_description::well_known::Rfc3339)
        .map_err(|e| e.to_string())?;
    crate::salelog::fetch(state, &install, &since).await
}

/// Backups on this PC that the register can go back to, newest first: the daily
/// copies of the current mode and the copies taken just before a restore.
pub fn local_backups(backup_dir: &Path, mode: &str) -> Vec<Value> {
    let daily = format!("pos_{mode}_");
    let undo = format!("pos_pre_restore_{mode}_");
    let mut found: Vec<(i64, Value)> = Vec::new();
    for entry in std::fs::read_dir(backup_dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let kind = if name.starts_with(&daily) && name.ends_with(".db.zip") {
            "daily"
        } else if name.starts_with(&undo) && name.ends_with(".db") {
            "undo"
        } else {
            continue;
        };
        let Ok(saved) = entry.metadata().and_then(|m| m.modified()) else {
            continue;
        };
        let unix = saved
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        found.push((unix, json!({"name": name, "kind": kind, "saved_unix": unix})));
    }
    found.sort_by_key(|(unix, _)| std::cmp::Reverse(*unix));
    found.into_iter().map(|(_, v)| v).collect()
}

/// Same first step as the internet restore, from a backup file on this PC.
/// Works without internet.
pub async fn preview_local_restore(state: &Arc<AppState>, name: &str) -> Result<Value, String> {
    let (backup_dir, mode) = {
        let cfg = state.cfg();
        (cfg.backup_dir(), backup_mode_tag(&cfg).to_string())
    };
    // Only a name from the list: it becomes a file name.
    if !local_backups(&backup_dir, &mode).iter().any(|b| b["name"] == name) {
        return Err("Tahle záloha v počítači není.".into());
    }
    let name = name.to_string();
    let state_c = state.clone();
    tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let bytes = std::fs::read(backup_dir.join(&name)).map_err(|e| e.to_string())?;
        stage_restore(&state_c, bytes, name, mode, backup_dir, &[])
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Unpack a backup into a staging file, check it, compare it with the live
/// database and remember it for the confirming second step.
fn stage_restore(
    state: &AppState,
    mut plain: Vec<u8>,
    backup_name: String,
    mode: String,
    backup_dir: PathBuf,
    copies: &[Value],
) -> Result<Value, String> {
    // Backups made before 0.5 are not zipped.
    if plain.starts_with(b"PK") {
        plain = crate::archive::unzip_bytes(&plain)?;
    }
    if plain.len() < 16 || &plain[..15] != b"SQLite format 3" {
        return Err("Soubor zálohy není databáze pokladny.".into());
    }
    std::fs::create_dir_all(&backup_dir).map_err(|e| e.to_string())?;
    let token = random_token_hex();
    let staging = backup_dir.join(format!("pos_restore_staging_{token}.db"));
    cleanup_staging_files(&staging);
    std::fs::write(&staging, &plain).map_err(|e| e.to_string())?;
    let sha256 = sha256_hex(&plain);

    let inspect_res = (|| -> Result<DbSummary, String> {
        let staging_conn = Connection::open(&staging).map_err(|e| e.to_string())?;
        let quick_check: String = staging_conn
            .query_row("PRAGMA quick_check", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        if quick_check != "ok" {
            return Err(format!(
                "Kontrola integrity zálohy (PRAGMA quick_check) selhala: {quick_check}"
            ));
        }
        db::migrate(&staging_conn).map_err(|e| e.to_string())?;
        crate::salelog::apply(&staging_conn, copies)?;
        let summary = inspect_db(&staging_conn)?;
        check_snapshot_mode(summary.backup_mode.as_deref(), &mode)?;
        Ok(summary)
    })();
    let snapshot = match inspect_res {
        Ok(s) => s,
        Err(e) => {
            cleanup_staging_files(&staging);
            return Err(e);
        }
    };

    // Re-hash after migrate (migrate may have upgraded an older schema in staging).
    let final_sha = std::fs::read(&staging)
        .map(|b| sha256_hex(&b))
        .unwrap_or(sha256);

    let live = {
        let db_guard = state.db.lock().unwrap();
        inspect_db(&db_guard)?
    };
    let lose_sales = would_lose_sales(&live, &snapshot);

    // Replace any previous staged restore session and clean up its temp file.
    {
        let mut slot = state.pending_restore.lock().unwrap();
        if let Some(prev) = slot.take() {
            cleanup_staging_files(&prev.staging_path);
        }
        *slot = Some(PendingRestore {
            token: token.clone(),
            mode: mode.clone(),
            backup_name: backup_name.clone(),
            sha256: final_sha,
            staging_path: staging,
            snapshot: snapshot.clone(),
            created_at: OffsetDateTime::now_utc(),
        });
    }

    Ok(json!({
        "ok": true,
        "restore_token": token,
        "expires_in_secs": RESTORE_SESSION_TTL_SECS,
        "mode": mode,
        "backup_name": backup_name,
        "snapshot": snapshot,
        "live": live,
        "would_lose_sales": lose_sales,
        "has_config_snapshot": snapshot.has_config_snapshot,
    }))
}

/// Core restore transition on an already-locked live SQLite connection.
/// Verifies staging file integrity & mode, refuses overwriting newer live sales
/// unless `allow_data_loss` is explicitly true, saves a pre-restore copy, and
/// sets `app_meta.receipt_no_floor` so receipt numbers never regress.
pub fn apply_staged_restore(
    live: &mut Connection,
    staging_path: &Path,
    backup_dir: &Path,
    expected_mode: &str,
    expected_sha256: &str,
    allow_data_loss: bool,
) -> Result<RestoreApplyOutcome, RestoreError> {
    let staging_bytes = std::fs::read(staging_path)
        .map_err(|e| RestoreError::Other(format!("připravený soubor zálohy chybí: {e}")))?;
    if sha256_hex(&staging_bytes) != expected_sha256 {
        return Err(RestoreError::Other(
            "kontrolní součet připravené zálohy nesouhlasí — načtěte náhled znovu".into(),
        ));
    }

    let staging_conn =
        Connection::open(staging_path).map_err(|e| RestoreError::Other(e.to_string()))?;
    let quick_check: String = staging_conn
        .query_row("PRAGMA quick_check", [], |r| r.get(0))
        .map_err(|e| RestoreError::Other(e.to_string()))?;
    if quick_check != "ok" {
        return Err(RestoreError::Other(format!(
            "kontrola integrity zálohy selhala: {quick_check}"
        )));
    }
    db::migrate(&staging_conn).map_err(|e| RestoreError::Other(e.to_string()))?;
    let snapshot = inspect_db(&staging_conn).map_err(RestoreError::Other)?;
    check_snapshot_mode(snapshot.backup_mode.as_deref(), expected_mode)
        .map_err(RestoreError::Other)?;

    let live_summary = inspect_db(live).map_err(RestoreError::Other)?;
    if would_lose_sales(&live_summary, &snapshot) && !allow_data_loss {
        return Err(RestoreError::DataLossBlocked(format!(
            "Záloha je starší než živá databáze (záloha: {} účtenek / poslední č. {}; živá DB: {} účtenek / poslední č. {}). Pro přepsání novějších prodejů je nutné výslovně potvrdit allow_data_loss.",
            snapshot.sale_count,
            snapshot.last_receipt_no,
            live_summary.sale_count,
            live_summary.last_receipt_no
        )));
    }

    let existing_floor: i64 = db::get_meta(live, "receipt_no_floor")
        .ok()
        .flatten()
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0);
    let snapshot_floor: i64 = db::get_meta(&staging_conn, "receipt_no_floor")
        .ok()
        .flatten()
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0);
    let receipt_no_floor = live_summary
        .last_receipt_no
        .max(snapshot.last_receipt_no)
        .max(existing_floor)
        .max(snapshot_floor);

    let config_snapshot: Option<Value> = db::get_meta(&staging_conn, "config_snapshot")
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str(&s).ok());

    std::fs::create_dir_all(backup_dir).map_err(|e| RestoreError::Other(e.to_string()))?;
    let pre_path = backup_dir.join(format!(
        "pos_pre_restore_{expected_mode}_{}.db",
        db::prague_now().unix_timestamp()
    ));
    let mut pre_conn =
        Connection::open(&pre_path).map_err(|e| RestoreError::Other(e.to_string()))?;
    rusqlite::backup::Backup::new(live, &mut pre_conn)
        .map_err(|e| RestoreError::Other(e.to_string()))?
        .run_to_completion(500, std::time::Duration::ZERO, None)
        .map_err(|e| RestoreError::Other(e.to_string()))?;
    drop(pre_conn);

    rusqlite::backup::Backup::new(&staging_conn, live)
        .map_err(|e| RestoreError::Other(e.to_string()))?
        .run_to_completion(500, std::time::Duration::ZERO, None)
        .map_err(|e| RestoreError::Other(e.to_string()))?;

    // Preserve monotonic receipt numbering even after restoring an older snapshot.
    if receipt_no_floor > 0 {
        db::set_meta(live, "receipt_no_floor", &receipt_no_floor.to_string())
            .map_err(|e| RestoreError::Other(e.to_string()))?;
    }

    Ok(RestoreApplyOutcome {
        pre_restore_path: pre_path,
        receipt_no_floor,
        snapshot,
        config_snapshot,
    })
}

/// Step 2 of explicit maintenance restore: commit the previously previewed
/// snapshot, optionally restoring non-secret shop & hardware device bindings.
pub async fn commit_staged_restore(
    state: &Arc<AppState>,
    opts: RestoreCommitOptions,
) -> Result<Value, RestoreError> {
    let expected_mode = backup_mode_tag(&state.cfg()).to_string();
    let pending = {
        let mut slot = state.pending_restore.lock().unwrap();
        let Some(p) = slot.as_ref() else {
            return Err(RestoreError::Other(
                "Nejprve načtěte náhled zálohy (/api/admin/restore-preview).".into(),
            ));
        };
        if p.token != opts.token {
            return Err(RestoreError::Other(
                "Neplatný token obnovení — načtěte náhled zálohy znovu.".into(),
            ));
        }
        let age = (OffsetDateTime::now_utc() - p.created_at).whole_seconds();
        if age > RESTORE_SESSION_TTL_SECS {
            let expired = slot.take().unwrap();
            cleanup_staging_files(&expired.staging_path);
            return Err(RestoreError::Other(
                "Náhled zálohy vypršel (5 min) — načtěte náhled znovu.".into(),
            ));
        }
        if p.mode != expected_mode {
            return Err(RestoreError::Other(format!(
                "Režim pokladny se změnil ({} -> {}) — načtěte náhled znovu.",
                p.mode, expected_mode
            )));
        }
        // Keep the session in place if DataLossBlocked happens so the operator
        // can tick allow_data_loss without re-downloading; we'll clear it on success.
        p.clone()
    };

    let state_c = state.clone();
    let backup_dir = state.cfg().backup_dir();
    let allow_data_loss = opts.allow_data_loss;
    let mode_c = expected_mode.clone();
    let staging_path = pending.staging_path.clone();
    let expected_sha = pending.sha256.clone();

    let outcome = tokio::task::spawn_blocking(move || -> Result<RestoreApplyOutcome, RestoreError> {
        let mut live = state_c.db.lock().unwrap();
        apply_staged_restore(
            &mut live,
            &staging_path,
            &backup_dir,
            &mode_c,
            &expected_sha,
            allow_data_loss,
        )
    })
    .await
    .map_err(|e| RestoreError::Other(e.to_string()))??;

    // Clear staged session & delete temp files after commit succeeds.
    {
        let mut slot = state.pending_restore.lock().unwrap();
        if slot.as_ref().map(|p| p.token == opts.token).unwrap_or(false) {
            slot.take();
        }
    }
    cleanup_staging_files(&pending.staging_path);

    let mut config_restored = false;
    if opts.restore_config {
        if let Some(ref snap_cfg) = outcome.config_snapshot {
            let mut patch = serde_json::Map::new();
            for key in ["shop", "hardware", "vat", "eet"] {
                if let Some(v) = snap_cfg.get(key) {
                    patch.insert(key.to_string(), v.clone());
                }
            }
            if !patch.is_empty() {
                let save_res = {
                    let mut cfg = state.config.write().unwrap();
                    cfg.save_overrides(&Value::Object(patch))
                };
                if save_res.is_ok() {
                    let (hw, mock) = {
                        let cfg = state.cfg();
                        (cfg.hardware.clone(), cfg.server.mock_hardware)
                    };
                    state.hardware.reload_config(&hw);
                    state.scanner.reconfigure(&hw, !mock);
                    config_restored = true;
                }
            }
        }
    }

    let msg = format!(
        "Obnoveno ze zálohy {} (účtenek: {}, další účtenka bude od č. {}, bezpečnostní kopie: {}).{}",
        pending.backup_name,
        outcome.snapshot.sale_count,
        outcome.receipt_no_floor + 1,
        outcome
            .pre_restore_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("pos_pre_restore.db"),
        if config_restored {
            " Nastavení obchodu a COM/USB vazby byly obnoveny (hesla a EET certifikát je nutné doplnit zvlášť)."
        } else {
            ""
        }
    );
    crate::ops::record(state, "info", "CLOUD_RESTORE_OK", "cloud", &msg);

    Ok(json!({
        "ok": true,
        "msg": msg,
        "backup_name": pending.backup_name,
        "pre_restore_backup": outcome.pre_restore_path.display().to_string(),
        "receipt_no_floor": outcome.receipt_no_floor,
        "config_restored": config_restored,
    }))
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
    let mut last_backup_attempt = 0i64;
    let mut last_archive_sync = String::new();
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

        if last_archive_sync != today {
            last_archive_sync = today.clone();
            match sync_archives(&state).await {
                Ok((sent, fetched)) => crate::ops::set_status(&state, "cloud_archive", "ok", None, &format!("archivy na internetu v pořádku (odesláno {sent}, staženo {fetched})")),
                Err(e) => {
                    tracing::warn!("archive sync failed: {e}");
                    // A helper that is not yet redeployed answers 404.
                    crate::ops::set_status(&state, "cloud_archive", "warn", None, &format!("archiv se nepodařilo poslat na internet: {e}"));
                }
            }
        }

        let (last_cloud_ts, latest_sale_ts) = {
            let db = state.db.lock().unwrap();
            let lct = db::get_meta(&db, "last_cloud_backup_ts").ok().flatten();
            let lst: Option<String> = db
                .query_row("SELECT MAX(ts) FROM sales", [], |r| r.get(0))
                .ok()
                .flatten();
            (lct, lst)
        };
        if should_upload_cloud_backup(
            OffsetDateTime::now_utc(),
            &today,
            last_cloud_ts.as_deref(),
            latest_sale_ts.as_deref(),
            last_backup_attempt,
        ) {
            last_backup_attempt = now;
            match upload_backup(&state).await {
                Ok(v) => {
                    tracing::info!("backup uploaded");
                    record_status(&state, "last_backup", json!({"ok": true, "name": v["uploaded"]}));
                    crate::ops::set_status(&state, "last_backup", "ok", None, &format!("záloha nahrána: {}", v["uploaded"]));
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
                    orig_item_id: None,
                }],
                payment_method: "cash".into(),
                buyer_ico: None,
                buyer_dic: None,
                buyer_name: None,
                buyer_address: None,
                storno_reason: None,
                refund_account: None,
                cash_given_hale: None,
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

    #[test]
    fn backup_snapshot_embeds_mode_and_non_secret_config_only() {
        let dir = std::env::temp_dir().join(format!("pos_cloud_snap_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let db_path = dir.join("pos.db");
        let mut live = db::open(&db_path).unwrap();
        db::migrate(&live).unwrap();
        add_sale(&mut live, 25_000, None);
        drop(live);

        let mut cfg = Config::load().unwrap();
        cfg.shop.name = "Obchod U Parku".into();
        cfg.hardware.pole_usb_location = Some("PCIROOT(0)#USB(3)".into());
        cfg.eet.cert_password = "SUPER_SECRET_CERT_PW".into();
        cfg.cloud.device_key = "SUPER_SECRET_DEV_KEY".into();
        cfg.mail.smtp_password = "SUPER_SECRET_SMTP_PW".into();

        let cfg_snap = build_non_secret_config_snapshot(&cfg);
        let cfg_snap_str = cfg_snap.to_string();
        assert!(cfg_snap_str.contains("Obchod U Parku"));
        assert!(cfg_snap_str.contains("PCIROOT(0)#USB(3)"));
        assert!(!cfg_snap_str.contains("SUPER_SECRET_CERT_PW"));
        assert!(!cfg_snap_str.contains("SUPER_SECRET_DEV_KEY"));
        assert!(!cfg_snap_str.contains("SUPER_SECRET_SMTP_PW"));

        let (packed, name) = pack_db_snapshot(
            &db_path,
            &dir.join("bkp"),
            "pokladna-01",
            "abc123",
            "production",
            &cfg_snap,
        )
        .unwrap();
        assert!(name.starts_with("pokladna-01_production_"));
        assert!(name.ends_with("_abc123.zip"));

        let plain = crate::archive::unzip_bytes(&packed).unwrap();
        let staged = dir.join("staged.db");
        std::fs::write(&staged, &plain).unwrap();
        let conn = Connection::open(&staged).unwrap();
        let summary = inspect_db(&conn).unwrap();
        assert_eq!(summary.sale_count, 1);
        assert_eq!(summary.last_receipt_no, 1);
        assert_eq!(summary.backup_mode.as_deref(), Some("production"));
        assert!(summary.has_config_snapshot);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_blocks_newer_sales_cross_mode_and_preserves_receipt_floor() {
        let dir = std::env::temp_dir().join(format!("pos_cloud_restore_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Build an older production snapshot with 1 sale (receipt #1).
        let snap_path = dir.join("snap.db");
        {
            let mut snap = db::open(&snap_path).unwrap();
            db::migrate(&snap).unwrap();
            add_sale(&mut snap, 10_000, None);
            db::set_meta(&snap, "backup_mode", "production").unwrap();
            let _ = snap.execute_batch("PRAGMA journal_mode=DELETE;");
        }
        let snap_sha = sha256_hex(&std::fs::read(&snap_path).unwrap());

        // Live production DB has 3 sales (receipts #1..#3).
        let live_path = dir.join("live.db");
        let mut live = db::open(&live_path).unwrap();
        db::migrate(&live).unwrap();
        add_sale(&mut live, 10_000, None);
        add_sale(&mut live, 20_000, None);
        add_sale(&mut live, 30_000, None);

        // 1. Cross-mode restore (production snapshot into playground) is refused.
        let err_mode = apply_staged_restore(
            &mut live,
            &snap_path,
            &dir.join("bkp"),
            "playground",
            &snap_sha,
            true,
        )
        .unwrap_err();
        assert!(matches!(err_mode, RestoreError::Other(_)));

        // 2. Overwriting newer sales is refused without explicit allow_data_loss.
        let err_loss = apply_staged_restore(
            &mut live,
            &snap_path,
            &dir.join("bkp"),
            "production",
            &snap_sha,
            false,
        )
        .unwrap_err();
        assert!(matches!(err_loss, RestoreError::DataLossBlocked(_)));

        // 3. Explicit allow_data_loss succeeds, keeps pre-restore copy, and sets
        // receipt_no_floor = 3 so the next sale gets receipt #4 (no collision with #2/#3).
        let outcome = apply_staged_restore(
            &mut live,
            &snap_path,
            &dir.join("bkp"),
            "production",
            &snap_sha,
            true,
        )
        .unwrap();
        assert!(outcome.pre_restore_path.exists());
        assert_eq!(outcome.receipt_no_floor, 3);
        let after = inspect_db(&live).unwrap();
        assert_eq!(after.sale_count, 1);

        let rates = VatRates::default();
        let next_sale = db::commit_sale(
            &mut live,
            &SaleInput {
                items: vec![SaleItemInput {
                    position: 1,
                    label: "Po obnově".into(),
                    vat_rate: rates.basic,
                    qty: 1,
                    line_hale: 5_000,
                    orig_item_id: None,
                }],
                payment_method: "cash".into(),
                buyer_ico: None,
                buyer_dic: None,
                buyer_name: None,
                buyer_address: None,
                storno_reason: None,
                refund_account: None,
                cash_given_hale: None,
                is_storno: false,
                storno_of: None,
                checkout_id: None,
            },
            &rates,
        )
        .unwrap();
        assert_eq!(next_sale.receipt_no, 4);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn backup_size_classifier_warns_at_40mb_and_blocks_over_50mb() {
        let (lvl_ok, code_ok, _) = classify_backup_size(5 * 1024 * 1024);
        assert_eq!((lvl_ok, code_ok), ("ok", None));

        let (lvl_warn, code_warn, msg_warn) = classify_backup_size(BACKUP_WARN_BYTES);
        assert_eq!(lvl_warn, "warn");
        assert_eq!(code_warn, Some("CLOUD_BACKUP_FAIL"));
        assert!(msg_warn.contains("50 MB"));

        let (lvl_err, code_err, msg_err) = classify_backup_size(BACKUP_MAX_BYTES + 1);
        assert_eq!(lvl_err, "error");
        assert_eq!(code_err, Some("CLOUD_BACKUP_FAIL"));
        assert!(msg_err.contains("překračuje limit 50 MB"));
    }

    #[test]
    fn cloud_backup_schedule_runs_daily_and_hourly_while_selling() {
        use time::format_description::well_known::Rfc3339;
        let now = OffsetDateTime::parse("2026-07-15T20:00:00Z", &Rfc3339).unwrap();
        let old_attempt = now.unix_timestamp() - 1000;

        // Missing backup -> due immediately.
        assert!(should_upload_cloud_backup(now, "2026-07-15", None, None, old_attempt));
        // Retry cooldown (< 900s) blocks immediate retry.
        assert!(!should_upload_cloud_backup(
            now,
            "2026-07-15",
            None,
            None,
            now.unix_timestamp() - 300
        ));
        // Previous day's backup -> due today.
        assert!(should_upload_cloud_backup(
            now,
            "2026-07-15",
            Some("2026-07-14T18:00:00Z"),
            None,
            old_attempt
        ));
        // Same day, under an hour ago -> not due yet.
        assert!(!should_upload_cloud_backup(
            now,
            "2026-07-15",
            Some("2026-07-15T19:30:00Z"),
            Some("2026-07-15T21:45:00+02:00"),
            old_attempt
        ));
        // Same day, 13 hours ago, no newer sales -> not due.
        assert!(!should_upload_cloud_backup(
            now,
            "2026-07-15",
            Some("2026-07-15T07:00:00Z"),
            Some("2026-07-15T08:00:00+02:00"), // 06:00Z < 07:00Z
            old_attempt
        ));
        // Same day, 13 hours ago, WITH a newer sale -> due during uptime!
        assert!(should_upload_cloud_backup(
            now,
            "2026-07-15",
            Some("2026-07-15T07:00:00Z"),
            Some("2026-07-15T19:00:00+02:00"), // 17:00Z > 07:00Z
            old_attempt
        ));
    }
}
