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
use std::io::{Read, Seek, SeekFrom, Write};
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

/// Text for the operator. Raw Worker statuses, URLs and transport errors are replaced
/// by a plain Czech instruction; the caller keeps the raw text in the ops log.
pub fn operator_message(raw: &str, failed: &str) -> String {
    if is_technical(raw) {
        format!("{failed} Podrobnosti jsou pro technika v záznamu událostí.")
    } else {
        raw.to_string()
    }
}

fn is_technical(raw: &str) -> bool {
    ["worker ", "://", "os error", "error sending", "timed out", "response body", "HTTP", "dns", "connect", "reqwest"]
        .iter()
        .any(|marker| raw.contains(marker))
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

fn random_token_hex() -> String {
    let mut buf = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut buf);
    let mut out = String::with_capacity(32);
    for b in buf {
        out.push_str(&format!("{b:02x}"));
    }
    out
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
    let Ok(c) = state.read_cfg() else {
        return false;
    };
    c.cloud.enabled && !c.cloud.worker_url.is_empty() && !c.cloud.device_key.is_empty()
}

pub(crate) fn auth_headers(state: &AppState) -> Vec<(String, String)> {
    let Ok(c) = state.read_cfg() else {
        return Vec::new();
    };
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

/// A restore point ready to upload. `captured_at` is taken before the copy is read, so every
/// sale committed before it is in the copy; `last_receipt_no` is the newest sale in the copy.
struct PackedSnapshot {
    zip: PathBuf,
    name: String,
    captured_at: String,
    last_receipt_no: i64,
}

fn pack_db_snapshot(
    db_path: &Path,
    job_dir: &Path,
    device_id: &str,
    install_id: &str,
    mode: &str,
    config_snapshot: &Value,
) -> Result<PackedSnapshot, String> {
    let tmp = job_dir.join(format!("snapshot_{mode}.db"));
    let captured_at = db::now_rfc3339();
    let src = db::open(db_path).map_err(|e| e.to_string())?;
    let escaped = tmp.to_string_lossy().replace('\'', "''");
    src.execute_batch(&format!("VACUUM INTO '{escaped}'"))
        .map_err(|e| e.to_string())?;
    drop(src);

    // Stamp mode + non-secret shop/hardware snapshot into the isolated copy
    // (never touches the live DB) and fold back to DELETE journal mode so the
    // zipped file is a single self-contained SQLite image.
    let last_receipt_no = {
        let snap = Connection::open(&tmp).map_err(|e| e.to_string())?;
        db::migrate(&snap).map_err(|e| e.to_string())?;
        db::set_meta(&snap, "backup_mode", mode).map_err(|e| e.to_string())?;
        db::set_meta(&snap, "backup_created_at", &captured_at).map_err(|e| e.to_string())?;
        db::set_meta(&snap, "config_snapshot", &config_snapshot.to_string())
            .map_err(|e| e.to_string())?;
        let last_receipt_no = inspect_db(&snap)?.last_receipt_no;
        let _ = snap.execute_batch("PRAGMA journal_mode=DELETE;");
        last_receipt_no
    };

    let zipped = job_dir.join("restore_point.zip");
    let zipping = crate::archive::zip_file("pos.db", &tmp, &zipped);
    let _ = std::fs::remove_file(&tmp);
    zipping?;
    // One restore point per day: later uploads of the day replace it, so the cloud
    // keeps days, not the last few hours. The install id keeps a replacement PC
    // from writing over the old PC's copies.
    let day = db::prague_today_ymd();
    Ok(PackedSnapshot {
        zip: zipped,
        name: format!("{device_id}_{mode}_{day}_{install_id}.zip"),
        captured_at,
        last_receipt_no,
    })
}

/// Size of one uploaded part. Each part is its own request, so it stays well under
/// the Worker's 50 MB request limit while one restore point can span many parts.
pub const BACKUP_PART_BYTES: usize = 16 * 1024 * 1024;
/// Most parts one restore point may have. Matches MAX_PARTS in cloud-helper/src/index.js.
pub const BACKUP_MAX_PARTS: usize = 256;
/// Largest restore point that can be uploaded at all.
pub const BACKUP_MAX_BYTES: usize = BACKUP_PART_BYTES * BACKUP_MAX_PARTS;
/// From here on the technician is told the database is large and needs yearly archiving.
pub const BACKUP_WARN_BYTES: usize = 256 * 1024 * 1024;
/// Largest single-object upload that a Worker from before chunked backups accepts.
const LEGACY_SINGLE_OBJECT_MAX: usize = 50 * 1024 * 1024;

/// Classifies the restore point's size for the technician. A large database is a
/// warning only; a restore point that cannot be uploaded at all is an error.
pub fn classify_backup_size(bytes: usize) -> (&'static str, Option<&'static str>, String) {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    if bytes > BACKUP_MAX_BYTES {
        (
            "error",
            Some(crate::ops::Code::CloudBackupFail.as_str()),
            format!(
                "záloha má {mb:.1} MB a je větší než nejvyšší nahratelný objem {} MB — cloudové nahrání zastaveno; archivujte staré roky",
                BACKUP_MAX_BYTES / (1024 * 1024)
            ),
        )
    } else if bytes >= BACKUP_WARN_BYTES {
        (
            "warn",
            Some(crate::ops::Code::CloudBackupFail.as_str()),
            format!("záloha má {mb:.1} MB (databáze roste — naplánujte roční archivaci)"),
        )
    } else {
        (
            "ok",
            None,
            format!("velikost zálohy {mb:.1} MB (nahrává se po částech po {} MB)", BACKUP_PART_BYTES / (1024 * 1024)),
        )
    }
}

/// One part of a restore point: where it starts in the file, how big it is and its SHA-256.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PartPlan {
    index: usize,
    offset: u64,
    size: usize,
    sha256: String,
}

#[derive(Debug)]
struct UploadPlan {
    total_size: u64,
    sha256: String,
    parts: Vec<PartPlan>,
}

/// Reads the file once: the SHA-256 of each part and of the whole file.
fn plan_parts(path: &Path, part_bytes: usize) -> Result<UploadPlan, String> {
    let mut file = std::io::BufReader::new(std::fs::File::open(path).map_err(|e| e.to_string())?);
    let mut buf = vec![0u8; part_bytes];
    let mut whole = Sha256::new();
    let mut parts: Vec<PartPlan> = Vec::new();
    let mut offset = 0u64;
    loop {
        let n = read_full(&mut file, &mut buf)?;
        if n == 0 {
            break;
        }
        let chunk = buf.get(..n).unwrap_or(&[]);
        whole.update(chunk);
        parts.push(PartPlan {
            index: parts.len(),
            offset,
            size: n,
            sha256: hex_string(&Sha256::digest(chunk)),
        });
        offset += n as u64;
        if n < part_bytes {
            break;
        }
    }
    if parts.is_empty() {
        return Err("záloha je prázdná".into());
    }
    if parts.len() > BACKUP_MAX_PARTS {
        return Err(format!("záloha má {} částí, nejvíce jich je {BACKUP_MAX_PARTS}", parts.len()));
    }
    Ok(UploadPlan {
        total_size: offset,
        sha256: hex_string(&whole.finalize()),
        parts,
    })
}

fn read_part(path: &Path, part: &PartPlan) -> Result<Vec<u8>, String> {
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    file.seek(SeekFrom::Start(part.offset)).map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; part.size];
    file.read_exact(&mut buf).map_err(|e| e.to_string())?;
    Ok(buf)
}

/// Fills `buf` unless the file ends first; returns the number of bytes read.
fn read_full(reader: &mut impl Read, buf: &mut [u8]) -> Result<usize, String> {
    let mut filled = 0;
    while filled < buf.len() {
        let Some(slice) = buf.get_mut(filled..) else {
            break;
        };
        match reader.read(slice) {
            Ok(0) => break,
            Ok(n) => filled = filled.saturating_add(n),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(filled)
}

/// SHA-256 of a file, read in pieces so a large restore point is never held in memory.
pub(crate) fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = std::io::BufReader::new(std::fs::File::open(path).map_err(|e| e.to_string())?);
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = read_full(&mut file, &mut buf)?;
        if n == 0 {
            break;
        }
        if let Some(chunk) = buf.get(..n) {
            hasher.update(chunk);
        }
    }
    Ok(hex_string(&hasher.finalize()))
}

