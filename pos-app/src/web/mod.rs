//! axum web layer: cashier UI + JSON API + /admin + /api/dev hardware preview.
//! All static assets are embedded via include_str! — pos.exe stays a single file.

pub mod static_assets {
    pub const INDEX_HTML: &str = include_str!("static/index.html");
    pub const I18N_JS: &str = include_str!("static/i18n.js");
    pub const I18N_VI_JS: &str = include_str!("static/i18n-vi.js");
    pub const APP_JS: &str = include_str!("static/app.js");
    pub const HW_WIZARD_JS: &str = include_str!("static/hw-wizard.js");
    pub const UI_ASYNC_JS: &str = include_str!("static/ui-async.js");
    pub const REORDER_JS: &str = include_str!("static/reorder.js");
    pub const STYLE_CSS: &str = include_str!("static/style.css");
    pub const SETTINGS_CSS: &str = include_str!("static/settings.css");
    pub const MOTION_CSS: &str = include_str!("static/motion.css");
    pub const MOTION_JS: &str = include_str!("static/motion.js");
    pub const SETTINGS_UI_JS: &str = include_str!("static/settings-ui.js");
    pub const ADMIN_HTML: &str = include_str!("static/admin.html");
    pub const SETUP_HTML: &str = include_str!("static/setup.html");
    pub const LOGO_MARK: &[u8] = include_bytes!("static/logo-mark.png");
    pub const LOGO_SPLASH: &[u8] = include_bytes!("static/logo-splash.webp");
}

use crate::db::{self, SaleInput, SaleItemInput};
use crate::eet::worker as eet_worker;
use crate::hardware::worker::{device_call, Device, DRAWER_TIMEOUT, PRINT_TIMEOUT, POLE_TIMEOUT};
use crate::receipt::render_receipt;
use crate::vat::parse_czk;
use crate::AppState;
use axum::{
    extract::{Multipart, Path, Query, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    response::Redirect,
    routing::{delete, get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/app.js", get(app_js))
        .route("/i18n.js", get(i18n_js))
        .route("/i18n-vi.js", get(i18n_vi_js))
        .route("/hw-wizard.js", get(hw_wizard_js))
        .route("/ui-async.js", get(ui_async_js))
        .route("/reorder.js", get(reorder_js))
        .route("/style.css", get(style_css))
        .route("/settings.css", get(settings_css))
        .route("/motion.css", get(motion_css))
        .route("/motion.js", get(motion_js))
        .route("/settings-ui.js", get(settings_ui_js))
        .route("/favicon.ico", get(logo_mark))
        .route("/logo-mark.png", get(logo_mark))
        .route("/logo-splash.webp", get(logo_splash))
        .route("/admin", get(admin))
        .route("/setup", get(setup_page))
        .route("/api/ready", get(api_ready))
        .route("/api/setup/status", get(api_setup_status))
        .route("/api/config", get(api_config))
        .route("/api/buttons", get(api_buttons))
        .route("/api/addons", get(api_addons_list))
        .route("/api/qr-payment", get(api_qr_payment))
        .route("/api/qr-payment/next", get(api_qr_next))
        .route("/api/qr-payment/reserve", post(api_qr_reserve))
        .route("/api/qr-payment/print", post(api_qr_print))
        .route("/api/sale", post(api_sale))
        .route("/api/sale/preview", post(api_sale_preview))
        .route("/api/sale/by-checkout/{checkout_id}", get(api_sale_by_checkout))
        .route("/api/print-jobs/attention", get(api_print_jobs_attention))
        .route("/api/print-jobs/{receipt_no}/ack-drawer", post(api_ack_drawer_alert))
        .route("/api/storno", post(api_storno))
        .route("/api/storno/preview", post(api_storno_preview))
        .route("/api/dev/hardware-preview", get(api_hw_preview))
        .route("/api/admin/outbox", get(api_outbox))
        .route("/api/admin/outbox/failed", get(api_outbox_failed))
        .route("/api/admin/outbox/{id}/resolve", post(api_outbox_resolve))
        .route("/api/admin/settings", get(api_get_settings).post(api_post_settings))
        .route("/api/admin/cert", post(api_upload_cert))
        .route("/api/admin/cert/rollback", post(api_rollback_cert))
        .route("/api/admin/test-sale", post(api_test_sale))
        .route("/api/admin/resend-month/{ym}", post(api_resend_month))
        .route("/api/admin/ucetni-export/{ym}", get(api_ucetni_export))
        .route("/api/admin/ucetni-periods", get(api_ucetni_periods))
        .route("/api/admin/archive/recovery", get(api_archive_recovery_get))
        .route("/api/admin/archive/recover", post(api_archive_recover_post))
        .route("/api/admin/cloud", get(api_cloud_status))
        .route("/api/admin/ops", get(api_ops))
        .route("/api/admin/ops/events", get(api_ops_events))
        .route("/api/admin/self-check", post(api_self_check))
        .route("/api/admin/restart", post(api_restart))
        .route("/api/admin/diagnostics.txt", get(api_diagnostics_txt))
        .route("/api/admin/backup-now", post(api_backup_now))
        .route("/api/admin/backups", get(api_backups_list))
        .route("/api/admin/local-backups", get(api_local_backups))
        .route("/api/admin/restore-preview", post(api_restore_preview))
        .route("/api/admin/restore-latest", post(api_restore_latest))
        .route("/api/admin/update", get(api_update_check))
        .route("/api/admin/update/apply", post(api_update_apply))
        .route("/api/admin/update/postpone", post(api_update_postpone))
        .route("/api/admin/rollback", post(api_rollback))
        .route("/api/admin/mailset", get(api_mail_get).post(api_mail_post))
        .route("/api/admin/mail/test", post(api_mail_test))
        .route("/api/admin/cloudset", get(api_cloud_get).post(api_cloud_post))
        .route("/api/admin/modeset", get(api_mode_get).post(api_mode_post))
        .route("/api/admin/shop", get(api_shop_get).post(api_shop_post))
        .route("/api/admin/vat", get(api_vat_get).post(api_vat_post))
        .route("/api/admin/hardware", get(api_hw_get).post(api_hw_post))
        .route("/api/admin/hardware/scan", get(api_hw_scan))
        .route("/api/admin/hardware/test-printer", post(api_hw_test_printer))
        .route("/api/admin/hardware/test-drawer", post(api_hw_test_drawer))
        .route("/api/admin/hardware/test-pole", post(api_hw_test_pole))
        .route("/api/admin/hardware/probe-pole", post(api_hw_probe_pole))
        .route("/api/admin/hardware/setup-usb-printer", post(api_hw_setup_usb_printer))
        .route("/api/admin/buttons", get(api_admin_buttons_get).post(api_admin_buttons_post))
        .route("/api/admin/buttons/order", post(api_admin_buttons_order))
        .route("/api/admin/addons", get(api_admin_addons_list).post(api_admin_addons_upsert))
        .route("/api/admin/addons/{id}", delete(api_admin_addons_delete))
        .route("/api/admin/barcodes", get(api_barcodes_list).post(api_barcodes_upsert))
        .route(
            "/api/admin/barcodes/import",
            post(api_barcodes_import).layer(axum::extract::DefaultBodyLimit::max(4 * 1024 * 1024)),
        )
        .route("/api/admin/barcodes/export.csv", get(api_barcodes_export))
        .route("/api/admin/barcodes/{code}", delete(api_barcodes_delete))
        .route("/api/admin/daily-report", get(api_daily_report))
        .route("/api/admin/daily-report/print", post(api_daily_report_print))
        .route("/api/admin/daily-report/auto", post(api_daily_report_auto))
        .route("/api/admin/monthly-report/{ym}", get(api_monthly_report))
        .route("/api/admin/monthly-report/{ym}/print", post(api_monthly_report_print))
        .route("/api/ares/{ico}", get(api_ares))
        .route("/api/receipts", get(api_receipts_list))
        .route("/api/receipts/days", get(api_receipt_days))
        .route("/api/receipts/{receipt_no}", get(api_receipt_detail))
        .route("/api/barcode/{code}", get(api_barcode_lookup))
        .route("/api/scanner/poll", get(api_scanner_poll))
        .route("/api/drawer/open", post(api_drawer_open))
        .route("/api/printer/toggle", post(api_printer_toggle))
        .route("/api/display", post(api_pole_display))
        .route("/api/print/{receipt_no}", post(api_print_receipt))
        // H-10/DNS-rebinding guard, shared with the emergency router (local_trust.rs).
        // Deliberately NO admin PIN: localhost + the UI header keeps checkout zero-friction.
        .layer(axum::middleware::from_fn(crate::local_trust::guard))
        .with_state(state)
}

/// M-7/N-9: trim + validate an optional buyer identifier (IČO/DIČ). Whitespace-
/// only input becomes `None`; anything outside `[A-Za-z0-9]` (CSV `;`/newline
/// injection) or longer than 20 chars is rejected with a Czech message.
fn sanitize_alnum_opt(raw: Option<String>, field: &str) -> Result<Option<String>, String> {
    let trimmed = raw.unwrap_or_default().trim().to_string();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if !trimmed.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(format!("{field} může obsahovat jen písmena a číslice"));
    }
    if trimmed.len() > 20 {
        return Err(format!("{field} je příliš dlouhé"));
    }
    Ok(Some(trimmed))
}

async fn index() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        static_assets::INDEX_HTML,
    )
        .into_response()
}

/// GET /api/ready — lightweight readiness probe for watchdog.ps1.
fn lock_err_response(e: String) -> Response {
    (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e}))).into_response()
}

fn set_json_key(root: &mut Value, key: &str, val: Value) {
    if let Some(obj) = root.as_object_mut() {
        obj.insert(key.to_string(), val);
    }
}

fn set_json_path(root: &mut Value, section: &str, key: &str, val: Value) {
    if let Some(obj) = root.as_object_mut() {
        let entry = obj
            .entry(section.to_string())
            .or_insert_with(|| Value::Object(serde_json::Map::new()));
        if let Some(sec) = entry.as_object_mut() {
            sec.insert(key.to_string(), val);
        }
    }
}

/// Confirms both HTTP serving and SQLite mutex/query responsiveness.
async fn api_ready(State(s): State<Arc<AppState>>) -> Response {
    let db_ok: Result<bool, String> = match s.lock_db() {
        Ok(db) => db
            .query_row("SELECT 1", [], |r| r.get::<_, i64>(0))
            .map(|v| v == 1)
            .map_err(|e| e.to_string()),
        Err(e) => Err(e),
    };
    let mode = s.read_cfg().map(|c| c.server.mode.clone()).unwrap_or_default();
    match db_ok {
        Ok(true) => Json(json!({
            "ok": true,
            "db": "ok",
            "version": env!("CARGO_PKG_VERSION"),
            "mode": mode,
            "ops_worker_pid": crate::supervisor::ops_worker_pid(),
            "ops_worker_restarts": crate::supervisor::ops_worker_restarts(),
        }))
        .into_response(),
        Ok(false) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"ok": false, "error": "database check failed"})),
        )
            .into_response(),
        Err(e) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"ok": false, "error": e})),
        )
            .into_response(),
    }
}

// --- brief 04: first-run bootstrap wizard (/setup) ---

/// Brief 04: which of the four one-time secrets are configured.
/// NEVER returns secret values — only *_ok booleans — so /api/setup/status is
/// safe to expose to the browser.
///
/// complete = shop_identity_ok && eet_cert_ok (M-11: mail and cloud are
/// OPTIONAL — a cashier can sell before SMTP/cloud is ever set up).
/// In playground, mail_ok accepts test_recipient_email as the recipient (via
/// Config::mail_recipient()); in production the accountant address is required.
pub fn setup_completeness(cfg: &crate::config::Config, signer_loaded: bool) -> Value {
    let shop_identity_ok =
        crate::config::validate_shop_identity(&cfg.shop.ico, &cfg.shop.dic).is_ok();
    // Only report EET certificate setup complete when the signer actually
    // decrypted and loaded — never on mere file+password presence.
    let eet_cert_ok = signer_loaded;
    let recipient_ok = cfg.mail_recipient().map(|r| !r.is_empty()).unwrap_or(false);
    let mail_ok = cfg.mail.enabled && cfg.can_send_mail() && recipient_ok;
    let cloud_ok = cfg.has_cloud_credentials();
    let cloud_ever_configured = cfg.cloud.enabled
        || !cfg.cloud.device_key.is_empty()
        || (!cfg.cloud.worker_url.is_empty()
            && cfg.cloud.worker_url != crate::config::DEFAULT_WORKER_URL);
    // In production the shipped test identity or simulated hardware is NOT "done".
    let production_ok = cfg.is_playground() || (!cfg.has_test_identity() && !cfg.server.mock_hardware);
    let complete = shop_identity_ok && eet_cert_ok && production_ok;
    json!({
        "complete": complete,
        "production_ok": production_ok,
        "mode": cfg.server.mode,
        "shop_identity_ok": shop_identity_ok,
        "eet_cert_ok": eet_cert_ok,
        "signer_loaded": signer_loaded,
        "mail_ok": mail_ok,
        "cloud_ok": cloud_ok,
        "cloud_ever_configured": cloud_ever_configured,
    })
}

/// GET /api/setup/status — completeness flags only, never secret values.
async fn api_setup_status(State(s): State<Arc<AppState>>) -> Json<Value> {
    let Ok(cfg) = s.read_cfg().map(|c| c.clone()) else {
        return Json(json!({"complete": false, "error": "interní chyba konfigurace"}));
    };
    let signer = s.read_signer().ok().and_then(|g| g.clone());
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let mut status = setup_completeness(&cfg, signer.is_some());
    // For the settings start page: what is really done and what is still missing.
    let mock = cfg.saved_server_flag("mock_hardware").unwrap_or(cfg.server.mock_hardware);
    let shop_ok = status.get("shop_identity_ok").and_then(Value::as_bool).unwrap_or(false);
    let cert_trust = match signer.as_ref() {
        None => "none",
        Some(c) => c.cert_trust(&cfg, now).as_str(),
    };
    let real_cert = signer
        .as_ref()
        .is_some_and(|c| c.is_production_eet_cert(&cfg, now) && c.matches_eic(&cfg.eet.eic));
    // Distinguish local CA EET certificate verification from actual Finanční správa acceptance.
    let eet_gfr_acknowledged = s
        .lock_db()
        .ok()
        .and_then(|db| {
            db.query_row(
                "SELECT EXISTS(SELECT 1 FROM sales WHERE pok_code IS NOT NULL AND TRIM(pok_code) != '')",
                [],
                |r| r.get::<_, i64>(0),
            )
            .ok()
        })
        .is_some_and(|v| v != 0);
    set_json_key(&mut status, "real_company", json!(shop_ok && !cfg.has_test_shop_identity()));
    set_json_key(&mut status, "real_cert", json!(real_cert));
    set_json_key(&mut status, "cert_trust", json!(cert_trust));
    set_json_key(&mut status, "eet_gfr_acknowledged", json!(eet_gfr_acknowledged));
    set_json_key(&mut status, "real_printer", json!(!mock));
    set_json_key(&mut status, "qr_ok", json!(crate::qrpay::czech_iban(&cfg.shop.bank_account).is_ok()));
    set_json_key(&mut status, "production_blockers", json!(production_blockers(&cfg, signer.as_ref(), mock)));
    Json(status)
}

/// What still has to be fixed before real selling may start (Czech, for the UI).
fn production_blockers(
    cfg: &crate::config::Config,
    signer: Option<&crate::eet::signer::Signer>,
    mock_hardware: bool,
) -> Vec<&'static str> {
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let anchors = crate::eet::p12val::TrustAnchors::for_config(cfg);
    production_blockers_with_anchors(cfg, signer, mock_hardware, now, &anchors)
}

fn production_blockers_with_anchors(
    cfg: &crate::config::Config,
    signer: Option<&crate::eet::signer::Signer>,
    mock_hardware: bool,
    now_unix: i64,
    anchors: &crate::eet::p12val::TrustAnchors,
) -> Vec<&'static str> {
    let mut missing = Vec::new();
    if crate::config::validate_shop_identity(&cfg.shop.ico, &cfg.shop.dic).is_err() || cfg.has_test_identity() {
        missing.push("vyplňte skutečné IČO, DIČ a EIČ (teď jsou tam testovací)");
    }
    if cfg.has_test_shop_name_or_address() {
        missing.push("vyplňte skutečný název a adresu provozovny (teď jsou prázdné nebo testovací)");
    }
    if crate::config::validate_evidencni_jednotka(&cfg.eet.evidencni_jednotka).is_err()
        || crate::config::validate_pokladni_zarizeni(&cfg.eet.pokladni_zarizeni).is_err()
    {
        missing.push("vyplňte platnou evidenční jednotku (1–999999999) a pokladní zařízení (1–20 znaků)");
    }
    match signer {
        None => missing.push("nahrajte EET certifikát"),
        Some(s) if s.is_playground_cert() => missing.push("nahrajte ostrý EET certifikát (teď je tam testovací)"),
        Some(s) if !s.is_valid_at(now_unix) => missing.push("nahraný EET certifikát není v době platnosti"),
        Some(s) if s.cert_trust_with_anchors(now_unix, anchors) != crate::eet::p12val::CertTrust::Production => {
            missing.push("nahraný certifikát není vydán ostrou certifikační autoritou CA EET");
        }
        Some(s) if !s.matches_eic(&cfg.eet.eic) => missing.push("EIČ v nastavení neodpovídá nahranému EET certifikátu"),
        Some(_) => {}
    }
    if mock_hardware {
        missing.push("nastavte a uložte tiskárnu a zásuvku (teď se jen simulují)");
    }
    missing
}

/// Real selling starts by itself at the next start once company, certificate
/// and hardware are all real. A mode somebody chose in /admin is never changed.
/// Returns `true` when `server.mode = "production"` was just persisted.
fn go_live_when_ready(s: &AppState) -> bool {
    let signer = s.read_signer().ok().and_then(|g| g.clone());
    let switched = {
        let Ok(mut cfg) = s.write_cfg() else {
            return false;
        };
        if !cfg.is_playground() || cfg.settings_lost || cfg.saved_mode().is_some() {
            return false;
        }
        let mock = cfg.saved_server_flag("mock_hardware").unwrap_or(cfg.server.mock_hardware);
        if !production_blockers(&cfg, signer.as_ref(), mock).is_empty() {
            return false;
        }
        match cfg.save_overrides(&json!({"server": {"mode": "production"}})) {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!("automatic switch to real mode not saved: {e}");
                false
            }
        }
    };
    if switched {
        crate::ops::record(
            s,
            "info",
            "MODE_PENDING_RESTART",
            "mode",
            "připraven ostrý provoz — aktivuje se po restartu pokladny",
        );
    }
    switched
}

#[derive(Deserialize)]
struct VatPost {
    basic_rate: u8,
    reduced_rate: u8,
}

async fn api_vat_get(State(s): State<Arc<AppState>>) -> Json<Value> {
    let Ok(c) = s.read_cfg() else {
        return Json(json!({"basic_rate": 21, "reduced_rate": 12}));
    };
    Json(json!({"basic_rate": c.vat.basic_rate, "reduced_rate": c.vat.reduced_rate}))
}

async fn api_vat_post(State(s): State<Arc<AppState>>, Json(req): Json<VatPost>) -> Response {
    let rates = crate::config::VatCfg { basic_rate: req.basic_rate, reduced_rate: req.reduced_rate };
    let valid = crate::config::VatRates::from_cfg(&rates).is_ok()
        && (1..=99).contains(&req.basic_rate)
        && (1..=99).contains(&req.reduced_rate);
    if !valid {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "Sazby musí být dvě různá čísla od 1 do 99."}))).into_response();
    }
    let patch = json!({"vat": {"basic_rate": req.basic_rate, "reduced_rate": req.reduced_rate}});
    let mut cfg = match s.write_cfg() {
        Ok(c) => c,
        Err(e) => return lock_err_response(e),
    };
    match cfg.save_overrides(&patch) {
        Ok(()) => Json(json!({"ok": true, "restart_required": true})).into_response(),
        Err(e) => save_err_response(e),
    }
}

/// GET /setup — serve the wizard until the register is live in production.
async fn setup_page(State(s): State<Arc<AppState>>) -> Response {
    let signer_loaded = s.read_signer().is_ok_and(|g| g.is_some());
    if let Ok(cfg) = s.read_cfg() {
        let status = setup_completeness(&cfg, signer_loaded);
        if status.get("complete").and_then(Value::as_bool).unwrap_or(false) && !cfg.is_playground() {
            return Redirect::to("/").into_response();
        }
    }
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        static_assets::SETUP_HTML,
    )
        .into_response()
}
async fn app_js() -> Response {
    (
        [
            (header::CONTENT_TYPE, "application/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        static_assets::APP_JS,
    )
        .into_response()
}
async fn reorder_js() -> Response {
    (
        [
            (header::CONTENT_TYPE, "application/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        static_assets::REORDER_JS,
    )
        .into_response()
}
async fn ui_async_js() -> Response {
    (
        [
            (header::CONTENT_TYPE, "application/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        static_assets::UI_ASYNC_JS,
    )
        .into_response()
}
async fn hw_wizard_js() -> Response {
    (
        [
            (header::CONTENT_TYPE, "application/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        static_assets::HW_WIZARD_JS,
    )
        .into_response()
}
async fn style_css() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        static_assets::STYLE_CSS,
    )
        .into_response()
}
async fn settings_css() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        static_assets::SETTINGS_CSS,
    )
        .into_response()
}
async fn settings_ui_js() -> Response {
    (
        [
            (header::CONTENT_TYPE, "application/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        static_assets::SETTINGS_UI_JS,
    )
        .into_response()
}
async fn motion_css() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        static_assets::MOTION_CSS,
    )
        .into_response()
}
async fn motion_js() -> Response {
    (
        [
            (header::CONTENT_TYPE, "application/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        static_assets::MOTION_JS,
    )
        .into_response()
}
async fn logo_mark() -> Response {
    ([(header::CONTENT_TYPE, "image/png")], static_assets::LOGO_MARK).into_response()
}
async fn logo_splash() -> Response {
    ([(header::CONTENT_TYPE, "image/webp")], static_assets::LOGO_SPLASH).into_response()
}
async fn i18n_js() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        static_assets::I18N_JS,
    )
        .into_response()
}
async fn i18n_vi_js() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        static_assets::I18N_VI_JS,
    )
        .into_response()
}
async fn admin() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        static_assets::ADMIN_HTML,
    )
        .into_response()
}

async fn api_config(State(s): State<Arc<AppState>>) -> Json<Value> {
    let Ok(cfg) = s.read_cfg() else {
        return Json(json!({"error": "interní chyba konfigurace"}));
    };
    Json(json!({
        "mode": cfg.server.mode,
        "playground": cfg.is_playground(),
        "mock_hardware": cfg.server.mock_hardware,
        "printer_enabled": cfg.server.printer_enabled,
        "scanner_mode": cfg.hardware.scanner_mode,
        "drawer_mode": cfg.hardware.drawer_mode,
        "settings_lost": cfg.settings_lost,
        "qr_enabled": crate::qrpay::czech_iban(&cfg.shop.bank_account).is_ok(),
        "vat_rates": [cfg.vat.basic_rate, cfg.vat.reduced_rate, 0],
        "shop": { "name": cfg.shop.name, "ico": cfg.shop.ico, "dic": cfg.shop.dic },
    }))
}

#[derive(Deserialize)]
struct QrQuery {
    amount_hale: i64,
    /// Variable symbol: the number of the receipt being paid.
    vs: Option<i64>,
}

/// GET /api/qr-payment?amount_hale=… — bank payment code for the customer's phone.
async fn api_qr_payment(State(s): State<Arc<AppState>>, Query(q): Query<QrQuery>) -> Response {
    let cfg = match s.read_cfg() {
        Ok(c) => c,
        Err(e) => return lock_err_response(e),
    };
    let picture = match crate::qrpay::czech_iban(&cfg.shop.bank_account) {
        Ok(iban) if q.amount_hale > 0 && q.amount_hale <= crate::vat::MAX_AMOUNT_HALE => {
            crate::qrpay::payment_svg(&iban, q.amount_hale, q.vs, &cfg.shop.name)
        }
        Ok(_) => Err("Neplatná částka.".into()),
        Err(e) => Err(e),
    };
    match picture {
        Ok(svg) => ([(header::CONTENT_TYPE, "image/svg+xml"), (header::CACHE_CONTROL, "no-store")], svg).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response(),
    }
}

/// GET /api/qr-payment/next — legacy read-only preview of next receipt number.
/// Prefer POST /api/qr-payment/reserve which atomically allocates a unique bank VS.
async fn api_qr_next(State(s): State<Arc<AppState>>) -> Response {
    let state_c = s.clone();
    let res = tokio::task::spawn_blocking(move || {
        let db = state_c.lock_db().map_err(db::DbError::Invalid)?;
        db::next_receipt_no(&db)
    })
    .await;
    match res {
        Ok(Ok(no)) => Json(json!({"receipt_no": no, "vs": no})).into_response(),
        Ok(Err(e)) => {
            tracing::error!("api_qr_next error: {e}");
            (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": "Nepodařilo se načíst číslo účtenky."}))).into_response()
        }
        Err(e) => {
            tracing::error!("api_qr_next join error: {e}");
            (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": "Interní chyba pokladny."}))).into_response()
        }
    }
}

#[derive(Deserialize)]
struct QrReserveReq {
    amount_hale: i64,
}

/// POST /api/qr-payment/reserve — atomically allocate a unique, persisted bank
/// variable symbol (VS) bound to `amount_hale`, preventing collisions across tabs
/// or concurrent sales.
async fn api_qr_reserve(State(s): State<Arc<AppState>>, Json(req): Json<QrReserveReq>) -> Response {
    if req.amount_hale <= 0 || req.amount_hale > crate::vat::MAX_AMOUNT_HALE {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "Neplatná částka pro QR platbu."}))).into_response();
    }
    let amount_hale = req.amount_hale;
    let state_c = s.clone();
    let res = tokio::task::spawn_blocking(move || {
        let mut db = state_c.lock_db().map_err(db::DbError::Invalid)?;
        db::reserve_qr_vs(&mut db, amount_hale)
    })
    .await;
    match res {
        Ok(Ok(vs)) => Json(json!({"vs": vs, "receipt_no": vs, "amount_hale": amount_hale})).into_response(),
        Ok(Err(db::DbError::Invalid(msg))) => (StatusCode::BAD_REQUEST, Json(json!({"error": msg}))).into_response(),
        Ok(Err(e)) => {
            tracing::error!("api_qr_reserve error: {e}");
            (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": "Nepodařilo se vygenerovat variabilní symbol."}))).into_response()
        }
        Err(e) => {
            tracing::error!("api_qr_reserve join error: {e}");
            (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": "Interní chyba pokladny."}))).into_response()
        }
    }
}

/// POST /api/qr-payment/print — the same code on paper, before the customer pays.
async fn api_qr_print(State(s): State<Arc<AppState>>, Json(q): Json<QrQuery>) -> Response {
    let (text, code) = {
        let Ok(cfg) = s.read_cfg() else {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": "Interní chyba konfigurace."}))).into_response();
        };
        let iban = match crate::qrpay::czech_iban(&cfg.shop.bank_account) {
            Ok(iban) if q.amount_hale > 0 && q.amount_hale <= crate::vat::MAX_AMOUNT_HALE => iban,
            Ok(_) => return (StatusCode::BAD_REQUEST, Json(json!({"error": "Neplatná částka."}))).into_response(),
            Err(e) => return (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response(),
        };
        (crate::receipt::render_payment_slip(&cfg, q.amount_hale, q.vs), crate::qrpay::payment_text(&iban, q.amount_hale, q.vs, &cfg.shop.name))
    };
    let hw = s.hardware.clone();
    let res = device_call(Device::Printer, PRINT_TIMEOUT, move || hw.print_payment_slip(&text, &code)).await;
    match res {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => {
            tracing::warn!("api_qr_print failed: {e}");
            (StatusCode::BAD_GATEWAY, Json(json!({"error": "QR kód se nepodařilo vytisknout. Ukažte zákazníkovi obrazovku."}))).into_response()
        }
    }
}

async fn api_buttons(State(s): State<Arc<AppState>>) -> Json<Value> {
    let state_c = s.clone();
    let (buttons, addons) = tokio::task::spawn_blocking(move || {
        state_c
            .lock_db()
            .ok()
            .map(|db| {
                let btns = db::list_buttons(&db).unwrap_or_default();
                let ads: std::collections::HashMap<i64, db::Addon> = db::list_addons(&db)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|a| (a.id, a))
                    .collect();
                (btns, ads)
            })
            .unwrap_or_default()
    })
    .await
    .unwrap_or_default();
    Json(json!(buttons.iter().map(|b| json!({
        "position": b.position, "label": b.label,
        "vat_rate": b.vat_rate, "typical_max_czk": b.typical_max_czk,
        "recycling_fee_hale": b.recycling_fee_hale,
        "addon_id": b.addon_id,
        "addon": b.addon_id.and_then(|id| addons.get(&id)),
        "group": b.group,
        "image": b.image,
    })).collect::<Vec<_>>()))
}

#[derive(Deserialize)]
struct SaleRequest {
    items: Vec<ItemReq>,
    payment_method: String, // "cash" | "card" | "qr"
    buyer_ico: Option<String>,
    buyer_dic: Option<String>,
    buyer_name: Option<String>,
    buyer_address: Option<String>,
    /// Cash handed over by the customer, when the cashier entered it.
    cash_given_hale: Option<i64>,
    checkout_id: Option<String>,
    /// Reserved bank variable symbol returned by POST /api/qr-payment/reserve.
    qr_vs: Option<i64>,
}

#[derive(Deserialize)]
struct ItemReq {
    position: i64,
    price_czk: String, // user-entered Kč, comma or dot (final post-discount price)
    barcode: Option<String>,
    /// Optional whole-piece quantity (e.g. from `2 × 199` on the numpad). Defaults to 1.
    qty: Option<i64>,
    /// Optional multiplier note (e.g. "1,5 × 99 Kč") appended to the item label.
    label_suffix: Option<String>,
    /// Optional positive VAT-inclusive discount amount in haléře granted on this line.
    discount_hale: Option<i64>,
    /// Optional short discount label (e.g. "20 %") printed on the receipt discount line.
    discount_label: Option<String>,
    /// VAT rate the cashier SAW on screen. When sent, it must match the rate the
    /// server is about to book, otherwise the sale is refused.
    vat_rate: Option<i64>,
    /// When set, this line is a chained add-on (příplatek) looked up from `addons`.
    #[serde(default)]
    addon_id: Option<i64>,
}

/// Buyer name / address: single line, no CSV separators, sensible length.
fn clean_buyer_text(raw: Option<&str>) -> Option<String> {
    let cleaned: String = raw?
        .chars()
        .map(|c| if c.is_control() || c == ';' { ' ' } else { c })
        .take(200)
        .collect();
    let cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    (!cleaned.is_empty()).then_some(cleaned)
}

/// GET /api/ares/{ico} — company name, address and DIČ from the public register.
async fn api_ares(State(s): State<Arc<AppState>>, Path(ico): Path<String>) -> Response {
    let Some(ico) = crate::ares::normalize_ico(&ico) else {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "IČO musí mít 8 číslic"}))).into_response();
    };
    match crate::ares::lookup(&s.http_client(), &ico).await {
        Ok(Some(c)) => Json(json!({"found": true, "company": c})).into_response(),
        Ok(None) => (StatusCode::NOT_FOUND, Json(json!({"error": "Firma s tímto IČO neexistuje. Zkontrolujte číslo."}))).into_response(),
        Err(e) => {
            tracing::warn!("ARES lookup failed: {e}");
            (StatusCode::BAD_GATEWAY, Json(json!({"error": "Seznam firem teď neodpovídá. Vyplňte název a sídlo ručně."}))).into_response()
        }
    }
}

