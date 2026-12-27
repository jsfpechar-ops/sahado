//! POS appliance entry point: config -> SQLite (WAL) -> hardware -> EET worker
//! -> mailer scheduler -> axum on 127.0.0.1:8080 (playground default).

mod archive;
mod ares;
mod cloud;
mod config;
mod db;
mod eet;
mod hardware;
mod local_trust;
mod logfile;
mod mailer;
mod ops;
mod qrpay;
mod receipt;
mod recovery;
mod salelog;
mod updater;
mod vat;
mod web;

use config::Config;
use hardware::HardwareAdapter;
use rusqlite::Connection;
use std::sync::{Arc, Mutex, RwLock};
use time::OffsetDateTime;

pub struct AppState {
    pub config: RwLock<Config>,
    pub db: Mutex<Connection>,
    pub hardware: Arc<dyn HardwareAdapter>,
    /// Live hub for optional serial (COM / USB-VCP) barcode scanners.
    pub scanner: Arc<hardware::scanner::ScannerHub>,
    /// Active EET signer (None until a valid cert is loaded -> waiting_for_cert).
    pub signer: RwLock<Option<eet::signer::Signer>>,
    /// Last results of cloud-loop actions (health/backup/update), shown on /admin.
    pub cloud_status: RwLock<serde_json::Value>,
    /// Short-lived staged restore session created by POST /api/admin/restore-preview.
    pub pending_restore: Mutex<Option<cloud::PendingRestore>>,
    /// Serializes cloud backup uploads and restore downloads/commits, so two jobs
    /// never write the same restore point or staging file.
    pub cloud_jobs: tokio::sync::Mutex<()>,
    http: reqwest::Client,
}

/// Limit for one big transfer (backup, update). The client-wide 30 s limit covers
/// the WHOLE request, so a 40 MB backup would need a 10 Mbit/s upload line.
pub const BIG_TRANSFER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15 * 60);

impl AppState {
    pub fn http_client(&self) -> reqwest::Client {
        self.http.clone()
    }
    /// Read guard for the configuration (clone values out before any .await).
    pub fn cfg(&self) -> std::sync::RwLockReadGuard<'_, Config> {
        self.config.read().unwrap()
    }
}

/// Load (or reload) the EET signer from the configured .p12. On any failure the
/// register stays reachable in a clearly marked degraded state (`eet_signer` =
/// error) and the outbox queues receipts as `waiting_for_cert`.
pub fn reload_signer(state: &AppState) {
    let (path, password) = {
        let cfg = state.config.read().unwrap();
        (
            cfg.resolve_path(&cfg.eet.cert_path),
            cfg.eet.cert_password.clone(),
        )
    };
    let result = if path.as_os_str().is_empty() || password.is_empty() {
        Err(eet::EetError::Cert(
            "chybí cesta k certifikátu nebo heslo (.p12)".into(),
        ))
    } else {
        std::fs::read(&path)
            .map_err(|e| eet::EetError::Cert(e.to_string()))
            .and_then(|bytes| eet::signer::Signer::from_p12(&bytes, &password))
    };
    match result {
        Ok(signer) => {
            tracing::info!("EET signer loaded from {}", path.display());
            *state.signer.write().unwrap() = Some(signer);
            ops::set_status(state, "eet_signer", "ok", None, "EET certifikát načten");
        }
        Err(e) => {
            tracing::warn!("EET signer NOT loaded ({e}); outbox will wait_for_cert");
            *state.signer.write().unwrap() = None;
            ops::set_status(
                state,
                "eet_signer",
                "error",
                Some(ops::Code::EetCertMissing.as_str()),
                &format!("chybí platný EET certifikát ({e}) — nahrajte jej v /admin"),
            );
            ops::record(
                state,
                "error",
                ops::Code::EetCertMissing.as_str(),
                "eet",
                &format!("EET certifikát nebyl načten ({e}) — nouzový režim waiting_for_cert"),
            );
        }
    }
}

