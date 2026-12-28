//! Emergency page shown when the register cannot start (unreadable config or
//! database). Without it the shopkeeper only sees "page cannot be displayed".
//!
//! It never repairs anything by itself: one button restores the newest verified
//! local backup, and the damaged files are moved aside, never deleted.

use axum::{
    extract::State,
    http::StatusCode,
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use rusqlite::{Connection, OpenFlags};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

/// Receipt numbers skipped after an emergency restore. The damaged database may
/// contain sales newer than the backup; reusing their numbers would create two
/// different receipts with the same number.
const RECEIPT_NO_GAP: i64 = 1000;

/// The emergency page is always local; the guard in `local_trust` enforces the rest.
const RECOVERY_HOST: &str = "127.0.0.1";

/// Written next to pos.exe on every healthy start. When config.toml is unreadable
/// the emergency page and the watchdog use it, so the installed address still works.
pub const LAST_PORT_FILE: &str = "last_listen_port";

pub struct Recovery {
    pub reason: String,
    pub port: u16,
    /// None when the config itself is unreadable (nothing to restore).
    pub db: Option<DbPaths>,
    /// Checked once per process: the watchdog polls the page every 15 s, and each
    /// check unpacks and verifies a whole database. A restart ends the process anyway.
    good_backup: OnceLock<Option<PathBuf>>,
    /// Prevents concurrent POST /api/recovery/restore calls from racing on
    /// pos.db.restore / pos.db.restore-journal.
    restoring: AtomicBool,
}

impl Recovery {
    pub fn new(reason: String, port: u16, db: Option<DbPaths>) -> Self {
        Recovery {
            reason,
            port,
            db,
            good_backup: OnceLock::new(),
            restoring: AtomicBool::new(false),
        }
    }

    fn newest_good(&self) -> Option<PathBuf> {
        self.good_backup
            .get_or_init(|| self.db.as_ref().and_then(newest_good_backup))
            .clone()
    }
}

#[derive(Clone)]
pub struct DbPaths {
    pub db_path: PathBuf,
    pub backup_dir: PathBuf,
    pub mode: String,
}

/// Scratch file used to open a candidate backup; removed after every check.
const SCRATCH_FILE: &str = "pos_recovery_check.tmp";

/// Plain SQLite bytes of a backup. Daily copies are ZIP files, older ones plain databases.
fn backup_bytes(path: &Path) -> Result<Vec<u8>, String> {
    let raw = std::fs::read(path).map_err(|e| e.to_string())?;
    if raw.starts_with(b"PK") {
        crate::archive::unzip_bytes(&raw)
    } else {
        Ok(raw)
    }
}

fn passes_quick_check(plain: &[u8], scratch: &Path) -> bool {
    if std::fs::write(scratch, plain).is_err() {
        return false;
    }
    let ok = Connection::open_with_flags(scratch, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .and_then(|c| c.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0)))
        .map(|s| s == "ok")
        .unwrap_or(false);
    let _ = std::fs::remove_file(scratch);
    ok
}

/// Newest backup of this mode (ZIP daily copy or plain file) that passes an integrity check.
fn newest_good_backup(p: &DbPaths) -> Option<PathBuf> {
    let prefix = format!("pos_{}_", p.mode);
    let mut names: Vec<String> = std::fs::read_dir(&p.backup_dir)
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.starts_with(&prefix) && (n.ends_with(".db") || n.ends_with(".db.zip")))
        .collect();
    names.sort();
    let scratch = p.backup_dir.join(SCRATCH_FILE);
    names
        .into_iter()
        .rev()
        .map(|n| p.backup_dir.join(n))
        .find(|path| backup_bytes(path).map(|plain| passes_quick_check(&plain, &scratch)).unwrap_or(false))
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

const RESTORE_JOURNAL_SUFFIX: &str = ".restore-journal";

