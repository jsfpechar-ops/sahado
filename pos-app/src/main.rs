//! POS appliance entry point: config -> SQLite (WAL) -> hardware -> EET worker
//! -> mailer scheduler -> axum on 127.0.0.1:8080 (playground default).

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::indexing_slicing))]

mod archive;
mod ares;
mod clock;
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
mod supervisor;
mod updater;
#[cfg(test)]
mod upgrade_tests;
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
    /// never write the same restore point or staging file. Arc-wrapped so blocking
    /// tasks own the guard through completion even if an HTTP request is cancelled.
    pub cloud_jobs: Arc<tokio::sync::Mutex<()>>,
    /// Wakeup signal for the background EET outbox worker (hint only; SQLite is authoritative).
    pub eet_notify: Arc<tokio::sync::Notify>,
    /// Wakeup signal for the background printer & cash-drawer worker.
    pub print_notify: Arc<tokio::sync::Notify>,
    /// Single latest-value slot + wakeup for the customer pole display worker.
    pub pole_slot: Mutex<Option<(String, String)>>,
    pub pole_notify: Arc<tokio::sync::Notify>,
    http: reqwest::Client,
}

/// Limit for one big transfer (backup, update). The client-wide 30 s limit covers
/// the WHOLE request, so a 40 MB backup would need a 10 Mbit/s upload line.
pub const BIG_TRANSFER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15 * 60);

impl AppState {
    pub fn http_client(&self) -> reqwest::Client {
        self.http.clone()
    }
    pub fn lock_db(&self) -> Result<std::sync::MutexGuard<'_, Connection>, String> {
        self.db
            .lock()
            .map_err(|_| "interní chyba zámku databáze — restartujte pokladnu".to_string())
    }
    pub fn read_cfg(&self) -> Result<std::sync::RwLockReadGuard<'_, Config>, String> {
        self.config
            .read()
            .map_err(|_| "interní chyba zámku konfigurace".to_string())
    }
    pub fn write_cfg(&self) -> Result<std::sync::RwLockWriteGuard<'_, Config>, String> {
        self.config
            .write()
            .map_err(|_| "interní chyba zámku konfigurace".to_string())
    }
    pub fn read_signer(
        &self,
    ) -> Result<std::sync::RwLockReadGuard<'_, Option<eet::signer::Signer>>, String> {
        self.signer
            .read()
            .map_err(|_| "interní chyba zámku EET certifikátu".to_string())
    }
    pub fn write_signer(
        &self,
    ) -> Result<std::sync::RwLockWriteGuard<'_, Option<eet::signer::Signer>>, String> {
        self.signer
            .write()
            .map_err(|_| "interní chyba zámku EET certifikátu".to_string())
    }
    pub fn lock_pending_restore(
        &self,
    ) -> Result<std::sync::MutexGuard<'_, Option<cloud::PendingRestore>>, String> {
        self.pending_restore
            .lock()
            .map_err(|_| "interní chyba zámku obnovení zálohy".to_string())
    }
    pub fn read_cloud_status(
        &self,
    ) -> Result<std::sync::RwLockReadGuard<'_, serde_json::Value>, String> {
        self.cloud_status
            .read()
            .map_err(|_| "interní chyba zámku stavu cloudu".to_string())
    }
    pub fn write_cloud_status(
        &self,
    ) -> Result<std::sync::RwLockWriteGuard<'_, serde_json::Value>, String> {
        self.cloud_status
            .write()
            .map_err(|_| "interní chyba zámku stavu cloudu".to_string())
    }
    /// Non-blocking latest-value update for the customer pole display.
    pub fn queue_pole_display(&self, line1: String, line2: String) {
        if let Ok(mut slot) = self.pole_slot.lock() {
            *slot = Some((line1, line2));
        }
        self.pole_notify.notify_one();
    }
    /// Show the configured idle/welcome message on the customer pole display.
    pub fn queue_pole_idle(&self) {
        let idle = match self.read_cfg() {
            Ok(cfg) if cfg.hardware.pole_transport != "none" => Some(cfg.pole_idle_lines()),
            _ => None,
        };
        if let Some((l1, l2)) = idle {
            self.queue_pole_display(l1, l2);
        }
    }
    pub fn wake_eet(&self) {
        self.eet_notify.notify_one();
    }
    pub fn wake_printer(&self) {
        // Wake both independent printer and cash-drawer worker loops (P2-18).
        self.print_notify.notify_waiters();
    }
}

