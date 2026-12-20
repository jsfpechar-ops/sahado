//! POS appliance entry point: config -> SQLite (WAL) -> hardware -> EET worker
//! -> mailer scheduler -> axum on 127.0.0.1:8080 (playground default).

mod cloud;
mod config;
mod crypto;
mod db;
mod eet;
mod hardware;
mod mailer;
mod receipt;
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
    /// Active EET signer (None until a valid cert is loaded -> waiting_for_cert).
    pub signer: RwLock<Option<eet::signer::Signer>>,
    /// Last results of cloud-loop actions (health/backup/update), shown on /admin.
    pub cloud_status: RwLock<serde_json::Value>,
    http: reqwest::Client,
}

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
/// outbox switches to waiting_for_cert instead of crashing.
pub fn reload_signer(state: &AppState) {
    let cfg = state.config.read().unwrap();
    let path = std::path::PathBuf::from(&cfg.eet.cert_path);
    let result = std::fs::read(&path)
        .map_err(|e| eet::EetError::Cert(e.to_string()))
        .and_then(|bytes| eet::signer::Signer::from_p12(&bytes, &cfg.eet.cert_password));
    match result {
        Ok(signer) => {
            tracing::info!("EET signer loaded from {}", path.display());
            *state.signer.write().unwrap() = Some(signer);
        }
        Err(e) => {
            tracing::warn!("EET signer NOT loaded ({e}); outbox will wait_for_cert");
            *state.signer.write().unwrap() = None;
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
    builder
        .connect_timeout(std::time::Duration::from_millis(cfg.eet.send_timeout_ms as u64))
        .build()
        .expect("http client")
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
           ON CONFLICT(id) DO NOTHING"#,
        rusqlite::params![
            cfg.eet.eic,
            cfg.eet.evidencni_jednotka,
            cfg.eet.pokladni_zarizeni,
            cfg.eet.cert_path,
            now
        ],
    );
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .init();

    let config = Config::load_with_overrides().expect("config.toml must parse and validate");
    // Golden VAT self-check against the CONFIGURED rates: a config edit that
    // breaks the tax math crashes here at boot, never at checkout.
    let rates = config::VatRates::from_cfg(&config.vat).expect("VAT rates must validate");
    vat::self_check(&rates).expect("VAT self-check failed");
    tracing::info!("VAT self-check OK (basic={}%, reduced={}%, exempt=0%)", rates.basic, rates.reduced);
    let mode = if config.is_playground() { "PLAYGROUND" } else { "PRODUCTION" };
    tracing::info!("starting POS in {mode} mode, mock_hardware={}", config.server.mock_hardware);

    // --- storage ---
    let db_path = config.db_path();
    let conn = db::open(&db_path).expect("open db");
    db::migrate(&conn).expect("migrate");
    db::seed_buttons(&conn, &rates, &config.ui.button_label_prefix, config.shop.default_typical_max_czk).expect("seed buttons");
    upsert_eet_config(&conn, &config);
    let today = OffsetDateTime::now_local()
        .unwrap_or_else(|_| OffsetDateTime::now_utc())
        .format(&time::macros::format_description!("[year]-[month]-[day]"))
        .unwrap();
    if let Err(e) = db::daily_backup(&conn, &config.backup_dir(), &today) {
        tracing::warn!("daily backup failed: {e}");
    }

    // --- hardware ---
    let hardware: Arc<dyn HardwareAdapter> = if config.server.mock_hardware {
        Arc::new(hardware::mock::MockHardware::new(&config.log_dir()).expect("mock hw"))
    } else {
        // Phase B: real serial ports come from config; placeholders here.
        Arc::new(hardware::windows_shop::WindowsShopHardware::new("COM4", 9600, "COM3", 9600))
    };

    let state = Arc::new(AppState {
        http: build_http_client(&config),
        config: RwLock::new(config),
        db: Mutex::new(conn),
        hardware,
        signer: RwLock::new(None),
        cloud_status: RwLock::new(serde_json::json!({})),
    });
    reload_signer(&state);
    updater::finalize_pending_update();

    // record cert expiry into eet_config for the admin page / alerts
    {
        let info = {
            let cfg = state.config.read().unwrap();
            std::fs::read(&cfg.eet.cert_path).ok().and_then(|b| {
                eet::p12val::inspect(&b, &cfg.eet.cert_password).ok()
            })
        };
        if let Some(info) = info {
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
    }

    // --- background workers ---
    tokio::spawn(eet::worker::run_outbox_worker(state.clone()));
    tokio::spawn(mailer::run_mail_scheduler(state.clone()));
    tokio::spawn(cloud::run_cloud_loop(state.clone()));

    // --- web server ---
    let addr = format!("{}:{}", state.config.read().unwrap().server.bind, state.config.read().unwrap().server.port);
    let listener = tokio::net::TcpListener::bind(&addr).await.expect("bind");
    tracing::info!("listening on http://{addr} (db: {})", db_path.display());
    axum::serve(listener, web::router(state)).await.expect("serve");
}