fn hex_string(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Scratch directory of one backup or restore job. It is removed when the job ends,
/// successfully or not. Jobs run one at a time (`AppState::cloud_jobs`), so a new job
/// also clears what an interrupted earlier run left behind.
pub(crate) struct JobDir(PathBuf);

impl JobDir {
    pub(crate) fn create(backup_dir: &Path) -> Result<Self, String> {
        let root = backup_dir.join("cloud_jobs");
        // Clean up only stale directories (>2 h old) so Core and --ops-worker
        // never delete each other's active backup/restore temp directory.
        if let Ok(entries) = std::fs::read_dir(&root) {
            let cutoff = std::time::SystemTime::now()
                .checked_sub(std::time::Duration::from_secs(2 * 3600));
            for entry in entries.flatten() {
                let is_stale = cutoff.is_some_and(|c| {
                    entry
                        .metadata()
                        .and_then(|m| m.modified())
                        .is_ok_and(|t| t < c)
                });
                if is_stale {
                    let _ = std::fs::remove_dir_all(entry.path());
                }
            }
        }
        let dir = root.join(format!("{}_{}", std::process::id(), random_token_hex()));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        Ok(Self(dir))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for JobDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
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

/// Uploads the database as one restore point. The parts are stored first and a
/// manifest then publishes them in one step, so the previous restore point stays
/// readable until the new one is complete.
pub async fn upload_backup(state: &Arc<AppState>) -> Result<Value, String> {
    upload_backup_in_parts(state, BACKUP_PART_BYTES).await
}

async fn upload_backup_in_parts(state: &Arc<AppState>, part_bytes: usize) -> Result<Value, String> {
    let _job = state.cloud_jobs.lock().await;
    let (db_path, backup_dir, device_id, worker_url, mode, config_snapshot) = {
        let cfg = state.read_cfg()?;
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
        let db = state.lock_db()?;
        if inspect_db(&db)?.sale_count == 0 {
            return Ok(json!({"uploaded": null}));
        }
        install_id(&db)?
    };
    let job = JobDir::create(&backup_dir)?;
    let job_dir = job.path().to_path_buf();
    let mode_c = mode.clone();
    let install_id_bg = install_id.clone();
    let packed = tokio::task::spawn_blocking(move || {
        pack_db_snapshot(&db_path, &job_dir, &device_id, &install_id_bg, &mode_c, &config_snapshot)
    })
    .await
    .map_err(|e| e.to_string())??;
    let PackedSnapshot {
        zip: zip_path,
        name,
        captured_at,
        last_receipt_no,
    } = packed;
    let zip_len = std::fs::metadata(&zip_path).map_err(|e| e.to_string())?.len() as usize;
    let (size_level, size_code, size_msg) = classify_backup_size(zip_len);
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
            "CHYBA: Záloha pokladny překročila nejvyšší nahratelný objem"
        } else {
            "POZOR: Záloha pokladny je velká, naplánujte archivaci"
        };
        crate::mailer::send_owner_alert_once(state, &dedup_key, subj, &size_msg).await;
    }
    if size_level == "error" {
        return Err(size_msg);
    }

    let plan_path = zip_path.clone();
    let plan = tokio::task::spawn_blocking(move || plan_parts(&plan_path, part_bytes))
        .await
        .map_err(|e| e.to_string())??;
    let base = worker_url.trim_end_matches('/').to_string();
    let upload_id = random_token_hex();
    if upload_parts(state, &base, &mode, &upload_id, &zip_path, &plan).await? {
        let url = format!("{base}/api/backup/commit?upload={upload_id}&mode={mode}");
        let manifest = manifest_json(&name, &mode, &install_id, &plan, &captured_at, last_receipt_no);
        let (status, text) =
            send_backup_bytes(state, &url, "application/json", manifest.into_bytes()).await?;
        if !status.is_success() {
            return Err(format!("worker {status}: {text}"));
        }
    } else {
        // A Worker from before chunked backups: it takes the whole zip as one object
        // and publishes it itself.
        if zip_len > LEGACY_SINGLE_OBJECT_MAX {
            return Err(
                "cloud helper je starší a záloha se do něj nevejde — aktualizujte ho (setup.sh)".into(),
            );
        }
        let body = std::fs::read(&zip_path).map_err(|e| e.to_string())?;
        let url = format!("{base}/api/backup?name={name}&mode={mode}");
        let (status, text) =
            send_backup_bytes(state, &url, "application/octet-stream", body).await?;
        if !status.is_success() {
            return Err(format!("worker {status}: {text}"));
        }
    }

    // Persist the verified cloud backup timestamp for restore-point age monitoring.
    if let Ok(db) = state.lock_db() {
        let now_ts = OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_default();
        let _ = db::set_meta(&db, "last_cloud_backup_ts", &now_ts);
        let _ = db::set_meta(&db, "last_cloud_backup_name", &name);
    }
    Ok(json!({"uploaded": name, "bytes": zip_len, "mode": mode, "parts": plan.parts.len()}))
}

/// Sends every part. Returns false when the Worker has no part route, which means it
/// predates chunked backups.
async fn upload_parts(
    state: &AppState,
    base: &str,
    mode: &str,
    upload_id: &str,
    zip_path: &Path,
    plan: &UploadPlan,
) -> Result<bool, String> {
    for part in &plan.parts {
        let (zip_c, part_c) = (zip_path.to_path_buf(), part.clone());
        let bytes = tokio::task::spawn_blocking(move || read_part(&zip_c, &part_c))
            .await
            .map_err(|e| e.to_string())??;
        let url = format!(
            "{base}/api/backup/part?upload={upload_id}&index={}&mode={mode}&sha256={}",
            part.index, part.sha256
        );
        let (status, text) = send_backup_bytes(state, &url, "application/octet-stream", bytes).await?;
        if status == reqwest::StatusCode::NOT_FOUND && part.index == 0 {
            return Ok(false);
        }
        if !status.is_success() {
            return Err(format!("worker {status}: {text}"));
        }
    }
    Ok(true)
}

fn manifest_json(
    name: &str,
    mode: &str,
    install_id: &str,
    plan: &UploadPlan,
    captured_at: &str,
    last_receipt_no: i64,
) -> String {
    json!({
        "format_version": 1,
        "mode": mode,
        "name": name,
        "install_id": install_id,
        "captured_at": captured_at,
        "last_receipt_no": last_receipt_no,
        "total_size": plan.total_size,
        "sha256": plan.sha256,
        "parts": plan
            .parts
            .iter()
            .map(|p| json!({"index": p.index, "size": p.size, "sha256": p.sha256}))
            .collect::<Vec<_>>(),
    })
    .to_string()
}

/// POST of one body to the Worker. Network errors and 5xx answers are retried with a
/// short backoff. Retrying is safe: the Worker stores a part under its index, and
/// the commit is idempotent.
async fn send_backup_bytes(
    state: &AppState,
    url: &str,
    content_type: &str,
    body: Vec<u8>,
) -> Result<(reqwest::StatusCode, String), String> {
    let mut last_error = String::new();
    for attempt in 0..4u32 {
        if attempt > 0 {
            tokio::time::sleep(std::time::Duration::from_secs(4u64 << (attempt - 1))).await;
        }
        let mut req = state
            .http_client()
            .post(url)
            .header("Content-Type", content_type)
            .timeout(crate::BIG_TRANSFER_TIMEOUT)
            .body(body.clone());
        for (k, v) in auth_headers(state) {
            req = req.header(k, v);
        }
        match req.send().await {
            Ok(resp) => {
                let status = resp.status();
                let text = resp.text().await.unwrap_or_default();
                if !status.is_server_error() {
                    return Ok((status, text));
                }
                last_error = format!("worker {status}: {text}");
            }
            Err(e) => last_error = e.to_string(),
        }
    }
    Err(last_error)
}

/// Yearly archives live beside the backups and are never pruned. Sends the ones
/// the cloud lacks and brings back the ones this PC lacks (a replaced computer).
pub async fn sync_archives(state: &Arc<AppState>) -> Result<(usize, usize), String> {
    let (worker_url, mode, dir) = {
        let cfg = state.read_cfg()?;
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
    let remote: Vec<String> = list
        .get("archives")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str())
        // Only plain archive names: this becomes a file name on the PC.
        .filter(|n| n.starts_with(&prefix) && n.ends_with(".db.zip") && !n.contains(['/', '\\']))
        .map(String::from)
        .collect();
    // An archive counts as synced only when the cloud holds the same bytes under its name.
    // Same name, other bytes: nothing is uploaded or overwritten, and the PC reports it.
    let mut remote_digests = std::collections::HashMap::new();
    if let Some(map) = list.get("digests").and_then(Value::as_object) {
        for (name, digest) in map {
            if let Some(d) = digest.as_str() {
                remote_digests.insert(name.clone(), d.to_ascii_lowercase());
            }
        }
    }
    let local = crate::archive::archive_files(&dir, &mode);
    let (mut sent, mut fetched) = (0, 0);
    let mut conflicts: Vec<String> = Vec::new();
    for name in &local {
        let path = dir.join(name);
        let local_digest = sha256_file(&path)?;
        if remote.contains(name) {
            let remote_digest = match remote_digests.get(name) {
                Some(d) => d.clone(),
                None => hex_string(&Sha256::digest(
                    send(client.get(format!("{worker_url}/api/archive?name={name}"))).await?,
                )),
            };
            if remote_digest != local_digest {
                conflicts.push(name.clone());
            }
            continue;
        }
        let blob = std::fs::read(&path).map_err(|e| e.to_string())?;
        let mut req = client
            .post(format!("{worker_url}/api/archive?name={name}&mode={mode}"))
            .timeout(crate::BIG_TRANSFER_TIMEOUT)
            .body(blob);
        for (k, v) in auth_headers(state) {
            req = req.header(k, v);
        }
        let resp = req.send().await.map_err(|e| e.to_string())?;
        if resp.status() == reqwest::StatusCode::CONFLICT {
            conflicts.push(name.clone());
            continue;
        }
        if !resp.status().is_success() {
            return Err(format!("worker {}", resp.status()));
        }
        let stored: Value = resp.json().await.map_err(|e| e.to_string())?;
        if stored.get("sha256").and_then(Value::as_str) == Some(local_digest.as_str()) {
            sent += 1;
        } else {
            conflicts.push(name.clone());
        }
    }
    for name in remote.iter().filter(|n| !local.contains(n)) {
        let data = send(client.get(format!("{worker_url}/api/archive?name={name}"))).await?;
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        std::fs::write(dir.join(name), data).map_err(|e| e.to_string())?;
        fetched += 1;
    }
    if !conflicts.is_empty() {
        return Err(format!(
            "archivy se neshodují s internetem, nebyly odeslány: {} — místní kopie zůstává na tomto PC, zkontrolujte je",
            conflicts.join(", ")
        ));
    }
    Ok((sent, fetched))
}

async fn get_backup(state: &AppState, url: &str) -> Result<reqwest::Response, String> {
    let mut req = state.http_client().get(url).timeout(crate::BIG_TRANSFER_TIMEOUT);
    for (k, v) in auth_headers(state) {
        req = req.header(k, v);
    }
    req.send().await.map_err(|e| e.to_string())
}

/// Streams a response body into `out`. Returns the bytes written and their SHA-256.
async fn copy_response(mut resp: reqwest::Response, out: &mut std::fs::File) -> Result<(u64, String), String> {
    let mut hasher = Sha256::new();
    let mut len = 0u64;
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        out.write_all(&chunk).map_err(|e| e.to_string())?;
        hasher.update(&chunk);
        len += chunk.len() as u64;
    }
    Ok((len, hex_string(&hasher.finalize())))
}