/// Refuse to sell while the saved settings are unreadable (see config.rs
/// `settings_lost`) — otherwise real sales would land in the test database.
fn settings_lost_response(s: &AppState) -> Option<Response> {
    if s.read_cfg().is_ok_and(|c| !c.settings_lost) {
        return None;
    }
    Some(
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": "Nastavení pokladny je poškozené. Neprodávejte a zavolejte podporu."})),
        )
            .into_response(),
    )
}

fn require_checkout_id(raw: Option<&str>) -> Result<String, Response> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "Chybí ID operace (checkout_id). Obnovte stránku a zkuste to znovu."})),
        )
            .into_response());
    };
    if s.len() > 128
        || !s
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "Neplatné ID operace (checkout_id)."})),
        )
            .into_response());
    }
    Ok(s.to_string())
}

/// Identity of a checkout request. `v2:` also covers each line's add-on, so a retry that
/// swaps the add-on under the same checkout_id is a conflict, not a replay.
fn sale_request_fingerprint(
    req: &SaleRequest,
    buyer_ico: &Option<String>,
    buyer_dic: &Option<String>,
    buyer_name: &Option<String>,
    buyer_address: &Option<String>,
) -> String {
    format!("v2:{}", sale_fingerprint_body(req, buyer_ico, buyer_dic, buyer_name, buyer_address, true))
}

/// The `v1` form written before add-on identity was part of the fingerprint.
fn legacy_sale_request_fingerprint(
    req: &SaleRequest,
    buyer_ico: &Option<String>,
    buyer_dic: &Option<String>,
    buyer_name: &Option<String>,
    buyer_address: &Option<String>,
) -> String {
    sale_fingerprint_body(req, buyer_ico, buyer_dic, buyer_name, buyer_address, false)
}

/// A stored fingerprint replays the same checkout when it is the current `v2:` one or a
/// `v1` one written before the upgrade.
fn fingerprint_matches(stored: &str, fingerprint: &str, legacy_fingerprint: &str) -> bool {
    stored == fingerprint || stored == legacy_fingerprint
}

/// Parse a signed non-zero Kč amount (e.g. "100,00" or "-100,50") into haléře.
fn parse_signed_czk(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if let Some(rest) = s.strip_prefix('-') {
        let pos = parse_czk(rest.trim())?;
        if pos <= 0 {
            return None;
        }
        pos.checked_neg()
    } else {
        let pos = parse_czk(s)?;
        if pos <= 0 {
            return None;
        }
        Some(pos)
    }
}

fn sale_fingerprint_body(
    req: &SaleRequest,
    buyer_ico: &Option<String>,
    buyer_dic: &Option<String>,
    buyer_name: &Option<String>,
    buyer_address: &Option<String>,
    with_addon: bool,
) -> String {
    let items: Vec<Value> = req
        .items
        .iter()
        .map(|it| {
            let price = parse_signed_czk(&it.price_czk)
                .map(|h| json!(h))
                .unwrap_or_else(|| json!(it.price_czk.trim()));
            let mut row = vec![
                json!(it.position),
                price,
                json!(it.barcode.as_deref().map(str::trim).unwrap_or("")),
                json!(it.qty.unwrap_or(1)),
                json!(it.label_suffix.as_deref().map(str::trim).unwrap_or("")),
                json!(it.discount_hale.unwrap_or(0)),
                json!(it.discount_label.as_deref().map(str::trim).unwrap_or("")),
                json!(it.vat_rate),
            ];
            if with_addon {
                row.push(json!(it.addon_id));
            }
            json!(row)
        })
        .collect();
    json!({
        "op": "sale",
        "pm": req.payment_method,
        "qr_vs": req.qr_vs,
        "cash_given": req.cash_given_hale,
        "buyer": [buyer_ico, buyer_dic, buyer_name, buyer_address],
        "items": items,
    })
    .to_string()
}

fn storno_request_fingerprint(
    req: &StornoRequest,
    reason: &str,
    refund_account: Option<&str>,
) -> String {
    let items_val = match req.items.as_deref() {
        None => json!("all"),
        Some(parts) => {
            let mut pairs: Vec<(i64, i64)> = parts.iter().map(|p| (p.item_id, p.amount_hale)).collect();
            pairs.sort_unstable();
            json!(pairs)
        }
    };
    json!({
        "op": "storno",
        "receipt_no": req.receipt_no,
        "reason": reason,
        "refund_account": refund_account.unwrap_or(""),
        "expected_received_hale": req.expected_received_hale,
        "items": items_val,
    })
    .to_string()
}

fn sale_response_json(
    cfg: &crate::config::Config,
    sale: &db::Sale,
    job: Option<&db::PrintJob>,
    duplicate: bool,
) -> Value {
    let receipt = render_receipt(cfg, sale);
    let print_status = job.map(|j| j.status.as_str()).unwrap_or("skipped");
    let print_failed = job.map(db::PrintJob::print_failed).unwrap_or(false);
    let print_error = job.and_then(|j| j.last_error.clone());
    let drawer_status = job.map(|j| j.drawer_status.as_str()).unwrap_or("none");
    let drawer_error = job.and_then(|j| j.drawer_error.clone());
    json!({
        "ok": true,
        "duplicate": duplicate,
        "is_storno": sale.is_storno,
        "storno_of": sale.storno_of,
        "receipt_no": sale.receipt_no,
        "total_hale": sale.total_hale,
        "received_hale": sale.received_hale(),
        "payment_method": sale.payment_method,
        "qr_vs": sale.qr_vs,
        "kh_section": sale.kh_section,
        "pok": sale.pok_code,
        "playground": cfg.is_playground(),
        "receipt": receipt,
        "print_status": print_status,
        "print_failed": print_failed,
        "print_error": print_error,
        "drawer_status": drawer_status,
        "drawer_error": drawer_error,
    })
}

/// A goods line resolved from its barcode or button. The add-on is the barcode's, else the
/// button's, the same one `api_barcode_lookup` shows the cashier.
struct CheckoutGoods {
    position: i64,
    label: String,
    vat_rate: i64,
    legacy_fee_hale: i64,
    addon_id: Option<i64>,
}

fn resolve_checkout_product(db: &rusqlite::Connection, it: &ItemReq) -> Result<CheckoutGoods, (StatusCode, String)> {
    let from_barcode = it.barcode.as_deref().and_then(|c| db::lookup_barcode(db, c).ok().flatten());
    if let Some(bp) = from_barcode {
        let (button_fee, button_addon): (i64, Option<i64>) = db
            .query_row(
                "SELECT recycling_fee_hale, addon_id FROM buttons WHERE position=?1",
                rusqlite::params![bp.button_position],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap_or((0, None));
        return Ok(CheckoutGoods {
            position: bp.button_position,
            label: bp.label,
            vat_rate: bp.vat_rate as i64,
            legacy_fee_hale: if bp.recycling_fee_hale > 0 { bp.recycling_fee_hale } else { button_fee },
            addon_id: bp.addon_id.or(button_addon),
        });
    }
    db.query_row(
        "SELECT label, vat_rate, recycling_fee_hale, addon_id FROM buttons WHERE position=?1 AND active=1",
        rusqlite::params![it.position],
        |r| {
            Ok(CheckoutGoods {
                position: it.position,
                label: r.get(0)?,
                vat_rate: r.get(1)?,
                legacy_fee_hale: r.get(2)?,
                addon_id: r.get(3)?,
            })
        },
    )
    .map_err(|_| (StatusCode::BAD_REQUEST, format!("neznámá položka {}", it.position)))
}

async fn api_sale(State(s): State<Arc<AppState>>, Json(req): Json<SaleRequest>) -> Response {
    if let Some(resp) = settings_lost_response(&s) {
        return resp;
    }
    let checkout_id = match require_checkout_id(req.checkout_id.as_deref()) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    if !["cash", "card", "qr"].contains(&req.payment_method.as_str()) {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "Neplatný způsob platby."}))).into_response();
    }
    let buyer_ico = match sanitize_alnum_opt(req.buyer_ico.clone(), "IČO odběratele") {
        Ok(v) => v,
        Err(e) => return (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response(),
    };
    let buyer_dic = match sanitize_alnum_opt(req.buyer_dic.clone(), "DIČ odběratele") {
        Ok(v) => v,
        Err(e) => return (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response(),
    };
    let buyer_name = clean_buyer_text(req.buyer_name.as_deref());
    let buyer_address = clean_buyer_text(req.buyer_address.as_deref());
    let fingerprint = sale_request_fingerprint(&req, &buyer_ico, &buyer_dic, &buyer_name, &buyer_address);
    let legacy_fingerprint = legacy_sale_request_fingerprint(&req, &buyer_ico, &buyer_dic, &buyer_name, &buyer_address);

    // 1. Check for an existing operation BEFORE revalidating against today's catalog.
    {
        let state_c = s.clone();
        let cid_c = checkout_id.clone();
        let existing = tokio::task::spawn_blocking(move || {
            let db = state_c.lock_db().map_err(db::DbError::Invalid)?;
            db::lookup_checkout_operation(&db, &cid_c)
        })
        .await;
        match existing {
            Ok(Ok(Some((sale, stored_fp, job)))) => {
                if (sale.is_storno && sale.storno_of.is_some())
                    || stored_fp.as_deref().is_some_and(|stored| {
                        !fingerprint_matches(stored, &fingerprint, &legacy_fingerprint)
                    })
                {
                    return (
                        StatusCode::CONFLICT,
                        Json(json!({"error": "Toto ID operace už patří jinému nákupu nebo vrácení. Zkontrolujte poslední účtenku a zkuste operaci znovu."})),
                    )
                        .into_response();
                }
                let Ok(cfg) = s.read_cfg() else {
                    return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": "Interní chyba konfigurace."}))).into_response();
                };
                return Json(sale_response_json(&cfg, &sale, job.as_ref(), true)).into_response();
            }
            Ok(Ok(None)) => {}
            Ok(Err(db::DbError::Invalid(msg))) => {
                return (StatusCode::BAD_REQUEST, Json(json!({"error": msg}))).into_response()
            }
            Ok(Err(e)) => {
                tracing::error!("api_sale lookup error: {e}");
                return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": "Chyba čtení databáze pokladny."}))).into_response();
            }
            Err(e) => {
                tracing::error!("api_sale lookup join error: {e}");
                return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": "Interní chyba pokladny."}))).into_response();
            }
        }
    }

    // 2. Validate request + commit sale, EET outbox row, and print/drawer job in one
    //    blocking SQLite transaction (never blocking Tokio worker threads).
    let state_c = s.clone();
    let commit_res = tokio::task::spawn_blocking(move || -> Result<(db::Sale, bool, Option<db::PrintJob>, crate::config::Config), (StatusCode, String)> {
        let cfg = state_c
            .read_cfg()
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?
            .clone();
        let rates = crate::config::VatRates::from_cfg(&cfg.vat).unwrap_or_default();
        let eet_id = db::EetIdentity::from_cfg(&cfg.eet);
        let mut db = state_c
            .lock_db()
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;

        let mut items = Vec::with_capacity(req.items.len());
        let mut total: i64 = 0;
        let mut neg_abs_total: i64 = 0;
        // Per add-on id: quantity the goods lines need, and quantity the add-on lines bring.
        let mut required_addons: BTreeMap<i64, i64> = BTreeMap::new();
        let mut supplied_addons: BTreeMap<i64, i64> = BTreeMap::new();
        for it in &req.items {
            let Some(hale) = parse_signed_czk(&it.price_czk) else {
                return Err((StatusCode::BAD_REQUEST, format!("neplatná částka: {}", it.price_czk)));
            };
            let qty = it.qty.unwrap_or(1).clamp(1, 9999);
            let is_neg = hale < 0;
            if is_neg && it.addon_id.is_some() {
                return Err((StatusCode::BAD_REQUEST, "Na příplatek nelze zadat zápornou částku.".into()));
            }
            let (position, label, vat_rate, unit_rp_hale, is_addon) = if let Some(aid) = it.addon_id {
                let Some(a) = db::get_addon(&db, aid).ok().flatten() else {
                    return Err((StatusCode::BAD_REQUEST, format!("Příplatek už neexistuje (č. {aid}). Odeberte zboží křížkem a přidejte ho znovu.")));
                };
                let expected = a.price_hale.saturating_mul(qty);
                if hale != expected {
                    return Err((
                        StatusCode::BAD_REQUEST,
                        format!(
                            "Cena příplatku „{}“ neodpovídá ceníku (očekáváno {} Kč). Odeberte zboží křížkem a přidejte ho znovu.",
                            a.name,
                            crate::vat::fmt_czk_comma(expected)
                        ),
                    ));
                }
                *supplied_addons.entry(aid).or_insert(0) += qty;
                (0i64, a.name, a.vat_rate as i64, 0i64, true)
            } else {
                let goods = resolve_checkout_product(&db, it)?;
                if !is_neg {
                    if let Some(aid) = goods.addon_id {
                        *required_addons.entry(aid).or_insert(0) += qty;
                    }
                }
                // A linked add-on line already carries the fee, so the goods line must not repeat it.
                let unit_rp = if is_neg || goods.addon_id.is_some() { 0 } else { goods.legacy_fee_hale };
                (goods.position, goods.label, goods.vat_rate, unit_rp, false)
            };
            if let Some(shown) = it.vat_rate {
                if shown != vat_rate {
                    return Err((
                        StatusCode::CONFLICT,
                        format!(
                            "Sazba DPH u položky „{label}“ nesouhlasí (obrazovka {shown} %, pokladna {vat_rate} %). Obnovte stránku klávesou F5 a zadejte nákup znovu."
                        ),
                    ));
                }
            }
            let vat_rate_u8 = u8::try_from(vat_rate)
                .map_err(|_| (StatusCode::BAD_REQUEST, "neplatná sazba DPH".into()))?;
            let suffix = it
                .label_suffix
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| {
                    s.chars()
                        .filter(|&c| !c.is_control() && c != ';')
                        .take(32)
                        .collect::<String>()
                })
                .filter(|s| !s.is_empty());
            let final_label = match suffix {
                Some(sfx) => format!("{label} ({sfx})"),
                None => label,
            };
            let discount_hale = it.discount_hale.unwrap_or(0);
            if is_neg {
                if discount_hale != 0 {
                    return Err((StatusCode::BAD_REQUEST, "Na zápornou položku nelze zadat slevu.".into()));
                }
                let abs_hale = hale
                    .checked_neg()
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "částka přesahuje povolený limit".into()))?;
                neg_abs_total = neg_abs_total
                    .checked_add(abs_hale)
                    .ok_or_else(|| (StatusCode::BAD_REQUEST, "částka přesahuje povolený limit".into()))?;
            } else {
                if discount_hale < 0 || hale.checked_add(discount_hale).map_or(true, |v| v > crate::vat::MAX_AMOUNT_HALE) {
                    return Err((StatusCode::BAD_REQUEST, "neplatná výše slevy u položky".into()));
                }
                if is_addon && discount_hale > 0 {
                    return Err((StatusCode::BAD_REQUEST, "Na příplatek nelze poskytnout slevu.".into()));
                }
            }
            let discount_label = if discount_hale > 0 {
                it.discount_label
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or("")
                    .chars()
                    .filter(|&c| !c.is_control() && c != ';')
                    .take(20)
                    .collect::<String>()
            } else {
                String::new()
            };
            let line_rp = if is_neg { 0 } else { unit_rp_hale.max(0).saturating_mul(qty).min(hale) };
            total = total
                .checked_add(hale)
                .filter(|&t| t.unsigned_abs() <= crate::vat::MAX_AMOUNT_HALE as u64)
                .ok_or_else(|| (StatusCode::BAD_REQUEST, "částka přesahuje povolený limit".into()))?;
            items.push(SaleItemInput {
                position,
                label: final_label,
                vat_rate: vat_rate_u8,
                qty,
                line_hale: hale,
                recycling_fee_hale: line_rp,
                discount_hale,
                discount_label,
                orig_item_id: None,
                zaklad_hale: None,
                dph_hale: None,
                is_addon,
            });
        }
        if items.is_empty() {
            return Err((StatusCode::BAD_REQUEST, "prázdný nákup".into()));
        }
        if neg_abs_total > db::FULL_DOCUMENT_LIMIT_HALE {
            return Err((
                StatusCode::BAD_REQUEST,
                "Vrácení bez účtenky jde jen do 10 000 Kč. Nad 10 000 Kč použijte Storno účtenky.".into(),
            ));
        }
        if total == 0 {
            return Err((
                StatusCode::BAD_REQUEST,
                "Celkem je 0,00 Kč. Výměnu za stejnou cenu zadejte zvlášť, nebo použijte Storno.".into(),
            ));
        }
        let addon_ids: BTreeSet<i64> = required_addons.keys().chain(supplied_addons.keys()).copied().collect();
        for aid in addon_ids {
            let need = required_addons.get(&aid).copied().unwrap_or(0);
            let have = supplied_addons.get(&aid).copied().unwrap_or(0);
            if need == have {
                continue;
            }
            let name = db::get_addon(&db, aid)
                .ok()
                .flatten()
                .map_or_else(|| format!("#{aid}"), |a| a.name);
            let msg = match (need, have) {
                (n, 0) => format!("K zboží chybí příplatek „{name}“ ({n}×). Odeberte zboží křížkem a přidejte ho znovu."),
                (0, h) => format!("Příplatek „{name}“ ({h}×) nemá v nákupu přiřazené zboží. Odeberte zboží křížkem a přidejte ho znovu."),
                (n, h) => format!("Množství příplatku „{name}“ nesouhlasí se zbožím (zboží {n}×, příplatek {h}×). Odeberte zboží křížkem a přidejte ho znovu."),
            };
            return Err((StatusCode::BAD_REQUEST, msg));
        }

        let is_unlinked_return = total < 0;
        let any_buyer = buyer_ico.is_some() || buyer_dic.is_some() || buyer_name.is_some() || buyer_address.is_some();
        if neg_abs_total > 0 && any_buyer {
            return Err((
                StatusCode::BAD_REQUEST,
                "Vrácení pro firmu vyžaduje Storno původní účtenky.".into(),
            ));
        }
        if is_unlinked_return {
            if req.payment_method == "qr" {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "Vrácení bez účtenky lze vyplatit jen hotově nebo kartou.".into(),
                ));
            }
            if total.unsigned_abs() > db::FULL_DOCUMENT_LIMIT_HALE as u64 {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "Vrácení bez účtenky jde jen do 10 000 Kč. Nad 10 000 Kč použijte Storno účtenky.".into(),
                ));
            }
        }
        if total > db::FULL_DOCUMENT_LIMIT_HALE && any_buyer && (buyer_name.is_none() || buyer_address.is_none()) {
            return Err((
                StatusCode::BAD_REQUEST,
                "Nad 10 000 Kč musí mít doklad pro firmu název i sídlo odběratele. Najděte firmu podle IČO, nebo zvolte jen účtenku.".into(),
            ));
        }
        let cash = req.payment_method == "cash";
        if cash && total > db::CASH_LIMIT_HALE {
            return Err((
                StatusCode::BAD_REQUEST,
                "Nad 270 000 Kč nelze platit hotově (zákon č. 254/2004 Sb.). Zvolte platbu kartou.".into(),
            ));
        }

        let received = total.saturating_add(crate::vat::cash_rounding_hale(total, &req.payment_method));
        let input = SaleInput {
            items,
            payment_method: req.payment_method.clone(),
            buyer_ico,
            buyer_dic,
            buyer_name,
            buyer_address,
            storno_reason: is_unlinked_return.then(|| db::STORNO_REASONS[0].to_string()),
            refund_account: None,
            cash_given_hale: if is_unlinked_return {
                None
            } else {
                req.cash_given_hale.filter(|g| cash && *g >= total && *g <= crate::vat::MAX_AMOUNT_HALE)
            },
            is_storno: is_unlinked_return,
            storno_of: None,
            unlinked_return: is_unlinked_return,
            checkout_id: Some(checkout_id),
            request_fingerprint: Some(fingerprint),
            qr_vs: if is_unlinked_return { None } else { req.qr_vs },
            seller_json: serde_json::to_string(&cfg.shop).ok(),
        };
        let print_spec = db::PrintJobSpec {
            should_print: cfg.server.printer_enabled,
            should_kick_drawer: cash && received != 0,
        };
        match db::commit_sale_with_print_job(&mut db, &input, &rates, Some(&eet_id), print_spec) {
            Ok((sale, dup, job)) => Ok((sale, dup, job, cfg)),
            Err(db::DbError::Invalid(msg)) => Err((StatusCode::BAD_REQUEST, msg)),
            Err(db::DbError::Conflict(msg)) => Err((StatusCode::CONFLICT, msg)),
            Err(e) => {
                tracing::error!("api_sale commit error: {e}");
                Err((
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Prodej se nepodařilo uložit do databáze. Zkuste to znovu.".into(),
                ))
            }
        }
    })
    .await;

    let (sale, already_existed, print_job, cfg) = match commit_res {
        Ok(Ok(v)) => v,
        Ok(Err((status, msg))) => return (status, Json(json!({"error": msg}))).into_response(),
        Err(e) => {
            tracing::error!("api_sale join error: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": "Interní chyba pokladny."}))).into_response();
        }
    };

    if !already_existed {
        // Wake background workers (hints only — SQLite holds durable EET & print jobs).
        s.wake_eet();
        s.wake_printer();
        let pole_title = if sale.is_storno {
            format!("Vrácení {}", sale.receipt_no)
        } else {
            format!("Účtenka {}", sale.receipt_no)
        };
        s.queue_pole_display(
            pole_title,
            format!("{} Kč", crate::vat::fmt_czk_comma(sale.received_hale())),
        );
    }

    Json(sale_response_json(&cfg, &sale, print_job.as_ref(), already_existed)).into_response()
}

/// GET /api/sale/by-checkout/{checkout_id} — reconnect & status lookup so a browser
/// that lost the POST /api/sale or /api/storno response recovers the original receipt
/// and live print/drawer/EET status without duplicating the operation.
async fn api_sale_by_checkout(
    State(s): State<Arc<AppState>>,
    Path(checkout_id): Path<String>,
) -> Response {
    let state_c = s.clone();
    let res = tokio::task::spawn_blocking(move || {
        let db = state_c.lock_db().map_err(db::DbError::Invalid)?;
        db::lookup_checkout_operation(&db, &checkout_id)
    })
    .await;
    let found = match res {
        Ok(Ok(v)) => v,
        Ok(Err(db::DbError::Invalid(msg))) => {
            return (StatusCode::BAD_REQUEST, Json(json!({"error": msg}))).into_response()
        }
        Ok(Err(e)) => {
            tracing::error!("api_sale_by_checkout error: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": "Chyba čtení databáze pokladny."}))).into_response();
        }
        Err(e) => {
            tracing::error!("api_sale_by_checkout join error: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": "Interní chyba pokladny."}))).into_response();
        }
    };
    let Some((sale, _, job)) = found else {
        return Json(json!({"found": false})).into_response();
    };
    let Ok(cfg) = s.read_cfg() else {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": "Interní chyba konfigurace."}))).into_response();
    };
    let mut body = sale_response_json(&cfg, &sale, job.as_ref(), false);
    if let Some(obj) = body.as_object_mut() {
        obj.insert("found".to_string(), json!(true));
    }
    Json(body).into_response()
}

#[derive(Deserialize)]
struct SalePreviewItem {
    line_hale: i64,
    vat_rate: u8,
}

#[derive(Deserialize)]
struct SalePreviewReq {
    items: Vec<SalePreviewItem>,
    #[serde(default)]
    payment_method: Option<String>,
}

/// POST /api/sale/preview — authoritative Rust VAT-summary & rounding quote for
/// the checkout receipt preview so the UI never diverges from `vat::VatSummary`.
async fn api_sale_preview(
    State(s): State<Arc<AppState>>,
    Json(req): Json<SalePreviewReq>,
) -> Response {
    let Ok(cfg) = s.read_cfg() else {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": "Interní chyba konfigurace."}))).into_response();
    };
    let rates = crate::config::VatRates::from_cfg(&cfg.vat).unwrap_or_default();
    let method = req.payment_method.as_deref().unwrap_or("cash");
    let mut lines: Vec<(i64, u8)> = Vec::with_capacity(req.items.len());
    let mut has_exempt = false;
    let mut has_reduced = false;
    let mut has_basic = false;
    let mut neg_abs_total: i64 = 0;
    for it in &req.items {
        if it.line_hale == 0 {
            return (StatusCode::BAD_REQUEST, Json(json!({"error": "neplatná částka položky"}))).into_response();
        }
        if it.line_hale < 0 {
            let Some(abs_hale) = it.line_hale.checked_neg() else {
                return (StatusCode::BAD_REQUEST, Json(json!({"error": "neplatná částka položky"}))).into_response();
            };
            neg_abs_total = neg_abs_total.saturating_add(abs_hale);
        }
        if it.vat_rate == rates.basic {
            has_basic = true;
        } else if it.vat_rate == rates.reduced {
            has_reduced = true;
        } else if it.vat_rate == rates.exempt {
            has_exempt = true;
        }
        lines.push((it.line_hale, it.vat_rate));
    }
    if lines.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "prázdný nákup"}))).into_response();
    }
    if neg_abs_total > db::FULL_DOCUMENT_LIMIT_HALE {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "Vrácení bez účtenky jde jen do 10 000 Kč. Nad 10 000 Kč použijte Storno účtenky."})),
        )
            .into_response();
    }
    let summary = match crate::vat::VatSummary::from_lines(&lines, &rates) {
        Ok(v) => v,
        Err(msg) => return (StatusCode::BAD_REQUEST, Json(json!({"error": msg}))).into_response(),
    };
    let rounding = crate::vat::cash_rounding_hale(summary.celkem, method);
    let payable = summary.celkem.saturating_add(rounding);
    let mut vat_rows: Vec<Value> = Vec::with_capacity(3);
    if has_exempt {
        vat_rows.push(json!({
            "rate": rates.exempt,
            "netto_hale": summary.osvobozeno,
            "dph_hale": 0,
            "gross_hale": summary.osvobozeno,
        }));
    }
    if has_reduced {
        vat_rows.push(json!({
            "rate": rates.reduced,
            "netto_hale": summary.zaklad_reduced,
            "dph_hale": summary.dph_reduced,
            "gross_hale": summary.zaklad_reduced.saturating_add(summary.dph_reduced),
        }));
    }
    if has_basic {
        vat_rows.push(json!({
            "rate": rates.basic,
            "netto_hale": summary.zaklad_basic,
            "dph_hale": summary.dph_basic,
            "gross_hale": summary.zaklad_basic.saturating_add(summary.dph_basic),
        }));
    }
    vat_rows.sort_by_key(|r| r.get("rate").and_then(Value::as_u64).unwrap_or(0));
    Json(json!({
        "total_hale": summary.celkem,
        "rounding_hale": rounding,
        "payable_hale": payable,
        "vat_rows": vat_rows,
    }))
    .into_response()
}

