# 08 · F08 (P1) — Damaged database or config shows only a blank browser

## Problem

If the config or database cannot be opened, the program exits. The shopkeeper sees "page cannot be displayed", and a config error is not even logged.

## Result

A small emergency page in Czech explains the problem and offers one button: restore the newest good backup. The damaged database is renamed, never deleted.

## Know this first

- After a restore, receipt numbers jump by 1000. This is intended: the damaged database may contain newer receipts, and a number must never be used twice.
- If a fresh update cannot start, the program still exits, so the watchdog can roll it back.
- The `deploy/watchdog.ps1` part was **not run on Windows**. See the Windows check below.

## Before you start

- Brief 07 is finished and committed.
- `git status --short` prints nothing.

## Files

- `.gitignore`
- `deploy/watchdog.ps1`
- `pos-app/src/main.rs`
- `pos-app/src/recovery.rs` (new)

## Step 1 — make the 8 edits

Easiest way (check first, then apply):

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F08
```

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F08 --apply
```

If Python is not available, do the edits by hand, exactly as listed under **Edits** at the end of this file. If anything prints `STOP`, stop and report it.

## Step 2 — run the checks

```bash
cargo test -p pos
```

Expected: `test result: ok. 142 passed; 0 failed`. (Linux needs the package `libudev-dev`.)

## Step 3 — try it

1. Run `cargo run -p pos`, make one sale, wait until `target/debug/backups/` contains a file `pos_playground_….db` (up to 2 minutes), stop the app.
2. Damage the test database:

```bash
printf garbagegarbagegarbage | dd of=target/debug/pos_playground.db conv=notrunc
```

3. Start the app again → page "Pokladnu se nepodařilo spustit" with the button. Press it → the app exits with code 42. Start it again → the old sale is there and selling works.

**Windows check (required before release):** on a test PC with `install.ps1` done, damage `pos_playground.db` the same way and leave the emergency page open for 2 minutes. The watchdog must not kill it (`logs\watchdog.log` has no "terminating hung process").

## Step 4 — commit

```bash
git add -A
```

```bash
git commit -m "Fix F08: Damaged database or config shows only a blank browser"
```

## Do NOT

- Do not change any other file, and do not "clean up" nearby code.
- Do not edit, skip or delete a failing test. If a test fails, stop and report its full output.

---

## Edits

Each FIND text occurs exactly once in the file. Copy every character, including spaces.

#### Edit 1 — `.gitignore`

FIND:

`````text
*.db
*.db-shm
*.db-wal
*.p12.bak
*.exe.new
*.exe.old
`````

REPLACE WITH:

`````text
*.db
*.db-shm
*.db-wal
*.db.damaged-*
*.p12.bak
*.exe.new
*.exe.old
`````

#### Edit 2 — `deploy/watchdog.ps1`

FIND:

`````text
    return 8080
}

function Get-PosReadyInfo([int]$port) {
    try {
        $resp = Invoke-WebRequest -Uri "http://127.0.0.1:$port/api/ready" -UseBasicParsing -TimeoutSec 5
`````

REPLACE WITH:

`````text
    return 8080
}

# True only when a NEW pos.exe is already in place and not yet confirmed. The
# marker file also exists (swapped=false) while an update is merely downloaded.
function Test-SwappedUpdate {
    if (-not (Test-Path $marker)) { return $false }
    try {
        $m = Get-Content -LiteralPath $marker -Raw | ConvertFrom-Json
        return ($m.swapped -eq $true)
    } catch {
        return $false
    }
}

function Get-PosReadyInfo([int]$port) {
    try {
        $resp = Invoke-WebRequest -Uri "http://127.0.0.1:$port/api/ready" -UseBasicParsing -TimeoutSec 5
`````

#### Edit 3 — `deploy/watchdog.ps1`

FIND:

`````text
        if ($body.ok -eq $true -and $body.db -eq "ok") {
            return $body
        }
        return $null
    } catch {
        return $null
`````

REPLACE WITH:

`````text
        if ($body.ok -eq $true -and $body.db -eq "ok") {
            return $body
        }
        # pos.exe shows its emergency page on purpose (damaged DB / config).
        # Keep it running so the shopkeeper can press "Obnovit poslední zálohu".
        # Never accept this while an update is waiting for confirmation.
        if ($body.recovery -eq $true -and -not (Test-SwappedUpdate)) {
            return $body
        }
        return $null
    } catch {
        return $null
`````