/// Downloads the newest restore point of this mode into `job_dir`. Every part and the
/// whole file are checked against the manifest before anything is restored.
/// Returns the path of the zip and its name.
async fn download_latest(state: &AppState, job_dir: &Path) -> Result<(PathBuf, String), String> {
    let (base, mode) = {
        let cfg = state.read_cfg()?;
        (cfg.cloud.worker_url.trim_end_matches('/').to_string(), backup_mode_tag(&cfg))
    };
    let zip_path = job_dir.join("download.zip");
    let manifest_resp = get_backup(state, &format!("{base}/api/backup/manifest?mode={mode}")).await?;
    if manifest_resp.status() == reqwest::StatusCode::NOT_FOUND {
        // A Worker from before chunked backups has no manifest route; its latest route
        // serves the whole zip.
        return download_object(state, &base, mode, &zip_path, None).await;
    }
    if !manifest_resp.status().is_success() {
        return Err(format!("worker {}", manifest_resp.status()));
    }
    let manifest: Value = serde_json::from_slice(&manifest_resp.bytes().await.map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let expected_sha = manifest
        .get("sha256")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if manifest.get("format").and_then(Value::as_str) == Some("object") {
        return download_object(state, &base, mode, &zip_path, Some(expected_sha)).await;
    }

    let name = manifest
        .get("name")
        .and_then(Value::as_str)
        .ok_or("záloha nemá název")?
        .to_string();
    let upload_id = manifest
        .get("upload_id")
        .and_then(Value::as_str)
        .ok_or("záloha nemá identifikátor")?
        .to_string();
    let total_size = manifest
        .get("total_size")
        .and_then(Value::as_u64)
        .ok_or("manifest nemá velikost")?;
    let parts = manifest
        .get("parts")
        .and_then(Value::as_array)
        .ok_or("manifest nemá části")?;
    if parts.is_empty() || parts.len() > BACKUP_MAX_PARTS {
        return Err("manifest má neplatný počet částí — obnovení zastaveno".into());
    }

    let mut out = std::fs::File::create(&zip_path).map_err(|e| e.to_string())?;
    for (expected_idx, part) in parts.iter().enumerate() {
        let index = part.get("index").and_then(Value::as_u64).unwrap_or(u64::MAX);
        if index != expected_idx as u64 {
            return Err("manifest má neplatné pořadí částí — obnovení zastaveno".into());
        }
        let size = part.get("size").and_then(Value::as_u64).unwrap_or(u64::MAX);
        let part_sha = part.get("sha256").and_then(Value::as_str).unwrap_or_default();
        let url = format!("{base}/api/backup/part?upload={upload_id}&index={index}&mode={mode}");
        let resp = get_backup(state, &url).await?;
        if !resp.status().is_success() {
            return Err(format!("část {index} zálohy: worker {}", resp.status()));
        }
        let (written, got_sha) = copy_response(resp, &mut out).await?;
        if written != size || got_sha != part_sha {
            return Err(format!(
                "část {index} zálohy nesouhlasí s kontrolním součtem — obnovení zastaveno"
            ));
        }
    }
    drop(out);
    let whole = sha256_file(&zip_path)?;
    let written = std::fs::metadata(&zip_path).map_err(|e| e.to_string())?.len();
    if written != total_size || whole != expected_sha {
        return Err("záloha nesouhlasí s kontrolním součtem — obnovení zastaveno".into());
    }
    Ok((zip_path, name))
}

/// The whole zip as one object: a Worker from before chunked backups, or a restore
/// point that was migrated from the old layout.
async fn download_object(
    state: &AppState,
    base: &str,
    mode: &str,
    zip_path: &Path,
    expected_sha: Option<String>,
) -> Result<(PathBuf, String), String> {
    let resp = get_backup(state, &format!("{base}/api/backup/latest?mode={mode}")).await?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Err(format!("Na internetu není žádná záloha pro režim {mode}."));
    }
    if !resp.status().is_success() {
        return Err(format!("worker {}", resp.status()));
    }
    let header = |key: &str| resp.headers().get(key).and_then(|v| v.to_str().ok()).map(String::from);
    let name = header("X-Backup-Name").unwrap_or_else(|| format!("latest_{mode}.zip"));
    let header_sha = header("X-Backup-Sha256");
    let mut out = std::fs::File::create(zip_path).map_err(|e| e.to_string())?;
    let (_, got_sha) = copy_response(resp, &mut out).await?;
    drop(out);
    if let Some(expected) = header_sha.or(expected_sha.filter(|s| !s.is_empty())) {
        if got_sha != expected {
            return Err("záloha nesouhlasí s kontrolním součtem — obnovení zastaveno".into());
        }
    }
    Ok((zip_path.to_path_buf(), name))
}

fn cleanup_staging_files(staging: &Path) {
    let _ = std::fs::remove_file(staging);
    let _ = std::fs::remove_file(staging.with_extension("db-wal"));
    let _ = std::fs::remove_file(staging.with_extension("db-shm"));
}