/// GET /api/print-jobs/attention — recent print or drawer jobs that failed or had
/// an unknown outcome across restarts (never cleared merely by a newer sale succeeding).
async fn api_print_jobs_attention(State(s): State<Arc<AppState>>) -> Response {
    let state_c = s.clone();
    let res = tokio::task::spawn_blocking(move || {
        let db = state_c.lock_db().map_err(db::DbError::Invalid)?;
        db::list_attention_print_jobs(&db, 10)
    })
    .await;
    match res {
        Ok(Ok(jobs)) => Json(json!({"jobs": jobs})).into_response(),
        Ok(Err(e)) => {
            tracing::error!("api_print_jobs_attention error: {e}");
            (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": "Chyba čtení tiskových úloh."}))).into_response()
        }
        Err(e) => {
            tracing::error!("api_print_jobs_attention join error: {e}");
            (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": "Interní chyba pokladny."}))).into_response()
        }
    }
}

/// POST /api/print-jobs/{receipt_no}/ack-drawer — acknowledge a failed/unknown drawer alert
/// without automatically re-kicking the cash drawer.
async fn api_ack_drawer_alert(State(s): State<Arc<AppState>>, Path(no): Path<i64>) -> Response {
    let state_c = s.clone();
    let res = tokio::task::spawn_blocking(move || {
        let db = state_c.lock_db().map_err(db::DbError::Invalid)?;
        db::acknowledge_drawer_alert(&db, no)
    })
    .await;
    match res {
        Ok(Ok(())) => Json(json!({"ok": true})).into_response(),
        Ok(Err(e)) => {
            tracing::error!("api_ack_drawer_alert error: {e}");
            (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": "Chyba uložení stavu zásuvky."}))).into_response()
        }
        Err(e) => {
            tracing::error!("api_ack_drawer_alert join error: {e}");
            (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": "Interní chyba pokladny."}))).into_response()
        }
    }
}

#[derive(Deserialize)]
struct StornoRequest {
    receipt_no: i64,
    reason: Option<String>,
    /// What to return; omitted = everything that is still left on the receipt.
    items: Option<Vec<RefundPart>>,
    /// Customer's account for a refund of a QR payment.
    refund_account: Option<String>,
    /// Mandatory idempotency key: a retry never refunds twice and a changed request returns 409.
    checkout_id: Option<String>,
    /// The cash the cashier was shown in the preview (`received_hale`, negative).
    /// If the receipt changed since, the refund is refused instead of paying a different amount.
    expected_received_hale: Option<i64>,
}

#[derive(Deserialize)]
struct RefundPart {
    item_id: i64,
    amount_hale: i64,
}

fn to_refund_selection(parts: Option<&[RefundPart]>) -> db::RefundSelection {
    match parts {
        None => db::RefundSelection::All,
        Some(list) => db::RefundSelection::Parts(
            list.iter()
                .map(|p| db::RefundPartInput {
                    item_id: p.item_id,
                    amount_hale: p.amount_hale,
                })
                .collect(),
        ),
    }
}

const STALE_REFUND_MSG: &str =
    "Účtenka se mezitím změnila. Vrácená částka je jiná, než jste viděli. Stornujte ji znovu z aktuálního náhledu.";

#[derive(Deserialize)]
struct StornoPreviewRequest {
    receipt_no: i64,
    items: Option<Vec<RefundPart>>,
}

/// POST /api/storno/preview — what the cashier will hand back for the picked lines.
/// Uses the exact same cumulative `db::quote_refund` calculation as `POST /api/storno`.
async fn api_storno_preview(State(s): State<Arc<AppState>>, Json(req): Json<StornoPreviewRequest>) -> Response {
    let selection = to_refund_selection(req.items.as_deref());
    let receipt_no = req.receipt_no;
    let state_c = s.clone();
    let res = tokio::task::spawn_blocking(move || -> Result<db::RefundQuote, (StatusCode, String)> {
        let cfg = state_c
            .read_cfg()
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?
            .clone();
        let rates = crate::config::VatRates::from_cfg(&cfg.vat).unwrap_or_default();
        let db = state_c
            .lock_db()
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
        match db::get_sale(&db, receipt_no) {
            Ok(Some(sale)) if !sale.is_storno => {}
            Ok(Some(_)) => return Err((StatusCode::CONFLICT, "Tohle už je storno.".into())),
            Ok(None) => return Err((StatusCode::NOT_FOUND, "Účtenka s tímto číslem není.".into())),
            Err(e) => {
                tracing::error!("api_storno_preview read error: {e}");
                return Err((StatusCode::INTERNAL_SERVER_ERROR, "Chyba čtení databáze pokladny.".into()));
            }
        }
        match db::quote_refund(&db, receipt_no, &selection, &rates) {
            Ok(quote) => Ok(quote),
            Err(db::DbError::Invalid(msg)) | Err(db::DbError::Conflict(msg)) => Err((StatusCode::CONFLICT, msg)),
            Err(e) => {
                tracing::error!("api_storno_preview quote error: {e}");
                Err((StatusCode::INTERNAL_SERVER_ERROR, "Chyba výpočtu vrácení.".into()))
            }
        }
    })
    .await;

    match res {
        Ok(Ok(quote)) => Json(json!({
            "total_hale": quote.total_hale,
            "received_hale": quote.received_hale,
            "payment_method": quote.original.payment_method,
            "vat": quote.vat,
        }))
        .into_response(),
        Ok(Err((status, msg))) => (status, Json(json!({"error": msg}))).into_response(),
        Err(e) => {
            tracing::error!("api_storno_preview join error: {e}");
            (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": "Interní chyba pokladny."}))).into_response()
        }
    }
}

/// The seller printed on a storno: today's shop, but with the VAT status (DIČ) of the receipt it
/// corrects. A sale made by a VAT payer is corrected by a tax document with VAT even after the
/// registration ended, and a sale made by a non-payer never gets VAT later (§ 42, § 42a ZDPH).
/// Receipts without a snapshot (before schema v25) follow today's setting.
fn storno_seller_json(shop: &crate::config::ShopCfg, original: Option<&str>) -> Option<String> {
    let mut seller = shop.clone();
    if let Some(booked) = original.and_then(|j| serde_json::from_str::<crate::config::ShopCfg>(j).ok()) {
        if booked.dic.trim().is_empty() != seller.dic.trim().is_empty() {
            seller.dic = booked.dic;
        }
    }
    serde_json::to_string(&seller).ok()
}

async fn api_storno(State(s): State<Arc<AppState>>, Json(req): Json<StornoRequest>) -> Response {
    if let Some(resp) = settings_lost_response(&s) {
        return resp;
    }
    let checkout_id = match require_checkout_id(req.checkout_id.as_deref()) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    let reason = clean_buyer_text(req.reason.as_deref()).unwrap_or_else(|| db::STORNO_REASONS[0].to_string());
    let raw_refund_account = req
        .refund_account
        .as_deref()
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .map(ToString::to_string);
    let fingerprint = storno_request_fingerprint(&req, &reason, raw_refund_account.as_deref());

    // 1. Check existing operation ID BEFORE revalidating refundable amounts or catalog.
    {
        let state_c = s.clone();
        let cid_c = checkout_id.clone();
        let existing = tokio::task::spawn_blocking(move || {
            let db = state_c.lock_db().map_err(db::DbError::Invalid)?;
            db::lookup_checkout_operation(&db, &cid_c)
        })
        .await;
        match existing {
            Ok(Ok(Some((sale, stored_fp, job)))) => {
                let matches = match stored_fp.as_deref() {
                    Some(stored) => stored == fingerprint,
                    None => sale.is_storno && sale.storno_of == Some(req.receipt_no),
                };
                if !matches {
                    return (
                        StatusCode::CONFLICT,
                        Json(json!({"error": "Toto ID vrácení už patří jiné operaci. Obnovte náhled a zkontrolujte uložené storno."})),
                    )
                        .into_response();
                }
                let Ok(cfg) = s.read_cfg() else {
                    return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": "Interní chyba konfigurace."}))).into_response();
                };
                return Json(sale_response_json(&cfg, &sale, job.as_ref(), true)).into_response();
            }
            Ok(Ok(None)) => {}
            Ok(Err(db::DbError::Invalid(msg))) => {
                return (StatusCode::BAD_REQUEST, Json(json!({"error": msg}))).into_response()
            }
            Ok(Err(e)) => {
                tracing::error!("api_storno lookup error: {e}");
                return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": "Chyba čtení databáze pokladny."}))).into_response();
            }
            Err(e) => {
                tracing::error!("api_storno lookup join error: {e}");
                return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": "Interní chyba pokladny."}))).into_response();
            }
        }
    }

    let Some(expected) = req.expected_received_hale else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "Účtenka se změnila. Stornujte ji znovu z aktuálního náhledu."})),
        )
            .into_response();
    };
    let selection = to_refund_selection(req.items.as_deref());
    let receipt_no = req.receipt_no;

    // 2. Quote & commit refund + EET outbox + print/drawer job atomically on a blocking thread.
    let state_c = s.clone();
    let commit_res = tokio::task::spawn_blocking(move || -> Result<(db::Sale, bool, Option<db::PrintJob>, crate::config::Config), (StatusCode, String)> {
        let cfg = state_c
            .read_cfg()
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?
            .clone();
        let rates = crate::config::VatRates::from_cfg(&cfg.vat).unwrap_or_default();
        let eet_id = db::EetIdentity::from_cfg(&cfg.eet);
        let mut db = state_c
            .lock_db()
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;

        let original = match db::get_sale(&db, receipt_no) {
            Ok(Some(sale)) => sale,
            Ok(None) => return Err((StatusCode::NOT_FOUND, "Účtenka s tímto číslem není.".into())),
            Err(e) => {
                tracing::error!("api_storno get_sale error: {e}");
                return Err((StatusCode::INTERNAL_SERVER_ERROR, "Chyba čtení databáze pokladny.".into()));
            }
        };
        let refund_account = match raw_refund_account.as_deref() {
            Some(typed) if original.payment_method == "qr" => match crate::qrpay::refund_account(typed) {
                Ok(account) => Some(account),
                Err(e) => return Err((StatusCode::BAD_REQUEST, e)),
            },
            _ => None,
        };

        let quote = match db::quote_refund(&db, receipt_no, &selection, &rates) {
            Ok(q) => q,
            Err(db::DbError::Invalid(msg)) | Err(db::DbError::Conflict(msg)) => {
                return Err((StatusCode::CONFLICT, msg))
            }
            Err(e) => {
                tracing::error!("api_storno quote error: {e}");
                return Err((StatusCode::INTERNAL_SERVER_ERROR, "Chyba výpočtu vrácení.".into()));
            }
        };
        if quote.received_hale != expected {
            return Err((StatusCode::CONFLICT, STALE_REFUND_MSG.into()));
        }

        let input = SaleInput {
            items: quote.items,
            payment_method: original.payment_method.clone(),
            buyer_ico: original.buyer_ico.clone(),
            buyer_dic: original.buyer_dic.clone(),
            buyer_name: original.buyer_name.clone(),
            buyer_address: original.buyer_address.clone(),
            storno_reason: Some(reason),
            refund_account,
            cash_given_hale: None,
            is_storno: true,
            storno_of: Some(original.receipt_no),
            unlinked_return: false,
            checkout_id: Some(checkout_id),
            request_fingerprint: Some(fingerprint),
            qr_vs: None,
            seller_json: storno_seller_json(&cfg.shop, original.seller_json.as_deref()),
        };
        let print_spec = db::PrintJobSpec {
            should_print: cfg.server.printer_enabled,
            // A cash refund needs the drawer only when cash actually moves.
            should_kick_drawer: original.payment_method == "cash" && quote.received_hale != 0,
        };
        match db::commit_sale_with_print_job(&mut db, &input, &rates, Some(&eet_id), print_spec) {
            Ok((sale, dup, job)) => Ok((sale, dup, job, cfg)),
            Err(db::DbError::Invalid(msg)) | Err(db::DbError::Conflict(msg)) => Err((StatusCode::CONFLICT, msg)),
            Err(e) => {
                tracing::error!("api_storno commit error: {e}");
                Err((
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Storno se nepodařilo uložit do databáze. Zkuste to znovu.".into(),
                ))
            }
        }
    })
    .await;

    let (sale, already_existed, print_job, cfg) = match commit_res {
        Ok(Ok(v)) => v,
        Ok(Err((status, msg))) => return (status, Json(json!({"error": msg}))).into_response(),
        Err(e) => {
            tracing::error!("api_storno join error: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": "Interní chyba pokladny."}))).into_response();
        }
    };

    if !already_existed {
        s.wake_eet();
        s.wake_printer();
        s.queue_pole_display(
            format!("Storno {}", sale.receipt_no),
            format!("{} Kč", crate::vat::fmt_czk_comma(sale.received_hale())),
        );
    }

    Json(sale_response_json(&cfg, &sale, print_job.as_ref(), already_existed)).into_response()
}

async fn api_hw_preview(State(s): State<Arc<AppState>>) -> Json<Value> {
    Json(s.hardware.preview())
}

async fn api_outbox(State(s): State<Arc<AppState>>) -> Json<Value> {
    let (pending, retry, waiting, failed, last_pok, cert, days_left, oldest_unconfirmed) = {
        let Ok(db) = s.lock_db() else {
            return Json(json!({"error": "interní chyba zámku databáze"}));
        };
        let pending = db
            .query_row("SELECT COUNT(*) FROM eet_outbox WHERE status='pending'", [], |r| r.get::<_, i64>(0))
            .unwrap_or(0);
        let retry = db
            .query_row("SELECT COUNT(*) FROM eet_outbox WHERE status='retry'", [], |r| r.get::<_, i64>(0))
            .unwrap_or(0);
        let waiting = db
            .query_row("SELECT COUNT(*) FROM eet_outbox WHERE status='waiting_for_cert'", [], |r| r.get::<_, i64>(0))
            .unwrap_or(0);
        let failed = db
            .query_row("SELECT COUNT(*) FROM eet_outbox WHERE status='failed'", [], |r| r.get::<_, i64>(0))
            .unwrap_or(0);
        let last_pok: Option<String> = db
            .query_row("SELECT pok_code FROM eet_outbox WHERE +status='sent' ORDER BY id DESC LIMIT 1", [], |r| r.get(0))
            .unwrap_or(None);
        let cert = db.query_row(
            "SELECT eic, evidencni_jednotka, pokladni_zarizeni, cert_not_after FROM eet_config WHERE id=1",
            [],
            |r| {
                Ok(json!({
                    "eic": r.get::<_, String>(0)?,
                    "evidencni_jednotka": r.get::<_, String>(1)?,
                    "pokladni_zarizeni": r.get::<_, String>(2)?,
                    "cert_not_after": r.get::<_, Option<String>>(3)?,
                }))
            },
        )
        .unwrap_or(json!(null));
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let days_left = match cert.get("cert_not_after").and_then(|v| v.as_str()) {
            Some(na) => time::OffsetDateTime::parse(na, &time::format_description::well_known::Rfc3339)
                .ok()
                .map(|d| (d.unix_timestamp() - now) / 86400),
            None => None,
        };
        let oldest_unconfirmed = eet_worker::oldest_unconfirmed_receipt(&db);
        (pending, retry, waiting, failed, last_pok, cert, days_left, oldest_unconfirmed)
    };
    let signer = s.read_signer().ok().and_then(|g| g.clone());
    let signer_loaded = signer.is_some();
    // Test mode with the shop's live certificate: receipts go out under the practice one.
    let practice_cert = signer.as_ref().is_some_and(|signer| {
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        s.read_cfg().is_ok_and(|cfg| eet_worker::practice_signer(&cfg, signer, now).is_some())
    });
    let (has_prev_cert, mode, endpoint) = s
        .read_cfg()
        .map(|c| (!c.eet.prev_cert_path.is_empty(), c.server.mode.clone(), c.eet_endpoint().to_string()))
        .unwrap_or_else(|_| (false, String::new(), String::new()));
    Json(json!({
        "pending": pending, "retry": retry, "waiting_for_cert": waiting, "failed": failed,
        "oldest_unconfirmed": oldest_unconfirmed,
        "last_pok": last_pok, "cert": cert, "cert_days_left": days_left,
        "signer_loaded": signer_loaded,
        "practice_cert": practice_cert,
        "has_prev_cert": has_prev_cert,
        "mode": mode, "endpoint": endpoint,
    }))
}

/// GET /api/admin/outbox/failed — list permanently rejected EET outbox items.
async fn api_outbox_failed(State(s): State<Arc<AppState>>) -> Response {
    let db = match s.lock_db() {
        Ok(db) => db,
        Err(e) => return lock_err_response(e),
    };
    match eet_worker::list_failed_outbox(&db) {
        Ok(items) => Json(json!({"items": items})).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e}))).into_response(),
    }
}

#[derive(Deserialize)]
struct ResolveOutboxReq {
    action: String,
    #[serde(default)]
    note: String,
    #[serde(default)]
    use_current_identity: bool,
}

/// POST /api/admin/outbox/{id}/resolve — allow support to either re-queue
/// (`action="retry"`) or mark as manually resolved (`action="resolve"`, requires
/// `note`) a permanently rejected (`failed`) EET outbox row.
async fn api_outbox_resolve(
    State(s): State<Arc<AppState>>,
    Path(outbox_id): Path<i64>,
    Json(req): Json<ResolveOutboxReq>,
) -> Response {
    let current_id = match s.read_cfg() {
        Ok(cfg) => (
            cfg.eet.eic.trim().to_string(),
            cfg.eet.evidencni_jednotka.trim().to_string(),
            cfg.eet.pokladni_zarizeni.trim().to_string(),
        ),
        Err(e) => return lock_err_response(e),
    };
    let res: Result<Option<String>, String> = {
        let mut db = match s.lock_db() {
            Ok(db) => db,
            Err(e) => return lock_err_response(e),
        };
        match req.action.as_str() {
            "retry" => {
                // Also auto-replace the row's stored identity if it fails EET schema validation.
                let stored_invalid = db
                    .query_row(
                        "SELECT eic, evidencni_jednotka, pokladni_zarizeni FROM eet_outbox WHERE id = ?1 AND status = 'failed'",
                        rusqlite::params![outbox_id],
                        |r| {
                            Ok((
                                r.get::<_, Option<String>>(0)?,
                                r.get::<_, Option<String>>(1)?,
                                r.get::<_, Option<String>>(2)?,
                            ))
                        },
                    )
                    .ok()
                    .is_some_and(|(eic, ej, pz)| {
                        eic.as_deref().is_some_and(|v| crate::config::validate_eic(v).is_err())
                            || ej.as_deref().is_some_and(|v| crate::config::validate_evidencni_jednotka(v).is_err())
                            || pz.as_deref().is_some_and(|v| crate::config::validate_pokladni_zarizeni(v).is_err())
                    });
                if req.use_current_identity || stored_invalid {
                    if let Err(e) = crate::config::validate_eic(&current_id.0)
                        .and_then(|_| crate::config::validate_evidencni_jednotka(&current_id.1))
                        .and_then(|_| crate::config::validate_pokladni_zarizeni(&current_id.2))
                    {
                        Err(format!("Nejprve opravte a uložte nastavení EET: {e}"))
                    } else {
                        eet_worker::retry_failed_outbox_row_with_identity(
                            &mut db,
                            outbox_id,
                            Some((&current_id.0, &current_id.1, &current_id.2)),
                        )
                    }
                } else {
                    eet_worker::retry_failed_outbox_row_with_identity(&mut db, outbox_id, None)
                }
            }
            "resolve" => eet_worker::resolve_failed_outbox_row(&mut db, outbox_id, &req.note).map(|()| None),
            _ => Err("neplatná akce (povoleno 'retry' nebo 'resolve')".into()),
        }
    };
    match res {
        Ok(identity_audit) => {
            let mut detail = format!("outbox #{outbox_id}: akce={}", req.action);
            if let Some(a) = &identity_audit {
                detail.push_str(&format!(" ({a})"));
            }
            if !req.note.trim().is_empty() {
                detail.push_str(&format!(" {}", req.note.trim()));
            }
            crate::ops::record(&s, "info", "EET_OUTBOX_RESOLVED", "eet", &detail);
            eet_worker::refresh_outbox_ops_status(&s);
            s.wake_eet();
            Json(json!({"ok": true, "outbox_id": outbox_id, "action": req.action, "identity_updated": identity_audit.is_some()})).into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response(),
    }
}

#[derive(Deserialize)]
struct SettingsPost {
    eic: String,
    evidencni_jednotka: String,
    pokladni_zarizeni: String,
    cert_password: Option<String>,
}

/// Map a save_overrides failure to HTTP: validation errors are the user's
/// fault (400), I/O errors are server failures (500).
fn save_err_response(e: crate::config::ConfigError) -> Response {
    match e {
        crate::config::ConfigError::Validate(msg) => {
            (StatusCode::BAD_REQUEST, Json(json!({"error": msg}))).into_response()
        }
        other => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": other.to_string()})),
        )
            .into_response(),
    }
}

async fn api_get_settings(State(s): State<Arc<AppState>>) -> Json<Value> {
    // C-9: identity comes from the unified config (the same values the
    // signer/worker read); only cert_not_after lives in SQLite.
    let cert_not_after = s.lock_db().ok().and_then(|db| {
        db.query_row(
            "SELECT cert_not_after FROM eet_config WHERE id=1",
            [],
            |r| r.get::<_, Option<String>>(0),
        )
        .unwrap_or(None)
    });
    let Ok(cfg) = s.read_cfg() else {
        return Json(json!({"error": "interní chyba konfigurace"}));
    };
    Json(json!({
        "eic": cfg.eet.eic,
        "evidencni_jednotka": cfg.eet.evidencni_jednotka,
        "pokladni_zarizeni": cfg.eet.pokladni_zarizeni,
        "cert_path": cfg.eet.cert_path,
        "cert_not_after": cert_not_after,
    }))
}

async fn api_post_settings(State(s): State<Arc<AppState>>, Json(req): Json<SettingsPost>) -> Response {
    let eic = req.eic.trim().to_string();
    let ej = req.evidencni_jednotka.trim().to_string();
    let pz = req.pokladni_zarizeni.trim().to_string();
    if let Err(e) = crate::config::validate_eic(&eic) {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response();
    }
    if let Err(e) = crate::config::validate_evidencni_jednotka(&ej) {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response();
    }
    if let Err(e) = crate::config::validate_pokladni_zarizeni(&pz) {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response();
    }
    let mut eet_patch = json!({
        "eic": eic,
        "evidencni_jednotka": ej,
        "pokladni_zarizeni": pz,
    });
    // Check the installed certificate's CN against the requested EIČ so a shop
    // can never silently register sales under someone else's tax ID (P0-1).
    let candidate_signer = if let Some(pw) = req.cert_password.as_deref().filter(|p| !p.is_empty()) {
        let cert_path = match s.read_cfg() {
            Ok(cfg) => cfg.resolve_path(&cfg.eet.cert_path),
            Err(e) => return lock_err_response(e),
        };
        let verified = if let Ok(bytes) = std::fs::read(&cert_path) {
            match crate::eet::signer::Signer::from_p12(&bytes, pw) {
                Ok(signer) => Some(signer),
                Err(e) => {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({"error": format!("Heslo k certifikátu nesedí, nic nebylo uloženo ({e}).")})),
                    )
                        .into_response();
                }
            }
        } else {
            None
        };
        set_json_key(&mut eet_patch, "cert_password", json!(pw));
        verified
    } else {
        s.read_signer().ok().and_then(|g| g.clone())
    };
    if let Some(signer) = candidate_signer.as_ref() {
        if !signer.matches_eic(&eic) {
            let cn = signer.subject_cn().unwrap_or_else(|| "neznámé".into());
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": format!(
                        "EIČ ({eic}) neodpovídá nahranému certifikátu ({cn}). Nejprve nahrajte certifikát pro toto EIČ, nebo ponechte EIČ {cn}."
                    )
                })),
            )
                .into_response();
        }
    }
    // Persist to the overrides file FIRST (validated atomically inside
    // save_overrides), then mirror to SQLite — never the other way round (C-9).
    {
        let mut cfg = match s.write_cfg() {
            Ok(c) => c,
            Err(e) => return lock_err_response(e),
        };
        if let Err(e) = cfg.save_overrides(&json!({"eet": eet_patch})) {
            return save_err_response(e);
        }
    }
    if let (Ok(cfg), Ok(db)) = (s.read_cfg(), s.lock_db()) {
        let _ = db.execute(
            r#"INSERT INTO eet_config (id, eic, evidencni_jednotka, pokladni_zarizeni, cert_path, cert_not_after, cert_updated_at)
               VALUES (1, ?1, ?2, ?3, ?4, NULL, ?5)
               ON CONFLICT(id) DO UPDATE SET eic=?1, evidencni_jednotka=?2, pokladni_zarizeni=?3, cert_path=?4"#,
            rusqlite::params![
                cfg.eet.eic,
                cfg.eet.evidencni_jednotka,
                cfg.eet.pokladni_zarizeni,
                cfg.eet.cert_path,
                db::now_rfc3339()
            ],
        );
    }
    crate::reload_signer(&s);
    Json(json!({"ok": true})).into_response()
}

async fn api_upload_cert(State(s): State<Arc<AppState>>, mut mp: Multipart) -> Response {
    let mut p12_bytes: Option<Vec<u8>> = None;
    let mut password: Option<String> = None;
    let mut req_eic: Option<String> = None;
    while let Ok(Some(field)) = mp.next_field().await {
        let name = field.name().unwrap_or("").to_string();
        match name.as_str() {
            "cert" => p12_bytes = field.bytes().await.ok().map(|b| b.to_vec()),
            "password" => password = field.text().await.ok(),
            "eic" => req_eic = field.text().await.ok(),
            _ => {}
        }
    }
    let (Some(bytes), Some(pw)) = (p12_bytes, password) else {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "chybí cert nebo heslo"}))).into_response();
    };
    // EIČ doubles as the safe filename component, so validate its format.
    let eic = req_eic
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| s.read_cfg().map(|c| c.eet.eic.clone()).unwrap_or_default())
        .trim()
        .to_string();
    if let Err(e) = crate::config::validate_eic(&eic) {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response();
    }
    match install_cert(&s, &bytes, &pw, &eic, time::OffsetDateTime::now_utc().unix_timestamp()) {
        Ok((na, info)) => Json(json!({
            "ok": true,
            "not_after": na,
            "cn": info.subject_cn,
            "trust": info.trust.as_str(),
            "local_check_ok": true,
            "gfr_verified": false,
        }))
        .into_response(),
        Err(InstallError::Rejected(e)) => (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response(),
        Err(InstallError::Save(e)) => save_err_response(e),
        Err(InstallError::Internal(e)) => lock_err_response(e),
    }
}

#[derive(Debug)]
pub(crate) enum InstallError {
    /// The certificate itself is unusable.
    Rejected(String),
    Save(crate::config::ConfigError),
    Internal(String),
}

impl std::fmt::Display for InstallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            InstallError::Rejected(e) | InstallError::Internal(e) => f.write_str(e),
            InstallError::Save(e) => e.fmt(f),
        }
    }
}

struct CertLockGuard {
    path: std::path::PathBuf,
}

impl Drop for CertLockGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Cross-process single-writer lock (`<cert_dir>/.cert.lock`) shared by manual
/// uploads, manual rollback, and automatic EET certificate renewal across Core
/// and `--ops-worker`.
fn acquire_cert_lock(cert_dir: &std::path::Path) -> Result<CertLockGuard, String> {
    use std::io::Write;
    const STALE_SECS: u64 = 2 * 60;
    std::fs::create_dir_all(cert_dir).map_err(|e| e.to_string())?;
    let path = cert_dir.join(".cert.lock");
    for attempt in 0..2 {
        match std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)
        {
            Ok(mut f) => {
                let _ = writeln!(f, "{}", std::process::id());
                return Ok(CertLockGuard { path });
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let is_stale = std::fs::metadata(&path)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| std::time::SystemTime::now().duration_since(t).ok())
                    .is_some_and(|age| age.as_secs() >= STALE_SECS);
                if attempt == 0 && is_stale {
                    let _ = std::fs::remove_file(&path);
                    continue;
                }
                return Err("právě probíhá jiná změna EET certifikátu — zkuste to za chvíli".into());
            }
            Err(e) => return Err(format!("zámek certifikátu: {e}")),
        }
    }
    Err("právě probíhá jiná změna EET certifikátu — zkuste to za chvíli".into())
}

/// Makes a .p12 the active EET certificate and keeps the previous one for rollback.
/// Used by manual admin upload; leaves the running certificate untouched on any failure.
pub(crate) fn install_cert(
    s: &AppState,
    bytes: &[u8],
    pw: &str,
    eic: &str,
    now: i64,
) -> Result<(String, crate::eet::p12val::CertInfo), InstallError> {
    let anchors = s
        .read_cfg()
        .map(|c| crate::eet::p12val::TrustAnchors::for_config(&c))
        .map_err(InstallError::Internal)?;
    install_cert_inner(s, bytes, pw, eic, now, None, &anchors)
}

/// Validates, writes and activates an automatically renewed certificate under
/// the cross-process cert lock, re-checking at commit time that the on-disk
/// active certificate still matches `expected_active_cert_der` and that
/// `eet_renewal` was not cleared by a manual rollback.
pub(crate) fn install_renewed_cert_with_anchors(
    s: &AppState,
    bytes: &[u8],
    pw: &str,
    eic: &str,
    now: i64,
    expected_active_cert_der: &[u8],
    anchors: &crate::eet::p12val::TrustAnchors,
) -> Result<(String, crate::eet::p12val::CertInfo), InstallError> {
    install_cert_inner(s, bytes, pw, eic, now, Some(expected_active_cert_der), anchors)
}