/// reqwest client with the official EET Root/Sub CA certs pinned in addition
/// to the system/webpki roots (docs/eet2/*.crt|*.pem, per mode).
fn build_http_client(cfg: &Config) -> reqwest::Client {
    let mut builder = reqwest::Client::builder().use_rustls_tls();
    let ca_files: &[&str] = if cfg.is_playground() {
        &[
            "docs/eet2/ca_eet-root_cert-playground.crt",
            "docs/eet2/ca_eet-sub_cert-playground.crt",
        ]
    } else {
        &[
            "docs/eet2/ca_eet-root_prod.pem",
            "docs/eet2/ca_eet-sub_prod.pem",
        ]
    };
    for f in ca_files {
        for base in [std::path::PathBuf::from("."), exe_dir()] {
            let p = base.join(f);
            if let Ok(pem) = std::fs::read(&p) {
                if let Ok(cert) = reqwest::Certificate::from_pem(&pem) {
                    builder = builder.add_root_certificate(cert);
                }
            }
        }
    }
    builder = builder
        .connect_timeout(std::time::Duration::from_secs(5))
        .timeout(std::time::Duration::from_secs(30));
    // Brief 06 (low-spec profile): fewer idle pooled sockets = less RAM.
    if ops::lowspec() {
        builder = builder
            .pool_max_idle_per_host(2)
            .pool_idle_timeout(Some(std::time::Duration::from_secs(10)));
    }
    builder.build().expect("http client")
}

fn exe_dir() -> std::path::PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| std::path::PathBuf::from("."))
}

fn upsert_eet_config(conn: &Connection, cfg: &Config) {
    let now = db::now_rfc3339();
    let _ = conn.execute(
        r#"INSERT INTO eet_config (id, eic, evidencni_jednotka, pokladni_zarizeni, cert_path, cert_not_after, cert_updated_at)
           VALUES (1, ?1, ?2, ?3, ?4, NULL, ?5)
           ON CONFLICT(id) DO UPDATE SET
               eic = excluded.eic,
               evidencni_jednotka = excluded.evidencni_jednotka,
               pokladni_zarizeni = excluded.pokladni_zarizeni,
               cert_path = excluded.cert_path"#,
        rusqlite::params![
            cfg.eet.eic,
            cfg.eet.evidencni_jednotka,
            cfg.eet.pokladni_zarizeni,
            cfg.eet.cert_path,
            now
        ],
    );
}

fn main() {
    // --version smoke test (used by the OTA updater before swapping binaries).
    if std::env::args().any(|a| a == "--version" || a == "-V") {
        println!("pos {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    // C-7: anchor the CWD to the executable's directory BEFORE loading config —
    // Windows Scheduled Tasks / services start in C:\Windows\System32, which
    // would break every relative data_dir / cert_path.
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let _ = std::env::set_current_dir(dir);
        }
    }
    // Brief 05: `--service` parsed before anything else — in service mode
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
            rt.block_on(recovery::serve(recovery::Recovery::new(
                reason,
                recovery::emergency_port(&exe_dir()),
                None,
            )));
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

fn init_logging(service_mode: bool, log_dir: std::path::PathBuf) {
    let env_filter = || {
        tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into())
    };
    if service_mode {
        if let Err(e) = std::fs::create_dir_all(&log_dir) {
            eprintln!("cannot create log dir {}: {e}", log_dir.display());
        }
        let log_path = log_dir.join("pos.log");
        match logfile::RotatingWriter::new(
            log_path.clone(),
            logfile::default_max_bytes(),
            logfile::default_keep(),
        ) {
            Ok(writer) => {
                tracing_subscriber::fmt()
                    .with_env_filter(env_filter())
                    .with_writer(move || writer.clone())
                    .init();
                tracing::info!("service mode: file logging to {}", log_path.display());
            }
            Err(e) => {
                // fall back to stdout so the service still logs somewhere
                tracing_subscriber::fmt().with_env_filter(env_filter()).init();
                tracing::warn!("cannot open log file {log_path:?}: {e}; logging to stdout");
            }
        }
    } else {
        tracing_subscriber::fmt().with_env_filter(env_filter()).init();
    }
}