/// Load (or reload) the EET signer from the configured .p12. On any failure the
/// register stays reachable in a clearly marked degraded state (`eet_signer` =
/// error) and the outbox queues receipts as `waiting_for_cert`.
pub fn reload_signer(state: &AppState) {
    let cfg_snap = match state.read_cfg() {
        Ok(c) => c.clone(),
        Err(_) => return,
    };
    let path = cfg_snap.resolve_path(&cfg_snap.eet.cert_path);
    let password = cfg_snap.eet.cert_password.clone();
    let configured_eic = cfg_snap.eet.eic.clone();
    let result = if path.as_os_str().is_empty() || password.is_empty() {
        Err(eet::EetError::Cert(
            "chybí cesta k certifikátu nebo heslo (.p12)".into(),
        ))
    } else {
        std::fs::read(&path)
            .map_err(|e| eet::EetError::Cert(e.to_string()))
            .and_then(|bytes| eet::signer::Signer::from_p12(&bytes, &password))
    };
    let now = OffsetDateTime::now_utc().unix_timestamp();
    match result {
        Ok(signer) => {
            let trust = signer.cert_trust(&cfg_snap, now);
            let trust_ok = if cfg_snap.is_playground() {
                matches!(trust, eet::p12val::CertTrust::Production | eet::p12val::CertTrust::Playground)
            } else {
                trust == eet::p12val::CertTrust::Production
            };
            if !signer.is_valid_at(now) {
                let msg = "nahraný EET certifikát není v době platnosti — nahrajte platný certifikát v /admin";
                tracing::error!("EET signer rejected: {msg}");
                if let Ok(mut w) = state.write_signer() {
                    *w = None;
                }
                ops::set_status(state, "eet_signer", "error", Some(ops::Code::EetCertInvalid.as_str()), msg);
                ops::record(state, "error", ops::Code::EetCertInvalid.as_str(), "eet", msg);
                return;
            }
            if !trust_ok {
                let msg = if signer.is_playground_cert() {
                    "v ostrém provozu nelze použít zkušební (Playground) certifikát — nahrajte ostrý certifikát CA EET"
                } else {
                    "EET certifikát není vydán důvěryhodnou certifikační autoritou CA EET — nahrajte originální certifikát v /admin"
                };
                tracing::error!("EET signer rejected: {msg}");
                if let Ok(mut w) = state.write_signer() {
                    *w = None;
                }
                ops::set_status(state, "eet_signer", "error", Some(ops::Code::EetCertInvalid.as_str()), msg);
                ops::record(state, "error", ops::Code::EetCertInvalid.as_str(), "eet", msg);
                return;
            }
            tracing::info!("EET signer loaded from {} (trust={})", path.display(), trust.as_str());
            let eic_ok = signer.matches_eic(&configured_eic);
            let cn_desc = signer.subject_cn().unwrap_or_else(|| "neznámé".into());
            if let Ok(mut w) = state.write_signer() {
                *w = Some(signer);
            }
            if !eic_ok {
                let msg = format!(
                    "EIČ v nastavení ({configured_eic}) neodpovídá certifikátu ({cn_desc})"
                );
                tracing::error!("EET signer CN mismatch: {msg}");
                ops::set_status(
                    state,
                    "eet_signer",
                    "error",
                    Some(ops::Code::EetCertInvalid.as_str()),
                    &msg,
                );
                ops::record(
                    state,
                    "error",
                    ops::Code::EetCertInvalid.as_str(),
                    "eet",
                    &msg,
                );
            } else {
                let label = match trust {
                    eet::p12val::CertTrust::Production => "ostrý certifikát CA EET místně ověřen a načten",
                    eet::p12val::CertTrust::Playground => "zkušební certifikát (Playground) místně ověřen a načten",
                    eet::p12val::CertTrust::Untrusted => "EET certifikát načten",
                };
                ops::set_status(state, "eet_signer", "ok", None, label);
            }
        }
        Err(e) => {
            tracing::warn!("EET signer NOT loaded ({e}); outbox will wait_for_cert");
            if let Ok(mut w) = state.write_signer() {
                *w = None;
            }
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
fn build_http_client(cfg: &Config) -> Result<reqwest::Client, String> {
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
    builder.build().map_err(|e| format!("inicializace HTTP klienta selhala: {e}"))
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
    let ops_worker = std::env::args().any(|a| a == supervisor::OPS_WORKER_FLAG);
    let log_file_name = if ops_worker { "pos-ops.log" } else { "pos.log" };
    let lowspec = ops::lowspec();
    // Config loads first: service-mode file logging needs cfg log_dir. If it
    // fails, log to the default folder and show the emergency page (Core only).
    let config = match Config::load_with_overrides() {
        Ok(c) => c,
        Err(e) => {
            init_logging(service_mode, exe_dir().join("logs"), log_file_name);
            // Never print the parser's full error: it echoes config.toml content.
            let reason = match &e {
                config::ConfigError::Parse(p) => format!("config.toml: {}", p.message()),
                other => other.to_string(),
            };
            if ops_worker {
                tracing::error!("ops worker failed to load config: {reason}");
                std::process::exit(1);
            }
            exit_if_update_pending(&reason);
            match tokio::runtime::Runtime::new() {
                Ok(rt) => rt.block_on(recovery::serve(recovery::Recovery::new(
                    reason,
                    recovery::emergency_port(&exe_dir()),
                    None,
                ))),
                Err(e) => tracing::error!("cannot start recovery runtime: {e}"),
            }
            std::process::exit(1);
        }
    };
    init_logging(service_mode, config.log_dir(), log_file_name);

    // Brief 06: manual runtime so POS_LOWSPEC=1 (and the isolated ops worker)
    // cap worker threads at 2.
    let workers = if lowspec || ops_worker {
        2
    } else {
        std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4)
    };
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            tracing::error!("tokio runtime build failed: {e}");
            std::process::exit(1);
        }
    };
    if ops_worker {
        rt.block_on(async_ops_worker(config));
    } else {
        rt.block_on(async_main(lowspec, config));
    }
}