#### Edit 4 — `pos-app/src/main.rs`

FIND:

`````text
mod mailer;
mod ops;
mod receipt;
mod updater;
mod vat;
mod web;
`````

REPLACE WITH:

`````text
mod mailer;
mod ops;
mod receipt;
mod recovery;
mod updater;
mod vat;
mod web;
`````

#### Edit 5 — `pos-app/src/main.rs`

FIND:

`````text
    // tracing goes to a rotating file instead of stdout.
    let service_mode = std::env::args().any(|a| a == "--service");
    let lowspec = ops::lowspec();
    // Config loads first: service-mode file logging needs cfg log_dir.
    let config = Config::load_with_overrides().expect("config.toml must parse and validate");

    let env_filter = || {
        tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into())
    };
    if service_mode {
        let log_dir = config.log_dir();
        if let Err(e) = std::fs::create_dir_all(&log_dir) {
            eprintln!("cannot create log dir {}: {e}", log_dir.display());
        }
`````

REPLACE WITH:

`````text
    // tracing goes to a rotating file instead of stdout.
    let service_mode = std::env::args().any(|a| a == "--service");
    let lowspec = ops::lowspec();
    // Config loads first: service-mode file logging needs cfg log_dir. If it
    // fails, log to the default folder and show the emergency page.
    let config = match Config::load_with_overrides() {
        Ok(c) => c,
        Err(e) => {
            init_logging(service_mode, exe_dir().join("logs"));
            // Never print the parser's full error: it echoes config.toml content.
            let reason = match &e {
                config::ConfigError::Parse(p) => format!("config.toml: {}", p.message()),
                other => other.to_string(),
            };
            exit_if_update_pending(&reason);
            let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
            rt.block_on(recovery::serve(recovery::Recovery {
                reason,
                port: guess_port(),
                db: None,
            }));
            std::process::exit(1);
        }
    };
    init_logging(service_mode, config.log_dir());

    // Brief 06: manual runtime so POS_LOWSPEC=1 can cap worker threads at 2.
    let workers = if lowspec {
        2
    } else {
        std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4)
    };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .enable_all()
        .build()
        .expect("tokio runtime");
    rt.block_on(async_main(lowspec, config));
}

/// A freshly installed update that cannot start must EXIT, so watchdog.ps1 rolls
/// it back. The emergency page is only for a version that already worked.
fn exit_if_update_pending(reason: &str) {
    // The file also exists while an update is only downloaded (swapped=false).
    let swapped = std::fs::read_to_string(exe_dir().join("update_pending.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .map(|m| m["swapped"] == true)
        .unwrap_or(false);
    if swapped {
        tracing::error!("startup failed with an unconfirmed update: {reason}; exiting for rollback");
        std::process::exit(1);
    }
}

/// Port for the emergency page when config.toml itself cannot be parsed.
fn guess_port() -> u16 {
    std::fs::read_to_string(exe_dir().join("config.toml"))
        .unwrap_or_default()
        .lines()
        .find_map(|l| {
            let (key, value) = l.split_once('=')?;
            if key.trim() != "port" {
                return None;
            }
            value.split('#').next()?.trim().parse().ok()
        })
        .unwrap_or(80)
}

fn init_logging(service_mode: bool, log_dir: std::path::PathBuf) {
    let env_filter = || {
        tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into())
    };
    if service_mode {
        if let Err(e) = std::fs::create_dir_all(&log_dir) {
            eprintln!("cannot create log dir {}: {e}", log_dir.display());
        }
`````

#### Edit 6 — `pos-app/src/main.rs`

FIND:

`````text
    } else {
        tracing_subscriber::fmt().with_env_filter(env_filter()).init();
    }

    // Brief 06: manual runtime so POS_LOWSPEC=1 can cap worker threads at 2.
    let workers = if lowspec {
        2
    } else {
        std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4)
    };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .enable_all()
        .build()
        .expect("tokio runtime");
    rt.block_on(async_main(lowspec, config));
}

async fn async_main(lowspec: bool, config: Config) {
`````

REPLACE WITH:

`````text
    } else {
        tracing_subscriber::fmt().with_env_filter(env_filter()).init();
    }
}

async fn async_main(lowspec: bool, config: Config) {
`````