async fn async_main(lowspec: bool, config: Config) {
    let _ = lowspec; // consumed via ops::lowspec() where needed
    // Golden VAT self-check against the CONFIGURED rates: a config edit that
    // breaks the tax math crashes here at boot, never at checkout.
    let rates = config::VatRates::from_cfg(&config.vat).expect("VAT rates must validate");
    vat::self_check(&rates).expect("VAT self-check failed");
    tracing::info!("VAT self-check OK (basic={}%, reduced={}%, exempt=0%)", rates.basic, rates.reduced);
    let mode = if config.is_playground() { "PLAYGROUND" } else { "PRODUCTION" };
    tracing::info!("starting POS in {mode} mode, mock_hardware={}", config.server.mock_hardware);

    // --- storage ---
    let db_path = config.db_path();
    let opened = db::open(&db_path).and_then(|conn| {
        db::migrate(&conn)?;
        if !config.is_playground() {
            // A problem with the test data must never stop the real register.
            match db::take_goods_from_test_db(&conn, &config.resolve_path(&config.paths.data_dir).join(&config.paths.db_playground)) {
                Ok(true) => tracing::info!("goods prepared in test mode were taken over"),
                Ok(false) => {}
                Err(e) => tracing::warn!("goods from test mode could not be taken over: {e}"),
            }
        }
        db::seed_buttons(&conn, &rates, &config.ui.button_label_prefix, config.shop.default_typical_max_czk)?;
        if db::apply_vat_rate_change(&conn, &rates)? {
            tracing::warn!("VAT rates changed: buttons and barcodes moved to {} % / {} %", rates.basic, rates.reduced);
        }
        Ok(conn)
    });
    let conn = match opened {
        Ok(c) => c,
        Err(e) => {
            let reason = format!("databáze {}: {e}", db_path.display());
            exit_if_update_pending(&reason);
            recovery::serve(recovery::Recovery::new(
                reason,
                config.server.port,
                Some(recovery::DbPaths {
                    db_path,
                    backup_dir: config.backup_dir(),
                    mode: cloud::backup_mode_tag(&config).to_string(),
                }),
            ))
            .await;
            std::process::exit(1);
        }
    };
    upsert_eet_config(&conn, &config);

    // --- hardware ---
    let hardware: Arc<dyn HardwareAdapter> = if config.server.mock_hardware {
        Arc::new(hardware::mock::MockHardware::new(&config.log_dir()).expect("mock hw"))
    } else {
        // Real hardware (USB spooler / serial / TCP printer, drawer, pole display)
        Arc::new(hardware::windows_shop::WindowsShopHardware::new(&config.hardware))
    };
    let scanner = hardware::scanner::ScannerHub::new();
    scanner.reconfigure(&config.hardware, !config.server.mock_hardware);

    let state = Arc::new(AppState {
        http: build_http_client(&config),
        config: RwLock::new(config),
        db: Mutex::new(conn),
        hardware,
        scanner,
        signer: RwLock::new(None),
        cloud_status: RwLock::new(serde_json::json!({})),
        pending_restore: Mutex::new(None),
        cloud_jobs: tokio::sync::Mutex::new(()),
    });
    reload_signer(&state);
    // Boot timestamp in ops_status: /admin derives "uptime" from this row's
    // updated_at, so /api/admin/ops response shape stays unchanged (brief 02).
    ops::set_status(&state, "boot", "ok", None, "pos.exe start");
    let settings_problem = state.cfg().settings_problem.clone();
    match settings_problem {
        Some(msg) => {
            let level = if state.cfg().settings_lost { "error" } else { "warn" };
            tracing::error!("{msg}");
            ops::record(&state, level, "SETTINGS_DAMAGED", "config", &msg);
            ops::set_status(&state, "settings", level, Some("SETTINGS_DAMAGED"), &msg);
        }
        None => ops::set_status(&state, "settings", "ok", None, "nastavení načteno"),
    }

    // record cert expiry into eet_config for the admin page / alerts
    {
        let info = {
            let cfg = state.config.read().unwrap();
            let path = cfg.resolve_path(&cfg.eet.cert_path);
            std::fs::read(&path)
                .ok()
                .and_then(|b| eet::p12val::inspect(&b, &cfg.eet.cert_password).ok())
        };
        match info {
            Some(info) => {
                let na = OffsetDateTime::from_unix_timestamp(info.not_after_unix)
                    .map(|d| d.format(&time::format_description::well_known::Rfc3339).unwrap())
                    .unwrap_or_default();
                let db = state.db.lock().unwrap();
                let now = db::now_rfc3339();
                let _ = db.execute(
                    "UPDATE eet_config SET cert_not_after=?1, cert_updated_at=?2 WHERE id=1",
                    rusqlite::params![na, now],
                );
                let days_left = (info.not_after_unix - OffsetDateTime::now_utc().unix_timestamp()) / 86400;
                tracing::info!("EET cert CN={:?} valid until {} ({} days left)", info.subject_cn, na, days_left);
            }
            None => {
                // H-8b: no readable cert -> clear any stale expiry date so
                // /admin never shows a dead certificate's validity.
                let db = state.db.lock().unwrap();
                let _ = db.execute("UPDATE eet_config SET cert_not_after = NULL WHERE id = 1", []);
            }
        }
    }

    // Brief 03: fast local boot self-checks (db / cert / disk / ram); live
    // hardware probing runs immediately in background via watch_hardware so
    // an unplugged TCP printer or COM port never delays HTTP startup.
    ops::boot_self_check_fast(&state);

    // Before anything listens: the shopkeeper only sees a few seconds longer start.
    ops::update_before_opening(&state).await;
    tokio::spawn(ops::watch_for_morning_wake(state.clone()));

    // --- background workers ---
    tokio::spawn(eet::worker::run_outbox_worker(state.clone()));
    tokio::spawn(mailer::run_mail_scheduler(state.clone()));
    tokio::spawn(cloud::run_cloud_loop(state.clone()));
    tokio::spawn(salelog::run_sale_copy_loop(state.clone()));
    // Brief 03: consolidated ops loop (health refresh + maintenance-window updates).
    tokio::spawn(ops::run_ops_loop(state.clone()));
    tokio::spawn(ops::watch_hardware(state.clone()));

    // --- web server ---
    // Retry bind briefly in case the previous pos.exe is still releasing the port
    // during a fast watchdog restart (exit 42).
    let (bind, port) = {
        let cfg = state.cfg();
        (cfg.server.bind.clone(), cfg.server.port)
    };
    let addr = config::loopback_listen_addr(&bind, port).unwrap_or_else(|e| panic!("{e}"));
    let mut last_err = None;
    let mut listener = None;
    for attempt in 1..=10 {
        match tokio::net::TcpListener::bind(&addr).await {
            Ok(l) => {
                listener = Some(l);
                break;
            }
            Err(e) => {
                tracing::warn!("bind {addr} attempt {attempt}/10 failed: {e}");
                last_err = Some(e);
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
        }
    }
    let listener = listener.unwrap_or_else(|| {
        panic!("bind {addr}: {}", last_err.unwrap());
    });
    if port != 0 {
        recovery::remember_listen_port(&exe_dir(), port);
    }
    // Under --service (watchdog.ps1), the EXTERNAL watchdog confirms any pending
    // OTA update only AFTER verifying HTTP /api/ready (SQLite + matching version)
    // and / (cashier UI). For manual standalone runs without the watchdog, verify
    // those same endpoints via a post-serve self-probe before clearing the marker.
    let under_watchdog = std::env::args().any(|a| a == "--service");
    if !under_watchdog {
        let port = state.config.read().unwrap().server.port;
        let http_probe = state.http_client();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            let ready_ok = http_probe
                .get(format!("http://127.0.0.1:{port}/api/ready"))
                .send()
                .await
                .map(|r| r.status().is_success())
                .unwrap_or(false);
            let cashier_ok = http_probe
                .get(format!("http://127.0.0.1:{port}/"))
                .send()
                .await
                .map(|r| r.status().is_success())
                .unwrap_or(false);
            if ready_ok && cashier_ok {
                updater::finalize_pending_update();
            }
        });
    }
    tracing::info!("listening on http://{addr} (db: {})", db_path.display());
    axum::serve(listener, web::router(state)).await.expect("serve");
}