fn install_cert_inner(
    s: &AppState,
    bytes: &[u8],
    pw: &str,
    eic: &str,
    now: i64,
    expected_active_cert_der: Option<&[u8]>,
    anchors: &crate::eet::p12val::TrustAnchors,
) -> Result<(String, crate::eet::p12val::CertInfo), InstallError> {
    let (cert_dir, require_production_ca) = {
        let cfg = s.read_cfg().map_err(InstallError::Internal)?;
        (
            cfg.resolve_path(&cfg.paths.cert_dir),
            !cfg.is_playground() || expected_active_cert_der.is_some(),
        )
    };
    let _cert_lock = acquire_cert_lock(&cert_dir).map_err(InstallError::Internal)?;

    if let Some(expected_der) = expected_active_cert_der {
        // Re-check both the latest on-disk active cert and `eet_renewal` meta
        // under the single-writer lock so an in-flight renewal can never undo
        // a manual rollback performed in Core.
        let has_renewal_meta = s
            .lock_db()
            .ok()
            .and_then(|db| db::get_meta(&db, "eet_renewal").ok().flatten())
            .is_some();
        if !has_renewal_meta {
            return Err(InstallError::Rejected(
                "obnova certifikátu byla zrušena ruční změnou nebo vrácením certifikátu".into(),
            ));
        }
        let mut disk_cfg = s.read_cfg().map_err(InstallError::Internal)?.clone();
        disk_cfg.apply_overrides_file();
        let active_path = disk_cfg.resolve_path(&disk_cfg.eet.cert_path);
        let active_bytes = std::fs::read(&active_path)
            .map_err(|_| InstallError::Rejected("aktivní certifikát se mezitím změnil".into()))?;
        let active_signer = crate::eet::signer::Signer::from_p12(&active_bytes, &disk_cfg.eet.cert_password)
            .map_err(|_| InstallError::Rejected("aktivní certifikát se mezitím změnil".into()))?;
        if active_signer.cert_der != expected_der {
            return Err(InstallError::Rejected(
                "certifikát byl mezitím ručně změněn nebo vrácen — automatická obnova zrušena".into(),
            ));
        }
    }

    let info = crate::eet::p12val::validate_for_swap_with_anchors(
        bytes,
        pw,
        eic,
        now,
        require_production_ca,
        anchors,
    )
    .map_err(|e| InstallError::Rejected(e.to_string()))?;
    // Stage & verify the actual EET Signer BEFORE writing to disk or touching
    // the active certificate and password.
    let verified_signer = crate::eet::signer::Signer::from_p12(bytes, pw)
        .map_err(|e| InstallError::Rejected(format!("Certifikát se nepodařilo načíst pro podpis EET: {e}")))?;

    // Write into a unique versioned filename (never overwrite the active .p12 in
    // place, so the previous working file stays intact alongside its password).
    let (rel_cert, cert_path, prev_working) = {
        let had_working_signer = s.read_signer().is_ok_and(|g| g.is_some());
        let cfg = s.read_cfg().map_err(InstallError::Internal)?;
        let stamp = time::OffsetDateTime::now_utc().unix_timestamp_nanos();
        let rel = format!(
            "{}/eet_{}_{}.p12",
            cfg.paths.cert_dir.trim_end_matches(['/', '\\']),
            eic,
            stamp
        );
        let abs = cfg.resolve_path(&rel);
        let prev = if had_working_signer
            && !cfg.eet.cert_path.is_empty()
            && !cfg.eet.cert_password.is_empty()
            && cfg.resolve_path(&cfg.eet.cert_path).exists()
        {
            Some((
                cfg.eet.cert_path.clone(),
                cfg.eet.cert_password.clone(),
                cfg.eet.eic.clone(),
            ))
        } else {
            None
        };
        (rel, abs, prev)
    };
    if let Some(parent) = cert_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    crate::config::write_file_durably(&cert_path, bytes).map_err(|e| {
        let _ = std::fs::remove_file(cert_path.with_extension("p12.tmp"));
        InstallError::Internal(e.to_string())
    })?;

    // Atomically persist new (eic, cert_path, cert_password) together with the
    // previous working triple for rollback. On failure, delete the newly staged
    // file so the previous working cert + password remain untouched.
    let mut eet_patch = json!({
        "eic": eic,
        "cert_path": rel_cert,
        "cert_password": pw,
    });
    if let Some((prev_path, prev_pw, prev_eic)) = prev_working {
        set_json_key(&mut eet_patch, "prev_cert_path", json!(prev_path));
        set_json_key(&mut eet_patch, "prev_cert_password", json!(prev_pw));
        set_json_key(&mut eet_patch, "prev_eic", json!(prev_eic));
    }
    let saved = s.write_cfg().map_err(InstallError::Internal).and_then(|mut cfg| {
        cfg.save_overrides(&json!({"eet": eet_patch})).map_err(InstallError::Save)
    });
    if let Err(e) = saved {
        let _ = std::fs::remove_file(&cert_path);
        return Err(e);
    }
    prune_old_certs(s);

    let na = time::OffsetDateTime::from_unix_timestamp(info.not_after_unix)
        .ok()
        .and_then(|d| d.format(&time::format_description::well_known::Rfc3339).ok())
        .unwrap_or_default();
    if let (Ok(cfg), Ok(db)) = (s.read_cfg(), s.lock_db()) {
        let ej = cfg.eet.evidencni_jednotka.clone();
        let pz = cfg.eet.pokladni_zarizeni.clone();
        drop(cfg);
        let nows = db::now_rfc3339();
        let _ = db.execute(
            r#"INSERT INTO eet_config (id, eic, evidencni_jednotka, pokladni_zarizeni, cert_path, cert_not_after, cert_updated_at)
               VALUES (1, ?1, ?5, ?6, ?2, ?3, ?4)
               ON CONFLICT(id) DO UPDATE SET eic=?1, cert_path=?2, cert_not_after=?3, cert_updated_at=?4"#,
            rusqlite::params![eic, rel_cert, na, nows, ej, pz],
        );
    }
    if let Ok(mut w) = s.write_signer() {
        *w = Some(verified_signer);
    }
    go_live_when_ready(s);
    // Reset queued waiting_for_cert rows so they send immediately.
        if let Ok(db) = s.lock_db() {
            let _ = db.execute(
                "UPDATE eet_outbox SET status='pending', next_retry_at=?1 WHERE status='waiting_for_cert'",
                rusqlite::params![db::now_utc_iso()],
            );
            let _ = db::set_meta(&db, "eet_cert_updated_seq", &db::now_utc_iso());
        }
    s.wake_eet();
    let local_status = match info.trust {
        crate::eet::p12val::CertTrust::Production => "ostrý certifikát CA EET nahrán a místně ověřen (přijetí úřadem se ověří při odeslání účtenky)",
        crate::eet::p12val::CertTrust::Playground => "zkušební certifikát (Playground) nahrán a místně ověřen",
        crate::eet::p12val::CertTrust::Untrusted => "certifikát nahrán",
    };
    crate::ops::set_status(s, "eet_signer", "ok", None, local_status);
    let days_left = (info.not_after_unix - now) / 86400;
    if days_left > crate::eet::renewal::WARN_DAYS {
        crate::ops::set_status(
            s,
            "eet_cert_expiry",
            "ok",
            None,
            &format!("certifikát {eic} platný ještě {days_left} dní"),
        );
    }
    Ok((na, info))
}

/// Deletes uploaded certificate files that are neither the active nor the rollback
/// certificate. Called only after the new state has been saved.
fn prune_old_certs(s: &AppState) {
    let Ok(cfg) = s.read_cfg() else { return };
    let dir = cfg.resolve_path(&cfg.paths.cert_dir);
    let keep: Vec<std::path::PathBuf> = [&cfg.eet.cert_path, &cfg.eet.prev_cert_path]
        .into_iter()
        .filter(|p| !p.is_empty())
        .map(|p| cfg.resolve_path(p))
        .collect();
    if let Err(e) = crate::eet::certs::prune_unreferenced(&dir, &keep) {
        tracing::warn!("úklid starých certifikátů selhal: {e}");
    }
}

/// POST /api/admin/cert/rollback — restore the previously working EET
/// certificate file together with its matching password and EIČ.
async fn api_rollback_cert(State(s): State<Arc<AppState>>) -> Response {
    let cert_dir = match s.read_cfg() {
        Ok(c) => c.resolve_path(&c.paths.cert_dir),
        Err(e) => return lock_err_response(e),
    };
    let _cert_lock = match acquire_cert_lock(&cert_dir) {
        Ok(g) => g,
        Err(e) => return (StatusCode::CONFLICT, Json(json!({"error": e}))).into_response(),
    };
    let (prev_path_rel, prev_path_abs, prev_pw, prev_eic, cur_path, cur_pw, cur_eic) = {
        let cfg = match s.read_cfg() {
            Ok(c) => c,
            Err(e) => return lock_err_response(e),
        };
        if cfg.eet.prev_cert_path.is_empty() || cfg.eet.prev_cert_password.is_empty() {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": "Není uložen žádný předchozí funkční certifikát k vrácení."})),
            )
                .into_response();
        }
        (
            cfg.eet.prev_cert_path.clone(),
            cfg.resolve_path(&cfg.eet.prev_cert_path),
            cfg.eet.prev_cert_password.clone(),
            if cfg.eet.prev_eic.is_empty() {
                cfg.eet.eic.clone()
            } else {
                cfg.eet.prev_eic.clone()
            },
            cfg.eet.cert_path.clone(),
            cfg.eet.cert_password.clone(),
            cfg.eet.eic.clone(),
        )
    };
    let bytes = match std::fs::read(&prev_path_abs) {
        Ok(b) => b,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": format!("Předchozí soubor certifikátu chybí ({prev_path_rel}): {e}")})),
            )
                .into_response()
        }
    };
    let (require_prod, anchors) = match s.read_cfg() {
        Ok(c) => (!c.is_playground(), crate::eet::p12val::TrustAnchors::for_config(&c)),
        Err(e) => return lock_err_response(e),
    };
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let info = match crate::eet::p12val::validate_for_swap_with_anchors(
        &bytes,
        &prev_pw,
        &prev_eic,
        now,
        require_prod,
        &anchors,
    ) {
        Ok(info) => Some(info),
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": format!("Předchozí certifikát nelze vrátit: {e}")})),
            )
                .into_response()
        }
    };
    let restored_signer = match crate::eet::signer::Signer::from_p12(&bytes, &prev_pw) {
        Ok(signer) => signer,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": format!("Předchozí certifikát nelze načíst: {e}")})),
            )
                .into_response()
        }
    };
    let patch = json!({
        "eet": {
            "eic": prev_eic,
            "cert_path": prev_path_rel,
            "cert_password": prev_pw,
            "prev_eic": cur_eic,
            "prev_cert_path": cur_path,
            "prev_cert_password": cur_pw,
        }
    });
    {
        let mut cfg = match s.write_cfg() {
            Ok(c) => c,
            Err(e) => return lock_err_response(e),
        };
        if let Err(e) = cfg.save_overrides(&patch) {
            return save_err_response(e);
        }
    }
    prune_old_certs(&s);
    let na = info.and_then(|i| {
        time::OffsetDateTime::from_unix_timestamp(i.not_after_unix)
            .ok()
            .and_then(|d| d.format(&time::format_description::well_known::Rfc3339).ok())
    });
    if let (Ok(cfg), Ok(db)) = (s.read_cfg(), s.lock_db()) {
        let ej = cfg.eet.evidencni_jednotka.clone();
        let pz = cfg.eet.pokladni_zarizeni.clone();
        drop(cfg);
        let nows = db::now_rfc3339();
        let _ = db.execute(
            r#"INSERT INTO eet_config (id, eic, evidencni_jednotka, pokladni_zarizeni, cert_path, cert_not_after, cert_updated_at)
               VALUES (1, ?1, ?5, ?6, ?2, ?3, ?4)
               ON CONFLICT(id) DO UPDATE SET eic=?1, cert_path=?2, cert_not_after=?3, cert_updated_at=?4"#,
            rusqlite::params![prev_eic, prev_path_rel, na, nows, ej, pz],
        );
        let _ = db.execute(
            "UPDATE eet_outbox SET status='pending', next_retry_at=?1 WHERE status='waiting_for_cert'",
            rusqlite::params![db::now_utc_iso()],
        );
        // Drop any in-flight CA renewal request tied to the rolled-back cert so
        // the renewal loop does not resume polling a stale request id.
        let _ = db.execute("DELETE FROM app_meta WHERE key = 'eet_renewal'", []);
    }
    if let Ok(mut w) = s.write_signer() {
        *w = Some(restored_signer);
    }
    s.wake_eet();
    crate::ops::set_status(&s, "eet_signer", "ok", None, "obnoven předchozí EET certifikát");
    crate::ops::record(
        &s,
        "info",
        "EET_CERT_ROLLBACK",
        "eet",
        &format!("Obnoven předchozí EET certifikát ({prev_path_rel})"),
    );
    Json(json!({"ok": true, "cert_path": prev_path_rel, "eic": prev_eic})).into_response()
}

async fn api_test_sale(State(s): State<Arc<AppState>>) -> Response {
    // H-10: a test sale in production would pollute the live DB and Finanční
    // správa — refuse outside playground mode.
    let (basic_rate, seller_json) = match s.read_cfg() {
        Ok(cfg) if cfg.is_playground() => (cfg.vat.basic_rate, serde_json::to_string(&cfg.shop).ok()),
        Ok(_) => {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({"error": "Zkušební účtenku jde poslat jen ve zkušebním režimu."})),
            )
                .into_response();
        }
        Err(e) => return lock_err_response(e),
    };
    // Queue a 1 Kč test sale and try to send it immediately (Playground).
    let input = SaleInput {
        items: vec![SaleItemInput {
            position: 1,
            label: "EET TEST".into(),
            vat_rate: basic_rate,
            qty: 1,
            line_hale: 100,
            recycling_fee_hale: 0,
            discount_hale: 0,
            discount_label: String::new(),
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
        seller_json,
        ..Default::default()
    };
    let sale = {
        let (rates, eet_id) = match s.read_cfg() {
            Ok(cfg) => (
                crate::config::VatRates::from_cfg(&cfg.vat).unwrap_or_default(),
                db::EetIdentity::from_cfg(&cfg.eet),
            ),
            Err(e) => return lock_err_response(e),
        };
        let mut db = match s.lock_db() {
            Ok(db) => db,
            Err(e) => return lock_err_response(e),
        };
        match db::commit_sale_idempotent_with_identity(&mut db, &input, &rates, Some(&eet_id)) {
            Ok((s, _)) => s,
            Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response(),
        }
    };
    let outbox_id = s
        .lock_db()
        .ok()
        .and_then(|db| {
            db.query_row("SELECT id FROM eet_outbox WHERE sale_id=?1", rusqlite::params![sale.id], |r| r.get::<_, i64>(0))
                .ok()
        })
        .unwrap_or(0);
    let result = eet_worker::send_outbox_row(&s, outbox_id).await;
    match result {
        Ok(pok) => {
            let endpoint = s.read_cfg().map(|c| c.eet_endpoint().to_string()).unwrap_or_default();
            Json(json!({"ok": true, "receipt_no": sale.receipt_no, "pok": pok, "endpoint": endpoint})).into_response()
        }
        Err(e) => (StatusCode::BAD_GATEWAY, Json(json!({"error": e.to_string(), "receipt_no": sale.receipt_no, "queued": true}))).into_response(),
    }
}

/// "YYYY-MM" -> (year, month). Years 2000 to 9999 with the calendar check that
/// `db::validate_ymd` applies to dates; there is no 2100 cap.
fn parse_year_month(ym: &str) -> Option<(i32, u8)> {
    let (y, m) = ym.split_once('-')?;
    if y.len() != 4 || m.len() != 2 {
        return None;
    }
    let (y, m) = (y.parse::<i32>().ok()?, m.parse::<u8>().ok()?);
    let first_day = format!("{y:04}-{m:02}-01");
    ((2000..=9999).contains(&y) && db::validate_ymd(&first_day).is_ok()).then_some((y, m))
}

/// GET /api/admin/ucetni-export/{ym} — one row per document for the accountant.
/// `?detail=1` lists every A.5 receipt separately instead of daily totals.
/// `?format=v1` keeps the original 21/12 layout and refuses months with other rates.
async fn api_ucetni_export(
    State(s): State<Arc<AppState>>,
    Path(ym): Path<String>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let detail = q.get("detail").is_some_and(|v| v == "1");
    let format = if q.get("format").is_some_and(|v| v == "v1") {
        crate::mailer::AccountingFormat::Legacy
    } else {
        crate::mailer::AccountingFormat::Current
    };
    let Some((y, m)) = parse_year_month(&ym) else {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "Vyberte měsíc."}))).into_response();
    };
    let (archive_dir, mode) = archive_place(&s);
    let st = s.clone();
    let csv = tokio::task::spawn_blocking(move || {
        crate::ops::with_live_snapshot(&st, |db| {
            crate::archive::with_month(db, &archive_dir, mode, y, m, |c| {
                crate::mailer::build_ucetni_doklady_csv_in(c, y, m, detail, format)
            })
        })
    })
    .await
    .unwrap_or_else(|e| Err(e.to_string()));
    match csv {
        Ok(csv) => (
            [
                (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()),
                (header::CONTENT_DISPOSITION, format!("attachment; filename=\"ucetni_doklady_{y:04}-{m:02}{}.csv\"", if detail { "_podrobne" } else { "" })),
            ],
            csv,
        )
            .into_response(),
        Err(e) => {
            let status = if e.contains("starý formát ji nezobrazí") {
                StatusCode::CONFLICT
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            };
            (status, Json(json!({"error": e}))).into_response()
        }
    }
}

/// GET /api/admin/ucetni-periods — months the accountant can export: the live
/// database and every yearly archive, newest first. The current month is always
/// listed. `archived` is true for months that only exist in an archive.
async fn api_ucetni_periods(State(s): State<Arc<AppState>>) -> Response {
    let (archive_dir, mode) = archive_place(&s);
    let st = s.clone();
    let periods = tokio::task::spawn_blocking(move || {
        crate::ops::with_live_snapshot(&st, |db| {
            let read = |conn: &rusqlite::Connection| -> Result<(Vec<String>, Vec<String>), String> {
                let live = crate::archive::months_with_sales(conn).map_err(|e| e.to_string())?;
                let archived = crate::archive::archived_months(conn, &archive_dir, mode);
                Ok((live, archived))
            };
            if db.is_autocommit() {
                let snapshot = db.unchecked_transaction().map_err(|e| e.to_string())?;
                read(&snapshot)
            } else {
                read(db)
            }
        })
    })
    .await
    .unwrap_or_else(|e| Err(e.to_string()));
    let (live, archived) = match periods {
        Ok(months) => months,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e}))).into_response(),
    };
    let now = db::prague_now();
    let mut months: std::collections::BTreeSet<String> = live.iter().chain(archived.iter()).cloned().collect();
    months.insert(format!("{:04}-{:02}", now.year(), u8::from(now.month())));
    let periods: Vec<Value> = months
        .iter()
        .rev()
        .filter(|ym| parse_year_month(ym).is_some())
        .map(|ym| json!({"ym": ym, "archived": archived.contains(ym) && !live.contains(ym)}))
        .collect();
    Json(json!({"periods": periods})).into_response()
}

/// Where this mode's yearly archives are.
fn archive_place(s: &AppState) -> (std::path::PathBuf, &'static str) {
    match s.read_cfg() {
        Ok(cfg) => (cfg.backup_dir().join("archive"), crate::cloud::backup_mode_tag(&cfg)),
        Err(_) => (std::path::PathBuf::from("backups/archive"), "playground"),
    }
}

fn backup_place(s: &AppState) -> (std::path::PathBuf, &'static str) {
    match s.read_cfg() {
        Ok(cfg) => (cfg.backup_dir(), crate::cloud::backup_mode_tag(&cfg)),
        Err(_) => (std::path::PathBuf::from("backups"), "playground"),
    }
}

/// GET /api/admin/archive/recovery — inspect any interrupted yearly archive markers
/// (including unverifiable legacy markers without SHA-256) and check whether a
/// verified pre-archive backup is available for explicit recovery.
async fn api_archive_recovery_get(State(s): State<Arc<AppState>>) -> Response {
    let (backup_dir, mode) = backup_place(&s);
    let st = s.clone();
    let res = tokio::task::spawn_blocking(move || {
        crate::ops::with_live_snapshot(&st, |db| {
            crate::archive::inspect_interrupted_archives(db, &backup_dir, mode)
        })
    })
    .await
    .unwrap_or_else(|e| Err(e.to_string()));
    match res {
        Ok(interrupted) => Json(json!({"interrupted": interrupted})).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e}))).into_response(),
    }
}

#[derive(Deserialize)]
struct ArchiveRecoverReq {
    year: i32,
}

/// POST /api/admin/archive/recover — explicit recovery of an interrupted or legacy
/// yearly archive using its verified `pos_pre_archive_{mode}_{year}` backup.
async fn api_archive_recover_post(
    State(s): State<Arc<AppState>>,
    Json(req): Json<ArchiveRecoverReq>,
) -> Response {
    if !(2000..=9999).contains(&req.year) {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "Neplatný rok archivu."}))).into_response();
    }
    let (backup_dir, mode) = backup_place(&s);
    let year = req.year;
    let st = s.clone();
    let res = tokio::task::spawn_blocking(move || {
        let built = crate::ops::with_live_snapshot(&st, |src| {
            crate::archive::stage_interrupted_archive_recovery(src, &backup_dir, mode, year)
        })?;
        let mut db = st.lock_db()?;
        crate::archive::commit_interrupted_archive_recovery(
            &mut db,
            &backup_dir.join("archive"),
            mode,
            year,
            &built,
        )
    })
    .await
    .unwrap_or_else(|e| Err(e.to_string()));
    match res {
        Ok(archive_name) => {
            let msg = format!("roční archiv roku {year} obnoven ze zálohy ({archive_name})");
            crate::ops::set_status(&s, "archive", "ok", None, &msg);
            crate::ops::record(&s, "info", "ARCHIVE_RECOVERED", "archive", &msg);
            crate::ops::refresh_archive_blocker(&s);
            Json(json!({"ok": true, "year": year, "archive_name": archive_name, "message": msg})).into_response()
        }
        Err(e) => (StatusCode::CONFLICT, Json(json!({"error": e}))).into_response(),
    }
}

async fn api_resend_month(State(s): State<Arc<AppState>>, Path(ym): Path<String>) -> Response {
    // M-7: validate the range before touching the DB/mailer.
    let Some((y, m)) = parse_year_month(&ym) else {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "Vyberte měsíc."}))).into_response();
    };
    let cfg = match s.read_cfg() {
        Ok(c) => c.clone(),
        Err(e) => return lock_err_response(e),
    };
    let fallback_vat_payer = !cfg.shop.dic.trim().is_empty();
    let (archive_dir, mode) = archive_place(&s);
    let st = s.clone();
    let built = tokio::task::spawn_blocking(move || {
        crate::ops::with_live_snapshot(&st, |db| {
            crate::archive::with_month(db, &archive_dir, mode, y, m, |c| {
                let seller = crate::db::period_seller_json(c, &[(y, m)])?;
                Ok((crate::mailer::period_csv_files(c, &[(y, m)], fallback_vat_payer)?, seller))
            })
        })
    })
    .await
    .unwrap_or_else(|e| Err(e.to_string()));
    let ((is_vat_payer, csv_files), seller_json) = match built {
        Ok(built) => built,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e}))).into_response(),
    };
    let seller = crate::mailer::seller_or(seller_json.as_deref(), &cfg.shop);
    let files: Vec<(String, Vec<u8>)> = csv_files
        .into_iter()
        .map(|(name, content)| (name, content.into_bytes()))
        .collect();
    let body = if is_vat_payer {
        "V příloze měsíční DPH přehled a doklady A.4."
    } else {
        "V příloze měsíční přehled dokladů."
    };
    match crate::mailer::send_report(
        &cfg,
        &seller,
        &format!("POS měsíční balíček {ym} (ruční odeslání)"),
        body,
        files,
    )
    .await
    {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, Json(json!({"error": e}))).into_response(),
    }
}

// --- cloud sidecar + OTA update admin endpoints ---

/// GET /api/admin/ops — overall health + last-known status per subsystem + cashier traffic light.
async fn api_ops(State(s): State<Arc<AppState>>) -> Json<Value> {
    let ram_mb = crate::ops::total_ram_bytes().map(|b| b / (1024 * 1024));
    let ram_avail_mb = crate::ops::available_ram_bytes().map(|b| b / (1024 * 1024));
    Json(json!({
        "health": crate::ops::overall_health(&s),
        "signal": crate::ops::traffic_light_signal(&s),
        "statuses": crate::ops::status_snapshot(&s),
        "version": env!("CARGO_PKG_VERSION"),
        "mode": s.read_cfg().map(|c| c.server.mode.clone()).unwrap_or_default(),
        "lowspec": crate::ops::lowspec(),
        "ram_mb": ram_mb,
        "ram_avail_mb": ram_avail_mb,
        "has_rollback": crate::updater::has_rollback(),
        "staged_version": crate::updater::staged_tag(),
        "pending_auto_update": crate::ops::pending_auto_update(&s),
    }))
}

/// POST /api/admin/self-check — re-run DB, EET cert, disk, RAM, hardware, and EET internet checks.
async fn api_self_check(State(s): State<Arc<AppState>>) -> Json<Value> {
    let s2 = s.clone();
    let _ = tokio::task::spawn_blocking(move || {
        crate::ops::boot_self_check(&s2);
        crate::eet::worker::refresh_outbox_ops_status(&s2);
    })
    .await;
    crate::ops::probe_eet_connectivity(&s).await;
    api_ops(State(s)).await
}

/// POST /api/admin/restart — cleanly checkpoint SQLite WAL and exit with code 42
/// so the Windows Scheduled Task restarts pos.exe automatically (or relaunch
/// standalone when started without `--service`).
async fn api_restart(State(s): State<Arc<AppState>>) -> Json<Value> {
    schedule_watchdog_restart(&s, "ruční restart z /admin", None);
    Json(json!({
        "ok": true,
        "msg": "Pokladna se restartuje, chvilku počkejte…",
    }))
}

/// GET /api/admin/diagnostics.txt — secret-free diagnostic bundle for remote troubleshooting.
async fn api_diagnostics_txt(State(s): State<Arc<AppState>>) -> Response {
    let s2 = s.clone();
    let text = tokio::task::spawn_blocking(move || crate::ops::build_diagnostics_report(&s2))
        .await
        .unwrap_or_else(|e| format!("chyba diagnostiky: {e}\n"));
    let fname = format!("attachment; filename=\"diagnostika_{}.txt\"", db::prague_today_ymd());
    (
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8".to_string()),
            (header::CONTENT_DISPOSITION, fname),
        ],
        text,
    )
        .into_response()
}

#[derive(Deserialize)]
struct OpsEventsQuery {
    limit: Option<usize>,
    code: Option<String>,
}

/// GET /api/admin/ops/events?limit=200&code=EET_SEND_FAIL — recent events, newest first.
async fn api_ops_events(State(s): State<Arc<AppState>>, Query(q): Query<OpsEventsQuery>) -> Json<Value> {
    let limit = q.limit.unwrap_or(200);
    Json(json!({ "events": crate::ops::events(&s, limit, q.code.as_deref()) }))
}

/// The newer of two RFC3339 backup times (compared as times, not text). None when neither is known or valid.
fn newest_backup_ts(local: Option<&str>, cloud: Option<&str>) -> Option<String> {
    let parse = |v: Option<&str>| -> Option<(time::OffsetDateTime, String)> {
        let v = v?;
        let dt = time::OffsetDateTime::parse(v, &time::format_description::well_known::Rfc3339).ok()?;
        Some((dt, v.to_string()))
    };
    match (parse(local), parse(cloud)) {
        (Some(a), Some(b)) => Some(if b.0 > a.0 { b.1 } else { a.1 }),
        (Some(a), None) => Some(a.1),
        (None, Some(b)) => Some(b.1),
        (None, None) => None,
    }
}

async fn api_cloud_status(State(s): State<Arc<AppState>>) -> Json<Value> {
    let Ok(cfg) = s.read_cfg().map(|c| c.clone()) else {
        return Json(json!({"error": "interní chyba konfigurace"}));
    };
    let (local_ts, cloud_ts) = match s.lock_db() {
        Ok(conn) => (
            db::get_meta(&conn, "last_local_backup_ts").ok().flatten(),
            db::get_meta(&conn, "last_cloud_backup_ts").ok().flatten(),
        ),
        Err(_) => (None, None),
    };
    Json(json!({
        "enabled": cfg.cloud.enabled,
        "worker_url": cfg.cloud.worker_url,
        "device_id": cfg.cloud.device_id,
        "push_sales": cfg.cloud.push_sales,
        "auto_update": cfg.cloud.auto_update,
        "github_repo": crate::updater::GITHUB_REPO,
        "version": env!("CARGO_PKG_VERSION"),
        "status": crate::cloud::read_persisted_status(&s),
        "last_ok_backup": newest_backup_ts(local_ts.as_deref(), cloud_ts.as_deref()),
    }))
}