/// Resume an emergency restore file swap that was interrupted by a power cut.
/// Returns `Ok(true)` if an interrupted swap was completed.
pub fn resume_interrupted_restore(db_path: &Path) -> Result<bool, String> {
    let journal = with_suffix(db_path, RESTORE_JOURNAL_SUFFIX);
    if !journal.exists() {
        return Ok(false);
    }
    let staged = with_suffix(db_path, ".restore");
    let stamp = std::fs::read_to_string(&journal)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .unwrap_or_else(|| time::OffsetDateTime::now_utc().unix_timestamp().to_string());

    if staged.exists() {
        for suffix in ["", "-wal", "-shm"] {
            let from = with_suffix(db_path, suffix);
            if from.exists() {
                let to = with_suffix(db_path, &format!(".damaged-{stamp}{suffix}"));
                if !to.exists() {
                    std::fs::rename(&from, &to)
                        .map_err(|e| format!("odložení poškozené databáze při dokončení obnovy selhalo: {e}"))?;
                } else {
                    let alt = with_suffix(db_path, &format!(".damaged-{stamp}-resumed{suffix}"));
                    std::fs::rename(&from, &alt)
                        .map_err(|e| format!("odložení poškozené databáze při dokončení obnovy selhalo: {e}"))?;
                }
            }
        }
        std::fs::rename(&staged, db_path)
            .map_err(|e| format!("dokončení aktivace zálohy selhalo: {e}"))?;
        let _ = std::fs::remove_file(&journal);
        tracing::warn!("resumed interrupted emergency restore for {}", db_path.display());
        return Ok(true);
    }

    // Staged file was already moved into place before the crash; clean up leftover journal.
    if db_path.exists() {
        let _ = std::fs::remove_file(&journal);
    }
    Ok(false)
}