/// A freshly installed update that cannot start must EXIT, so watchdog.ps1 rolls
/// it back. The emergency page is only for a version that already worked.
fn exit_if_update_pending(reason: &str) {
    // The file also exists while an update is only downloaded (swapped=false).
    let swapped = std::fs::read_to_string(exe_dir().join("update_pending.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|m| m.get("swapped").and_then(serde_json::Value::as_bool))
        .unwrap_or(false);
    if swapped {
        tracing::error!("startup failed with an unconfirmed update: {reason}; exiting for rollback");
        std::process::exit(1);
    }
}

fn init_logging(service_mode: bool, log_dir: std::path::PathBuf, file_name: &str) {
    let env_filter = || {
        tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into())
    };
    if service_mode {
        if let Err(e) = std::fs::create_dir_all(&log_dir) {
            eprintln!("cannot create log dir {}: {e}", log_dir.display());
        }
        let log_path = log_dir.join(file_name);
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

/// Entry point of the isolated OS child process (`pos.exe --ops-worker`).
/// Owns all non-core background automation (cloud backups, salelog, mail,
/// yearly archive, OTA updater, clock check, automatic EET cert renewal).
/// Never binds HTTP and never touches physical shop hardware.
async fn async_ops_worker(mut config: Config) {
    supervisor::spawn_parent_exit_guard();
    let args: Vec<String> = std::env::args().collect();
    if let Err(e) = supervisor::apply_and_verify_core_identity(&mut config, &args) {
        tracing::error!("ops worker refused to start: {e}");
        std::process::exit(1);
    }
    let db_path = config.db_path();
    let conn = match db::open(&db_path) {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("ops worker cannot open database {}: {e}", db_path.display());
            std::process::exit(1);
        }
    };
    let http = match build_http_client(&config) {
        Ok(c) => c,
        Err(reason) => {
            tracing::error!("ops worker HTTP client init failed: {reason}");
            std::process::exit(1);
        }
    };
    let state = Arc::new(AppState {
        http,
        config: RwLock::new(config),
        db: Mutex::new(conn),
        hardware: Arc::new(hardware::NullHardware),
        scanner: hardware::scanner::ScannerHub::new(),
        signer: RwLock::new(None),
        cloud_status: RwLock::new(serde_json::json!({})),
        pending_restore: Mutex::new(None),
        cloud_jobs: Arc::new(tokio::sync::Mutex::new(())),
        eet_notify: Arc::new(tokio::sync::Notify::new()),
        print_notify: Arc::new(tokio::sync::Notify::new()),
        pole_slot: Mutex::new(None),
        pole_notify: Arc::new(tokio::sync::Notify::new()),
    });
    reload_signer(&state);
    tracing::info!("isolated ops worker started (PID {}, db: {})", std::process::id(), db_path.display());

    // Initial clock check inside the isolated ops process.
    let clock_state = state.clone();
    tokio::spawn(async move {
        if let Some(check) = clock::check_and_fix().await {
            clock::report(&clock_state, &check);
        }
    });

    tokio::spawn(supervisor::run_ops_config_watcher(state.clone()));
    tokio::spawn(ops::watch_for_morning_wake(state.clone()));
    tokio::spawn(eet::renewal::run_renewal_loop(state.clone()));
    tokio::spawn(mailer::run_mail_scheduler(state.clone()));
    tokio::spawn(cloud::run_cloud_loop(state.clone()));
    tokio::spawn(salelog::run_sale_copy_loop(state.clone()));
    tokio::spawn(ops::run_ops_loop(state.clone()));

    std::future::pending::<()>().await;
}

async fn async_main(lowspec: bool, config: Config) {
    let _ = lowspec; // consumed via ops::lowspec() where needed
    // Must run BEFORE binding HTTP so an already-installed v0.4.5 watchdog.ps1
    // never observes a stale write-ahead swapped=true marker on /api/ready.
    updater::reconcile_interrupted_swap();
    // Golden VAT self-check against the CONFIGURED rates: a config edit that
    // breaks the tax math enters recovery at boot, never failing at checkout.
    let rates = match config::VatRates::from_cfg(&config.vat)
        .and_then(|r| vat::self_check(&r).map(|()| r))
    {
        Ok(r) => r,
        Err(e) => {
            let reason = format!("neplatné sazby DPH: {e}");
            exit_if_update_pending(&reason);
            recovery::serve(recovery::Recovery::new(reason, config.server.port, None)).await;
            std::process::exit(1);
        }
    };
    tracing::info!("VAT self-check OK (basic={}%, reduced={}%, exempt=0%)", rates.basic, rates.reduced);
    let mode = if config.is_playground() { "PLAYGROUND" } else { "PRODUCTION" };
    tracing::info!("starting POS Core in {mode} mode, mock_hardware={}", config.server.mock_hardware);

    // --- storage ---
    // Bind HTTP early with a "starting" state so the watchdog and cashier see a
    // live process during slow schema migrations on large databases (P1-4).
    let startup_addr = config::loopback_listen_addr(&config.server.bind, config.server.port).ok();
    let mut startup_server: Option<(tokio::sync::oneshot::Sender<()>, tokio::task::JoinHandle<()>)> = None;
    if let Some(ref addr) = startup_addr {
        for attempt in 1..=10 {
            if let Ok(listener) = tokio::net::TcpListener::bind(addr).await {
                let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
                let starting_app = axum::Router::new()
                    .route(
                        "/api/ready",
                        axum::routing::get(|| async {
                            (
                                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                                axum::Json(serde_json::json!({
                                    "ok": false,
                                    "starting": true,
                                    "db": "starting",
                                    "version": env!("CARGO_PKG_VERSION"),
                                })),
                            )
                        }),
                    )
                    .fallback(|req: axum::http::Request<axum::body::Body>| async move {
                        use axum::response::IntoResponse;
                        if req.uri().path().starts_with("/api/") {
                            (
                                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                                axum::Json(serde_json::json!({
                                    "error": "Pokladna se spouští a připravuje databázi, chvilku počkejte…",
                                    "starting": true,
                                })),
                            )
                                .into_response()
                        } else {
                            (
                                axum::http::StatusCode::OK,
                                [(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")],
                                "<!doctype html><html lang=\"cs\"><head><meta charset=\"utf-8\"><meta http-equiv=\"refresh\" content=\"2\"><title>Pokladna se spouští…</title></head><body style=\"font-family:sans-serif;text-align:center;padding:60px\"><h1>Pokladna se spouští…</h1><p>Připravuje se databáze. Stránka se za chvilku sama načte.</p></body></html>",
                            )
                                .into_response()
                        }
                    });
                let handle = tokio::spawn(async move {
                    let _ = axum::serve(listener, starting_app)
                        .with_graceful_shutdown(async move {
                            let _ = stop_rx.await;
                        })
                        .await;
                });
                startup_server = Some((stop_tx, handle));
                break;
            }
            if attempt < 10 {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        }
    }

    let db_path = config.db_path();
    // Resume any emergency restore swap that was interrupted by a power cut.
    if let Err(e) = recovery::resume_interrupted_restore(&db_path) {
        tracing::error!("cannot resume interrupted emergency restore for {}: {e}", db_path.display());
    }
    let db_path_bg = db_path.clone();
    let is_playground_bg = config.is_playground();
    let playground_db_bg = config.resolve_path(&config.paths.data_dir).join(&config.paths.db_playground);
    let prefix_bg = config.ui.button_label_prefix.clone();
    let default_max_bg = config.shop.default_typical_max_czk;
    let opened: Result<rusqlite::Connection, String> = tokio::task::spawn_blocking(move || {
        db::open(&db_path_bg).and_then(|mut conn| {
            db::migrate(&conn)?;
            if !is_playground_bg {
                // A problem with the test data must never stop the real register.
                match db::take_goods_from_test_db(&conn, &playground_db_bg) {
                    Ok(true) => tracing::info!("goods prepared in test mode were taken over"),
                    Ok(false) => {}
                    Err(e) => tracing::warn!("goods from test mode could not be taken over: {e}"),
                }
            }
            db::seed_buttons(&conn, &rates, &prefix_bg, default_max_bg)?;
            if db::apply_vat_rate_change(&conn, &rates)? {
                tracing::warn!("VAT rates changed: buttons and barcodes moved to {} % / {} %", rates.basic, rates.reduced);
            }
            let (interrupted_prints, interrupted_drawers) = db::mark_interrupted_print_jobs_unknown(&mut conn)?;
            if interrupted_prints > 0 || interrupted_drawers > 0 {
                tracing::warn!(
                    "marked interrupted hardware jobs as unknown after restart (prints={interrupted_prints}, drawers={interrupted_drawers})"
                );
            }
            Ok(conn)
        })
        .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("chyba spouštěcího vlákna databáze: {e}"))
    .and_then(|r| r);
    let conn = match opened {
        Ok(c) => c,
        Err(e) => {
            if let Some((tx, handle)) = startup_server.take() {
                let _ = tx.send(());
                let _ = handle.await;
            }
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
        let log_dir = config.log_dir();
        match hardware::mock::MockHardware::new(&log_dir) {
            Ok(hw) => Arc::new(hw),
            Err(e) => {
                if let Some((tx, handle)) = startup_server.take() {
                    let _ = tx.send(());
                    let _ = handle.await;
                }
                let reason = format!("nelze inicializovat zkušební hardware v {}: {e}", log_dir.display());
                exit_if_update_pending(&reason);
                recovery::serve(recovery::Recovery::new(reason, config.server.port, None)).await;
                std::process::exit(1);
            }
        }
    } else {
        // Real hardware (USB spooler / serial / TCP printer, drawer, pole display)
        Arc::new(hardware::windows_shop::WindowsShopHardware::new(&config.hardware))
    };
    let scanner = hardware::scanner::ScannerHub::new();
    scanner.reconfigure(&config.hardware, !config.server.mock_hardware);

    let http = match build_http_client(&config) {
        Ok(c) => c,
        Err(reason) => {
            if let Some((tx, handle)) = startup_server.take() {
                let _ = tx.send(());
                let _ = handle.await;
            }
            exit_if_update_pending(&reason);
            recovery::serve(recovery::Recovery::new(reason, config.server.port, None)).await;
            std::process::exit(1);
        }
    };

    let state = Arc::new(AppState {
        http,
        config: RwLock::new(config),
        db: Mutex::new(conn),
        hardware,
        scanner,
        signer: RwLock::new(None),
        cloud_status: RwLock::new(serde_json::json!({})),
        pending_restore: Mutex::new(None),
        cloud_jobs: Arc::new(tokio::sync::Mutex::new(())),
        eet_notify: Arc::new(tokio::sync::Notify::new()),
        print_notify: Arc::new(tokio::sync::Notify::new()),
        pole_slot: Mutex::new(None),
        pole_notify: Arc::new(tokio::sync::Notify::new()),
    });
    reload_signer(&state);
    // Boot timestamp in ops_status: /admin derives "uptime" from this row's
    // updated_at, so /api/admin/ops response shape stays unchanged (brief 02).
    ops::init_boot_time();
    ops::set_status(&state, "boot", "ok", None, "pos.exe start");
    let (settings_problem, settings_lost) = state
        .read_cfg()
        .map(|c| (c.settings_problem.clone(), c.settings_lost))
        .unwrap_or((None, false));
    match settings_problem {
        Some(msg) => {
            let level = if settings_lost { "error" } else { "warn" };
            tracing::error!("{msg}");
            ops::record(&state, level, "SETTINGS_DAMAGED", "config", &msg);
            ops::set_status(&state, "settings", level, Some("SETTINGS_DAMAGED"), &msg);
        }
        None => ops::set_status(&state, "settings", "ok", None, "nastavení načteno"),
    }

    // record cert expiry into eet_config for the admin page / alerts
    {
        let info = state.read_cfg().ok().and_then(|cfg| {
            let path = cfg.resolve_path(&cfg.eet.cert_path);
            std::fs::read(&path)
                .ok()
                .and_then(|b| eet::p12val::inspect(&b, &cfg.eet.cert_password).ok())
        });
        match info {
            Some(info) => {
                let na = OffsetDateTime::from_unix_timestamp(info.not_after_unix)
                    .ok()
                    .and_then(|d| d.format(&time::format_description::well_known::Rfc3339).ok())
                    .unwrap_or_default();
                if let Ok(db) = state.lock_db() {
                    let now = db::now_rfc3339();
                    let _ = db.execute(
                        "UPDATE eet_config SET cert_not_after=?1, cert_updated_at=?2 WHERE id=1",
                        rusqlite::params![na, now],
                    );
                }
                let days_left = (info.not_after_unix - OffsetDateTime::now_utc().unix_timestamp()) / 86400;
                tracing::info!("EET cert CN={:?} valid until {} ({} days left)", info.subject_cn, na, days_left);
            }
            None => {
                // H-8b: no readable cert -> clear any stale expiry date so
                // /admin never shows a dead certificate's validity.
                if let Ok(db) = state.lock_db() {
                    let _ = db.execute("UPDATE eet_config SET cert_not_after = NULL WHERE id = 1", []);
                }
            }
        }
    }

    // Brief 03: fast local boot self-checks (cert / disk / ram); full DB
    // quick_check and hardware probing run in background so a large DB or
    // unplugged printer never delays HTTP startup (P1-4).
    ops::boot_self_check_fast(&state);
    ops::spawn_boot_db_check(state.clone());

    // Before anything listens: the shopkeeper only sees a few seconds longer start.
    ops::update_before_opening(&state).await;

    // --- core background workers (POS + EET + local hardware only) ---
    tokio::spawn(eet::worker::run_outbox_worker(state.clone()));
    tokio::spawn(hardware::worker::run_device_worker(state.clone()));
    tokio::spawn(hardware::worker::run_pole_worker(state.clone()));
    state.queue_pole_idle();
    tokio::spawn(ops::watch_hardware(state.clone()));
    tokio::spawn(ops::run_core_maintenance_loop(state.clone()));

    // --- isolated OS child process for all non-core background automation ---
    // Cloud backups, salelog, mail, yearly archive, OTA updater, NTP clock, and
    // EET cert renewal run in `pos.exe --ops-worker` so a panic/OOM/hang there
    // can NEVER take down POS selling or EET sending.
    tokio::spawn(supervisor::run_ops_supervisor(state.clone()));

    // --- web server ---
    // Hand over the port from the temporary "starting" server to the full app.
    if let Some((tx, handle)) = startup_server.take() {
        let _ = tx.send(());
        let _ = handle.await;
    }
    // Retry bind briefly in case the previous pos.exe is still releasing the port
    // during a fast watchdog restart (exit 42).
    let (bind, port) = match state.read_cfg() {
        Ok(cfg) => (cfg.server.bind.clone(), cfg.server.port),
        Err(e) => {
            tracing::error!("cannot read listen address config: {e}");
            std::process::exit(1);
        }
    };
    let addr = match config::loopback_listen_addr(&bind, port) {
        Ok(a) => a,
        Err(e) => {
            tracing::error!("invalid listen address {bind}:{port}: {e}");
            std::process::exit(1);
        }
    };
    let mut last_err: Option<std::io::Error> = None;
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
    let Some(listener) = listener else {
        tracing::error!(
            "cannot bind listen address {addr} after 10 attempts: {}",
            last_err
                .map(|e| e.to_string())
                .unwrap_or_else(|| "neznámá chyba".into())
        );
        std::process::exit(1);
    };
    if port != 0 {
        recovery::remember_listen_port(&exe_dir(), port);
    }
    // Under --service (watchdog.ps1), the EXTERNAL watchdog confirms any pending
    // OTA update only AFTER verifying HTTP /api/ready (SQLite + matching version)
    // and / (cashier UI). For manual standalone runs without the watchdog, verify
    // those same endpoints via a post-serve self-probe before clearing the marker.
    let under_watchdog = std::env::args().any(|a| a == "--service");
    if !under_watchdog {
        let port = state.read_cfg().map(|c| c.server.port).unwrap_or(port);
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
    if let Err(e) = axum::serve(listener, web::router(state)).await {
        tracing::error!("HTTP server exited with error on {addr}: {e}");
        std::process::exit(1);
    }
}