/// A copy on this PC, and on the internet when that is set up. Returns the
/// name sent to the internet, if any.
async fn back_up_everywhere(s: &Arc<AppState>) -> Result<Value, (StatusCode, String)> {
    let s2 = s.clone();
    let saved = tokio::task::spawn_blocking(move || crate::ops::run_local_daily_backup(&s2))
        .await
        .unwrap_or(false);
    if s.read_cfg().is_ok_and(|c| c.cloud.enabled) {
        return crate::cloud::upload_backup(s)
            .await
            .map(|v| v.get("uploaded").cloned().unwrap_or(Value::Null))
            .map_err(|e| (StatusCode::BAD_GATEWAY, e));
    }
    if saved {
        Ok(Value::Null)
    } else {
        Err((StatusCode::INTERNAL_SERVER_ERROR, "Zálohu se nepodařilo uložit.".into()))
    }
}

async fn api_backup_now(State(s): State<Arc<AppState>>) -> Response {
    match back_up_everywhere(&s).await {
        Ok(uploaded) => Json(json!({"ok": true, "uploaded": uploaded})).into_response(),
        Err((code, e)) => {
            crate::ops::record(&s, "error", crate::ops::Code::CloudBackupFail.as_str(), "cloud", &format!("manual backup failed: {e}"));
            let shown = crate::cloud::operator_message(&e, "Zálohu na internet se nepodařilo odeslat. Zkontrolujte připojení k internetu a zkuste to znovu.");
            (code, Json(json!({"error": shown}))).into_response()
        }
    }
}

async fn api_backups_list(State(s): State<Arc<AppState>>) -> Response {
    let (url, dev_id, dev_key) = {
        let c = match s.read_cfg() {
            Ok(c) => c,
            Err(e) => return lock_err_response(e),
        };
        let mode = crate::cloud::backup_mode_tag(&c);
        (
            format!(
                "{}/api/backups?mode={mode}",
                c.cloud.worker_url.trim_end_matches('/')
            ),
            c.cloud.device_id.clone(),
            c.cloud.device_key.clone(),
        )
    };
    let req = s.http_client().get(&url)
        .header("X-Device-Id", dev_id)
        .header("X-Device-Key", dev_key);
    match req.send().await {
        Ok(r) if r.status().is_success() => {
            let v: Value = r.json().await.unwrap_or(json!({"backups": []}));
            Json(v).into_response()
        }
        Ok(r) => {
            let raw = format!("worker {}", r.status());
            crate::ops::record(&s, "error", crate::ops::Code::CloudBackupFail.as_str(), "cloud", &format!("backup list failed: {raw}"));
            let shown = crate::cloud::operator_message(&raw, "Seznam záloh na internetu se nepodařilo načíst.");
            (StatusCode::BAD_GATEWAY, Json(json!({"error": shown}))).into_response()
        }
        Err(e) => {
            let raw = e.to_string();
            crate::ops::record(&s, "error", crate::ops::Code::CloudBackupFail.as_str(), "cloud", &format!("backup list failed: {raw}"));
            let shown = crate::cloud::operator_message(&raw, "Seznam záloh na internetu se nepodařilo načíst.");
            (StatusCode::BAD_GATEWAY, Json(json!({"error": shown}))).into_response()
        }
    }
}

#[derive(Deserialize)]
struct RestorePreviewReq {
    /// File name of a backup on this PC; without it the newest internet backup.
    #[serde(default)]
    local: Option<String>,
}

async fn api_local_backups(State(s): State<Arc<AppState>>) -> Response {
    let (dir, mode) = {
        let cfg = match s.read_cfg() {
            Ok(c) => c,
            Err(e) => return lock_err_response(e),
        };
        (cfg.backup_dir(), crate::cloud::backup_mode_tag(&cfg))
    };
    Json(json!({"backups": crate::cloud::local_backups(&dir, mode)})).into_response()
}

async fn api_restore_preview(
    State(s): State<Arc<AppState>>,
    Json(req): Json<RestorePreviewReq>,
) -> Response {
    if let Some(name) = req.local.as_deref() {
        return match crate::cloud::preview_local_restore(&s, name).await {
            Ok(v) => Json(v).into_response(),
            Err(e) => {
                let shown = crate::cloud::operator_message(&e, "Zálohu v počítači se nepodařilo zkontrolovat.");
                (StatusCode::BAD_REQUEST, Json(json!({"error": shown}))).into_response()
            }
        };
    }
    if !s.read_cfg().is_ok_and(|c| c.cloud.enabled) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "Zálohy na internet nejsou zapnuté. Zapněte je v části Zálohy."})),
        )
            .into_response();
    }
    match crate::cloud::preview_latest_restore(&s).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => {
            crate::ops::record(&s, "error", crate::ops::Code::CloudRestoreFail.as_str(), "cloud", &format!("restore preview failed: {e}"));
            let shown = crate::cloud::operator_message(&e, "Zálohu na internetu se nepodařilo najít nebo ověřit. Zkuste to znovu.");
            (StatusCode::BAD_REQUEST, Json(json!({"error": shown}))).into_response()
        }
    }
}

#[derive(Deserialize)]
struct RestoreReq {
    #[serde(default)]
    restore_token: String,
    confirm: bool,
    #[serde(default)]
    allow_data_loss: bool,
    #[serde(default)]
    restore_config: bool,
}

async fn api_restore_latest(State(s): State<Arc<AppState>>, Json(req): Json<RestoreReq>) -> Response {
    if !req.confirm || req.restore_token.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "Obnovení vyžaduje nejprve načíst náhled zálohy (/api/admin/restore-preview) a potvrdit confirm=true s restore_token."
            })),
        )
            .into_response();
    }
    match crate::cloud::commit_staged_restore(
        &s,
        crate::cloud::RestoreCommitOptions {
            token: req.restore_token.trim().to_string(),
            allow_data_loss: req.allow_data_loss,
            restore_config: req.restore_config,
        },
    )
    .await
    {
        Ok(v) => Json(v).into_response(),
        Err(crate::cloud::RestoreError::DataLossBlocked(e)) => {
            (StatusCode::CONFLICT, Json(json!({"error": e, "would_lose_sales": true}))).into_response()
        }
        Err(crate::cloud::RestoreError::Other(e)) => {
            crate::ops::record(
                &s,
                "error",
                crate::ops::Code::CloudRestoreFail.as_str(),
                "cloud",
                &format!("restore failed: {e}"),
            );
            let shown = crate::cloud::operator_message(&e, "Obnovení ze zálohy se nepodařilo. Zkuste to znovu.");
            (StatusCode::BAD_REQUEST, Json(json!({"error": shown}))).into_response()
        }
    }
}

async fn api_update_check(State(s): State<Arc<AppState>>) -> Response {
    match crate::updater::check_latest(&s).await {
        Ok(Some(r)) => Json(json!({
            "current": env!("CARGO_PKG_VERSION"),
            "latest": r.tag, "asset": r.asset_name, "has_sha256": r.sha256.is_some(),
        })).into_response(),
        Ok(None) => Json(json!({"current": env!("CARGO_PKG_VERSION"), "latest": null})).into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, Json(json!({"error": e}))).into_response(),
    }
}

fn schedule_watchdog_restart(s: &AppState, reason: &str, exe_before_swap: Option<std::path::PathBuf>) {
    crate::ops::record(s, "info", "RESTART_REQUESTED", "ops", reason);
    if let Ok(db) = s.lock_db() {
        let _ = db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    }
    let why = reason.to_string();
    let under_watchdog = std::env::args().any(|a| a == "--service");
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        if !under_watchdog {
            if let Some(exe) = exe_before_swap.or_else(|| std::env::current_exe().ok()) {
                crate::ops::spawn_standalone_restart(&exe);
            }
        }
        tracing::info!("exiting (code 42) for {why}");
        std::process::exit(42);
    });
}

async fn api_update_apply(State(s): State<Arc<AppState>>) -> Response {
    if let Ok(db) = s.lock_db() {
        crate::ops::clear_pending_auto_update(&db);
    }
    let exe_before = std::env::current_exe().ok();
    let result = if crate::updater::has_staged() {
        match crate::updater::apply_staged(&s).await {
            Err(e) if e.starts_with("read marker:") || e.starts_with("parse marker:") || e.starts_with("marker tag") => {
                tracing::warn!("staged update marker missing/corrupt ({e}); falling back to fresh apply_update");
                crate::updater::apply_update(&s).await
            }
            other => other,
        }
    } else {
        crate::updater::apply_update(&s).await
    };
    match result {
        Ok(msg) if msg.starts_with("up-to-date") => {
            Json(json!({"ok": true, "restarting": false, "msg": msg})).into_response()
        }
        Ok(msg) => {
            crate::ops::record(&s, "info", "UPDATE_APPLIED", "update", &msg);
            schedule_watchdog_restart(&s, "aktualizace z pokladny", exe_before);
            Json(json!({
                "ok": true,
                "restarting": true,
                "msg": "Aktualizace nainstalována, pokladna se sama restartuje…",
            }))
            .into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response(),
    }
}

async fn api_update_postpone(State(s): State<Arc<AppState>>) -> Response {
    match crate::ops::postpone_auto_update(&s) {
        Ok(tag) => Json(json!({"ok": true, "postponed": tag})).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e}))).into_response(),
    }
}

async fn api_rollback(State(s): State<Arc<AppState>>) -> Response {
    let exe_before = std::env::current_exe().ok();
    match crate::updater::rollback() {
        Ok(msg) => {
            schedule_watchdog_restart(&s, "návrat k předchozí verzi", exe_before);
            Json(json!({
                "ok": true,
                "restarting": true,
                "msg": format!("{msg} — pokladna se sama restartuje…"),
            }))
            .into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response(),
    }
}

// --- user-entered settings (mail / cloud / mode), persisted at runtime ---
// Per docs/UX_REQUIREMENTS.md users never edit config.toml; they use these.

async fn api_mail_get(State(s): State<Arc<AppState>>) -> Json<Value> {
    let Ok(c) = s.read_cfg() else {
        return Json(json!({"error": "interní chyba konfigurace"}));
    };
    Json(json!({
        "enabled": c.mail.enabled,
        "smtp_host": c.mail.smtp_host, "smtp_port": c.mail.smtp_port,
        "smtp_user": c.mail.smtp_user,
        "has_password": !c.mail.smtp_password.is_empty(),
        "accountant_email": c.mail.accountant_email,
        "test_recipient_email": c.mail.test_recipient_email,
        "owner_email": c.mail.owner_email,
        "report_period": c.mail.report_period,
        "cloud_relay_ready": c.has_cloud_credentials(),
        "playground": c.is_playground(),
    }))
}

#[derive(Deserialize)]
struct MailPost {
    enabled: Option<bool>,
    smtp_user: Option<String>,
    smtp_password: Option<String>,
    accountant_email: Option<String>,
    test_recipient_email: Option<String>,
    owner_email: Option<String>,
    report_period: Option<String>,
}

async fn api_mail_post(State(s): State<Arc<AppState>>, Json(req): Json<MailPost>) -> Response {
    // A mistyped address would only show weeks later, when the accountant gets nothing.
    for (field, value) in [
        ("accountant_email", &req.accountant_email),
        ("smtp_user", &req.smtp_user),
        ("owner_email", &req.owner_email),
        ("test_recipient_email", &req.test_recipient_email),
    ] {
        if value.as_deref().is_some_and(|v| !v.trim().is_empty() && !is_valid_email_addr(v.trim())) {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": "Tohle není e-mailová adresa. Opravte ji.", "field": field})),
            )
                .into_response();
        }
    }
    let mut patch = json!({"mail": {}});
    if let Some(v) = req.enabled { set_json_path(&mut patch, "mail", "enabled", json!(v)); }
    if let Some(v) = req.smtp_user { set_json_path(&mut patch, "mail", "smtp_user", json!(v)); }
    if let Some(v) = req.smtp_password { if !v.is_empty() { set_json_path(&mut patch, "mail", "smtp_password", json!(v)); } }
    if let Some(v) = req.accountant_email { set_json_path(&mut patch, "mail", "accountant_email", json!(v)); }
    if let Some(v) = req.test_recipient_email { set_json_path(&mut patch, "mail", "test_recipient_email", json!(v)); }
    if let Some(v) = req.owner_email { set_json_path(&mut patch, "mail", "owner_email", json!(v)); }
    if let Some(v) = req.report_period {
        if v == "monthly" || v == "quarterly" { set_json_path(&mut patch, "mail", "report_period", json!(v)); }
    }
    let mut cfg = match s.write_cfg() {
        Ok(c) => c,
        Err(e) => return lock_err_response(e),
    };
    let was_enabled = cfg.mail.enabled;
    match cfg.save_overrides(&patch) {
        Ok(()) => {
            // P2-12: record activation date when accountant mail turns on for
            // the first time so we don't backfill historical sales on day one,
            // without losing closed periods if mail is later toggled off and on.
            if !was_enabled && cfg.mail.enabled {
                if let Ok(db) = s.lock_db() {
                    if crate::db::get_meta(&db, "mailer_activated_date")
                        .ok()
                        .flatten()
                        .is_none()
                    {
                        let today = crate::db::prague_today_ymd();
                        let _ = crate::db::set_meta(&db, "mailer_activated_date", &today);
                    }
                }
            }
            Json(json!({"ok": true})).into_response()
        }
        Err(e) => save_err_response(e),
    }
}

async fn api_mail_test(State(s): State<Arc<AppState>>) -> Response {
    let cfg = match s.read_cfg() {
        Ok(c) => c.clone(),
        Err(e) => return lock_err_response(e),
    };
    let recipient = cfg.mail_recipient().map(|s| s.to_string());
    match crate::mailer::send_report(
        &cfg,
        &cfg.shop,
        "POS testovací e-mail",
        "Toto je testovací e-mail z POS aplikace. Pokud přišel, nastavení SMTP funguje správně.",
        vec![("test.csv".into(), b"test;hodnota\n1;2\n".to_vec())],
    ).await {
        Ok(()) => Json(json!({"ok": true, "recipient": recipient})).into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, Json(json!({"error": e, "recipient": recipient}))).into_response(),
    }
}

async fn api_cloud_get(State(s): State<Arc<AppState>>) -> Json<Value> {
    let Ok(c) = s.read_cfg() else {
        return Json(json!({"error": "interní chyba konfigurace"}));
    };
    Json(json!({
        "enabled": c.cloud.enabled, "worker_url": c.cloud.worker_url,
        "device_id": c.cloud.device_id, "has_device_key": !c.cloud.device_key.is_empty(),
        "push_sales": c.cloud.push_sales, "auto_update": c.cloud.auto_update,
        "github_repo": crate::updater::GITHUB_REPO, "health_interval_secs": c.cloud.health_interval_secs,
    }))
}

#[derive(Deserialize)]
struct CloudPost {
    enabled: Option<bool>,
    worker_url: Option<String>,
    device_id: Option<String>,
    device_key: Option<String>,
    push_sales: Option<bool>,
    auto_update: Option<bool>,
    health_interval_secs: Option<u64>,
}

async fn api_cloud_post(State(s): State<Arc<AppState>>, Json(req): Json<CloudPost>) -> Response {
    let mut patch = json!({"cloud": {}});
    if let Some(v) = req.enabled { set_json_path(&mut patch, "cloud", "enabled", json!(v)); }
    if let Some(v) = req.worker_url { set_json_path(&mut patch, "cloud", "worker_url", json!(v)); }
    if let Some(v) = req.device_id { set_json_path(&mut patch, "cloud", "device_id", json!(v)); }
    if let Some(v) = req.device_key { if !v.is_empty() { set_json_path(&mut patch, "cloud", "device_key", json!(v)); } }
    if let Some(v) = req.push_sales { set_json_path(&mut patch, "cloud", "push_sales", json!(v)); }
    if let Some(v) = req.auto_update { set_json_path(&mut patch, "cloud", "auto_update", json!(v)); }
    if let Some(v) = req.health_interval_secs { set_json_path(&mut patch, "cloud", "health_interval_secs", json!(v)); }
    let mut cfg = match s.write_cfg() {
        Ok(c) => c,
        Err(e) => return lock_err_response(e),
    };
    match cfg.save_overrides(&patch) {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => save_err_response(e),
    }
}

async fn api_mode_get(State(s): State<Arc<AppState>>) -> Json<Value> {
    let Ok(c) = s.read_cfg() else {
        return Json(json!({"error": "interní chyba konfigurace"}));
    };
    Json(json!({"mode": c.server.mode, "mock_hardware": c.server.mock_hardware, "printer_enabled": c.server.printer_enabled, "playground": c.is_playground()}))
}

#[derive(Deserialize)]
struct ModePost {
    mode: Option<String>,
    mock_hardware: Option<bool>,
    printer_enabled: Option<bool>,
}

/// Practice starts with the same goods as real selling. A failure only means old
/// goods in practice, so it never stops the switch.
fn copy_goods_to_practice(s: &AppState) {
    let (real, practice) = {
        let Ok(cfg) = s.read_cfg() else { return };
        let data = cfg.resolve_path(&cfg.paths.data_dir);
        (cfg.db_path(), data.join(&cfg.paths.db_playground))
    };
    let copied = crate::db::open(&practice).and_then(|conn| {
        crate::db::migrate(&conn)?;
        crate::db::replace_goods(&conn, &real)
    });
    if let Err(e) = copied {
        tracing::warn!("goods could not be copied to practice mode: {e}");
    }
}

async fn api_mode_post(State(s): State<Arc<AppState>>, Json(req): Json<ModePost>) -> Response {
    if let Some(m) = &req.mode {
        if m != "playground" && m != "production" {
            return (StatusCode::BAD_REQUEST, Json(json!({"error": "mode musí být playground nebo production"}))).into_response();
        }
    }
    if req.mode.as_deref() == Some("production") {
        let missing = {
            let signer = s.read_signer().ok().and_then(|g| g.clone());
            let cfg = match s.read_cfg() {
                Ok(c) => c,
                Err(e) => return lock_err_response(e),
            };
            let mock = req
                .mock_hardware
                .or_else(|| cfg.saved_server_flag("mock_hardware"))
                .unwrap_or(cfg.server.mock_hardware);
            production_blockers(&cfg, signer.as_ref(), mock)
        };
        if !missing.is_empty() {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": format!("Ostrý provoz zatím nelze zapnout: {}.", missing.join("; "))})),
            )
                .into_response();
        }
    }
    if req.mode.as_deref() == Some("playground") && s.read_cfg().is_ok_and(|c| !c.is_playground()) {
        copy_goods_to_practice(&s);
    }
    let mut patch = json!({"server": {}});
    if let Some(v) = req.mode { set_json_path(&mut patch, "server", "mode", json!(v)); }
    if let Some(v) = req.mock_hardware { set_json_path(&mut patch, "server", "mock_hardware", json!(v)); }
    if let Some(v) = req.printer_enabled { set_json_path(&mut patch, "server", "printer_enabled", json!(v)); }
    let mut cfg = match s.write_cfg() {
        Ok(c) => c,
        Err(e) => return lock_err_response(e),
    };
    match cfg.save_overrides(&patch) {
        Ok(()) => Json(json!({"ok": true, "restart_required": true,
            "note": "Změna začne platit, až pokladnu restartujete."})).into_response(),
        Err(e) => save_err_response(e),
    }
}

async fn api_shop_get(State(s): State<Arc<AppState>>) -> Json<Value> {
    let Ok(c) = s.read_cfg() else {
        return Json(json!({"error": "interní chyba konfigurace"}));
    };
    Json(json!({
        "name": c.shop.name, "address": c.shop.address, "ico": c.shop.ico, "dic": c.shop.dic,
        "provozovatel": c.shop.provozovatel, "provozovna_cislo": c.shop.provozovna_cislo,
        "sidlo": c.shop.sidlo, "zapis_rejstrik": c.shop.zapis_rejstrik,
        "bank_account": c.shop.bank_account, "receipt_footer": c.shop.receipt_footer,
    }))
}

#[derive(Deserialize)]
struct ShopPost {
    name: Option<String>,
    address: Option<String>,
    ico: Option<String>,
    dic: Option<String>,
    provozovatel: Option<String>,
    provozovna_cislo: Option<String>,
    sidlo: Option<String>,
    zapis_rejstrik: Option<String>,
    bank_account: Option<String>,
    receipt_footer: Option<String>,
}

async fn api_shop_post(State(s): State<Arc<AppState>>, Json(req): Json<ShopPost>) -> Response {
    let (cur_ico, cur_dic) = match s.read_cfg() {
        Ok(c) => (c.shop.ico.clone(), c.shop.dic.clone()),
        Err(e) => return lock_err_response(e),
    };
    let ico = req.ico.as_deref().map(str::trim).map(str::to_string).unwrap_or(cur_ico);
    let dic = req.dic.as_deref().map(str::trim).map(str::to_string).unwrap_or(cur_dic);
    if let Err(e) = crate::config::validate_shop_identity(&ico, &dic) {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response();
    }
    let mut patch = json!({"shop": {}});
    if let Some(v) = req.bank_account {
        let v = v.trim().to_string();
        if !v.is_empty() {
            if let Err(e) = crate::qrpay::czech_iban(&v) {
                return (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response();
            }
        }
        set_json_path(&mut patch, "shop", "bank_account", json!(v));
    }
    if let Some(v) = req.name { set_json_path(&mut patch, "shop", "name", json!(v)); }
    if let Some(v) = req.address { set_json_path(&mut patch, "shop", "address", json!(v)); }
    if req.ico.is_some() { set_json_path(&mut patch, "shop", "ico", json!(ico)); }
    if req.dic.is_some() { set_json_path(&mut patch, "shop", "dic", json!(dic)); }
    if let Some(v) = req.provozovatel { set_json_path(&mut patch, "shop", "provozovatel", json!(v)); }
    if let Some(v) = req.provozovna_cislo { set_json_path(&mut patch, "shop", "provozovna_cislo", json!(v)); }
    if let Some(v) = req.sidlo { set_json_path(&mut patch, "shop", "sidlo", json!(v)); }
    if let Some(v) = req.zapis_rejstrik { set_json_path(&mut patch, "shop", "zapis_rejstrik", json!(v)); }
    if let Some(v) = req.receipt_footer {
        if v.chars().count() > 500 {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": "Patka účtenky může mít nejvýše 500 znaků."})),
            )
                .into_response();
        }
        set_json_path(&mut patch, "shop", "receipt_footer", json!(v));
    }
    let saved = match s.write_cfg() {
        Ok(mut cfg) => cfg.save_overrides(&patch),
        Err(e) => return lock_err_response(e),
    };
    match saved {
        Ok(()) => {
            let switched = go_live_when_ready(&s);
            Json(json!({"ok": true, "restart_required": switched})).into_response()
        }
        Err(e) => save_err_response(e),
    }
}

/// Reprint a receipt on request (EET: paper receipt is optional; sale is already
/// recorded electronically). POST /api/print/{receipt_no}
async fn api_print_receipt(State(s): State<Arc<AppState>>, Path(no): Path<i64>) -> Response {
    let state_c = s.clone();
    let loaded = tokio::task::spawn_blocking(move || -> Result<String, (StatusCode, String)> {
        let db = state_c
            .lock_db()
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
        // C-11c: {receipt_no} is the public receipt number, not the row id.
        let sale = match db::get_sale(&db, no) {
            Ok(Some(sale)) => sale,
            Ok(None) => return Err((StatusCode::NOT_FOUND, "Účtenka s tímto číslem není.".into())),
            Err(e) => {
                tracing::error!("api_print_receipt read error: {e}");
                return Err((StatusCode::INTERNAL_SERVER_ERROR, "Chyba čtení účtenky.".into()));
            }
        };
        drop(db);
        let cfg = state_c
            .read_cfg()
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
        Ok(crate::receipt::render_receipt_copy(&cfg, &sale))
    })
    .await;

    let receipt = match loaded {
        Ok(Ok(r)) => r,
        Ok(Err((status, msg))) => return (status, Json(json!({"error": msg}))).into_response(),
        Err(e) => {
            tracing::error!("api_print_receipt join error: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": "Interní chyba tisku."}))).into_response();
        }
    };

    let hw = s.hardware.clone();
    let print_res = device_call(Device::Printer, PRINT_TIMEOUT, move || hw.print_receipt_with_job_id(&receipt)).await;
    match print_res {
        Ok(spool_job_id) => {
            let state_c = s.clone();
            let _ = tokio::task::spawn_blocking(move || {
                if let Ok(db) = state_c.lock_db() {
                    let _ = db::mark_receipt_printed_manually(&db, no, spool_job_id);
                }
                crate::ops::set_status(&state_c, "hw_printer", "ok", None, "tisk OK");
            })
            .await;
            Json(json!({"ok": true, "receipt_no": no, "spool_job_id": spool_job_id})).into_response()
        }
        Err(e) => {
            let err_str = e.to_string();
            crate::ops::set_status(
                &s,
                "hw_printer",
                "warn",
                Some(crate::ops::Code::HwPrintFail.as_str()),
                &format!("tiskárna selhala: {err_str}"),
            );
            let shown = crate::cloud::operator_message(&err_str, "Účtenku se nepodařilo vytisknout. Zkontrolujte tiskárnu a zkuste to znovu.");
            (StatusCode::BAD_GATEWAY, Json(json!({"error": shown}))).into_response()
        }
    }
}

// --- Phase 1 hardware discovery, live config, test wizard, drawer, display & laser scanner ---

/// POST /api/drawer/open — manual cash-drawer kick from the cashier UI (e.g. making change).
async fn api_drawer_open(State(s): State<Arc<AppState>>) -> Response {
    let hw = s.hardware.clone();
    let res = device_call(Device::Drawer, DRAWER_TIMEOUT, move || hw.kick_drawer()).await;
    match res {
        Ok(()) => {
            crate::ops::set_status(&s, "hw_drawer", "ok", None, "zásuvka OK");
            Json(json!({"ok": true})).into_response()
        }
        Err(e) => {
            crate::ops::set_status(
                &s,
                "hw_drawer",
                "warn",
                Some(crate::ops::Code::HwPrintFail.as_str()),
                &format!("zásuvka selhala: {e}"),
            );
            crate::ops::record(
                &s,
                "warn",
                crate::ops::Code::HwPrintFail.as_str(),
                "hardware",
                &format!("ruční otevření zásuvky: {e}"),
            );
            (StatusCode::BAD_GATEWAY, Json(json!({"error": e.to_string()}))).into_response()
        }
    }
}

#[derive(Deserialize)]
struct PrinterToggleReq {
    enabled: bool,
}