/// Move the damaged DB aside, put the newest good backup in its place and make
/// sure receipt numbers continue above anything the damaged DB may have used.
pub fn restore_newest_backup(p: &DbPaths) -> Result<String, String> {
    let backup = newest_good_backup(p).ok_or("žádná použitelná záloha nebyla nalezena")?;
    let stamp = time::OffsetDateTime::now_utc().unix_timestamp();

    // 1. Prepare the replacement completely BEFORE touching the damaged files.
    let staged = with_suffix(&p.db_path, ".restore");
    let journal = with_suffix(&p.db_path, RESTORE_JOURNAL_SUFFIX);
    let _ = std::fs::remove_file(&staged);
    let plain = backup_bytes(&backup).map_err(|e| format!("kopie zálohy selhala: {e}"))?;
    std::fs::write(&staged, &plain).map_err(|e| format!("kopie zálohy selhala: {e}"))?;
    {
        let conn = Connection::open(&staged).map_err(|e| e.to_string())?;
        crate::db::migrate(&conn).map_err(|e| e.to_string())?;
        let max_no: i64 = conn
            .query_row("SELECT COALESCE(MAX(receipt_no), 0) FROM sales", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        let old_floor: i64 = crate::db::get_meta(&conn, "receipt_no_floor")
            .ok()
            .flatten()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let floor = max_no
            .max(old_floor)
            .checked_add(RECEIPT_NO_GAP)
            .ok_or_else(|| "přetečení číselné řady při nouzové obnově".to_string())?;
        crate::db::set_meta(&conn, "receipt_no_floor", &floor.to_string())
            .map_err(|e| e.to_string())?;
        let verified_floor = crate::db::get_meta(&conn, "receipt_no_floor")
            .map_err(|e| e.to_string())?
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(0);
        if verified_floor < floor {
            return Err("nepodařilo se ověřit číselnou řadu v připravené záloze".into());
        }
        let next_no = floor
            .checked_add(1)
            .ok_or_else(|| "přetečení číselné řady při nouzové obnově".to_string())?;
        conn.execute(
            "INSERT INTO ops_events (ts, level, code, subsystem, message) VALUES (?1, 'error', 'DB_RESTORED', 'db', ?2)",
            rusqlite::params![
                crate::db::now_rfc3339(),
                format!("databáze obnovena ze zálohy {}; číslování pokračuje od {next_no}", backup.display())
            ],
        )
        .map_err(|e| e.to_string())?;
        conn.execute_batch("PRAGMA journal_mode=DELETE;").map_err(|e| e.to_string())?;
    }
    std::fs::OpenOptions::new()
        .write(true)
        .open(&staged)
        .and_then(|f| f.sync_all())
        .map_err(|e| e.to_string())?;

    // 2. Write and sync the swap journal so a power cut during file rename resumes on boot.
    {
        use std::io::Write;
        let mut jf = std::fs::File::create(&journal)
            .map_err(|e| format!("zápis žurnálu obnovy selhal: {e}"))?;
        jf.write_all(stamp.to_string().as_bytes())
            .and_then(|_| jf.sync_all())
            .map_err(|e| format!("synchronizace žurnálu obnovy selhala: {e}"))?;
    }

    // 3. Move the damaged files aside (never delete them).
    for suffix in ["", "-wal", "-shm"] {
        let from = with_suffix(&p.db_path, suffix);
        if from.exists() {
            let to = with_suffix(&p.db_path, &format!(".damaged-{stamp}{suffix}"));
            std::fs::rename(&from, &to).map_err(|e| format!("odložení poškozené databáze selhalo: {e}"))?;
        }
    }

    // 4. Activate the replacement and clear the journal.
    std::fs::rename(&staged, &p.db_path).map_err(|e| format!("aktivace zálohy selhala: {e}"))?;
    let _ = std::fs::remove_file(&journal);
    Ok(backup.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default())
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// The failure branch always re-enables the button, so a refused, failed or
/// timed-out restore can be retried from the same page.
const RESTORE_SCRIPT: &str = r#"<script>
const b = document.getElementById("b"), m = document.getElementById("m");
const FAILED = "Obnovu se nepodařilo dokončit. Zkuste to prosím znovu. Pokud se chyba opakuje, zavolejte podporu. Do té doby vystavujte účtenky ručně.";
b.onclick = async () => {
  if (!confirm("Opravdu obnovit poslední zálohu?")) return;
  b.disabled = true;
  m.textContent = "Obnovuji, čekejte…";
  const abort = new AbortController();
  const timer = setTimeout(() => abort.abort(), 30000);
  try {
    const r = await fetch("/recovery/restore", { method: "POST", headers: { "X-Requested-With": "pos-ui" }, signal: abort.signal });
    if (!r.ok) throw new Error("HTTP " + r.status);
    m.textContent = "Hotovo. Pokladna se za chvíli spustí sama.";
    setInterval(() => fetch("/api/config").then((x) => x.ok && location.reload()).catch(() => {}), 2000);
  } catch (e) {
    m.textContent = FAILED;
    b.disabled = false;
  } finally {
    clearTimeout(timer);
  }
};
</script>"#;

async fn page(State(r): State<Arc<Recovery>>) -> Html<String> {
    let backup = r.newest_good();
    let action = match &backup {
        Some(b) => {
            let name = b.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            format!(
                r#"<p>Nejnovější použitelná záloha: <b>{}</b></p>
<p>Prodeje po této záloze budou v pokladně chybět. Schovejte si papírové účtenky.</p>
<button id="b">Obnovit poslední zálohu</button><p id="m" role="status"></p>
{}"#,
                html_escape(&name),
                RESTORE_SCRIPT
            )
        }
        None => "<p>Zavolejte podporu. Do té doby vystavujte účtenky ručně.</p>".to_string(),
    };
    Html(format!(
        r#"<!DOCTYPE html><html lang="cs"><head><meta charset="utf-8"><title>Pokladna — porucha</title>
<style>body{{font-family:"Segoe UI",system-ui,sans-serif;background:#d5dce6;color:#0f172a;margin:0;padding:8vh 20px;font-size:20px}}
main{{max-width:640px;margin:0 auto;background:#fff;border:2px solid #94a3b8;border-radius:12px;padding:24px;box-shadow:0 4px 14px rgba(15,23,42,.12)}}
h1{{margin-top:0;color:#b91c1c}}
button{{font-size:22px;font-weight:700;padding:16px 24px;background:#b91c1c;color:#fff;border:2px solid #991b1b;border-radius:8px;cursor:pointer}}
button:disabled{{background:#cbd5e1;color:#334155;border-color:#94a3b8;cursor:not-allowed}}
small{{color:#475569;font-weight:600}}</style></head>
<body><main><h1>Pokladnu se nepodařilo spustit</h1>{}
<p><small>Pro podporu: {}</small></p></main></body></html>"#,
        action,
        html_escape(&r.reason)
    ))
}

/// `recovery: true` tells watchdog.ps1 the process is alive on purpose, so it
/// must not kill it. `ok` stays false: this is NOT a healthy register.
async fn ready() -> Response {
    Json(json!({"ok": false, "recovery": true, "version": env!("CARGO_PKG_VERSION")})).into_response()
}

async fn restore(State(r): State<Arc<Recovery>>) -> Response {
    let Some(db) = r.db.clone() else {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "není co obnovit"}))).into_response();
    };
    if r.restoring
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return (
            StatusCode::CONFLICT,
            Json(json!({"error": "obnovení už probíhá, počkejte prosím"})),
        )
            .into_response();
    }
    // Detach the restore + completion lifecycle so an HTTP client disconnect
    // (e.g. 30 s browser abort) can never drop the restart or leave `restoring`
    // stuck at true.
    let (tx, rx) = tokio::sync::oneshot::channel::<Result<String, String>>();
    let rec_bg = r.clone();
    tokio::spawn(async move {
        let res = tokio::task::spawn_blocking(move || restore_newest_backup(&db)).await;
        match res {
            Ok(Ok(name)) => {
                tracing::warn!("emergency restore from {name} done; restarting");
                let _ = tx.send(Ok(name));
                tokio::time::sleep(std::time::Duration::from_millis(800)).await;
                std::process::exit(42);
            }
            Ok(Err(e)) => {
                rec_bg.restoring.store(false, Ordering::SeqCst);
                tracing::error!("emergency restore failed: {e}");
                let _ = tx.send(Err(e));
            }
            Err(e) => {
                rec_bg.restoring.store(false, Ordering::SeqCst);
                let msg = e.to_string();
                tracing::error!("emergency restore task failed: {msg}");
                let _ = tx.send(Err(msg));
            }
        }
    });
    match rx.await {
        Ok(Ok(name)) => Json(json!({"ok": true, "backup": name})).into_response(),
        Ok(Err(e)) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e}))).into_response(),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": "úloha obnovení byla přerušena"})),
        )
            .into_response(),
    }
}

/// Port written in config.toml's own `port = N` line, if that line is still readable.
fn port_line(text: &str) -> Option<u16> {
    text.lines().find_map(|l| {
        let (key, value) = l.split_once('=')?;
        if key.trim() != "port" {
            return None;
        }
        value.split('#').next()?.trim().parse::<u16>().ok().filter(|p| *p != 0)
    })
}

/// Remember the port of a healthy start (atomic write: temp file, then rename).
pub fn remember_listen_port(dir: &Path, port: u16) {
    use std::io::Write;
    let path = dir.join(LAST_PORT_FILE);
    let tmp = dir.join(format!("{LAST_PORT_FILE}.tmp"));
    let written = std::fs::File::create(&tmp)
        .and_then(|mut f| {
            f.write_all(port.to_string().as_bytes())?;
            f.sync_all()
        })
        .and_then(|_| std::fs::rename(&tmp, &path));
    if let Err(e) = written {
        tracing::warn!("cannot remember listen port {port}: {e}");
    }
}

/// Port for the emergency page when config.toml cannot be parsed: the port still
/// written in the config, then the port of the last healthy start, then 80.
pub fn emergency_port(dir: &Path) -> u16 {
    let from_config = std::fs::read_to_string(dir.join("config.toml")).ok().and_then(|t| port_line(&t));
    let remembered = std::fs::read_to_string(dir.join(LAST_PORT_FILE))
        .ok()
        .and_then(|t| t.trim().parse::<u16>().ok())
        .filter(|p| *p != 0);
    from_config.or(remembered).unwrap_or(80)
}

pub fn router(r: Recovery) -> Router {
    Router::new()
        .route("/", get(page))
        .route("/recovery", get(page))
        .route("/admin", get(page))
        .route("/setup", get(page))
        .route("/api/ready", get(ready))
        .route("/recovery/restore", post(restore))
        .layer(axum::middleware::from_fn(crate::local_trust::guard))
        .with_state(Arc::new(r))
}

/// Serve the emergency page until the process is restarted.
pub async fn serve(r: Recovery) {
    tracing::error!("RECOVERY MODE: {}", r.reason);
    let addr = match crate::config::loopback_listen_addr(RECOVERY_HOST, r.port) {
        Ok(addr) => addr,
        Err(e) => {
            tracing::error!("recovery page not started: {e}");
            return;
        }
    };
    match tokio::net::TcpListener::bind(&addr).await {
        Ok(l) => {
            let _ = axum::serve(l, router(r)).await;
        }
        Err(e) => tracing::error!("recovery page cannot bind {addr}: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run<F: std::future::Future>(fut: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(fut)
    }

    fn fixture_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pos_recovery_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn no_db(port: u16) -> Recovery {
        Recovery::new("config.toml: test".into(), port, None)
    }

    #[test]
    fn restore_uses_newest_good_backup_keeps_damaged_db_and_skips_receipt_numbers() {
        let dir = std::env::temp_dir().join(format!("pos_recovery_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let backups = dir.join("backups");
        std::fs::create_dir_all(&backups).unwrap();
        let mk = |name: &str, receipt_no: i64| {
            let c = Connection::open(backups.join(name)).unwrap();
            crate::db::migrate(&c).unwrap();
            c.execute(
                "INSERT INTO sales (receipt_no, ts, payment_method, total_hale) VALUES (?1, '2026-07-15T10:00:00+02:00', 'cash', 100)",
                [receipt_no],
            )
            .unwrap();
        };
        mk("pos_production_2026-07-14.db", 10);
        mk("pos_production_2026-07-15.db", 20);
        mk("pos_playground_2026-07-17.db", 99); // other mode: must be ignored
        std::fs::write(backups.join("pos_production_2026-07-16.db"), b"broken").unwrap();
        let p = DbPaths {
            db_path: dir.join("pos.db"),
            backup_dir: backups,
            mode: "production".into(),
        };
        std::fs::write(&p.db_path, b"garbage garbage garbage").unwrap();

        let used = restore_newest_backup(&p).unwrap();
        assert_eq!(used, "pos_production_2026-07-15.db");
        let c = crate::db::open(&p.db_path).unwrap();
        let max: i64 = c.query_row("SELECT MAX(receipt_no) FROM sales", [], |r| r.get(0)).unwrap();
        assert_eq!(max, 20);
        assert_eq!(crate::db::get_meta(&c, "receipt_no_floor").unwrap().as_deref(), Some("1020"));
        let damaged = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .any(|e| e.file_name().to_string_lossy().contains(".damaged-"));
        assert!(damaged, "the damaged database must be kept");
        drop(c);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_newer_backup_is_skipped_for_older_valid_one() {
        let dir = fixture_dir("older");
        let backups = dir.join("backups");
        std::fs::create_dir_all(&backups).unwrap();
        // The daily copy as the app writes it: a ZIP around the SQLite image.
        let image = dir.join("image.db");
        let c = Connection::open(&image).unwrap();
        crate::db::migrate(&c).unwrap();
        drop(c);
        let zipped = crate::archive::zip_bytes("pos_playground_2026-07-14.db", &std::fs::read(&image).unwrap()).unwrap();
        std::fs::write(backups.join("pos_playground_2026-07-14.db.zip"), zipped).unwrap();
        std::fs::write(backups.join("pos_playground_2026-07-15.db"), b"not sqlite at all").unwrap();
        std::fs::write(backups.join("pos_playground_2026-07-16.db.zip"), b"PK\x03\x04 damaged").unwrap();
        let p = DbPaths { db_path: dir.join("pos.db"), backup_dir: backups.clone(), mode: "playground".into() };
        assert_eq!(newest_good_backup(&p), Some(backups.join("pos_playground_2026-07-14.db.zip")));
        assert_eq!(restore_newest_backup(&p).unwrap(), "pos_playground_2026-07-14.db.zip");
        let restored = crate::db::open(&p.db_path).unwrap();
        assert_eq!(crate::db::get_meta(&restored, "receipt_no_floor").unwrap().as_deref(), Some("1000"));
        drop(restored);
        assert!(!backups.join(SCRATCH_FILE).exists(), "scratch copies are removed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn emergency_page_is_served_on_every_entry_point() {
        run(async {
            let addr = crate::local_trust::test_support::serve(router(no_db(0))).await;
            let local = format!("127.0.0.1:{}", addr.port());
            for path in ["/", "/recovery", "/admin", "/setup"] {
                assert_eq!(crate::local_trust::test_support::status(addr, "GET", path, &local, "").await, 200, "{path}");
            }
            assert_eq!(crate::local_trust::test_support::status(addr, "GET", "/nope", &local, "").await, 404);
        });
    }

    #[test]
    fn emergency_router_enforces_local_trust_contract() {
        run(crate::local_trust::test_support::assert_local_trust(router(no_db(0)), "/recovery/restore"));
    }

    #[test]
    fn emergency_page_restore_button_is_reenabled_on_failure() {
        let dir = fixture_dir("page");
        let backups = dir.join("backups");
        std::fs::create_dir_all(&backups).unwrap();
        let c = Connection::open(backups.join("pos_playground_2026-07-14.db")).unwrap();
        crate::db::migrate(&c).unwrap();
        drop(c);
        let r = Recovery::new(
            "databáze: test".into(),
            0,
            Some(DbPaths { db_path: dir.join("pos.db"), backup_dir: backups, mode: "playground".into() }),
        );
        let Html(body) = run(page(State(Arc::new(r))));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(body.contains(RESTORE_SCRIPT), "the restore script must be served with the button");
        assert!(body.contains("pos_playground_2026-07-14.db"));
        let script = RESTORE_SCRIPT;
        let catch_at = script.find("} catch (e) {").expect("failure branch");
        let finally_at = script.find("} finally {").expect("finally branch");
        let reenable_at = script.find("b.disabled = false;").expect("button re-enabled");
        assert!(catch_at < reenable_at && reenable_at < finally_at, "re-enable must sit in the failure branch");
        assert!(script.contains("X-Requested-With\": \"pos-ui\""), "restore POST must carry the UI header");
        assert!(script.contains("abort.abort()"), "a delayed response must time out");
    }

    #[test]
    fn emergency_port_prefers_config_text_then_persisted_port_then_80() {
        let dir = fixture_dir("port");
        assert_eq!(emergency_port(&dir), 80, "nothing known: default 80");

        std::fs::write(dir.join("config.toml"), "[server]\nport = 9090 # shop\n[broken").unwrap();
        assert_eq!(emergency_port(&dir), 9090, "readable port text wins");

        std::fs::write(dir.join("config.toml"), "[server\n???").unwrap();
        remember_listen_port(&dir, 8181);
        assert_eq!(emergency_port(&dir), 8181, "corrupt config without port text uses the persisted port");
        assert_eq!(std::fs::read_to_string(dir.join(LAST_PORT_FILE)).unwrap(), "8181");

        remember_listen_port(&dir, 8282);
        assert_eq!(emergency_port(&dir), 8282, "the newest healthy start wins");

        std::fs::write(dir.join(LAST_PORT_FILE), "0").unwrap();
        assert_eq!(emergency_port(&dir), 80, "port 0 is never used for the emergency page");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn emergency_page_answers_on_the_persisted_port() {
        let dir = fixture_dir("serve");
        std::fs::write(dir.join("config.toml"), "[server\n").unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        remember_listen_port(&dir, port);
        let chosen = emergency_port(&dir);
        assert_eq!(chosen, port);
        run(async move {
            let l = tokio::net::TcpListener::bind(format!("127.0.0.1:{chosen}")).await.unwrap();
            tokio::spawn(async move {
                let _ = axum::serve(l, router(no_db(chosen))).await;
            });
            let body = reqwest::get(format!("http://127.0.0.1:{chosen}/recovery")).await.unwrap();
            assert_eq!(body.status(), 200);
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn interrupted_emergency_swap_resumes_cleanly_at_boot() {
        let dir = fixture_dir("resume_swap");
        let db_path = dir.join("pos.db");
        let staged = with_suffix(&db_path, ".restore");
        let journal = with_suffix(&db_path, RESTORE_JOURNAL_SUFFIX);

        // Prepare a valid staged DB with receipt_no_floor=1050.
        let c = Connection::open(&staged).unwrap();
        crate::db::migrate(&c).unwrap();
        crate::db::set_meta(&c, "receipt_no_floor", "1050").unwrap();
        drop(c);

        // Simulate power cut right after writing journal while damaged DB is still at pos.db.
        std::fs::write(&db_path, b"corrupted db bytes").unwrap();
        std::fs::write(&journal, "1700000000").unwrap();

        assert!(resume_interrupted_restore(&db_path).unwrap());
        assert!(!journal.exists(), "journal cleared after resume");
        assert!(!staged.exists(), "staged file activated");
        let restored = crate::db::open(&db_path).unwrap();
        assert_eq!(crate::db::get_meta(&restored, "receipt_no_floor").unwrap().as_deref(), Some("1050"));
        assert!(with_suffix(&db_path, ".damaged-1700000000").exists(), "damaged db preserved");
        drop(restored);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_restore_returns_conflict() {
        let dir = fixture_dir("conflict");
        let rec = Arc::new(Recovery::new(
            "test".into(),
            8080,
            Some(DbPaths {
                db_path: dir.join("pos.db"),
                backup_dir: dir.join("backups"),
                mode: "playground".into(),
            }),
        ));
        // Simulate a restore already in flight.
        rec.restoring.store(true, Ordering::SeqCst);
        run(async move {
            let resp = restore(State(rec)).await;
            assert_eq!(resp.status(), StatusCode::CONFLICT);
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn canceled_restore_request_still_clears_restoring_flag_on_failure() {
        let dir = fixture_dir("cancel_clear");
        let rec = Arc::new(Recovery::new(
            "test".into(),
            8080,
            Some(DbPaths {
                db_path: dir.join("pos.db"),
                backup_dir: dir.join("empty_backups"),
                mode: "playground".into(),
            }),
        ));
        run(async {
            // Start restore and immediately drop the HTTP handler future (simulating client abort).
            let fut = restore(State(rec.clone()));
            drop(fut);
            // Actually drive it once then cancel mid-flight via select!
            let rec2 = rec.clone();
            tokio::select! {
                _ = restore(State(rec2)) => {}
                _ = tokio::task::yield_now() => {}
            }
            // Wait briefly for detached background task to finish failing (no backups) and reset flag.
            for _ in 0..50 {
                if !rec.restoring.load(Ordering::SeqCst) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            assert!(
                !rec.restoring.load(Ordering::SeqCst),
                "detached restore job must clear restoring flag even when HTTP request is canceled"
            );
        });
        let _ = std::fs::remove_dir_all(&dir);
    }
}