/// Step 1 of explicit maintenance restore: download the newest restore point of this
/// mode, check it against the cloud's manifest, compare it with the live database and
/// return a short-lived `restore_token` for step 2.
pub async fn preview_latest_restore(state: &Arc<AppState>) -> Result<Value, String> {
    let job_guard = state.cloud_jobs.clone().lock_owned().await;
    let (backup_dir, expected_mode) = {
        let cfg = state.read_cfg()?;
        (cfg.backup_dir(), backup_mode_tag(&cfg).to_string())
    };
    let job = JobDir::create(&backup_dir)?;
    let (zip_path, backup_name) = download_latest(state, job.path()).await?;
    let plain = job.path().join("restore.db");
    let (zip_c, plain_c) = (zip_path.clone(), plain.clone());
    tokio::task::spawn_blocking(move || crate::archive::unpack_to_file(&zip_c, &plain_c))
        .await
        .map_err(|e| e.to_string())??;
    let copies = sales_since_backup(state, &plain).await?;
    let state_c = state.clone();
    tokio::task::spawn_blocking(move || {
        let _guard = job_guard;
        let _job_dir = job;
        stage_restore(&state_c, &plain, backup_name, expected_mode, backup_dir, &copies)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The sale copies to add to an internet backup: everything the same register
/// sent since a day before the backup was made (clocks differ).
async fn sales_since_backup(state: &AppState, plain: &Path) -> Result<Vec<Value>, String> {
    let plain_c = plain.to_path_buf();
    let (install, created) = tokio::task::spawn_blocking(move || -> Result<(Option<String>, Option<String>), String> {
        let conn = Connection::open_with_flags(&plain_c, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|e| e.to_string())?;
        Ok((
            db::get_meta(&conn, "install_id").ok().flatten(),
            db::get_meta(&conn, "backup_created_at").ok().flatten(),
        ))
    })
    .await
    .map_err(|e| e.to_string())??;
    let (Some(install), Some(created)) = (install, created) else {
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
    let job_guard = state.cloud_jobs.clone().lock_owned().await;
    let (backup_dir, mode) = {
        let cfg = state.read_cfg()?;
        (cfg.backup_dir(), backup_mode_tag(&cfg).to_string())
    };
    // Only a name from the list: it becomes a file name.
    if !local_backups(&backup_dir, &mode).iter().any(|b| b["name"] == name) {
        return Err("Tahle záloha v počítači není.".into());
    }
    let src = backup_dir.join(name);
    let name = name.to_string();
    let job = JobDir::create(&backup_dir)?;
    let plain = job.path().join("restore.db");
    let state_c = state.clone();
    tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let _guard = job_guard;
        let _job_dir = job;
        crate::archive::unpack_to_file(&src, &plain)?;
        stage_restore(&state_c, &plain, name, mode, backup_dir, &[])
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Everything a restore needs from the file: undamaged, readable by this version, right mode.
fn open_restore_point(path: &Path, copies: &[Value], mode: &str) -> Result<DbSummary, String> {
    let conn = Connection::open(path).map_err(|e| e.to_string())?;
    let quick_check: String = conn
        .query_row("PRAGMA quick_check", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if quick_check != "ok" {
        return Err(format!(
            "Kontrola integrity zálohy (PRAGMA quick_check) selhala: {quick_check}"
        ));
    }
    db::migrate(&conn).map_err(|e| e.to_string())?;
    crate::salelog::apply(&conn, copies)?;
    let summary = inspect_db(&conn)?;
    check_snapshot_mode(summary.backup_mode.as_deref(), mode)?;
    Ok(summary)
}

const RESTORE_TEST_EVERY_SECS: i64 = 7 * 86_400;
const RESTORE_TEST_META: &str = "last_restore_test_unix";

/// Rehearses a restore without touching the register: downloads the newest internet
/// backup, opens it the way a restore does and compares it with the sales on this PC.
/// Returns how many sales it holds.
async fn rehearse_restore(state: &Arc<AppState>) -> Result<i64, String> {
    let _job = state.cloud_jobs.lock().await;
    let (backup_dir, mode) = {
        let cfg = state.read_cfg()?;
        (cfg.backup_dir(), backup_mode_tag(&cfg).to_string())
    };
    let job = JobDir::create(&backup_dir)?;
    let (zip_path, _) = download_latest(state, job.path()).await?;
    let plain = job.path().join("restore.db");
    let backup = tokio::task::spawn_blocking(move || {
        crate::archive::unpack_to_file(&zip_path, &plain)?;
        open_restore_point(&plain, &[], &mode)
    })
    .await
    .map_err(|e| e.to_string())??;
    // Older years may have moved to the archive since the backup, so it can hold more, never less.
    let here: i64 = state
        .lock_db()?
        .query_row("SELECT COUNT(*) FROM sales WHERE receipt_no <= ?1", [backup.last_receipt_no], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if backup.sale_count == 0 || backup.sale_count < here {
        return Err(format!("v záloze chybí účtenky (záloha {}, pokladna {here})", backup.sale_count));
    }
    Ok(backup.sale_count)
}

async fn run_restore_test(state: &Arc<AppState>, now: i64) {
    match rehearse_restore(state).await {
        Ok(sales) => {
            if let Ok(db) = state.lock_db() {
                let _ = db::set_meta(&db, RESTORE_TEST_META, &now.to_string());
            }
            crate::ops::set_status(state, "backup_test", "ok", None, &format!("záloha jde obnovit ({sales} účtenek)"));
        }
        Err(e) => {
            // No internet says nothing about the backup, so it must not alarm the shop.
            let level = if is_technical(&e) { "warn" } else { "error" };
            let code = crate::ops::Code::CloudRestoreFail.as_str();
            crate::ops::record(state, level, code, "cloud", &format!("zkouška obnovy zálohy se nepodařila: {e}"));
            crate::ops::set_status(state, "backup_test", level, Some(code), &format!("zkouška obnovy zálohy se nepodařila: {e}"));
        }
    }
}

fn restore_test_due(state: &AppState, now: i64) -> bool {
    let Ok(db) = state.lock_db() else { return false };
    // Nothing uploaded yet: nothing to test.
    if db::get_meta(&db, "last_cloud_backup_ts").ok().flatten().is_none() {
        return false;
    }
    let last: Option<i64> = db::get_meta(&db, RESTORE_TEST_META).ok().flatten().and_then(|v| v.parse().ok());
    last.is_none_or(|t| (now - t).abs() >= RESTORE_TEST_EVERY_SECS)
}

/// Checks a restore point (a plain SQLite file), stages a copy of it and compares it
/// with the live database. The staged copy is kept for the confirming second step.
fn stage_restore(
    state: &AppState,
    plain: &Path,
    backup_name: String,
    mode: String,
    backup_dir: PathBuf,
    copies: &[Value],
) -> Result<Value, String> {
    let mut header = [0u8; 15];
    let is_sqlite = std::fs::File::open(plain)
        .and_then(|mut f| f.read_exact(&mut header))
        .is_ok()
        && &header == b"SQLite format 3";
    if !is_sqlite {
        return Err("Soubor zálohy není databáze pokladny.".into());
    }
    std::fs::create_dir_all(&backup_dir).map_err(|e| e.to_string())?;
    let token = random_token_hex();
    let staging = backup_dir.join(format!("pos_restore_staging_{token}.db"));
    cleanup_staging_files(&staging);
    std::fs::copy(plain, &staging).map_err(|e| e.to_string())?;

    let snapshot = match open_restore_point(&staging, copies, &mode) {
        Ok(s) => s,
        Err(e) => {
            cleanup_staging_files(&staging);
            return Err(e);
        }
    };

    // Hashed after migrate, which may have upgraded an older schema in the staging copy.
    let final_sha = match sha256_file(&staging) {
        Ok(sha) => sha,
        Err(e) => {
            cleanup_staging_files(&staging);
            return Err(e);
        }
    };

    let live = {
        let db_guard = state.lock_db()?;
        inspect_db(&db_guard)?
    };
    let lose_sales = would_lose_sales(&live, &snapshot);

    // Replace any previous staged restore session and clean up its temp file.
    let now_utc = OffsetDateTime::now_utc();
    {
        let mut slot = state.lock_pending_restore()?;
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
            created_at: now_utc,
        });
    }
    set_restore_preview_marker(state, Some(now_utc.unix_timestamp() + RESTORE_SESSION_TTL_SECS));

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
    let staged_sha = sha256_file(staging_path)
        .map_err(|e| RestoreError::Other(format!("připravený soubor zálohy chybí: {e}")))?;
    if staged_sha != expected_sha256 {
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
            "Záloha je starší než data v pokladně (záloha: {} účtenek, poslední č. {}; v pokladně: {} účtenek, poslední č. {}). Obnovením by zmizely novější účtenky. Potvrďte to zaškrtnutím políčka.",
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
    let live_max_qr_vs: i64 = live
        .query_row("SELECT COALESCE(MAX(vs), 0) FROM qr_reservations", [], |r| r.get(0))
        .unwrap_or(0);
    let receipt_no_floor = live_summary
        .last_receipt_no
        .max(snapshot.last_receipt_no)
        .max(existing_floor)
        .max(snapshot_floor)
        .max(live_max_qr_vs);

    // Write AND verify the preserved receipt-number floor in the STAGED database
    // BEFORE activating it onto `live`, so a power cut immediately after the copy
    // can never let an older snapshot reuse receipt numbers or QR references.
    if receipt_no_floor > 0 {
        db::set_meta(&staging_conn, "receipt_no_floor", &receipt_no_floor.to_string())
            .map_err(|e| RestoreError::Other(e.to_string()))?;
        let verified = db::get_meta(&staging_conn, "receipt_no_floor")
            .map_err(|e| RestoreError::Other(e.to_string()))?
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(0);
        if verified < receipt_no_floor {
            return Err(RestoreError::Other(
                "nepodařilo se ověřit zachování číselné řady účtenek v připravené záloze".into(),
            ));
        }
    }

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

    // Verify floor is present on live after activation as well.
    if receipt_no_floor > 0 {
        let live_floor = db::get_meta(live, "receipt_no_floor")
            .map_err(|e| RestoreError::Other(e.to_string()))?
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(0);
        if live_floor < receipt_no_floor {
            db::set_meta(live, "receipt_no_floor", &receipt_no_floor.to_string())
                .map_err(|e| RestoreError::Other(e.to_string()))?;
        }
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
    let job_guard = state.cloud_jobs.clone().lock_owned().await;
    let expected_mode = {
        let cfg = state.read_cfg().map_err(RestoreError::Other)?;
        backup_mode_tag(&cfg).to_string()
    };
    let pending = {
        let mut slot = state.lock_pending_restore().map_err(RestoreError::Other)?;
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
            if let Some(expired) = slot.take() {
                cleanup_staging_files(&expired.staging_path);
            }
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
    let backup_dir = state.read_cfg().map_err(RestoreError::Other)?.backup_dir();
    let allow_data_loss = opts.allow_data_loss;
    let mode_c = expected_mode.clone();
    let staging_path = pending.staging_path.clone();
    let expected_sha = pending.sha256.clone();

    let outcome = tokio::task::spawn_blocking(move || -> Result<RestoreApplyOutcome, RestoreError> {
        let _guard = job_guard;
        let mut live = state_c
            .lock_db()
            .map_err(RestoreError::Other)?;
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
    if let Ok(mut slot) = state.lock_pending_restore() {
        if slot.as_ref().map(|p| p.token == opts.token).unwrap_or(false) {
            slot.take();
        }
    }
    set_restore_preview_marker(state, None);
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
                let save_res = state
                    .write_cfg()
                    .and_then(|mut cfg| cfg.save_overrides(&Value::Object(patch)).map_err(|e| e.to_string()));
                if save_res.is_ok() {
                    if let Ok(cfg) = state.read_cfg() {
                        let hw = cfg.hardware.clone();
                        let mock = cfg.server.mock_hardware;
                        drop(cfg);
                        state.hardware.reload_config(&hw);
                        state.scanner.reconfigure(&hw, !mock);
                        config_restored = true;
                    }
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
    let mut summary = {
        let db = state.lock_db()?;
        daily_summary(&db, date)
    };
    let (url, mode) = {
        let cfg = state.read_cfg()?;
        (
            format!("{}/api/sales/summary", cfg.cloud.worker_url.trim_end_matches('/')),
            cfg.server.mode.clone(),
        )
    };
    if let Some(obj) = summary.as_object_mut() {
        obj.insert("mode".into(), json!(mode));
    }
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
    let mode = state
        .read_cfg()
        .map(|c| c.server.mode.clone())
        .unwrap_or_else(|_| "unknown".into());
    let (pending, retry, waiting, failed, last_pok, cert_days, recent_events, version, sales_today) = {
        if let Ok(db) = state.lock_db() {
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
            let today = crate::db::prague_today_ymd();
            let sales_today: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM sales WHERE substr(ts, 1, 10) = ?1",
                    [&today],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            (
                q("SELECT COUNT(*) FROM eet_outbox WHERE status='pending'"),
                q("SELECT COUNT(*) FROM eet_outbox WHERE status='retry'"),
                q("SELECT COUNT(*) FROM eet_outbox WHERE status='waiting_for_cert'"),
                q("SELECT COUNT(*) FROM eet_outbox WHERE status='failed'"),
                last_pok,
                days,
                recent_events,
                env!("CARGO_PKG_VERSION").to_string(),
                sales_today,
            )
        } else {
            (0, 0, 0, 0, None, None, Vec::new(), env!("CARGO_PKG_VERSION").to_string(), 0)
        }
    };
    let health = crate::ops::overall_health(state);
    let statuses = crate::ops::status_snapshot(state);
    let ram_mb = crate::ops::total_ram_bytes().map(|b| b / (1024 * 1024));
    let ram_avail_mb = crate::ops::available_ram_bytes().map(|b| b / (1024 * 1024));
    let process_rss_mb = crate::ops::process_rss_bytes().map(|b| b / (1024 * 1024));
    let cpu_pct = crate::ops::cpu_usage_pct().map(|p| (p * 10.0).round() / 10.0);
    let db_path = state.read_cfg().ok().map(|c| c.db_path());
    let db_size_kb = db_path
        .as_ref()
        .and_then(|p| std::fs::metadata(p).ok())
        .map(|m| m.len() / 1024);
    let db_wal_kb = db_path
        .as_ref()
        .map(|p| {
            let mut s = p.as_os_str().to_os_string();
            s.push("-wal");
            std::path::PathBuf::from(s)
        })
        .and_then(|p| std::fs::metadata(p).ok())
        .map(|m| m.len() / 1024);
    let disk = db_path
        .as_deref()
        .and_then(crate::ops::disk_space_bytes);
    let disk_free_mb = disk.map(|(f, _)| f / (1024 * 1024));
    let disk_total_mb = disk.map(|(_, t)| t / (1024 * 1024));
    let uptime_secs = crate::ops::uptime_secs();
    let os_uptime_secs = crate::ops::os_uptime_secs();
    let process_handles = crate::ops::process_handle_count();
    json!({
        "version": version, "mode": mode,
        "health": health,
        "lowspec": crate::ops::lowspec(),
        "cpu_pct": cpu_pct,
        "ram_mb": ram_mb,
        "ram_avail_mb": ram_avail_mb,
        "process_rss_mb": process_rss_mb,
        "process_handles": process_handles,
        "disk_free_mb": disk_free_mb,
        "disk_total_mb": disk_total_mb,
        "db_size_kb": db_size_kb,
        "db_wal_kb": db_wal_kb,
        "uptime_secs": uptime_secs,
        "os_uptime_secs": os_uptime_secs,
        "sales_today": sales_today,
        "has_rollback": crate::updater::has_rollback(),
        "outbox_pending": pending, "outbox_retry": retry, "outbox_waiting_for_cert": waiting,
        "outbox_failed": failed,
        "last_pok": last_pok, "cert_days_left": cert_days,
        "statuses": statuses,
        "recent_events": recent_events,
        "ts": OffsetDateTime::now_utc().format(&time::format_description::well_known::Rfc3339).unwrap_or_default(),
    })
}

pub async fn push_health(state: &Arc<AppState>) -> Result<(), String> {
    let body = build_health_payload(state);
    let url = format!("{}/api/health", state.read_cfg()?.cloud.worker_url.trim_end_matches('/'));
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

/// True when a two-phase restore preview is currently active (checked across
/// Core and the isolated `--ops-worker` via `app_meta.restore_preview_until`).
pub fn is_restore_preview_active(state: &AppState) -> bool {
    if state.lock_pending_restore().is_ok_and(|g| g.is_some()) {
        return true;
    }
    let now = OffsetDateTime::now_utc().unix_timestamp();
    state
        .lock_db()
        .ok()
        .and_then(|db| db::get_meta(&db, "restore_preview_until").ok().flatten())
        .and_then(|s| s.parse::<i64>().ok())
        .is_some_and(|until| until > now)
}

fn set_restore_preview_marker(state: &AppState, until_unix: Option<i64>) {
    if let Ok(db) = state.lock_db() {
        let val = until_unix.map(|u| u.to_string()).unwrap_or_default();
        let _ = db::set_meta(&db, "restore_preview_until", &val);
    }
}

/// Read the latest cloud status written by either Core or `--ops-worker`.
pub fn read_persisted_status(state: &AppState) -> Value {
    let from_db = state
        .lock_db()
        .ok()
        .and_then(|db| db::get_meta(&db, "cloud_status_json").ok().flatten())
        .and_then(|s| serde_json::from_str::<Value>(&s).ok());
    if let Some(v) = from_db {
        return v;
    }
    state
        .read_cloud_status()
        .map(|g| g.clone())
        .unwrap_or_else(|_| json!({}))
}

fn record_status(state: &AppState, key: &str, value: Value) {
    let snapshot = if let Ok(mut st) = state.write_cloud_status() {
        if let Some(obj) = st.as_object_mut() {
            obj.insert(key.to_string(), value);
        }
        Some(st.clone())
    } else {
        None
    };
    if let Some(v) = snapshot {
        if let (Ok(text), Ok(db)) = (serde_json::to_string(&v), state.lock_db()) {
            let _ = db::set_meta(&db, "cloud_status_json", &text);
        }
    }
}

/// Background loop. Never blocks checkout: every fallible step is logged.
pub async fn run_cloud_loop(state: Arc<AppState>) {
    // NOTE: do not exit when disabled — the user can enable cloud at runtime
    // via /admin; re-check cloud_enabled() on every tick.
    let mut last_health = 0i64;
    let mut last_backup_attempt = 0i64;
    let mut last_restore_test = 0i64;
    let mut last_archive_sync = String::new();
    let mut last_sales_date = String::new();
    let mut last_sales_attempt = 0i64;
    let mut last_tick = 0i64;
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
            if let Ok(c) = state.read_cfg() {
                tracing::info!("cloud sidecar enabled -> {}", c.cloud.worker_url);
            }
            was_enabled = true;
            last_health = 0;
            last_backup_attempt = 0;
            last_sales_date.clear();
            last_sales_attempt = 0;
        }
        let now = OffsetDateTime::now_utc().unix_timestamp();
        if now < last_tick {
            // The clock was moved back.
            last_health = 0;
            last_backup_attempt = 0;
            last_restore_test = 0;
            last_sales_attempt = 0;
        }
        last_tick = now;
        let Ok(cfg) = state.read_cfg().map(|c| c.clone()) else {
            continue;
        };
        let today = ymd(db::prague_now().date());

        if !cfg.is_playground() && now - last_health >= cfg.cloud.health_interval_secs as i64 {
            last_health = now;
            match push_health(&state).await {
                Ok(()) => {
                    record_status(&state, "last_health", json!({"ok": true, "at": now}));
                    crate::ops::set_status(&state, "last_health", "ok", None, "health ping OK");
                }
                Err(e) => {
                    tracing::warn!("health ping failed: {e}");
                    let shown = operator_message(&e, "Spojení se zálohovacím serverem se nepodařilo.");
                    record_status(&state, "last_health", json!({"ok": false, "error": shown}));
                    crate::ops::record(&state, "error", crate::ops::Code::CloudHealthFail.as_str(), "cloud", &format!("health ping failed: {e}"));
                    crate::ops::set_status(&state, "last_health", "error", Some(crate::ops::Code::CloudHealthFail.as_str()), &format!("health ping selhal: {e}"));
                }
            }
        }

        if !cfg.is_playground() && cfg.cloud.push_sales && last_sales_date != today && now - last_sales_attempt >= 900 {
            last_sales_attempt = now;
            let dates: Result<Vec<String>, String> = (|| {
                let db = state.lock_db()?;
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
                    let shown = operator_message(&e, "Odeslání souhrnu tržeb se nepodařilo.");
                    record_status(&state, "last_sales_push", json!({"ok": false, "error": shown}));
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
            if let Ok(db) = state.lock_db() {
                let lct = db::get_meta(&db, "last_cloud_backup_ts").ok().flatten();
                let lst: Option<String> = db
                    .query_row("SELECT MAX(ts) FROM sales", [], |r| r.get(0))
                    .ok()
                    .flatten();
                (lct, lst)
            } else {
                (None, None)
            }
        };
        if !is_restore_preview_active(&state)
            && should_upload_cloud_backup(
                OffsetDateTime::now_utc(),
                &today,
                last_cloud_ts.as_deref(),
                latest_sale_ts.as_deref(),
                last_backup_attempt,
            )
        {
            last_backup_attempt = now;
            match upload_backup(&state).await {
                Ok(v) => {
                    tracing::info!("backup uploaded");
                    let uploaded = v.get("uploaded").cloned().unwrap_or(Value::Null);
                    record_status(&state, "last_backup", json!({"ok": true, "name": uploaded}));
                    crate::ops::set_status(&state, "last_backup", "ok", None, &format!("záloha nahrána: {uploaded}"));
                }
                Err(e) => {
                    tracing::warn!("backup upload failed: {e}");
                    let shown = operator_message(&e, "Zálohu na internet se nepodařilo odeslat.");
                    record_status(&state, "last_backup", json!({"ok": false, "error": shown}));
                    crate::ops::record(&state, "error", crate::ops::Code::CloudBackupFail.as_str(), "cloud", &format!("backup upload failed: {e}"));
                    crate::ops::set_status(&state, "last_backup", "error", Some(crate::ops::Code::CloudBackupFail.as_str()), &format!("záloha selhala: {e}"));
                }
            }
        }

        if now - last_restore_test >= 6 * 3600 && restore_test_due(&state, now) {
            last_restore_test = now;
            run_restore_test(&state, now).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::VatRates;
    use crate::db::{SaleInput, SaleItemInput};
    use std::sync::{Mutex, RwLock};

    #[test]
    fn operator_messages_hide_worker_status_urls_and_transport_errors() {
        let failed = "Zálohu na internet se nepodařilo odeslat.";
        for raw in [
            "worker 500 Internal Server Error: {\"error\":\"x\"}",
            "error sending request for url (https://pos-helper.example.workers.dev/api/backup?name=a)",
            "část 2 zálohy: worker 503 Service Unavailable",
            "No such file or directory (os error 2)",
            "operation timed out",
        ] {
            let shown = operator_message(raw, failed);
            assert!(shown.starts_with(failed), "{shown}");
            for leaked in ["worker", "http", "://", "os error", "500", "503", "reqwest", "timed out"] {
                assert!(!shown.to_lowercase().contains(leaked), "{leaked} leaked in {shown}");
            }
        }
        let plain = "Na internetu není žádná záloha pro režim production.";
        assert_eq!(operator_message(plain, failed), plain);
    }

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
                    recycling_fee_hale: 0,
                    orig_item_id: storno_of.and_then(|no| {
                        db::refundable_items(conn, no)
                            .ok()
                            .and_then(|v| v.first().map(|i| i.item_id))
                    }),
                    ..Default::default()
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
                ..Default::default()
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

        let job = dir.join("job");
        std::fs::create_dir_all(&job).unwrap();
        let packed = pack_db_snapshot(&db_path, &job, "pokladna-01", "abc123", "production", &cfg_snap).unwrap();
        assert_eq!(packed.last_receipt_no, 1);
        let (zip, name) = (packed.zip, packed.name);
        assert!(name.starts_with("pokladna-01_production_"));
        assert!(name.ends_with("_abc123.zip"));

        let plain = crate::archive::unzip_bytes(&std::fs::read(&zip).unwrap()).unwrap();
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
        let snap_sha = sha256_file(&snap_path).unwrap();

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
        assert!(!err_loss.to_string().contains("allow_data_loss"), "{err_loss}");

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
                    recycling_fee_hale: 0,
                    orig_item_id: None,
                    ..Default::default()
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
                ..Default::default()
            },
            &rates,
        )
        .unwrap();
        assert_eq!(next_sale.receipt_no, 4);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn backup_size_classifier_warns_when_large_and_blocks_only_beyond_the_maximum() {
        let (lvl_ok, code_ok, _) = classify_backup_size(5 * 1024 * 1024);
        assert_eq!((lvl_ok, code_ok), ("ok", None));
        let (lvl_70, code_70, _) = classify_backup_size(70 * 1024 * 1024 + 210 * 1024);
        assert_eq!((lvl_70, code_70), ("ok", None), "three years of data is no longer a failure");

        let (lvl_warn, code_warn, msg_warn) = classify_backup_size(BACKUP_WARN_BYTES);
        assert_eq!(lvl_warn, "warn");
        assert_eq!(code_warn, Some("CLOUD_BACKUP_FAIL"));
        assert!(msg_warn.contains("archivaci"));

        let (lvl_err, code_err, msg_err) = classify_backup_size(BACKUP_MAX_BYTES + 1);
        assert_eq!(lvl_err, "error");
        assert_eq!(code_err, Some("CLOUD_BACKUP_FAIL"));
        assert!(msg_err.contains("nahratelný objem"));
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

    fn block<F: std::future::Future>(fut: F) -> F::Output {
        tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap().block_on(fut)
    }

    fn test_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pos_cloud_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// The real Worker (cloud-helper/test/loopback.mjs) served over HTTP with in-memory
    /// D1 and R2. Needs Node 22+ on PATH.
    struct Loopback {
        child: std::process::Child,
        url: String,
        device: String,
        key: String,
    }

    impl Loopback {
        fn start(device: &str) -> Self {
            let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../cloud-helper/test/loopback.mjs");
            let mut child = std::process::Command::new("node")
                .arg(&script)
                .env("LOOPBACK_DEVICE", device)
                .stdout(std::process::Stdio::piped())
                .spawn()
                .expect("node 22+ must be on PATH to run the cloud tests");
            let mut line = String::new();
            std::io::BufRead::read_line(&mut std::io::BufReader::new(child.stdout.take().unwrap()), &mut line).unwrap();
            let info: Value = serde_json::from_str(&line).expect("loopback announces its address");
            Self {
                child,
                url: info["url"].as_str().unwrap().into(),
                device: info["device"].as_str().unwrap().into(),
                key: info["key"].as_str().unwrap().into(),
            }
        }
    }

    impl Drop for Loopback {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    /// A register whose database, backups and cloud settings all live under `dir`.
    fn register(dir: &Path, cloud: &Loopback, mode: &str) -> Arc<AppState> {
        let mut cfg: Config = toml::from_str(include_str!("../config.toml")).unwrap();
        cfg.paths.data_dir = dir.to_string_lossy().into_owned();
        cfg.server.mode = mode.into();
        cfg.shop.name = "Obchod U Parku".into();
        cfg.cloud.enabled = true;
        cfg.cloud.worker_url = cloud.url.clone();
        cfg.cloud.device_id = cloud.device.clone();
        cfg.cloud.device_key = cloud.key.clone();
        let conn = db::open(&cfg.db_path()).unwrap();
        db::migrate(&conn).unwrap();
        let hw = crate::hardware::mock::MockHardware::new(&dir.join("logs")).unwrap();
        Arc::new(AppState {
            config: RwLock::new(cfg),
            db: Mutex::new(conn),
            hardware: Arc::new(hw),
            scanner: crate::hardware::scanner::ScannerHub::new(),
            signer: RwLock::new(None),
            cloud_status: RwLock::new(json!({})),
            pending_restore: Mutex::new(None),
            cloud_jobs: Arc::new(tokio::sync::Mutex::new(())),
            eet_notify: Arc::new(tokio::sync::Notify::new()),
            print_notify: Arc::new(tokio::sync::Notify::new()),
            pole_slot: Mutex::new(None),
            pole_notify: Arc::new(tokio::sync::Notify::new()),
            http: reqwest::Client::new(),
        })
    }

    fn add_sales(state: &AppState, n: usize) {
        let mut db = state.db.lock().unwrap();
        for _ in 0..n {
            add_sale(&mut db, 25_000, None);
        }
    }

    fn restore_options(preview: &Value) -> RestoreCommitOptions {
        RestoreCommitOptions {
            token: preview["restore_token"].as_str().unwrap().to_string(),
            allow_data_loss: false,
            restore_config: false,
        }
    }

    async fn post_raw(state: &AppState, url: String, body: Vec<u8>) -> reqwest::Response {
        let mut req = state
            .http_client()
            .post(url)
            .header("Content-Type", "application/octet-stream")
            .body(body);
        for (k, v) in auth_headers(state) {
            req = req.header(k, v);
        }
        req.send().await.unwrap()
    }

    async fn get_json(state: &AppState, path: &str) -> Value {
        let base = state.read_cfg().unwrap().cloud.worker_url.clone();
        let mut req = state.http_client().get(format!("{base}{path}"));
        for (k, v) in auth_headers(state) {
            req = req.header(k, v);
        }
        req.send().await.unwrap().json().await.unwrap()
    }

    #[test]
    fn a_file_is_planned_as_numbered_parts_with_a_checksum_for_each_and_for_the_whole() {
        let dir = test_dir("plan");
        let path = dir.join("zip.bin");
        let data: Vec<u8> = (0..10_000u32).map(|i| (i % 253) as u8).collect();
        std::fs::write(&path, &data).unwrap();

        let plan = plan_parts(&path, 4096).unwrap();
        assert_eq!(plan.total_size, 10_000);
        assert_eq!(plan.sha256, sha256_file(&path).unwrap());
        let sizes: Vec<usize> = plan.parts.iter().map(|p| p.size).collect();
        assert_eq!(sizes, vec![4096, 4096, 1808]);
        assert_eq!(plan.parts[2].sha256, hex_string(&Sha256::digest(&data[8192..])));
        let joined: Vec<u8> = plan.parts.iter().flat_map(|p| read_part(&path, p).unwrap()).collect();
        assert_eq!(joined, data);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_weekly_rehearsal_proves_the_internet_backup_and_reports_missing_sales() {
        let cloud = Loopback::start("shop-01");
        let root = test_dir("rehearsal");
        let shop = register(&root.join("shop"), &cloud, "production");
        let level = || -> String {
            let db = shop.db.lock().unwrap();
            db.query_row("SELECT level FROM ops_status WHERE key='backup_test'", [], |r| r.get(0)).unwrap()
        };
        let now = 1_800_000_000;
        add_sales(&shop, 3);
        assert!(!restore_test_due(&shop, now), "nothing uploaded yet");
        block(upload_backup(&shop)).unwrap();
        assert!(restore_test_due(&shop, now));

        // Sales made after the backup are not missing from it.
        add_sales(&shop, 2);
        assert_eq!(block(rehearse_restore(&shop)).unwrap(), 3);
        block(run_restore_test(&shop, now));
        assert_eq!(level(), "ok");
        assert!(!restore_test_due(&shop, now + 6 * 86_400));
        assert!(restore_test_due(&shop, now + 7 * 86_400));
        assert_eq!(inspect_db(&shop.db.lock().unwrap()).unwrap().sale_count, 5, "the register is untouched");
        assert!(shop.pending_restore.lock().unwrap().is_none());

        // Another register's shorter history under the same name: receipts are missing.
        let other = register(&root.join("other"), &cloud, "production");
        add_sales(&other, 5);
        other.db.lock().unwrap().execute_batch("PRAGMA foreign_keys=OFF; DELETE FROM sales WHERE receipt_no = 2;").unwrap();
        block(upload_backup(&other)).unwrap();
        block(run_restore_test(&shop, now));
        assert_eq!(level(), "error");

        // No internet is not a broken backup.
        shop.config.write().unwrap().cloud.worker_url = "http://127.0.0.1:1".into();
        block(run_restore_test(&shop, now));
        assert_eq!(level(), "warn");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_restore_point_over_50_mb_uploads_in_parts_and_restores_on_a_new_register() {
        let cloud = Loopback::start("shop-01");
        let root = test_dir("large");
        let shop = register(&root.join("old"), &cloud, "production");
        add_sales(&shop, 5);
        {
            // Incompressible filler: the zipped restore point must exceed the 50 MB request limit.
            let db = shop.db.lock().unwrap();
            db.execute_batch("CREATE TABLE filler (id INTEGER PRIMARY KEY, blob BLOB);").unwrap();
            let mut chunk = vec![0u8; 1024 * 1024];
            for id in 0..72 {
                rand::rngs::OsRng.fill_bytes(&mut chunk);
                db.execute("INSERT INTO filler (id, blob) VALUES (?1, ?2)", rusqlite::params![id, &chunk]).unwrap();
            }
        }
        let up = block(upload_backup(&shop)).unwrap();
        assert!(up["bytes"].as_u64().unwrap() > 50 * 1024 * 1024, "{up}");
        assert!(up["parts"].as_u64().unwrap() >= 5, "{up}");

        add_sales(&shop, 2);

        let fresh = register(&root.join("new"), &cloud, "production");
        let preview = block(preview_latest_restore(&fresh)).unwrap();
        assert_eq!(preview["snapshot"]["sale_count"], 5);
        assert_eq!(preview["snapshot"]["last_receipt_no"], 5);
        assert_eq!(preview["would_lose_sales"], false);
        let done = block(commit_staged_restore(&fresh, restore_options(&preview))).unwrap();
        assert_eq!(done["receipt_no_floor"], 5);
        {
            let restored = fresh.db.lock().unwrap();
            let summary = inspect_db(&restored).unwrap();
            assert_eq!((summary.sale_count, summary.last_receipt_no), (5, 5));
            assert!(summary.has_config_snapshot);
            assert!(db::get_meta(&restored, "config_snapshot").unwrap().unwrap().contains("Obchod U Parku"));
            let eet_rows: i64 = restored.query_row("SELECT COUNT(*) FROM eet_outbox", [], |r| r.get(0)).unwrap();
            assert_eq!(eet_rows, 5);
            let filler: i64 = restored.query_row("SELECT COUNT(*) FROM filler", [], |r| r.get(0)).unwrap();
            assert_eq!(filler, 72);
            assert_eq!(db::next_receipt_no(&restored).unwrap(), 6, "numbering continues after the restored receipts");
        }
        add_sales(&fresh, 1);
        let newest: i64 = fresh.db.lock().unwrap().query_row("SELECT MAX(receipt_no) FROM sales", [], |r| r.get(0)).unwrap();
        assert_eq!(newest, 6, "the restored register keeps selling");
    }

    #[test]
    fn an_interrupted_upload_leaves_the_previous_restore_point_intact() {
        let cloud = Loopback::start("shop-01");
        let root = test_dir("interrupted");
        let shop = register(&root.join("old"), &cloud, "production");
        add_sales(&shop, 3);
        block(upload_backup_in_parts(&shop, 4096)).unwrap();
        add_sales(&shop, 2);

        let partial = b"first part of a restore point that never finished".to_vec();
        let url = format!(
            "{}/api/backup/part?upload=interrupted00000000000000000001&index=0&mode=production&sha256={}",
            cloud.url,
            hex_string(&Sha256::digest(&partial))
        );
        assert!(block(post_raw(&shop, url, partial)).status().is_success());

        let fresh = register(&root.join("new"), &cloud, "production");
        let preview = block(preview_latest_restore(&fresh)).unwrap();
        assert_eq!(preview["snapshot"]["sale_count"], 3, "the last complete restore point is still served");
        assert_eq!(block(get_json(&shop, "/api/backups?mode=production"))["backups"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn a_part_that_does_not_match_its_checksum_is_refused_and_nothing_is_published() {
        let cloud = Loopback::start("shop-01");
        let root = test_dir("tampered");
        let shop = register(&root.join("old"), &cloud, "production");
        add_sales(&shop, 2);
        let url = format!(
            "{}/api/backup/part?upload=tampered0000000000000000000001&index=0&mode=production&sha256={}",
            cloud.url,
            hex_string(&Sha256::digest(b"original bytes"))
        );
        let resp = block(post_raw(&shop, url, b"tampered bytes".to_vec()));
        assert_eq!(resp.status(), reqwest::StatusCode::BAD_REQUEST);

        let fresh = register(&root.join("new"), &cloud, "production");
        assert!(block(preview_latest_restore(&fresh)).is_err(), "no restore point was published");
    }

    #[test]
    fn a_production_restore_point_is_never_offered_to_a_playground_register() {
        let cloud = Loopback::start("shop-01");
        let root = test_dir("modes");
        let shop = register(&root.join("old"), &cloud, "production");
        add_sales(&shop, 2);
        block(upload_backup(&shop)).unwrap();

        let playground = register(&root.join("play"), &cloud, "playground");
        let err = block(preview_latest_restore(&playground)).unwrap_err();
        assert!(err.contains("žádná záloha pro režim playground"), "{err}");
    }

    #[test]
    fn a_zip_from_an_older_register_restores() {
        let cloud = Loopback::start("shop-01");
        let root = test_dir("legacy");
        let old = register(&root.join("old"), &cloud, "production");
        add_sales(&old, 4);
        let job = root.join("job");
        std::fs::create_dir_all(&job).unwrap();
        let install = install_id(&old.db.lock().unwrap()).unwrap();
        let packed = pack_db_snapshot(
            &old.read_cfg().unwrap().db_path(),
            &job,
            "shop-01",
            &install,
            "production",
            &build_non_secret_config_snapshot(&old.read_cfg().unwrap()),
        )
        .unwrap();
        let (zip, name) = (packed.zip, packed.name);
        let url = format!("{}/api/backup?name={name}&mode=production", cloud.url);
        let body = std::fs::read(&zip).unwrap();
        assert!(block(post_raw(&old, url, body)).status().is_success());

        let fresh = register(&root.join("new"), &cloud, "production");
        let preview = block(preview_latest_restore(&fresh)).unwrap();
        assert_eq!(preview["snapshot"]["sale_count"], 4);
        block(commit_staged_restore(&fresh, restore_options(&preview))).unwrap();
        assert_eq!(inspect_db(&fresh.db.lock().unwrap()).unwrap().sale_count, 4);
    }

    #[test]
    fn manifest_names_the_install_and_the_snapshot_it_covers() {
        let plan = UploadPlan {
            total_size: 3,
            sha256: "ab".into(),
            parts: vec![PartPlan {
                index: 0,
                offset: 0,
                size: 3,
                sha256: "cd".into(),
            }],
        };
        let manifest: Value = serde_json::from_str(&manifest_json(
            "shop-01_production_2026-12-28_pc1.zip",
            "production",
            "pc1",
            &plan,
            "2026-12-28T10:00:00+01:00",
            42,
        ))
        .unwrap();
        assert_eq!(manifest["install_id"], "pc1");
        assert_eq!(manifest["captured_at"], "2026-12-28T10:00:00+01:00");
        assert_eq!(manifest["last_receipt_no"], 42);
    }

    #[test]
    fn archive_with_other_bytes_under_the_same_name_is_reported_not_synced() {
        let cloud = Loopback::start("shop-01");
        let root = test_dir("archive_conflict");
        let first = register(&root.join("first"), &cloud, "production");
        let second = register(&root.join("second"), &cloud, "production");
        let name = "archive_production_2026.db.zip";
        let archive_dir = |state: &Arc<AppState>| state.read_cfg().unwrap().backup_dir().join("archive");
        std::fs::create_dir_all(archive_dir(&first)).unwrap();
        std::fs::write(archive_dir(&first).join(name), b"register A books").unwrap();
        std::fs::create_dir_all(archive_dir(&second)).unwrap();
        std::fs::write(archive_dir(&second).join(name), b"register B books").unwrap();

        assert_eq!(block(sync_archives(&first)).unwrap(), (1, 0));
        let err = block(sync_archives(&second)).expect_err("a different archive must not count as synced");
        assert!(err.contains(name), "the warning names the archive: {err}");
        assert_eq!(block(sync_archives(&first)).unwrap(), (0, 0), "the matching copy is already synced");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn concurrent_backups_run_one_after_another() {
        let cloud = Loopback::start("shop-01");
        let root = test_dir("concurrent");
        let shop = register(&root.join("old"), &cloud, "production");
        add_sales(&shop, 3);
        let (first, second) = block(async {
            tokio::join!(upload_backup_in_parts(&shop, 4096), upload_backup_in_parts(&shop, 4096))
        });
        first.unwrap();
        second.unwrap();
        let listed = block(get_json(&shop, "/api/backups?mode=production"));
        assert_eq!(listed["backups"].as_array().unwrap().len(), 1, "one restore point per name");
    }

    #[test]
    fn an_expired_restore_session_is_refused() {
        let cloud = Loopback::start("shop-01");
        let root = test_dir("expired");
        let shop = register(&root.join("old"), &cloud, "production");
        add_sales(&shop, 2);
        block(upload_backup(&shop)).unwrap();

        let fresh = register(&root.join("new"), &cloud, "production");
        let preview = block(preview_latest_restore(&fresh)).unwrap();
        if let Some(pending) = fresh.pending_restore.lock().unwrap().as_mut() {
            pending.created_at = OffsetDateTime::now_utc() - time::Duration::seconds(RESTORE_SESSION_TTL_SECS + 60);
        }
        let err = block(commit_staged_restore(&fresh, restore_options(&preview))).unwrap_err();
        assert!(err.to_string().contains("vypršel"), "{err}");
    }
}