/// POST /api/printer/toggle — live 1-click toggle for automatic receipt printing
/// from the cashier top bar (takes effect immediately without restart).
async fn api_printer_toggle(
    State(s): State<Arc<AppState>>,
    Json(req): Json<PrinterToggleReq>,
) -> Response {
    let mut cfg = match s.write_cfg() {
        Ok(c) => c,
        Err(e) => return lock_err_response(e),
    };
    match cfg.save_overrides(&json!({"server": {"printer_enabled": req.enabled}})) {
        Ok(()) => Json(json!({ "ok": true, "printer_enabled": req.enabled })).into_response(),
        Err(e) => save_err_response(e),
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum DisplayReq {
    Idle { idle: bool },
    Lines { line1: String, line2: String },
}

/// POST /api/display — live customer pole display update via latest-value coalescing slot.
async fn api_pole_display(State(s): State<Arc<AppState>>, Json(req): Json<DisplayReq>) -> Response {
    match req {
        DisplayReq::Idle { idle } => {
            if idle {
                s.queue_pole_idle();
            }
        }
        DisplayReq::Lines { line1, line2 } => s.queue_pole_display(line1, line2),
    }
    Json(json!({"ok": true})).into_response()
}

#[derive(Deserialize)]
struct ScannerPollQuery {
    after: Option<u64>,
    wait_ms: Option<u64>,
}

/// GET /api/scanner/poll?after=0&wait_ms=15000 — long-poll for optional serial laser scanners.
async fn api_scanner_poll(
    State(s): State<Arc<AppState>>,
    Query(q): Query<ScannerPollQuery>,
) -> Json<Value> {
    let after = q.after.unwrap_or_else(|| s.scanner.last_seq());
    let wait_ms = q.wait_ms.unwrap_or(15_000).min(25_000);
    let (events, last_seq) = s.scanner.poll_since(after, wait_ms).await;
    Json(json!({ "events": events, "last_seq": last_seq }))
}

/// GET /api/barcode/{code} — lookup a scanned barcode for instant cashier checkout.
async fn api_barcode_lookup(State(s): State<Arc<AppState>>, Path(code): Path<String>) -> Response {
    let db = match s.lock_db() {
        Ok(db) => db,
        Err(e) => return lock_err_response(e),
    };
    match db::lookup_barcode(&db, &code) {
        Ok(Some(item)) => {
            let eff_addon_id = item.addon_id.or_else(|| {
                db.query_row(
                    "SELECT addon_id FROM buttons WHERE position=?1",
                    rusqlite::params![item.button_position],
                    |r| r.get::<_, Option<i64>>(0),
                )
                .ok()
                .flatten()
            });
            let addon = eff_addon_id.and_then(|id| db::get_addon(&db, id).ok().flatten());
            let mut item_val = serde_json::to_value(&item).unwrap_or_else(|_| json!({}));
            if let Some(obj) = item_val.as_object_mut() {
                obj.insert("addon".into(), json!(addon));
            }
            Json(json!({ "found": true, "item": item_val })).into_response()
        }
        Ok(None) => Json(json!({ "found": false, "code": code.trim() })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response(),
    }
}

async fn api_addons_list(State(s): State<Arc<AppState>>) -> Response {
    let db = match s.lock_db() {
        Ok(db) => db,
        Err(e) => return lock_err_response(e),
    };
    match db::list_addons(&db) {
        Ok(addons) => Json(json!({ "addons": addons })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response(),
    }
}

async fn api_admin_addons_list(State(s): State<Arc<AppState>>) -> Response {
    api_addons_list(State(s)).await
}

#[derive(Deserialize)]
struct AddonUpsertReq {
    id: Option<i64>,
    name: String,
    price_czk: String,
    vat_rate: u8,
    #[serde(default)]
    included_in_price: bool,
}

async fn api_admin_addons_upsert(
    State(s): State<Arc<AppState>>,
    Json(req): Json<AddonUpsertReq>,
) -> Response {
    let price_hale = match parse_czk(req.price_czk.trim()) {
        Some(h) if h > 0 => h,
        _ => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": format!("neplatná cena příplatku: {}", req.price_czk.trim())})),
            )
                .into_response()
        }
    };
    let rates = s
        .read_cfg()
        .ok()
        .and_then(|c| crate::config::VatRates::from_cfg(&c.vat).ok())
        .unwrap_or_default();
    let db = match s.lock_db() {
        Ok(db) => db,
        Err(e) => return lock_err_response(e),
    };
    match db::upsert_addon(&db, req.id, &req.name, price_hale, req.vat_rate, req.included_in_price, &rates) {
        Ok(addon) => Json(json!({ "ok": true, "addon": addon })).into_response(),
        Err(db::DbError::Invalid(msg)) => {
            (StatusCode::BAD_REQUEST, Json(json!({"error": msg}))).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response(),
    }
}

async fn api_admin_addons_delete(State(s): State<Arc<AppState>>, Path(id): Path<i64>) -> Response {
    let mut db = match s.lock_db() {
        Ok(db) => db,
        Err(e) => return lock_err_response(e),
    };
    match db::delete_addon(&mut db, id) {
        Ok(removed) => Json(json!({ "ok": true, "removed": removed })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response(),
    }
}

/// GET /api/admin/barcodes?q=&limit=&offset= — one page of the catalog, filtered by
/// code or name. Without parameters it returns the first 50 rows; `total` counts
/// every match so the admin page can paginate.
async fn api_barcodes_list(
    State(s): State<Arc<AppState>>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let limit = q.get("limit").and_then(|v| v.parse::<i64>().ok()).unwrap_or(50).clamp(1, 200);
    let offset = q.get("offset").and_then(|v| v.parse::<i64>().ok()).unwrap_or(0).max(0);
    let search = q.get("q").map(|v| v.trim().to_string()).unwrap_or_default();
    let db = match s.lock_db() {
        Ok(db) => db,
        Err(e) => return lock_err_response(e),
    };
    match db::list_barcodes_page(&db, &search, limit, offset) {
        Ok((items, total)) => Json(json!({ "items": items, "total": total, "offset": offset, "limit": limit })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response(),
    }
}

#[derive(Deserialize)]
struct BarcodeUpsertReq {
    code: String,
    label: String,
    vat_rate: u8,
    price_czk: Option<String>,
    button_position: Option<i64>,
    recycling_fee_czk: Option<String>,
    #[serde(default)]
    addon_id: Option<i64>,
}

async fn api_barcodes_upsert(
    State(s): State<Arc<AppState>>,
    Json(req): Json<BarcodeUpsertReq>,
) -> Response {
    let price_hale = match req.price_czk.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => match parse_czk(p) {
            Some(h) if h > 0 => Some(h),
            _ => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"error": format!("neplatná cena: {p}")})),
                )
                    .into_response()
            }
        },
        None => None,
    };
    let explicit_fee_hale = match req.recycling_fee_czk.as_deref().map(str::trim) {
        None => None,
        Some("") => Some(0),
        Some(p) => match parse_czk(p) {
            Some(h) if h >= 0 => Some(h),
            _ => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"error": format!("neplatný recyklační příspěvek: {p}")})),
                )
                    .into_response()
            }
        },
    };
    let rates = s
        .read_cfg()
        .ok()
        .and_then(|c| crate::config::VatRates::from_cfg(&c.vat).ok())
        .unwrap_or_default();
    let code = req.code.trim().to_string();
    let db = match s.lock_db() {
        Ok(db) => db,
        Err(e) => return lock_err_response(e),
    };
    let recycling_fee_hale = match db::barcode_fee_for_save(&db, &code, explicit_fee_hale, req.addon_id) {
        Ok(fee) => fee,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response(),
    };
    let item = db::BarcodeProduct {
        code,
        label: req.label.trim().to_string(),
        vat_rate: req.vat_rate,
        price_hale,
        button_position: req.button_position.unwrap_or(1),
        recycling_fee_hale,
        addon_id: req.addon_id,
    };
    match db::upsert_barcode(&db, &item, &rates) {
        Ok(()) => Json(json!({ "ok": true, "item": item })).into_response(),
        Err(db::DbError::Invalid(msg)) => {
            (StatusCode::BAD_REQUEST, Json(json!({"error": msg}))).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response(),
    }
}

async fn api_barcodes_delete(State(s): State<Arc<AppState>>, Path(code): Path<String>) -> Response {
    let db = match s.lock_db() {
        Ok(db) => db,
        Err(e) => return lock_err_response(e),
    };
    match db::delete_barcode(&db, &code) {
        Ok(removed) => Json(json!({ "ok": true, "removed": removed })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response(),
    }
}

#[derive(Deserialize)]
struct BarcodeImportReq {
    csv: String,
}

/// POST /api/admin/barcodes/import — bulk-import EAN barcodes from CSV text.
async fn api_barcodes_import(
    State(s): State<Arc<AppState>>,
    Json(req): Json<BarcodeImportReq>,
) -> Response {
    if req.csv.len() > 4 * 1024 * 1024 {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({"error": "CSV soubor je příliš velký (max 4 MB)"})),
        )
            .into_response();
    }
    let rates = s
        .read_cfg()
        .ok()
        .and_then(|c| crate::config::VatRates::from_cfg(&c.vat).ok())
        .unwrap_or_default();
    let mut db = match s.lock_db() {
        Ok(db) => db,
        Err(e) => return lock_err_response(e),
    };
    match db::import_barcodes_csv(&mut db, &req.csv, &rates) {
        Ok(res) => Json(json!({
            "ok": true,
            "imported": res.imported,
            "skipped": res.skipped,
            "errors": res.errors,
        }))
        .into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response(),
    }
}

/// GET /api/admin/barcodes/export.csv — download saved EAN barcodes as Excel-ready CSV.
async fn api_barcodes_export(State(s): State<Arc<AppState>>) -> Response {
    let csv = {
        let db = match s.lock_db() {
            Ok(db) => db,
            Err(e) => return lock_err_response(e),
        };
        match db::export_barcodes_csv(&db) {
            Ok(c) => c,
            Err(e) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({"error": e.to_string()})),
                )
                    .into_response()
            }
        }
    };
    (
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"carove_kody.csv\"",
            ),
        ],
        csv,
    )
        .into_response()
}

// --- SKU / Button editor (/admin) ---

/// GET /api/admin/buttons — all 30 cashier buttons (active & inactive) + allowed VAT rates.
async fn api_admin_buttons_get(State(s): State<Arc<AppState>>) -> Response {
    let vat = match s.read_cfg() {
        Ok(c) => vec![c.vat.basic_rate, c.vat.reduced_rate, 0],
        Err(e) => return lock_err_response(e),
    };
    let db = match s.lock_db() {
        Ok(db) => db,
        Err(e) => return lock_err_response(e),
    };
    match db::list_all_buttons(&db) {
        Ok(buttons) => Json(json!({ "buttons": buttons, "vat_rates": vat })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response(),
    }
}

#[derive(Deserialize)]
struct ButtonsPostReq {
    buttons: Vec<db::AdminButton>,
}

/// POST /api/admin/buttons — atomically save edited cashier buttons.
async fn api_admin_buttons_post(
    State(s): State<Arc<AppState>>,
    Json(req): Json<ButtonsPostReq>,
) -> Response {
    let rates = s
        .read_cfg()
        .ok()
        .and_then(|c| crate::config::VatRates::from_cfg(&c.vat).ok())
        .unwrap_or_default();
    let mut db = match s.lock_db() {
        Ok(db) => db,
        Err(e) => return lock_err_response(e),
    };
    match db::bulk_update_buttons(&mut db, &req.buttons, &rates) {
        Ok(updated) => Json(json!({ "ok": true, "updated": updated })).into_response(),
        Err(db::DbError::Invalid(msg)) => {
            (StatusCode::BAD_REQUEST, Json(json!({"error": msg}))).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response(),
    }
}

#[derive(Deserialize)]
struct ButtonsOrderReq {
    order: Vec<i64>,
    moved: Option<ButtonMoved>,
}

#[derive(Deserialize)]
struct ButtonMoved {
    position: i64,
    group: String,
}

/// POST /api/admin/buttons/order — goods arranged by hand in the settings.
async fn api_admin_buttons_order(State(s): State<Arc<AppState>>, Json(req): Json<ButtonsOrderReq>) -> Response {
    let mut db = match s.lock_db() {
        Ok(db) => db,
        Err(e) => return lock_err_response(e),
    };
    let moved = req.moved.as_ref().map(|m| (m.position, m.group.as_str()));
    match db::arrange_buttons(&mut db, &req.order, moved) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(db::DbError::Invalid(msg)) => (StatusCode::BAD_REQUEST, Json(json!({"error": msg}))).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response(),
    }
}

// --- Daily Closure / Z-Report ("Denní uzávěrka") + Recent Receipts ---

#[derive(Deserialize)]
struct DateQuery {
    date: Option<String>,
}

fn auto_print_json(s: &AppState) -> Value {
    let (last_auto_z, last_auto_email, last_auto_monthly) = s
        .lock_db()
        .ok()
        .map(|db| {
            (
                db::get_meta(&db, "last_auto_z_report_date").ok().flatten(),
                db::get_meta(&db, "last_auto_daily_email_date").ok().flatten(),
                db::get_meta(&db, "last_auto_monthly_z_report_ym").ok().flatten(),
            )
        })
        .unwrap_or((None, None, None));
    let Ok(cfg) = s.read_cfg() else {
        return json!({"error": "interní chyba konfigurace"});
    };
    json!({
        "enabled": cfg.ops.auto_z_report_enabled,
        "hour": cfg.ops.auto_z_report_hour,
        "last_printed_date": last_auto_z,
        "daily_email": cfg.ops.auto_daily_summary_email,
        "last_email_date": last_auto_email,
        "monthly_print": cfg.ops.auto_monthly_z_report_enabled,
        "last_monthly_ym": last_auto_monthly,
        "owner_email": cfg.mail.owner_email,
        "owner_recipient": cfg.owner_alert_recipient(),
        "can_send_mail": cfg.can_send_mail(),
        "has_printer": crate::ops::has_configured_printer(&cfg),
        "today": db::prague_today_ymd(),
    })
}

fn is_valid_email_addr(s: &str) -> bool {
    if s.is_empty() || s.len() > 254 || s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let Some((local, domain)) = s.split_once('@') else { return false };
    !local.is_empty()
        && !domain.is_empty()
        && !domain.contains('@')
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
}

/// GET /api/admin/daily-report?date=YYYY-MM-DD — Z-report metrics + formatted thermal text.
async fn api_daily_report(State(s): State<Arc<AppState>>, Query(q): Query<DateQuery>) -> Response {
    let ymd = q
        .date
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(db::prague_today_ymd);
    let report = {
        let db = match s.lock_db() {
            Ok(db) => db,
            Err(e) => return lock_err_response(e),
        };
        match db::daily_report(&db, &ymd) {
            Ok(r) => r,
            Err(db::DbError::Invalid(msg)) => {
                return (StatusCode::BAD_REQUEST, Json(json!({"error": msg}))).into_response()
            }
            Err(e) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({"error": e.to_string()})),
                )
                    .into_response()
            }
        }
    };
    let (text, basic_rate, reduced_rate) = match s.read_cfg() {
        Ok(cfg) => (
            crate::receipt::render_z_report(&cfg, &report),
            cfg.vat.basic_rate,
            cfg.vat.reduced_rate,
        ),
        Err(e) => return lock_err_response(e),
    };
    let auto_print = auto_print_json(&s);
    Json(json!({
        "report": report,
        "text": text,
        "vat_rates": { "basic": basic_rate, "reduced": reduced_rate },
        "auto_print": auto_print,
    }))
    .into_response()
}

#[derive(Deserialize)]
struct DailyAutoPrintReq {
    enabled: bool,
    hour: u8,
    #[serde(default)]
    daily_email: Option<bool>,
    #[serde(default)]
    monthly_print: Option<bool>,
    #[serde(default)]
    owner_email: Option<String>,
}

/// POST /api/admin/daily-report/auto — toggle automatic end-of-day Z-report printing,
/// daily owner summary email (+ inline owner_email), monthly Z-report print on the 1st,
/// and pick hour (0..=23).
async fn api_daily_report_auto(
    State(s): State<Arc<AppState>>,
    Json(req): Json<DailyAutoPrintReq>,
) -> Response {
    if req.hour > 23 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "Hodina musí být v rozsahu 0 až 23."})),
        )
            .into_response();
    }
    let clean_owner = match req.owner_email {
        Some(raw) => {
            let trimmed = raw.trim().to_string();
            if !trimmed.is_empty() && !is_valid_email_addr(&trimmed) {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"error": "Zadejte platný e-mail (např. majitel@seznam.cz)."})),
                )
                    .into_response();
            }
            Some(trimmed)
        }
        None => None,
    };
    let (daily_email, prev_monthly, monthly_print) = {
        let cfg = match s.read_cfg() {
            Ok(c) => c,
            Err(e) => return lock_err_response(e),
        };
        (
            req.daily_email.unwrap_or(cfg.ops.auto_daily_summary_email),
            cfg.ops.auto_monthly_z_report_enabled,
            req.monthly_print.unwrap_or(cfg.ops.auto_monthly_z_report_enabled),
        )
    };
    let mut patch = json!({
        "ops": {
            "auto_z_report_enabled": req.enabled,
            "auto_z_report_hour": req.hour,
            "auto_daily_summary_email": daily_email,
            "auto_monthly_z_report_enabled": monthly_print,
        }
    });
    if let Some(email) = clean_owner {
        set_json_key(&mut patch, "mail", json!({ "owner_email": email }));
    }
    let save_res = match s.write_cfg() {
        Ok(mut cfg) => cfg.save_overrides(&patch),
        Err(e) => return lock_err_response(e),
    };
    match save_res {
        Ok(()) => {
            if !prev_monthly && monthly_print {
                let prague = db::prague_now();
                if prague.day() > 1 {
                    let prev_ym = crate::ops::prev_calendar_ym(prague.year(), prague.month() as u8);
                    if let Ok(db) = s.lock_db() {
                        let _ = db::set_meta(&db, "last_auto_monthly_z_report_ym", &prev_ym);
                    }
                }
            }
            let mut ap = auto_print_json(&s);
            set_json_key(&mut ap, "ok", json!(true));
            Json(ap).into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": e.to_string()})),
        )
            .into_response(),
    }
}

/// POST /api/admin/hardware/setup-usb-printer — 1-click setup binding a USB printer port
/// (`USB001`..) to Windows' built-in `Generic / Text Only` driver (zero vendor download).
async fn api_hw_setup_usb_printer() -> Response {
    let res = tokio::task::spawn_blocking(crate::hardware::winspool::setup_generic_usb_printer)
        .await
        .unwrap_or_else(|e| Err(e.to_string()));
    match res {
        Ok(name) => Json(json!({
            "ok": true,
            "printer_name": name,
            "msg": format!("Tiskárna „{name}“ je připravená. Klikněte na Vytisknout zkušební účtenku a Uložit."),
        }))
        .into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response(),
    }
}

#[derive(Default, Deserialize)]
struct DailyPrintReq {
    date: Option<String>,
}

/// POST /api/admin/daily-report/print — print the thermal Z-report (never kicks cash drawer).
async fn api_daily_report_print(
    State(s): State<Arc<AppState>>,
    body: Option<Json<DailyPrintReq>>,
) -> Response {
    // The end of the day is the moment to save a copy, printer or no printer.
    let s2 = s.clone();
    tokio::spawn(async move { back_up_everywhere(&s2).await });
    let ymd = body
        .and_then(|Json(r)| r.date)
        .map(|d| d.trim().to_string())
        .filter(|d| !d.is_empty())
        .unwrap_or_else(db::prague_today_ymd);
    let report = {
        let db = match s.lock_db() {
            Ok(db) => db,
            Err(e) => return lock_err_response(e),
        };
        match db::daily_report(&db, &ymd) {
            Ok(r) => r,
            Err(db::DbError::Invalid(msg)) => {
                return (StatusCode::BAD_REQUEST, Json(json!({"error": msg}))).into_response()
            }
            Err(e) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({"error": e.to_string()})),
                )
                    .into_response()
            }
        }
    };
    let text = match s.read_cfg() {
        Ok(cfg) => crate::receipt::render_z_report(&cfg, &report),
        Err(e) => return lock_err_response(e),
    };
    let hw = s.hardware.clone();
    let res = device_call(Device::Printer, PRINT_TIMEOUT, move || hw.print_receipt(&text)).await;
    match res {
        Ok(()) => Json(json!({ "ok": true, "date": ymd, "msg": format!("Denní uzávěrka za {ymd} odeslána na tiskárnu.") })).into_response(),
        Err(e) => {
            crate::ops::record(
                &s,
                "warn",
                crate::ops::Code::HwPrintFail.as_str(),
                "hardware",
                &format!("tisk denní uzávěrky {ymd}: {e}"),
            );
            (StatusCode::BAD_GATEWAY, Json(json!({"error": e.to_string()}))).into_response()
        }
    }
}

async fn load_monthly_report_for_web(s: &Arc<AppState>, ym: &str) -> Result<db::DailyReport, (StatusCode, String)> {
    let Some((y, m)) = parse_year_month(ym) else {
        return Err((StatusCode::BAD_REQUEST, "Vyberte měsíc.".into()));
    };
    let (archive_dir, mode) = archive_place(s);
    let st = s.clone();
    let ym_owned = format!("{y:04}-{m:02}");
    let res = tokio::task::spawn_blocking(move || {
        crate::ops::with_live_snapshot(&st, |db| {
            crate::archive::with_month(db, &archive_dir, mode, y, m, |c| {
                db::monthly_report(c, &ym_owned)
            })
        })
    })
    .await
    .unwrap_or_else(|e| Err(e.to_string()));
    res.map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))
}

/// GET /api/admin/monthly-report/{ym} — monthly summary metrics + formatted thermal slip.
async fn api_monthly_report(
    State(s): State<Arc<AppState>>,
    Path(ym): Path<String>,
) -> Response {
    let report = match load_monthly_report_for_web(&s, &ym).await {
        Ok(r) => r,
        Err((code, msg)) => return (code, Json(json!({"error": msg}))).into_response(),
    };
    let (text, basic_rate, reduced_rate) = match s.read_cfg() {
        Ok(cfg) => (
            crate::receipt::render_monthly_report(&cfg, &report),
            cfg.vat.basic_rate,
            cfg.vat.reduced_rate,
        ),
        Err(e) => return lock_err_response(e),
    };
    Json(json!({
        "report": report,
        "text": text,
        "vat_rates": { "basic": basic_rate, "reduced": reduced_rate },
    }))
    .into_response()
}

/// POST /api/admin/monthly-report/{ym}/print — print the monthly summary slip (never kicks drawer).
async fn api_monthly_report_print(
    State(s): State<Arc<AppState>>,
    Path(ym): Path<String>,
) -> Response {
    let report = match load_monthly_report_for_web(&s, &ym).await {
        Ok(r) => r,
        Err((code, msg)) => return (code, Json(json!({"error": msg}))).into_response(),
    };
    let text = match s.read_cfg() {
        Ok(cfg) => crate::receipt::render_monthly_report(&cfg, &report),
        Err(e) => return lock_err_response(e),
    };
    let hw = s.hardware.clone();
    let res = device_call(Device::Printer, PRINT_TIMEOUT, move || hw.print_receipt(&text)).await;
    match res {
        Ok(()) => Json(json!({ "ok": true, "ym": report.date, "msg": format!("Měsíční uzávěrka za {} odeslána na tiskárnu.", report.date) })).into_response(),
        Err(e) => {
            crate::ops::record(
                &s,
                "warn",
                crate::ops::Code::HwPrintFail.as_str(),
                "hardware",
                &format!("tisk měsíční uzávěrky {}: {e}", report.date),
            );
            (StatusCode::BAD_GATEWAY, Json(json!({"error": e.to_string()}))).into_response()
        }
    }
}

#[derive(Deserialize)]
struct ReceiptsQuery {
    date: Option<String>,
    limit: Option<usize>,
}

/// GET /api/receipts?date=YYYY-MM-DD&limit=50 — recent receipts list (newest first).
async fn api_receipts_list(
    State(s): State<Arc<AppState>>,
    Query(q): Query<ReceiptsQuery>,
) -> Response {
    let date_filter = q
        .date
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty());
    let limit = q.limit.unwrap_or(50);
    let db = match s.lock_db() {
        Ok(db) => db,
        Err(e) => return lock_err_response(e),
    };
    match db::list_receipts(&db, date_filter, limit) {
        Ok(receipts) => Json(json!({ "receipts": receipts })).into_response(),
        Err(db::DbError::Invalid(msg)) => {
            (StatusCode::BAD_REQUEST, Json(json!({"error": msg}))).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response(),
    }
}