#### Edit 7 — `pos-app/src/main.rs`

FIND:

`````text
    // --- storage ---
    let db_path = config.db_path();
    let conn = db::open(&db_path).expect("open db");
    db::migrate(&conn).expect("migrate");
    db::seed_buttons(&conn, &rates, &config.ui.button_label_prefix, config.shop.default_typical_max_czk).expect("seed buttons");
    upsert_eet_config(&conn, &config);

    // --- hardware ---
`````

REPLACE WITH:

`````text
    // --- storage ---
    let db_path = config.db_path();
    let opened = db::open(&db_path).and_then(|conn| {
        db::migrate(&conn)?;
        db::seed_buttons(&conn, &rates, &config.ui.button_label_prefix, config.shop.default_typical_max_czk)?;
        Ok(conn)
    });
    let conn = match opened {
        Ok(c) => c,
        Err(e) => {
            let reason = format!("databáze {}: {e}", db_path.display());
            exit_if_update_pending(&reason);
            recovery::serve(recovery::Recovery {
                reason,
                port: config.server.port,
                db: Some(recovery::DbPaths {
                    db_path,
                    backup_dir: config.backup_dir(),
                    mode: cloud::backup_mode_tag(&config).to_string(),
                }),
            })
            .await;
            std::process::exit(1);
        }
    };
    upsert_eet_config(&conn, &config);

    // --- hardware ---
`````

#### Edit 8 — `pos-app/src/recovery.rs`

NEW FILE:

`````text
//! Emergency page shown when the register cannot start (unreadable config or
//! database). Without it the shopkeeper only sees "page cannot be displayed".
//!
//! It never repairs anything by itself: one button restores the newest verified
//! local backup, and the damaged files are moved aside, never deleted.

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use rusqlite::{Connection, OpenFlags};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Receipt numbers skipped after an emergency restore. The damaged database may
/// contain sales newer than the backup; reusing their numbers would create two
/// different receipts with the same number.
const RECEIPT_NO_GAP: i64 = 1000;

pub struct Recovery {
    pub reason: String,
    pub port: u16,
    /// None when the config itself is unreadable (nothing to restore).
    pub db: Option<DbPaths>,
}

pub struct DbPaths {
    pub db_path: PathBuf,
    pub backup_dir: PathBuf,
    pub mode: String,
}

/// Newest backup of this mode that passes an integrity check.
fn newest_good_backup(p: &DbPaths) -> Option<PathBuf> {
    let prefix = format!("pos_{}_", p.mode);
    let mut names: Vec<String> = std::fs::read_dir(&p.backup_dir)
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.starts_with(&prefix) && n.ends_with(".db"))
        .collect();
    names.sort();
    names
        .into_iter()
        .rev()
        .map(|n| p.backup_dir.join(n))
        .find(|path| {
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
                .and_then(|c| c.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0)))
                .map(|s| s == "ok")
                .unwrap_or(false)
        })
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// Move the damaged DB aside, put the newest good backup in its place and make
/// sure receipt numbers continue above anything the damaged DB may have used.
pub fn restore_newest_backup(p: &DbPaths) -> Result<String, String> {
    let backup = newest_good_backup(p).ok_or("žádná použitelná záloha nebyla nalezena")?;
    let stamp = time::OffsetDateTime::now_utc().unix_timestamp();

    // 1. Prepare the replacement completely BEFORE touching the damaged files.
    let staged = with_suffix(&p.db_path, ".restore");
    let _ = std::fs::remove_file(&staged);
    std::fs::copy(&backup, &staged).map_err(|e| format!("kopie zálohy selhala: {e}"))?;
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
        let floor = max_no.max(old_floor) + RECEIPT_NO_GAP;
        crate::db::set_meta(&conn, "receipt_no_floor", &floor.to_string())
            .map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT INTO ops_events (ts, level, code, subsystem, message) VALUES (?1, 'error', 'DB_RESTORED', 'db', ?2)",
            rusqlite::params![
                crate::db::now_rfc3339(),
                format!("databáze obnovena ze zálohy {}; číslování pokračuje od {}", backup.display(), floor + 1)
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

    // 2. Move the damaged files aside (never delete them).
    for suffix in ["", "-wal", "-shm"] {
        let from = with_suffix(&p.db_path, suffix);
        if from.exists() {
            let to = with_suffix(&p.db_path, &format!(".damaged-{stamp}{suffix}"));
            std::fs::rename(&from, &to).map_err(|e| format!("odložení poškozené databáze selhalo: {e}"))?;
        }
    }

    // 3. Activate the replacement.
    std::fs::rename(&staged, &p.db_path).map_err(|e| format!("aktivace zálohy selhala: {e}"))?;
    Ok(backup.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default())
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

async fn page(State(r): State<Arc<Recovery>>) -> Html<String> {
    let backup = r.db.as_ref().and_then(newest_good_backup);
    let action = match &backup {
        Some(b) => format!(
            r#"<p>Nejnovější použitelná záloha: <b>{}</b></p>
<p>Prodeje po této záloze budou v pokladně chybět. Schovejte si papírové účtenky.</p>
<button id="b">Obnovit poslední zálohu</button><p id="m"></p>
<script>
document.getElementById("b").onclick = async () => {{
  if (!confirm("Opravdu obnovit poslední zálohu?")) return;
  document.getElementById("b").disabled = true;
  document.getElementById("m").textContent = "Obnovuji, čekejte…";
  try {{
    const r = await fetch("/recovery/restore", {{ method: "POST", headers: {{ "X-Requested-With": "pos-ui" }} }});
    const d = await r.json();
    document.getElementById("m").textContent = r.ok ? "Hotovo. Pokladna se za chvíli spustí sama." : "Nepodařilo se: " + d.error;
    if (r.ok) setInterval(() => fetch("/api/config").then((x) => x.ok && location.reload()).catch(() => {{}}), 2000);
  }} catch (e) {{ document.getElementById("m").textContent = "Nepodařilo se spojit s pokladnou."; }}
}};
</script>"#,
            html_escape(&b.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default())
        ),
        None => "<p>Zavolejte podporu. Do té doby vystavujte účtenky ručně.</p>".to_string(),
    };
    Html(format!(
        r#"<!DOCTYPE html><html lang="cs"><head><meta charset="utf-8"><title>Pokladna — porucha</title>
<style>body{{font-family:system-ui,sans-serif;max-width:640px;margin:8vh auto;padding:0 20px;font-size:20px}}
button{{font-size:24px;padding:16px 24px}}small{{color:#666}}</style></head>
<body><h1>Pokladnu se nepodařilo spustit</h1>{action}
<p><small>Pro podporu: {}</small></p></body></html>"#,
        html_escape(&r.reason)
    ))
}

/// `recovery: true` tells watchdog.ps1 the process is alive on purpose, so it
/// must not kill it. `ok` stays false: this is NOT a healthy register.
async fn ready() -> Response {
    Json(json!({"ok": false, "recovery": true, "version": env!("CARGO_PKG_VERSION")})).into_response()
}

async fn restore(State(r): State<Arc<Recovery>>, headers: HeaderMap) -> Response {
    let from_ui = headers.get("x-requested-with").map(|v| v.as_bytes() == b"pos-ui").unwrap_or(false);
    if !from_ui {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "nepovolený požadavek"}))).into_response();
    }
    let Some(db) = r.db.as_ref() else {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "není co obnovit"}))).into_response();
    };
    match restore_newest_backup(db) {
        Ok(name) => {
            tracing::warn!("emergency restore from {name} done; restarting");
            tokio::spawn(async {
                tokio::time::sleep(std::time::Duration::from_millis(800)).await;
                std::process::exit(42);
            });
            Json(json!({"ok": true, "backup": name})).into_response()
        }
        Err(e) => {
            tracing::error!("emergency restore failed: {e}");
            (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e}))).into_response()
        }
    }
}

/// Serve the emergency page until the process is restarted.
pub async fn serve(r: Recovery) {
    tracing::error!("RECOVERY MODE: {}", r.reason);
    let addr = format!("127.0.0.1:{}", r.port);
    let app = Router::new()
        .route("/", get(page))
        .route("/admin", get(page))
        .route("/setup", get(page))
        .route("/api/ready", get(ready))
        .route("/recovery/restore", post(restore))
        .with_state(Arc::new(r));
    match tokio::net::TcpListener::bind(&addr).await {
        Ok(l) => {
            let _ = axum::serve(l, app).await;
        }
        Err(e) => tracing::error!("recovery page cannot bind {addr}: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
`````