/// GET /api/receipts/days — the days the storno window can offer.
async fn api_receipt_days(State(s): State<Arc<AppState>>) -> Response {
    let db = match s.lock_db() {
        Ok(db) => db,
        Err(e) => return lock_err_response(e),
    };
    match db::refundable_days(&db) {
        Ok(days) => Json(json!({ "days": days })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response(),
    }
}

/// GET /api/receipts/{receipt_no} — rendered plain-text preview for one receipt.
async fn api_receipt_detail(
    State(s): State<Arc<AppState>>,
    Path(no): Path<i64>,
) -> Response {
    let (sale, refundable) = {
        let db = match s.lock_db() {
            Ok(db) => db,
            Err(e) => return lock_err_response(e),
        };
        let sale = match db::get_sale(&db, no) {
            Ok(Some(sale)) => sale,
            Ok(None) => return (StatusCode::NOT_FOUND, Json(json!({"error": "Účtenka s tímto číslem není."}))).into_response(),
            Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response(),
        };
        let refundable = db::refundable_items(&db, no).unwrap_or_default();
        (sale, refundable)
    };
    let text = match s.read_cfg() {
        Ok(cfg) => render_receipt(&cfg, &sale),
        Err(e) => return lock_err_response(e),
    };
    Json(json!({
        "items": refundable,
        "receipt_no": sale.receipt_no,
        "ts": sale.ts,
        "payment_method": sale.payment_method,
        "total_hale": sale.total_hale,
        "is_storno": sale.is_storno,
        "storno_of": sale.storno_of,
        "pok_code": sale.pok_code,
        "text": text,
    }))
    .into_response()
}

/// GET /api/admin/hardware — current hardware configuration + built-in presets.
async fn api_hw_get(State(s): State<Arc<AppState>>) -> Json<Value> {
    let Ok(c) = s.read_cfg() else {
        return Json(json!({"error": "interní chyba konfigurace"}));
    };
    Json(json!({
        "hardware": c.hardware,
        "shop_name": c.shop.name,
        "mock_hardware": c.server.mock_hardware,
        "printer_enabled": c.server.printer_enabled,
        "presets": crate::hardware::discovery::presets(),
    }))
}

/// GET /api/admin/hardware/scan — enumerate connected Windows printers & USB/COM serial ports.
async fn api_hw_scan() -> Json<Value> {
    let scan = tokio::task::spawn_blocking(crate::hardware::discovery::scan_hardware)
        .await
        .unwrap_or_else(|_| crate::hardware::discovery::HardwareScanResult {
            platform: std::env::consts::OS,
            windows_printers: Vec::new(),
            serial_ports: Vec::new(),
            presets: crate::hardware::discovery::presets(),
        });
    Json(json!(scan))
}

#[derive(Debug, Default, Deserialize)]
struct HardwarePatchReq {
    printer_transport: Option<String>,
    printer_port: Option<String>,
    printer_baud: Option<u32>,
    printer_usb_vid: Option<Option<u16>>,
    printer_usb_pid: Option<Option<u16>>,
    printer_usb_serial: Option<Option<String>>,
    printer_usb_location: Option<Option<String>>,
    printer_cols: Option<usize>,
    codepage: Option<String>,

    drawer_mode: Option<String>,
    drawer_pin: Option<u8>,
    drawer_port: Option<String>,
    drawer_baud: Option<u32>,
    drawer_usb_vid: Option<Option<u16>>,
    drawer_usb_pid: Option<Option<u16>>,
    drawer_usb_serial: Option<Option<String>>,
    drawer_usb_location: Option<Option<String>>,

    pole_transport: Option<String>,
    pole_port: Option<String>,
    pole_baud: Option<u32>,
    pole_protocol: Option<String>,
    pole_codepage: Option<String>,
    pole_idle_line1: Option<String>,
    pole_idle_line2: Option<String>,
    pole_usb_vid: Option<Option<u16>>,
    pole_usb_pid: Option<Option<u16>>,
    pole_usb_serial: Option<Option<String>>,
    pole_usb_location: Option<Option<String>>,

    scanner_mode: Option<String>,
    scanner_port: Option<String>,
    scanner_baud: Option<u32>,
    scanner_usb_vid: Option<Option<u16>>,
    scanner_usb_pid: Option<Option<u16>>,
    scanner_usb_serial: Option<Option<String>>,
    scanner_usb_location: Option<Option<String>>,
}

fn merge_hw_candidate(base: &crate::config::HardwareCfg, req: &HardwarePatchReq) -> crate::config::HardwareCfg {
    let mut c = base.clone();
    if let Some(v) = &req.printer_transport { c.printer_transport = v.trim().into(); }
    if let Some(v) = &req.printer_port { c.printer_port = v.trim().into(); }
    if let Some(v) = req.printer_baud { c.printer_baud = v; }
    if let Some(v) = req.printer_usb_vid { c.printer_usb_vid = v; }
    if let Some(v) = req.printer_usb_pid { c.printer_usb_pid = v; }
    if let Some(v) = &req.printer_usb_serial { c.printer_usb_serial = v.clone().filter(|s| !s.trim().is_empty()); }
    if let Some(v) = &req.printer_usb_location { c.printer_usb_location = v.clone().filter(|s| !s.trim().is_empty()); }
    if let Some(v) = req.printer_cols { c.printer_cols = v; }
    if let Some(v) = &req.codepage { c.codepage = v.trim().into(); }

    if let Some(v) = &req.drawer_mode { c.drawer_mode = v.trim().into(); }
    if let Some(v) = req.drawer_pin { c.drawer_pin = v; }
    if let Some(v) = &req.drawer_port { c.drawer_port = v.trim().into(); }
    if let Some(v) = req.drawer_baud { c.drawer_baud = v; }
    if let Some(v) = req.drawer_usb_vid { c.drawer_usb_vid = v; }
    if let Some(v) = req.drawer_usb_pid { c.drawer_usb_pid = v; }
    if let Some(v) = &req.drawer_usb_serial { c.drawer_usb_serial = v.clone().filter(|s| !s.trim().is_empty()); }
    if let Some(v) = &req.drawer_usb_location { c.drawer_usb_location = v.clone().filter(|s| !s.trim().is_empty()); }

    if let Some(v) = &req.pole_transport { c.pole_transport = v.trim().into(); }
    if let Some(v) = &req.pole_port { c.pole_port = v.trim().into(); }
    if let Some(v) = req.pole_baud { c.pole_baud = v; }
    if let Some(v) = &req.pole_protocol { c.pole_protocol = v.trim().into(); }
    if let Some(v) = &req.pole_codepage { c.pole_codepage = v.trim().into(); }
    if let Some(v) = &req.pole_idle_line1 { c.pole_idle_line1 = v.trim().chars().take(20).collect(); }
    if let Some(v) = &req.pole_idle_line2 { c.pole_idle_line2 = v.trim().chars().take(20).collect(); }
    if let Some(v) = req.pole_usb_vid { c.pole_usb_vid = v; }
    if let Some(v) = req.pole_usb_pid { c.pole_usb_pid = v; }
    if let Some(v) = &req.pole_usb_serial { c.pole_usb_serial = v.clone().filter(|s| !s.trim().is_empty()); }
    if let Some(v) = &req.pole_usb_location { c.pole_usb_location = v.clone().filter(|s| !s.trim().is_empty()); }

    if let Some(v) = &req.scanner_mode { c.scanner_mode = v.trim().into(); }
    if let Some(v) = &req.scanner_port { c.scanner_port = v.trim().into(); }
    if let Some(v) = req.scanner_baud { c.scanner_baud = v; }
    if let Some(v) = req.scanner_usb_vid { c.scanner_usb_vid = v; }
    if let Some(v) = req.scanner_usb_pid { c.scanner_usb_pid = v; }
    if let Some(v) = &req.scanner_usb_serial { c.scanner_usb_serial = v.clone().filter(|s| !s.trim().is_empty()); }
    if let Some(v) = &req.scanner_usb_location { c.scanner_usb_location = v.clone().filter(|s| !s.trim().is_empty()); }
    c
}

/// POST /api/admin/hardware — persist hardware config and hot-reload live without restart.
async fn api_hw_post(State(s): State<Arc<AppState>>, Json(req): Json<HardwarePatchReq>) -> Response {
    let candidate = {
        let base = match s.read_cfg() {
            Ok(c) => c.hardware.clone(),
            Err(e) => return lock_err_response(e),
        };
        merge_hw_candidate(&base, &req)
    };
    // The display is only checked when the display is being saved: its missing port must not block the printer or the scanner.
    let saves_pole = req.pole_transport.is_some() || req.pole_port.is_some();
    let pole_ok = || if saves_pole { candidate.validate_pole_port_for_save() } else { Ok(()) };
    if let Err(e) = candidate.validate().and_then(|()| pole_ok()) {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response();
    }
    let hw_json = serde_json::to_value(&candidate).unwrap_or_else(|_| json!({}));
    {
        let mut cfg = match s.write_cfg() {
            Ok(c) => c,
            Err(e) => return lock_err_response(e),
        };
        // Saving real devices means real selling: switch the simulation off
        // (takes effect after the next restart).
        if let Err(e) = cfg.save_overrides(&json!({ "hardware": hw_json, "server": {"mock_hardware": false} })) {
            return save_err_response(e);
        }
    }
    let switched = go_live_when_ready(&s);
    let mock = s.read_cfg().map(|c| c.server.mock_hardware).unwrap_or(false);
    s.hardware.reload_config(&candidate);
    s.scanner.reconfigure(&candidate, !mock);
    s.queue_pole_idle();
    Json(json!({
        "ok": true,
        "hardware": candidate,
        "mock_hardware": mock,
        "restart_required": mock || switched,
        "note": if mock || switched {
            "Uloženo. Změny se začnou používat po restartu pokladny."
        } else {
            "Uloženo. Můžete hned zkusit tisk."
        }
    }))
    .into_response()
}

/// POST /api/admin/hardware/test-printer — test-print directly to candidate (or saved) printer.
async fn api_hw_test_printer(
    State(s): State<Arc<AppState>>,
    Json(req): Json<HardwarePatchReq>,
) -> Response {
    let (candidate, shop_name) = {
        let cfg = match s.read_cfg() {
            Ok(c) => c,
            Err(e) => return lock_err_response(e),
        };
        (merge_hw_candidate(&cfg.hardware, &req), cfg.shop.name.clone())
    };
    if let Err(e) = candidate.validate() {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response();
    }
    let res = device_call(Device::Printer, PRINT_TIMEOUT, move || {
        crate::hardware::windows_shop::test_printer(&candidate, &shop_name)
    })
    .await;
    match res {
        Ok(()) => Json(json!({"ok": true, "msg": "Zkušební účtenka odeslána na tiskárnu."})).into_response(),
        Err(e) => {
            crate::ops::record(&s, "warn", crate::ops::Code::HwPrintFail.as_str(), "hardware", &format!("zkušební účtenka: {e}"));
            let shown = crate::cloud::operator_message(&e.to_string(), "Tiskárna neodpověděla. Zkontrolujte kabel a zapnutí.");
            (StatusCode::BAD_GATEWAY, Json(json!({"error": shown}))).into_response()
        }
    }
}

/// POST /api/admin/hardware/test-drawer — fire cash-drawer pulse directly on candidate (or saved) config.
async fn api_hw_test_drawer(
    State(s): State<Arc<AppState>>,
    Json(req): Json<HardwarePatchReq>,
) -> Response {
    let candidate = {
        let cfg = match s.read_cfg() {
            Ok(c) => c,
            Err(e) => return lock_err_response(e),
        };
        merge_hw_candidate(&cfg.hardware, &req)
    };
    if let Err(e) = candidate.validate() {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response();
    }
    let pin = candidate.drawer_pin;
    let res = device_call(Device::Drawer, DRAWER_TIMEOUT, move || {
        crate::hardware::windows_shop::test_drawer(&candidate)
    })
    .await;
    match res {
        Ok(()) => Json(json!({
            "ok": true,
            "pin": pin,
            "msg": format!("Impulz pro otevření zásuvky odeslán (Pin {}).", if pin == 1 { 5 } else { 2 }),
        }))
        .into_response(),
        Err(e) => {
            crate::ops::record(&s, "warn", crate::ops::Code::HwPrintFail.as_str(), "hardware", &format!("zásuvka (test): {e}"));
            let shown = crate::cloud::operator_message(&e.to_string(), "Zásuvku se nepodařilo otevřít. Zkuste jiný pin nebo zkontrolujte kabel.");
            (StatusCode::BAD_GATEWAY, Json(json!({"error": shown}))).into_response()
        }
    }
}

#[derive(Deserialize)]
struct PoleTestReq {
    #[serde(flatten)]
    hw: HardwarePatchReq,
    line1: Option<String>,
    line2: Option<String>,
}

/// POST /api/admin/hardware/test-pole — send a Czech test message to candidate pole display.
async fn api_hw_test_pole(
    State(s): State<Arc<AppState>>,
    Json(req): Json<PoleTestReq>,
) -> Response {
    let candidate = {
        let cfg = match s.read_cfg() {
            Ok(c) => c,
            Err(e) => return lock_err_response(e),
        };
        merge_hw_candidate(&cfg.hardware, &req.hw)
    };
    if let Err(e) = candidate.validate().and_then(|()| candidate.validate_pole_port_for_save()) {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response();
    }
    let l1 = req.line1.unwrap_or_else(|| "POS TEST — ČŘŠŽ".into());
    let l2 = req.line2.unwrap_or_else(|| "Celkem: 123,45 Kč".into());
    let proto = candidate.pole_protocol.clone();
    let cp = candidate.effective_pole_codepage().to_string();
    let res = device_call(Device::Pole, POLE_TIMEOUT, move || {
        crate::hardware::windows_shop::test_pole(&candidate, &l1, &l2)
    })
    .await;
    match res {
        Ok(port) => Json(json!({
            "ok": true,
            "port": port,
            "protocol": proto,
            "codepage": cp,
            "msg": "Odesláno. Vidíte na displeji 123,45 Kč? Pokud ne, zkontrolujte kabel, nebo klikněte na „Nevím, najít ho“.",
        }))
        .into_response(),
        Err(e) => {
            crate::ops::record(&s, "warn", crate::ops::Code::HwPrintFail.as_str(), "hardware", &format!("displej (test): {e}"));
            let shown = crate::cloud::operator_message(&e.to_string(), "Displej neodpověděl. Zkontrolujte kabel, port a zapnutí.");
            (StatusCode::BAD_GATEWAY, Json(json!({"error": shown}))).into_response()
        }
    }
}

#[derive(Deserialize)]
struct PoleProbeReq {
    ports: Option<Vec<String>>,
    protocol: Option<String>,
    baud: Option<u32>,
    codepage: Option<String>,
    exclude_port: Option<String>,
}

/// POST /api/admin/hardware/probe-pole — send "POS TEST <COMx>" to every candidate COM port.
async fn api_hw_probe_pole(
    State(s): State<Arc<AppState>>,
    Json(req): Json<PoleProbeReq>,
) -> Response {
    let protocol = req
        .protocol
        .unwrap_or_else(|| s.read_cfg().map(|c| c.hardware.pole_protocol.clone()).unwrap_or_else(|_| "epson".into()));
    let baud = req.baud.unwrap_or(9600);
    let codepage = req.codepage.unwrap_or_else(|| "ascii".into());
    let exclude = req.exclude_port.unwrap_or_default();
    let explicit_ports = req.ports;

    let results = tokio::task::spawn_blocking(move || {
        let ports: Vec<String> = match explicit_ports {
            Some(p) if !p.is_empty() => p,
            _ => crate::hardware::discovery::list_serial_ports()
                .into_iter()
                .map(|d| d.port_name)
                .filter(|p| exclude.is_empty() || !p.eq_ignore_ascii_case(&exclude))
                .collect(),
        };
        crate::hardware::windows_shop::probe_pole_ports(&ports, &protocol, baud, &codepage)
    })
    .await
    .unwrap_or_default();

    Json(json!({ "ok": true, "results": results })).into_response()
}

#[cfg(test)]
mod tests {
    use super::{sanitize_alnum_opt, setup_completeness};
    use std::collections::HashMap;

    #[test]
    fn newest_backup_ts_compares_times_not_text() {
        use super::newest_backup_ts;
        // 10:00 in Prague is 08:00 UTC, so 09:30 UTC is newer although its text sorts first.
        assert_eq!(
            newest_backup_ts(Some("2026-05-01T10:00:00+02:00"), Some("2026-05-01T09:30:00Z")).as_deref(),
            Some("2026-05-01T09:30:00Z")
        );
        assert_eq!(
            newest_backup_ts(Some("2026-05-01T08:00:00Z"), Some("2026-05-01T09:00:00Z")).as_deref(),
            Some("2026-05-01T09:00:00Z")
        );
        assert_eq!(newest_backup_ts(Some("not a time"), None), None);
        assert_eq!(newest_backup_ts(None, Some("2026-05-01T09:00:00Z")).as_deref(), Some("2026-05-01T09:00:00Z"));
        assert_eq!(newest_backup_ts(None, None), None);
    }

    #[test]
    fn buyer_text_is_single_line_without_csv_separators() {
        assert_eq!(super::clean_buyer_text(Some(" Firma;\n s.r.o. ")).as_deref(), Some("Firma s.r.o."));
        assert_eq!(super::clean_buyer_text(Some("  \n")), None);
        assert_eq!(super::clean_buyer_text(None), None);
    }

    #[test]
    fn cashier_router_enforces_local_trust_contract() {
        run(crate::local_trust::test_support::assert_local_trust(
            super::router(test_state()),
            "/api/__contract_probe",
        ));
    }

    #[test]
    fn sanitize_alnum_opt_whitespace_is_none() {
        assert_eq!(sanitize_alnum_opt(Some("  ".into()), "IČO"), Ok(None));
        assert_eq!(sanitize_alnum_opt(None, "IČO"), Ok(None));
        assert_eq!(sanitize_alnum_opt(Some(String::new()), "IČO"), Ok(None));
    }

    #[test]
    fn sanitize_alnum_opt_rejects_injection_and_length() {
        assert!(sanitize_alnum_opt(Some("1234;evil".into()), "IČO").is_err());
        assert!(sanitize_alnum_opt(Some("12\n34".into()), "IČO").is_err());
        assert!(sanitize_alnum_opt(Some("A".repeat(21)), "DIČ").is_err());
    }

    #[test]
    fn sanitize_alnum_opt_accepts_valid_values() {
        assert_eq!(
            sanitize_alnum_opt(Some("CZ12345678".into()), "DIČ"),
            Ok(Some("CZ12345678".into()))
        );
        assert_eq!(
            sanitize_alnum_opt(Some(" 12345678 ".into()), "IČO"),
            Ok(Some("12345678".into()))
        );
    }

    fn dev_cfg() -> crate::config::Config {
        toml::from_str(include_str!("../../config.toml")).expect("embedded config.toml must parse")
    }

    #[test]
    fn production_needs_real_identity_certificate_and_hardware() {
        let mut cfg = dev_cfg();
        let p12 = std::fs::read("docs/eet2/CA_EET-Playground-CZ00000019.p12").unwrap();
        let test_signer = crate::eet::signer::Signer::from_p12(&p12, "aaaa1111").unwrap();
        // Everything shipped by default is blocked: identity + test shop name/address + cert + simulation.
        assert_eq!(super::production_blockers(&cfg, Some(&test_signer), true).len(), 4);
        cfg.shop.ico = "12345679".into();
        cfg.shop.dic = "CZ12345679".into();
        cfg.eet.eic = "CZ12345679".into();
        // Still blocked by test shop name/address AND playground cert.
        assert_eq!(super::production_blockers(&cfg, Some(&test_signer), false).len(), 2);
        cfg.shop.name = "Obchod u Nováků".into();
        cfg.shop.address = "Hlavní 10, 110 00 Praha".into();
        // Non-VAT payer (empty DIČ) with valid IČO and EIČ must not be blocked on identity.
        cfg.shop.dic.clear();
        assert_eq!(super::production_blockers(&cfg, Some(&test_signer), false).len(), 1);
        assert_eq!(super::production_blockers(&cfg, None, false).len(), 1);
        cfg.shop.dic = "CZ12345679".into();

        // Empty/invalid EET unit or device must also block go-live (P1-6).
        cfg.eet.evidencni_jednotka = "".into();
        assert_eq!(super::production_blockers(&cfg, None, false).len(), 2);
        cfg.eet.evidencni_jednotka = "181".into();
        cfg.eet.pokladni_zarizeni = "<script>".into();
        assert_eq!(super::production_blockers(&cfg, None, false).len(), 2);

        // A self-signed cert (even with matching EIČ!) MUST be blocked as untrusted CA (P2).
        cfg.eet.pokladni_zarizeni = "POS-01".into();
        let self_signed_p12 = std::fs::read("testdata/modern-pbes2.p12").unwrap();
        let self_signed_signer = crate::eet::signer::Signer::from_p12(&self_signed_p12, "aaaa1111").unwrap();
        let self_signed_blockers = super::production_blockers(&cfg, Some(&self_signed_signer), false);
        assert_eq!(self_signed_blockers.len(), 1);
        assert!(self_signed_blockers[0].contains("CA EET"), "{self_signed_blockers:?}");

        // A CA-chained cert whose CN mismatches configured EIČ must block go-live (P0-1).
        let ca_pem = std::fs::read("testdata/renewal-ca.pem").unwrap();
        let test_anchors = crate::eet::p12val::TrustAnchors {
            prod_roots: crate::eet::p12val::parse_pem_certs(&ca_pem),
            prod_intermediates: vec![],
            playground_roots: vec![],
            playground_intermediates: vec![],
        };
        let ca_p12 = std::fs::read("testdata/renewal-old.p12").unwrap();
        let ca_signer = crate::eet::signer::Signer::from_p12(&ca_p12, "oldPass1").unwrap();
        let now_2027 = 1_800_000_000i64;
        let mismatch_blockers = super::production_blockers_with_anchors(
            &cfg,
            Some(&ca_signer),
            false,
            now_2027,
            &test_anchors,
        );
        assert_eq!(mismatch_blockers.len(), 1);
        assert!(mismatch_blockers[0].contains("EIČ"), "{mismatch_blockers:?}");

        // When EIČ matches and cert chains to the production CA and is in validity window -> 0 blockers.
        cfg.eet.eic = "CZ12345678".into();
        assert!(super::production_blockers_with_anchors(
            &cfg,
            Some(&ca_signer),
            false,
            now_2027,
            &test_anchors,
        )
        .is_empty());

        // Expired CA-chained cert (in year 2042) must block go-live.
        let expired_blockers = super::production_blockers_with_anchors(
            &cfg,
            Some(&ca_signer),
            false,
            2_300_000_000,
            &test_anchors,
        );
        assert_eq!(expired_blockers.len(), 1);
        assert!(expired_blockers[0].contains("platnosti"), "{expired_blockers:?}");

        // Already in production with test values -> never reported as complete.
        let mut prod = dev_cfg();
        prod.server.mode = "production".into();
        assert_eq!(setup_completeness(&prod, true)["complete"], false);
    }

    #[test]
    fn cert_replacement_preserves_working_cert_on_every_validation_failure() {
        let dir = std::env::temp_dir().join(format!("pos_cert_preserve_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("certs")).unwrap();
        let state = test_state();
        {
            let mut cfg = state.write_cfg().unwrap();
            cfg.server.mode = "production".into();
            cfg.paths.data_dir = dir.to_string_lossy().into_owned();
            cfg.paths.cert_dir = dir.join("certs").to_string_lossy().into_owned();
            cfg.eet.eic = "CZ12345678".into();
        }
        let ca_pem = std::fs::read("testdata/renewal-ca.pem").unwrap();
        let anchors = crate::eet::p12val::TrustAnchors {
            prod_roots: crate::eet::p12val::parse_pem_certs(&ca_pem),
            prod_intermediates: vec![],
            playground_roots: crate::eet::p12val::TrustAnchors::official().playground_roots,
            playground_intermediates: crate::eet::p12val::TrustAnchors::official().playground_intermediates,
        };
        let old_p12 = std::fs::read("testdata/renewal-old.p12").unwrap();
        let new_p12 = std::fs::read("testdata/renewal-new.p12").unwrap();
        let other_p12 = std::fs::read("testdata/renewal-other.p12").unwrap();
        let self_signed = std::fs::read("testdata/modern-pbes2.p12").unwrap();
        let pg_p12 = std::fs::read("docs/eet2/CA_EET-Playground-CZ00000019.p12").unwrap();
        let now_2027 = 1_800_000_000i64;

        // 1. Install a valid production-CA-anchored cert.
        super::install_cert_inner(&state, &old_p12, "oldPass1", "CZ12345678", now_2027, None, &anchors)
            .expect("valid production cert installs");
        let original_der = state.read_signer().unwrap().as_ref().unwrap().cert_der.clone();
        let original_path = state.read_cfg().unwrap().eet.cert_path.clone();

        // 2. Every invalid replacement MUST fail and preserve the working cert & config.
        let bad_cases: Vec<(&str, &[u8], &str, &str, i64)> = vec![
            ("wrong_password", &new_p12, "wrong", "CZ12345678", now_2027),
            ("eic_mismatch", &other_p12, "newPass1", "CZ12345678", now_2027),
            ("self_signed_untrusted", &self_signed, "aaaa1111", "CZ00000019", now_2027),
            ("playground_in_prod", &pg_p12, "aaaa1111", "CZ00000019", 1_798_588_800),
            ("not_yet_valid", &new_p12, "newPass1", "CZ12345678", 1_700_000_000),
            ("expired", &new_p12, "newPass1", "CZ12345678", 2_300_000_000),
            ("corrupt_bytes", b"not-a-p12", "x", "CZ12345678", now_2027),
        ];
        for (label, bytes, pw, eic, ts) in bad_cases {
            assert!(
                super::install_cert_inner(&state, bytes, pw, eic, ts, None, &anchors).is_err(),
                "{label} must be rejected"
            );
            assert_eq!(
                state.read_signer().unwrap().as_ref().unwrap().cert_der,
                original_der,
                "{label}: active signer must be preserved"
            );
            assert_eq!(
                state.read_cfg().unwrap().eet.cert_path,
                original_path,
                "{label}: active cert_path must be preserved"
            );
        }

        // 3. Valid replacement succeeds and retains previous cert for rollback.
        super::install_cert_inner(&state, &new_p12, "newPass1", "CZ12345678", now_2027, None, &anchors)
            .expect("valid replacement installs");
        let new_der = state.read_signer().unwrap().as_ref().unwrap().cert_der.clone();
        assert_ne!(new_der, original_der);
        assert_eq!(state.read_cfg().unwrap().eet.prev_cert_path, original_path);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn test_state() -> std::sync::Arc<crate::AppState> {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrate(&conn).unwrap();
        let cfg: crate::config::Config = toml::from_str(include_str!("../../config.toml")).unwrap();
        let hw = crate::hardware::mock::MockHardware::new(&std::env::temp_dir().join("pos_storno_test_logs")).unwrap();
        std::sync::Arc::new(crate::AppState {
            config: std::sync::RwLock::new(cfg),
            db: std::sync::Mutex::new(conn),
            hardware: std::sync::Arc::new(hw),
            scanner: crate::hardware::scanner::ScannerHub::new(),
            signer: std::sync::RwLock::new(None),
            cloud_status: std::sync::RwLock::new(serde_json::json!({})),
            pending_restore: std::sync::Mutex::new(None),
            cloud_jobs: std::sync::Arc::new(tokio::sync::Mutex::new(())),
            eet_notify: std::sync::Arc::new(tokio::sync::Notify::new()),
            print_notify: std::sync::Arc::new(tokio::sync::Notify::new()),
            pole_slot: std::sync::Mutex::new(None),
            pole_notify: std::sync::Arc::new(tokio::sync::Notify::new()),
            http: reqwest::Client::new(),
        })
    }

    fn cash_sale_input(hale: i64) -> crate::db::SaleInput {
        crate::db::SaleInput {
            items: vec![crate::db::SaleItemInput {
                position: 1,
                label: "Zboží".into(),
                vat_rate: 21,
                qty: 1,
                line_hale: hale,
                recycling_fee_hale: 0,
                discount_hale: 0,
                discount_label: String::new(),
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
        }
    }

    fn run<F: std::future::Future>(fut: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(fut)
    }

    async fn reply(resp: axum::response::Response) -> (axum::http::StatusCode, serde_json::Value) {
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null))
    }

    fn storno_count(s: &crate::AppState) -> i64 {
        let db = s.db.lock().unwrap();
        db.query_row("SELECT COUNT(*) FROM sales WHERE storno_of = 1", [], |r| r.get(0)).unwrap()
    }

    fn storno_body(item_id: i64, hale: i64, expected: Option<i64>, checkout: Option<&str>) -> super::StornoRequest {
        serde_json::from_value(serde_json::json!({
            "receipt_no": 1,
            "items": [{"item_id": item_id, "amount_hale": hale}],
            "checkout_id": checkout,
            "expected_received_hale": expected,
        }))
        .unwrap()
    }

    #[test]
    fn cash_storno_pays_only_the_amount_that_was_previewed() {
        let s = test_state();
        let item_id = {
            let mut db = s.db.lock().unwrap();
            crate::db::commit_sale(&mut db, &cash_sale_input(10_049), &crate::config::VatRates::default()).unwrap();
            crate::db::refundable_items(&db, 1).unwrap()[0].item_id
        };
        let preview = |hale: i64| {
            let req: super::StornoPreviewRequest = serde_json::from_value(serde_json::json!({
                "receipt_no": 1, "items": [{"item_id": item_id, "amount_hale": hale}],
            }))
            .unwrap();
            run(async { reply(super::api_storno_preview(axum::extract::State(s.clone()), axum::Json(req)).await).await })
        };
        let (status, shown) = preview(4_999);
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(shown["received_hale"], -5_000);

        let storno = |hale: i64, expected: i64, checkout: Option<&str>| {
            let req = storno_body(item_id, hale, Some(expected), checkout);
            run(async { reply(super::api_storno(axum::extract::State(s.clone()), axum::Json(req)).await).await })
        };
        assert_eq!(storno(5_050, -5_100, Some("chk-other")).0, axum::http::StatusCode::OK);

        let (status, body) = storno(4_999, -5_000, Some("chk-stale"));
        assert_eq!(status, axum::http::StatusCode::CONFLICT);
        assert_eq!(body["error"], super::STALE_REFUND_MSG);
        assert_eq!(storno_count(&s), 1, "the stale request added nothing");

        let (status, fresh) = preview(4_999);
        assert_eq!((status, fresh["received_hale"].clone()), (axum::http::StatusCode::OK, serde_json::json!(-4_900)));
        let (status, paid) = storno(4_999, -4_900, Some("chk-fresh"));
        assert_eq!((status, paid["received_hale"].clone()), (axum::http::StatusCode::OK, serde_json::json!(-4_900)));
        assert_eq!(storno_count(&s), 2);

        let (status, again) = storno(4_999, -4_900, Some("chk-fresh"));
        assert_eq!(status, axum::http::StatusCode::OK, "a retry after a lost answer");
        assert_eq!(again["duplicate"], true);
        assert_eq!(storno_count(&s), 2, "the retry refunded nothing twice");
    }

    #[test]
    fn storno_without_the_previewed_amount_is_refused() {
        let s = test_state();
        let item_id = {
            let mut db = s.db.lock().unwrap();
            crate::db::commit_sale(&mut db, &cash_sale_input(10_049), &crate::config::VatRates::default()).unwrap();
            crate::db::refundable_items(&db, 1).unwrap()[0].item_id
        };
        let req = storno_body(item_id, 5_050, None, None);
        let (status, _) = run(async { reply(super::api_storno(axum::extract::State(s.clone()), axum::Json(req)).await).await });
        assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);
        assert_eq!(storno_count(&s), 0);
    }

    #[test]
    fn setup_status_empty_config_is_incomplete() {
        let mut cfg = dev_cfg();
        cfg.shop.ico = String::new();
        cfg.shop.dic = String::new();
        cfg.eet.cert_path = "neexistuje/cert.p12".into();
        cfg.eet.cert_password.clear();
        let v = setup_completeness(&cfg, false);
        assert_eq!(v["complete"], false);
        assert_eq!(v["mode"], "playground");
        assert_eq!(v["shop_identity_ok"], false);
        assert_eq!(v["eet_cert_ok"], false);
        assert_eq!(v["mail_ok"], false);
        assert_eq!(v["cloud_ok"], false);
        assert_eq!(v["cloud_ever_configured"], false);
        // status must never leak secret values
        let s = serde_json::to_string(&v).unwrap();
        assert!(!s.contains("aaaa1111"), "status leaked cert password: {s}");
    }

    #[test]
    fn setup_status_playground_complete_with_test_recipient_and_cert() {
        let mut cfg = dev_cfg();
        // dev config already has valid identity (00000019 / CZ00000019)
        cfg.mail.enabled = true;
        cfg.mail.smtp_user = "pos@seznam.cz".into();
        cfg.mail.smtp_password = "heslo-pro-aplikace".into();
        cfg.mail.test_recipient_email = "ucetni@example.cz".into();
        // cert file deliberately missing, but signer loaded (cert uploaded earlier)
        cfg.eet.cert_path = "neexistuje/cert.p12".into();
        let v = setup_completeness(&cfg, true);
        assert_eq!(v["shop_identity_ok"], true);
        assert_eq!(v["eet_cert_ok"], true);
        assert_eq!(v["mail_ok"], true); // playground recipient = test_recipient_email
        assert_eq!(v["complete"], true);
        let s = serde_json::to_string(&v).unwrap();
        assert!(!s.contains("heslo-pro-aplikace"), "status leaked smtp password: {s}");
    }

    #[test]
    fn setup_status_requires_loaded_signer_not_just_file_and_password() {
        let mut cfg = dev_cfg();
        // Even if a file exists and a password is set, setup MUST NOT report
        // eet_cert_ok=true when the signer failed to load.
        cfg.eet.cert_path = "Cargo.toml".into();
        cfg.eet.cert_password = "tajne-heslo".into();
        let v = setup_completeness(&cfg, false);
        assert_eq!(v["eet_cert_ok"], false);
        assert_eq!(v["signer_loaded"], false);
        assert_eq!(v["complete"], false);

        // Once the signer actually loads, setup reports eet_cert_ok=true.
        let v2 = setup_completeness(&cfg, true);
        assert_eq!(v2["eet_cert_ok"], true);
        assert_eq!(v2["signer_loaded"], true);
        assert_eq!(v2["complete"], true);
    }

    #[test]
    fn setup_status_production_requires_accountant_email() {
        let mut cfg = dev_cfg();
        cfg.server.mode = "production".into();
        cfg.server.mock_hardware = false;
        cfg.shop.ico = "12345679".into();
        cfg.shop.dic = "CZ12345679".into();
        cfg.eet.eic = "CZ12345679".into();
        cfg.mail.enabled = true;
        cfg.mail.smtp_user = "pos@seznam.cz".into();
        cfg.mail.smtp_password = "x".into();
        cfg.mail.test_recipient_email = "test@example.cz".into();
        cfg.mail.accountant_email = String::new();
        let v = setup_completeness(&cfg, true);
        assert_eq!(v["mail_ok"], false, "production must require accountant_email");
        // M-11: mail is OPTIONAL — complete needs only shop identity + EET cert.
        assert_eq!(v["shop_identity_ok"], true);
        assert_eq!(v["eet_cert_ok"], true);
        assert_eq!(v["complete"], true);
        cfg.mail.accountant_email = "ucetni@example.cz".into();
        let v = setup_completeness(&cfg, true);
        assert_eq!(v["mail_ok"], true);
        assert_eq!(v["complete"], true);

        // Cloud relay satisfies mail_ok with zero SMTP credentials on the shop PC.
        cfg.mail.smtp_user.clear();
        cfg.mail.smtp_password.clear();
        assert_eq!(setup_completeness(&cfg, true)["mail_ok"], false);
        cfg.cloud.enabled = true;
        cfg.cloud.worker_url = "https://pos-helper.example.workers.dev".into();
        cfg.cloud.device_key = "shop-key".into();
        assert_eq!(setup_completeness(&cfg, true)["mail_ok"], true);
    }

    #[test]
    fn setup_status_cloud_flags() {
        let mut cfg = dev_cfg();
        // Shop identity deliberately invalid so `complete` stays false and we
        // can assert cloud flags never gate it (M-11: complete = shop && eet).
        cfg.shop.ico = String::new();
        cfg.shop.dic = String::new();
        cfg.cloud.enabled = true;
        cfg.cloud.worker_url = "https://w.example.workers.dev".into();
        let v = setup_completeness(&cfg, false);
        assert_eq!(v["cloud_ever_configured"], true);
        assert_eq!(v["cloud_ok"], false, "missing device_key");
        cfg.cloud.device_key = "k".into();
        let v = setup_completeness(&cfg, false);
        assert_eq!(v["cloud_ok"], true);
        // cloud alone never makes setup complete
        assert_eq!(v["complete"], false);
        let s = serde_json::to_string(&v).unwrap();
        assert!(!s.contains("\"k\"") && !s.contains("\"p\""), "status leaked cloud secrets: {s}");
    }

    #[test]
    fn merge_hw_candidate_overrides_only_provided_fields() {
        let base = crate::config::HardwareCfg::default();
        let patch = super::HardwarePatchReq {
            printer_transport: Some("windows_spooler".into()),
            printer_port: Some("EPSON TM-T20III".into()),
            drawer_pin: Some(1),
            pole_protocol: Some("cd5220".into()),
            pole_usb_vid: Some(Some(0x0403)),
            ..Default::default()
        };
        let merged = super::merge_hw_candidate(&base, &patch);
        assert_eq!(merged.printer_transport, "windows_spooler");
        assert_eq!(merged.printer_port, "EPSON TM-T20III");
        assert_eq!(merged.drawer_pin, 1);
        assert_eq!(merged.pole_protocol, "cd5220");
        assert_eq!(merged.pole_usb_vid, Some(0x0403));
        // Untouched fields keep base defaults.
        assert_eq!(merged.pole_port, "COM4");
        assert_eq!(merged.scanner_mode, "none");
    }

    #[test]
    fn sale_preview_matches_ledger_per_line_vat_rounding() {
        let s = test_state();
        let req = super::SalePreviewReq {
            payment_method: Some("cash".into()),
            items: vec![
                super::SalePreviewItem { line_hale: 100, vat_rate: 21 },
                super::SalePreviewItem { line_hale: 100, vat_rate: 21 },
                super::SalePreviewItem { line_hale: 100, vat_rate: 21 },
            ],
        };
        let (status, v) = run(async {
            reply(super::api_sale_preview(axum::extract::State(s.clone()), axum::Json(req)).await).await
        });
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(v["total_hale"], 300);
        assert_eq!(v["payable_hale"], 300);
        assert_eq!(v["rounding_hale"], 0);
        let rows = v["vat_rows"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["rate"], 21);
        assert_eq!(rows[0]["netto_hale"], 249);
        assert_eq!(rows[0]["dph_hale"], 51);
        assert_eq!(rows[0]["gross_hale"], 300);
    }

    #[test]
    fn year_month_has_no_2100_cap_and_rejects_impossible_months() {
        for ym in ["2000-01", "2099-12", "2100-02", "2100-12", "2101-01", "2400-02", "9999-12"] {
            assert!(super::parse_year_month(ym).is_some(), "{ym} must be accepted");
        }
        for ym in ["1999-12", "2024-00", "2024-13", "2024-1", "24-01", "2024-02-01", "10000-01", "abcd-01", ""] {
            assert!(super::parse_year_month(ym).is_none(), "{ym} must be refused");
        }
    }

    fn temp_data_dir(name: &str, s: &crate::AppState) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("pos_web_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = s.config.write().unwrap();
        cfg.paths.data_dir = dir.to_string_lossy().into_owned();
        cfg.paths.cert_dir = dir.join("certs").to_string_lossy().into_owned();
        dir
    }

    async fn body_text(resp: axum::response::Response) -> (axum::http::StatusCode, String) {
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
        (status, String::from_utf8(bytes.to_vec()).unwrap())
    }

    #[test]
    fn periods_list_archived_months_older_than_24_months_newest_first() {
        let s = test_state();
        let dir = temp_data_dir("periods", &s);
        {
            let mut db = s.db.lock().unwrap();
            db.execute(
                "INSERT INTO sales(id,receipt_no,ts,payment_method,total_hale) VALUES (1,1,'2022-06-15T10:00:00+02:00','cash',1000)",
                [],
            )
            .unwrap();
            db.execute(
                "INSERT INTO sales(id,receipt_no,ts,payment_method,total_hale) VALUES (2,2,'2026-11-03T10:00:00+01:00','card',1000)",
                [],
            )
            .unwrap();
            let (archive_dir, mode) = super::archive_place(&s);
            crate::archive::archive_year(&mut db, &archive_dir, mode, 2022).unwrap();
        }
        let now = crate::db::prague_now();
        let current = format!("{:04}-{:02}", now.year(), u8::from(now.month()));

        let (status, body) = run(async { reply(super::api_ucetni_periods(axum::extract::State(s.clone())).await).await });
        assert_eq!(status, axum::http::StatusCode::OK, "{body}");
        let periods: Vec<(String, bool)> = body["periods"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| (p["ym"].as_str().unwrap().to_string(), p["archived"].as_bool().unwrap()))
            .collect();
        assert!(periods.contains(&("2022-06".to_string(), true)), "{periods:?}");
        assert!(periods.contains(&("2026-11".to_string(), false)), "{periods:?}");
        assert!(periods.contains(&(current.clone(), false)), "{periods:?}");
        let order: Vec<&String> = periods.iter().map(|p| &p.0).collect();
        let mut newest_first = order.clone();
        newest_first.sort();
        newest_first.reverse();
        assert_eq!(order, newest_first);

        for query in [HashMap::new(), HashMap::from([("detail".to_string(), "1".to_string())])] {
            let (status, csv) = run(async {
                body_text(
                    super::api_ucetni_export(
                        axum::extract::State(s.clone()),
                        axum::extract::Path("2022-06".to_string()),
                        axum::extract::Query(query),
                    )
                    .await,
                )
                .await
            });
            assert_eq!(status, axum::http::StatusCode::OK, "{csv}");
            assert!(csv.trim_start_matches('\u{FEFF}').starts_with("Cislo_dokladu,"), "{csv}");
        }
        let (status, csv) = run(async {
            body_text(
                super::api_ucetni_export(
                    axum::extract::State(s.clone()),
                    axum::extract::Path("2022-06".to_string()),
                    axum::extract::Query(HashMap::from([("format".to_string(), "v1".to_string())])),
                )
                .await,
            )
            .await
        });
        assert_eq!(status, axum::http::StatusCode::OK, "{csv}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn name_of(path: &str) -> String {
        std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }

    fn eet_files(dir: &std::path::Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("eet_") && n.ends_with(".p12"))
            .collect();
        names.sort();
        names
    }

    async fn upload_form(p12: &[u8], password: &str, eic: &str) -> axum::extract::Multipart {
        use axum::extract::FromRequest;
        let boundary = "posTestBoundary";
        let mut body = Vec::new();
        body.extend_from_slice(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"cert\"; filename=\"cert.p12\"\r\nContent-Type: application/x-pkcs12\r\n\r\n").as_bytes(),
        );
        body.extend_from_slice(p12);
        body.extend_from_slice(b"\r\n");
        for (name, value) in [("password", password), ("eic", eic)] {
            body.extend_from_slice(
                format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes(),
            );
        }
        body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        let req = axum::http::Request::builder()
            .method("POST")
            .uri("/api/admin/cert")
            .header("content-type", format!("multipart/form-data; boundary={boundary}"))
            .body(axum::body::Body::from(body))
            .unwrap();
        axum::extract::Multipart::from_request(req, &()).await.unwrap()
    }

    fn upload_cert(s: &std::sync::Arc<crate::AppState>, p12: &[u8]) {
        run(async {
            let form = upload_form(p12, "aaaa1111", "CZ00000019").await;
            let (status, body) = reply(super::api_upload_cert(axum::extract::State(s.clone()), form).await).await;
            assert_eq!(status, axum::http::StatusCode::OK, "{body}");
        });
    }

    fn rollback_cert(s: &std::sync::Arc<crate::AppState>) {
        run(async {
            let (status, body) = reply(super::api_rollback_cert(axum::extract::State(s.clone())).await).await;
            assert_eq!(status, axum::http::StatusCode::OK, "{body}");
        });
    }

    #[test]
    fn certificate_uploads_keep_the_active_and_rollback_files_and_prune_the_rest() {
        let s = test_state();
        let dir = temp_data_dir("certs", &s);
        let cert_dir = dir.join("certs");
        let p12 = std::fs::read("docs/eet2/CA_EET-Playground-CZ00000019.p12").unwrap();
        let active = || name_of(&s.read_cfg().unwrap().eet.cert_path);
        let rollback = || name_of(&s.read_cfg().unwrap().eet.prev_cert_path);
        let sorted = |mut v: Vec<String>| {
            v.sort();
            v
        };

        upload_cert(&s, &p12);
        let first = active();
        assert_eq!(rollback(), "", "a first install has nothing to roll back to");
        assert_eq!(eet_files(&cert_dir), vec![first.clone()]);

        upload_cert(&s, &p12);
        let second = active();
        assert_eq!(rollback(), first, "the first install is kept as the rollback");
        assert_eq!(eet_files(&cert_dir), sorted(vec![first.clone(), second.clone()]));

        // The playground certificate shipped next to the uploads is never pruned.
        std::fs::copy("docs/eet2/CA_EET-Playground-CZ00000019.p12", cert_dir.join("CA_EET-Playground-CZ00000019.p12"))
            .unwrap();
        upload_cert(&s, &p12);
        let third = active();
        assert_eq!(rollback(), second);
        assert_eq!(eet_files(&cert_dir), sorted(vec![second.clone(), third.clone()]), "the first install is pruned");
        assert!(cert_dir.join("CA_EET-Playground-CZ00000019.p12").exists());

        rollback_cert(&s);
        assert_eq!(active(), second, "rollback restores the previous file");
        assert_eq!(rollback(), third, "the file it replaced becomes the rollback");
        assert_eq!(eet_files(&cert_dir), sorted(vec![second.clone(), third.clone()]));

        upload_cert(&s, &p12);
        let fourth = active();
        assert_eq!(rollback(), second);
        assert_eq!(eet_files(&cert_dir), sorted(vec![second.clone(), fourth.clone()]), "the replaced third is pruned");
        assert!(cert_dir.join("CA_EET-Playground-CZ00000019.p12").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sale_requires_checkout_id_replays_before_catalog_check_and_rejects_mismatched_replay() {
        let s = test_state();
        {
            let db = s.db.lock().unwrap();
            crate::db::seed_buttons(&db, &crate::config::VatRates::default(), "Položka", 5000).unwrap();
        }
        // Missing checkout_id -> 400.
        let req_missing: super::SaleRequest = serde_json::from_value(serde_json::json!({
            "items": [{"position": 1, "price_czk": "100", "vat_rate": 21}],
            "payment_method": "cash",
        }))
        .unwrap();
        let (st, _) = run(async { reply(super::api_sale(axum::extract::State(s.clone()), axum::Json(req_missing)).await).await });
        assert_eq!(st, axum::http::StatusCode::BAD_REQUEST);

        // Valid sale with checkout_id commits immediately with persisted print job.
        let mk_req = |pm: &str, qty: i64| -> super::SaleRequest {
            serde_json::from_value(serde_json::json!({
                "checkout_id": "chk-sale-immutable-1",
                "items": [{"position": 1, "price_czk": "100", "qty": qty, "vat_rate": 21}],
                "payment_method": pm,
            }))
            .unwrap()
        };
        let (st1, b1) = run(async { reply(super::api_sale(axum::extract::State(s.clone()), axum::Json(mk_req("cash", 1))).await).await });
        assert_eq!(st1, axum::http::StatusCode::OK);
        assert_eq!(b1["duplicate"], false);
        assert_eq!(b1["print_status"], "pending");

        // Change button VAT rate in catalog AFTER first commit; exact retry must STILL replay prior receipt!
        {
            let db = s.db.lock().unwrap();
            db.execute("UPDATE buttons SET vat_rate = 12 WHERE position = 1", []).unwrap();
        }
        let (st2, b2) = run(async { reply(super::api_sale(axum::extract::State(s.clone()), axum::Json(mk_req("cash", 1))).await).await });
        assert_eq!(st2, axum::http::StatusCode::OK);
        assert_eq!(b2["duplicate"], true);
        assert_eq!(b2["receipt_no"], b1["receipt_no"]);

        // Changed tender or changed quantity with the same checkout_id -> 409 Conflict!
        let (st3, _) = run(async { reply(super::api_sale(axum::extract::State(s.clone()), axum::Json(mk_req("card", 1))).await).await });
        assert_eq!(st3, axum::http::StatusCode::CONFLICT);
        let (st4, _) = run(async { reply(super::api_sale(axum::extract::State(s.clone()), axum::Json(mk_req("cash", 2))).await).await });
        assert_eq!(st4, axum::http::StatusCode::CONFLICT);
    }

    #[test]
    fn storno_requires_checkout_id_and_rejects_mismatched_replay() {
        let s = test_state();
        let item_id = {
            let mut db = s.db.lock().unwrap();
            crate::db::commit_sale(&mut db, &cash_sale_input(10_000), &crate::config::VatRates::default()).unwrap();
            crate::db::refundable_items(&db, 1).unwrap()[0].item_id
        };
        // Missing checkout_id -> 400.
        let (st_missing, _) = run(async {
            reply(super::api_storno(axum::extract::State(s.clone()), axum::Json(storno_body(item_id, 4_000, Some(-4_000), None))).await).await
        });
        assert_eq!(st_missing, axum::http::StatusCode::BAD_REQUEST);

        // First commit succeeds.
        let (st_ok, b_ok) = run(async {
            reply(super::api_storno(axum::extract::State(s.clone()), axum::Json(storno_body(item_id, 4_000, Some(-4_000), Some("chk-ref-1")))).await).await
        });
        assert_eq!(st_ok, axum::http::StatusCode::OK);
        assert_eq!(b_ok["received_hale"], -4_000);

        // Exact retry returns duplicate=true with exact server payout.
        let (st_dup, b_dup) = run(async {
            reply(super::api_storno(axum::extract::State(s.clone()), axum::Json(storno_body(item_id, 4_000, Some(-4_000), Some("chk-ref-1")))).await).await
        });
        assert_eq!(st_dup, axum::http::StatusCode::OK);
        assert_eq!(b_dup["duplicate"], true);
        assert_eq!(b_dup["received_hale"], -4_000);

        // Mutated refund amount with the SAME checkout_id -> 409 Conflict!
        let (st_mut, _) = run(async {
            reply(super::api_storno(axum::extract::State(s.clone()), axum::Json(storno_body(item_id, 5_000, Some(-5_000), Some("chk-ref-1")))).await).await
        });
        assert_eq!(st_mut, axum::http::StatusCode::CONFLICT);
    }

    fn checkout_req(checkout_id: &str, items: serde_json::Value) -> super::SaleRequest {
        serde_json::from_value(serde_json::json!({
            "checkout_id": checkout_id,
            "items": items,
            "payment_method": "cash",
        }))
        .unwrap()
    }

    /// Button 1 carries a 300 Kč add-on and a legacy 200 Kč fee that the add-on replaces.
    fn state_with_linked_addon() -> (std::sync::Arc<crate::AppState>, i64) {
        let s = test_state();
        let rates = crate::config::VatRates::default();
        let addon_id = {
            let db = s.db.lock().unwrap();
            crate::db::seed_buttons(&db, &rates, "Položka", 5000).unwrap();
            let addon = crate::db::upsert_addon(&db, None, "Záloha láhev", 30_000, 0, false, &rates).unwrap();
            db.execute(
                "UPDATE buttons SET addon_id = ?1, recycling_fee_hale = 20000 WHERE position = 1",
                rusqlite::params![addon.id],
            )
            .unwrap();
            addon.id
        };
        (s, addon_id)
    }

    fn goods_line() -> serde_json::Value {
        serde_json::json!({"position": 1, "price_czk": "100", "vat_rate": 21})
    }

    fn addon_line(addon_id: i64, price_czk: &str, qty: i64) -> serde_json::Value {
        serde_json::json!({"position": 0, "price_czk": price_czk, "qty": qty, "addon_id": addon_id})
    }

    #[test]
    fn sale_refuses_unpaired_or_undercharged_addons_before_booking() {
        let (s, addon_id) = state_with_linked_addon();
        let cases = [
            ("chk-pair-missing", serde_json::json!([goods_line()]), "K zboží chybí příplatek"),
            ("chk-pair-undercharged", serde_json::json!([goods_line(), addon_line(addon_id, "2", 1)]), "neodpovídá ceníku"),
            (
                "chk-pair-qty",
                serde_json::json!([{"position": 1, "price_czk": "200", "qty": 2, "vat_rate": 21}, addon_line(addon_id, "300", 1)]),
                "nesouhlasí se zbožím",
            ),
            ("chk-pair-orphan", serde_json::json!([addon_line(addon_id, "300", 1)]), "nemá v nákupu přiřazené zboží"),
        ];
        for (cid, items, expected) in cases {
            let (st, body) = run(async {
                reply(super::api_sale(axum::extract::State(s.clone()), axum::Json(checkout_req(cid, items))).await).await
            });
            assert_eq!(st, axum::http::StatusCode::BAD_REQUEST, "{cid}");
            assert!(body["error"].as_str().unwrap_or_default().contains(expected), "{cid}: {body}");
        }
        let booked: i64 = s.db.lock().unwrap().query_row("SELECT COUNT(*) FROM sales", [], |r| r.get(0)).unwrap();
        assert_eq!(booked, 0);

        let paired = serde_json::json!([goods_line(), addon_line(addon_id, "300", 1)]);
        let (st, body) = run(async {
            reply(super::api_sale(axum::extract::State(s.clone()), axum::Json(checkout_req("chk-pair-ok", paired))).await).await
        });
        assert_eq!(st, axum::http::StatusCode::OK);
        assert_eq!(body["duplicate"], false);
        let goods_fee: i64 = s
            .db
            .lock()
            .unwrap()
            .query_row(
                "SELECT COALESCE(SUM(i.recycling_fee_hale), 0) FROM sale_items i JOIN sales s ON s.id = i.sale_id WHERE s.receipt_no = ?1",
                rusqlite::params![body["receipt_no"].as_i64()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(goods_fee, 0, "the linked add-on carries the fee, the goods line must not repeat it");
    }

    #[test]
    fn checkout_retry_with_other_addon_conflicts_on_same_checkout_id() {
        let (s, addon_id) = state_with_linked_addon();
        let other_id = {
            let db = s.db.lock().unwrap();
            crate::db::upsert_addon(&db, None, "Jiný příplatek", 30_000, 0, false, &crate::config::VatRates::default())
                .unwrap()
                .id
        };
        let items = |aid: i64| serde_json::json!([goods_line(), addon_line(aid, "300", 1)]);
        let (st1, _) = run(async {
            reply(super::api_sale(axum::extract::State(s.clone()), axum::Json(checkout_req("chk-fp-1", items(addon_id)))).await).await
        });
        assert_eq!(st1, axum::http::StatusCode::OK);
        let (st2, _) = run(async {
            reply(super::api_sale(axum::extract::State(s.clone()), axum::Json(checkout_req("chk-fp-1", items(other_id)))).await).await
        });
        assert_eq!(st2, axum::http::StatusCode::CONFLICT);
        let (st3, body3) = run(async {
            reply(super::api_sale(axum::extract::State(s.clone()), axum::Json(checkout_req("chk-fp-1", items(addon_id)))).await).await
        });
        assert_eq!(st3, axum::http::StatusCode::OK);
        assert_eq!(body3["duplicate"], true);
    }

    #[test]
    fn fingerprint_v2_covers_addon_and_stored_v1_still_replays() {
        let none: Option<String> = None;
        let fp = |r: &super::SaleRequest| super::sale_request_fingerprint(r, &none, &none, &none, &none);
        let v1 = |r: &super::SaleRequest| super::legacy_sale_request_fingerprint(r, &none, &none, &none, &none);
        let with_addon = |aid: i64| checkout_req("chk-fp-unit", serde_json::json!([goods_line(), addon_line(aid, "300", 1)]));
        let (a, b) = (with_addon(1), with_addon(2));

        assert!(fp(&a).starts_with("v2:"));
        assert_ne!(fp(&a), fp(&b));
        assert_ne!(fp(&a), v1(&a));
        assert!(super::fingerprint_matches(&v1(&a), &fp(&a), &v1(&a)), "a v1 record replays the same request");
        assert!(!super::fingerprint_matches(&fp(&a), &fp(&b), &v1(&b)), "another add-on is a conflict");
    }

    #[test]
    fn sale_replays_checkout_stored_with_v1_fingerprint() {
        let s = test_state();
        {
            let db = s.db.lock().unwrap();
            crate::db::seed_buttons(&db, &crate::config::VatRates::default(), "Položka", 5000).unwrap();
        }
        let (st1, b1) = run(async {
            reply(super::api_sale(axum::extract::State(s.clone()), axum::Json(checkout_req("chk-v1-1", serde_json::json!([goods_line()])))).await).await
        });
        assert_eq!(st1, axum::http::StatusCode::OK);

        let legacy = super::legacy_sale_request_fingerprint(
            &checkout_req("chk-v1-1", serde_json::json!([goods_line()])),
            &None,
            &None,
            &None,
            &None,
        );
        s.db.lock()
            .unwrap()
            .execute(
                "UPDATE sales SET request_fingerprint = ?1 WHERE checkout_id = ?2",
                rusqlite::params![legacy, "chk-v1-1"],
            )
            .unwrap();

        let (st2, b2) = run(async {
            reply(super::api_sale(axum::extract::State(s.clone()), axum::Json(checkout_req("chk-v1-1", serde_json::json!([goods_line()])))).await).await
        });
        assert_eq!(st2, axum::http::StatusCode::OK);
        assert_eq!(b2["duplicate"], true);
        assert_eq!(b2["receipt_no"], b1["receipt_no"]);
    }

    #[test]
    fn unified_sale_endpoint_handles_returns_mixed_carts_and_legal_guardrails() {
        let s = test_state();
        {
            let db = s.db.lock().unwrap();
            crate::db::seed_buttons(&db, &crate::config::VatRates::default(), "Položka", 5000).unwrap();
        }
        let mk_sale = |cid: &str, items: serde_json::Value, method: &str, buyer: Option<&str>| -> super::SaleRequest {
            serde_json::from_value(serde_json::json!({
                "checkout_id": cid,
                "payment_method": method,
                "buyer_ico": buyer,
                "items": items,
            }))
            .unwrap()
        };

        // 1. Standalone negative return via POST /api/sale -> books unlinked return with rounding (-100,49 -> -100,00)
        let (st, b1) = run(async {
            reply(super::api_sale(
                axum::extract::State(s.clone()),
                axum::Json(mk_sale("ret-1", serde_json::json!([{ "position": 1, "price_czk": "-100,49", "qty": 1, "vat_rate": 21 }]), "cash", None)),
            ).await).await
        });
        assert_eq!(st, axum::http::StatusCode::OK, "{b1}");
        assert_eq!(b1["is_storno"], true);
        assert!(b1["storno_of"].is_null());
        assert_eq!(b1["received_hale"], -10_000);
        assert_eq!(b1["duplicate"], false);

        // 2. Exact idempotent replay of the unlinked return returns same receipt_no
        let (st2, b2) = run(async {
            reply(super::api_sale(
                axum::extract::State(s.clone()),
                axum::Json(mk_sale("ret-1", serde_json::json!([{ "position": 1, "price_czk": "-100,49", "qty": 1, "vat_rate": 21 }]), "cash", None)),
            ).await).await
        });
        assert_eq!(st2, axum::http::StatusCode::OK, "{b2}");
        assert_eq!(b2["duplicate"], true);
        assert_eq!(b2["receipt_no"], b1["receipt_no"]);

        // 3. Different payload under same checkout_id returns 409 Conflict
        let (st3, _) = run(async {
            reply(super::api_sale(
                axum::extract::State(s.clone()),
                axum::Json(mk_sale("ret-1", serde_json::json!([{ "position": 1, "price_czk": "-200,00", "qty": 1, "vat_rate": 21 }]), "cash", None)),
            ).await).await
        });
        assert_eq!(st3, axum::http::StatusCode::CONFLICT);

        // 4. Mixed net-positive receipt (+300 and -100 = +200) commits as normal sale and can be fully storno'd
        let (st_mix_pos, b_mix_pos) = run(async {
            reply(super::api_sale(
                axum::extract::State(s.clone()),
                axum::Json(mk_sale(
                    "mix-pos",
                    serde_json::json!([
                        { "position": 1, "price_czk": "300,00", "qty": 1, "vat_rate": 21 },
                        { "position": 1, "price_czk": "-100,00", "qty": 1, "vat_rate": 21 }
                    ]),
                    "cash",
                    None,
                )),
            ).await).await
        });
        assert_eq!(st_mix_pos, axum::http::StatusCode::OK, "{b_mix_pos}");
        assert_eq!(b_mix_pos["is_storno"], false);
        assert_eq!(b_mix_pos["total_hale"], 20_000);
        let mix_rno = b_mix_pos["receipt_no"].as_i64().unwrap();
        {
            let db = s.db.lock().unwrap();
            let q = crate::db::quote_refund(&db, mix_rno, &crate::db::RefundSelection::All, &crate::config::VatRates::default()).unwrap();
            assert_eq!(q.total_hale, -20_000);
            assert_eq!(q.received_hale, -20_000);
            assert_eq!(q.items.len(), 2);
            let orig = crate::db::get_sale(&db, mix_rno).unwrap().unwrap();
            assert_eq!(q.vat, orig.vat.negated());
        }

        // 5. Mixed net-negative receipt (+50 and -100 = -50) auto-books as unlinked return
        let (st_mix_neg, b_mix_neg) = run(async {
            reply(super::api_sale(
                axum::extract::State(s.clone()),
                axum::Json(mk_sale(
                    "mix-neg",
                    serde_json::json!([
                        { "position": 1, "price_czk": "50,00", "qty": 1, "vat_rate": 21 },
                        { "position": 1, "price_czk": "-100,00", "qty": 1, "vat_rate": 21 }
                    ]),
                    "card",
                    None,
                )),
            ).await).await
        });
        assert_eq!(st_mix_neg, axum::http::StatusCode::OK, "{b_mix_neg}");
        assert_eq!(b_mix_neg["is_storno"], true);
        assert!(b_mix_neg["storno_of"].is_null());
        assert_eq!(b_mix_neg["total_hale"], -5_000);

        // 6. Exact 0,00 Kč swap (+100 and -100 = 0) is rejected (400)
        let (st_zero, b_zero) = run(async {
            reply(super::api_sale(
                axum::extract::State(s.clone()),
                axum::Json(mk_sale(
                    "mix-zero",
                    serde_json::json!([
                        { "position": 1, "price_czk": "100,00", "qty": 1, "vat_rate": 21 },
                        { "position": 1, "price_czk": "-100,00", "qty": 1, "vat_rate": 21 }
                    ]),
                    "cash",
                    None,
                )),
            ).await).await
        });
        assert_eq!(st_zero, axum::http::StatusCode::BAD_REQUEST, "{b_zero}");

        // 7. Over 10 000 Kč negative lines is rejected (400)
        let (st_over, b_over) = run(async {
            reply(super::api_sale(
                axum::extract::State(s.clone()),
                axum::Json(mk_sale("ret-over", serde_json::json!([{ "position": 1, "price_czk": "-10000,01", "qty": 1, "vat_rate": 21 }]), "card", None)),
            ).await).await
        });
        assert_eq!(st_over, axum::http::StatusCode::BAD_REQUEST, "{b_over}");
        assert!(b_over["error"].as_str().unwrap_or("").contains("10 000"), "{b_over}");

        // 8. Negative line with B2B buyer IČO is rejected (400)
        let (st_b2b, _) = run(async {
            reply(super::api_sale(
                axum::extract::State(s.clone()),
                axum::Json(mk_sale(
                    "mix-b2b",
                    serde_json::json!([
                        { "position": 1, "price_czk": "300,00", "qty": 1, "vat_rate": 21 },
                        { "position": 1, "price_czk": "-100,00", "qty": 1, "vat_rate": 21 }
                    ]),
                    "cash",
                    Some("12345678"),
                )),
            ).await).await
        });
        assert_eq!(st_b2b, axum::http::StatusCode::BAD_REQUEST);

        // 9. QR payment on net-negative total is rejected (400)
        let (st_qr, _) = run(async {
            reply(super::api_sale(
                axum::extract::State(s.clone()),
                axum::Json(mk_sale("ret-qr", serde_json::json!([{ "position": 1, "price_czk": "-100,00", "qty": 1, "vat_rate": 21 }]), "qr", None)),
            ).await).await
        });
        assert_eq!(st_qr, axum::http::StatusCode::BAD_REQUEST);

        // 10. Preview accepts negative lines AND mixed-sign lines, rejects >10 000 Kč negative total
        let (stp, bp) = run(async {
            let req: super::SalePreviewReq = serde_json::from_value(serde_json::json!({
                "payment_method": "cash",
                "items": [{ "line_hale": -10_049, "vat_rate": 21 }],
            }))
            .unwrap();
            reply(super::api_sale_preview(axum::extract::State(s.clone()), axum::Json(req)).await).await
        });
        assert_eq!(stp, axum::http::StatusCode::OK, "{bp}");
        assert_eq!(bp["total_hale"], -10_049);
        assert_eq!(bp["payable_hale"], -10_000);
        assert_eq!(bp["rounding_hale"], 49);

        let (stm, bm) = run(async {
            let req: super::SalePreviewReq = serde_json::from_value(serde_json::json!({
                "payment_method": "cash",
                "items": [{ "line_hale": 30_000, "vat_rate": 21 }, { "line_hale": -10_000, "vat_rate": 21 }],
            }))
            .unwrap();
            reply(super::api_sale_preview(axum::extract::State(s.clone()), axum::Json(req)).await).await
        });
        assert_eq!(stm, axum::http::StatusCode::OK, "{bm}");
        assert_eq!(bm["total_hale"], 20_000);
        assert_eq!(bm["payable_hale"], 20_000);
    }
}
