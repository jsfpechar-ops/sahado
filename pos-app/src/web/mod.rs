//! axum web layer: cashier UI + JSON API + /admin + /api/dev hardware preview.
//! All static assets are embedded via include_str! — pos.exe stays a single file.

pub mod static_assets {
    pub const INDEX_HTML: &str = include_str!("static/index.html");
    pub const APP_JS: &str = include_str!("static/app.js");
    pub const STYLE_CSS: &str = include_str!("static/style.css");
    pub const ADMIN_HTML: &str = include_str!("static/admin.html");
    pub const SETUP_HTML: &str = include_str!("static/setup.html");
}

use crate::db::{self, SaleInput, SaleItemInput};
use crate::eet::worker as eet_worker;
use crate::receipt::render_receipt;
use crate::vat::parse_czk;
use crate::AppState;
use axum::{
    extract::{Multipart, Path, Query, State},
    http::{header, StatusCode},
    response::{Html, IntoResponse, Response},
    response::Redirect,
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/app.js", get(app_js))
        .route("/style.css", get(style_css))
        .route("/admin", get(admin))
        .route("/setup", get(setup_page))
        .route("/api/setup/status", get(api_setup_status))
        .route("/api/config", get(api_config))
        .route("/api/buttons", get(api_buttons))
        .route("/api/sale", post(api_sale))
        .route("/api/storno", post(api_storno))
        .route("/api/dev/hardware-preview", get(api_hw_preview))
        .route("/api/admin/outbox", get(api_outbox))
        .route("/api/admin/settings", get(api_get_settings).post(api_post_settings))
        .route("/api/admin/cert", post(api_upload_cert))
        .route("/api/admin/test-sale", post(api_test_sale))
        .route("/api/admin/resend-month/{ym}", post(api_resend_month))
        .route("/api/admin/cloud", get(api_cloud_status))
        .route("/api/admin/ops", get(api_ops))
        .route("/api/admin/ops/events", get(api_ops_events))
        .route("/api/admin/backup-now", post(api_backup_now))
        .route("/api/admin/backups", get(api_backups_list))
        .route("/api/admin/restore-latest", post(api_restore_latest))
        .route("/api/admin/update", get(api_update_check))
        .route("/api/admin/update/apply", post(api_update_apply))
        .route("/api/admin/rollback", post(api_rollback))
        .route("/api/admin/mailset", get(api_mail_get).post(api_mail_post))
        .route("/api/admin/mail/test", post(api_mail_test))
        .route("/api/admin/cloudset", get(api_cloud_get).post(api_cloud_post))
        .route("/api/admin/modeset", get(api_mode_get).post(api_mode_post))
        .route("/api/admin/shop", get(api_shop_get).post(api_shop_post))
        .route("/api/print/{receipt_no}", post(api_print_receipt))
        .layer(axum::middleware::from_fn(csrf_guard))
        .with_state(state)
}

/// H-10: CSRF guard on every `POST /api/*`. The cashier/admin UI is served from
/// this same origin and always sends `X-Requested-With: pos-ui`; a cross-site
/// form/fetch cannot set that header without a CORS preflight, which we never
/// grant. Deliberately NO admin PIN — localhost + this header keeps checkout
/// zero-friction for non-technical shopkeepers.
async fn csrf_guard(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    if req.method() == axum::http::Method::POST && req.uri().path().starts_with("/api/") {
        let ok = req
            .headers()
            .get("x-requested-with")
            .and_then(|v| v.to_str().ok())
            .map(|v| v.eq_ignore_ascii_case("pos-ui"))
            .unwrap_or(false);
        if !ok {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({"error": "chybí hlavička X-Requested-With: pos-ui"})),
            )
                .into_response();
        }
    }
    next.run(req).await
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

async fn index() -> Html<&'static str> {
    Html(static_assets::INDEX_HTML)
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
    let cert_file_present = !cfg.eet.cert_path.is_empty()
        && cfg.resolve_path(&cfg.eet.cert_path).exists();
    let eet_cert_ok = signer_loaded || (cert_file_present && !cfg.eet.cert_password.is_empty());
    let recipient_ok = cfg.mail_recipient().map(|r| !r.is_empty()).unwrap_or(false);
    let mail_ok = cfg.mail.enabled
        && !cfg.mail.smtp_user.is_empty()
        && !cfg.mail.smtp_password.is_empty()
        && recipient_ok;
    let cloud_ok = cfg.cloud.enabled
        && !cfg.cloud.worker_url.is_empty()
        && !cfg.cloud.device_key.is_empty()
        && !cfg.cloud.backup_passphrase.is_empty();
    let cloud_ever_configured = cfg.cloud.enabled
        || !cfg.cloud.worker_url.is_empty()
        || !cfg.cloud.device_key.is_empty()
        || !cfg.cloud.backup_passphrase.is_empty();
    let complete = shop_identity_ok && eet_cert_ok;
    json!({
        "complete": complete,
        "mode": cfg.server.mode,
        "shop_identity_ok": shop_identity_ok,
        "eet_cert_ok": eet_cert_ok,
        "mail_ok": mail_ok,
        "cloud_ok": cloud_ok,
        "cloud_ever_configured": cloud_ever_configured,
    })
}

/// GET /api/setup/status — completeness flags only, never secret values.
async fn api_setup_status(State(s): State<Arc<AppState>>) -> Json<Value> {
    let signer_loaded = s.signer.read().unwrap().is_some();
    Json(setup_completeness(&s.cfg(), signer_loaded))
}

/// GET /setup — serve the wizard unless setup is already complete (then 302 /).
async fn setup_page(State(s): State<Arc<AppState>>) -> Response {
    let signer_loaded = s.signer.read().unwrap().is_some();
    let status = setup_completeness(&s.cfg(), signer_loaded);
    if status["complete"].as_bool().unwrap_or(false) {
        return Redirect::to("/").into_response();
    }
    Html(static_assets::SETUP_HTML).into_response()
}
async fn app_js() -> Response {
    (
        [(header::CONTENT_TYPE, "application/javascript; charset=utf-8")],
        static_assets::APP_JS,
    )
        .into_response()
}
async fn style_css() -> Response {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        static_assets::STYLE_CSS,
    )
        .into_response()
}
async fn admin() -> Html<&'static str> {
    Html(static_assets::ADMIN_HTML)
}

async fn api_config(State(s): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({
        "mode": s.cfg().server.mode,
        "playground": s.cfg().is_playground(),
        "mock_hardware": s.cfg().server.mock_hardware,
        "shop": { "name": s.cfg().shop.name, "ico": s.cfg().shop.ico, "dic": s.cfg().shop.dic },
    }))
}

async fn api_buttons(State(s): State<Arc<AppState>>) -> Json<Value> {
    let db = s.db.lock().unwrap();
    let buttons = db::list_buttons(&db).unwrap_or_default();
    Json(json!(buttons.iter().map(|b| json!({
        "position": b.position, "label": b.label,
        "vat_rate": b.vat_rate, "typical_max_czk": b.typical_max_czk,
    })).collect::<Vec<_>>()))
}

#[derive(Deserialize)]
struct SaleRequest {
    items: Vec<ItemReq>,
    payment_method: String, // "cash" | "card"
    buyer_ico: Option<String>,
    buyer_dic: Option<String>,
}

#[derive(Deserialize)]
struct ItemReq {
    position: i64,
    price_czk: String, // user-entered Kč, comma or dot
}

async fn api_sale(State(s): State<Arc<AppState>>, Json(req): Json<SaleRequest>) -> Response {
    if req.payment_method != "cash" && req.payment_method != "card" {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "bad payment_method"}))).into_response();
    }
    let mut items = Vec::new();
    for it in &req.items {
        let Some(hale) = parse_czk(&it.price_czk) else {
            return (StatusCode::BAD_REQUEST, Json(json!({"error": format!("neplatná částka: {}", it.price_czk)}))).into_response();
        };
        if hale <= 0 {
            return (StatusCode::BAD_REQUEST, Json(json!({"error": "částka musí být kladná" }))).into_response();
        }
        let (label, vat_rate) = {
            let db = s.db.lock().unwrap();
            match db.query_row(
                "SELECT label, vat_rate FROM buttons WHERE position=?1 AND active=1",
                rusqlite::params![it.position],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
            ) {
                Ok(v) => v,
                Err(_) => return (StatusCode::BAD_REQUEST, Json(json!({"error": format!("neznámá položka {}", it.position)}))).into_response(),
            }
        };
        items.push(SaleItemInput {
            position: it.position,
            label,
            vat_rate: vat_rate as u8,
            qty: 1,
            line_hale: hale,
        });
    }
    if items.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "prázdný nákup" }))).into_response();
    }

    let buyer_ico = match sanitize_alnum_opt(req.buyer_ico.clone(), "IČO odběratele") {
        Ok(v) => v,
        Err(e) => return (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response(),
    };
    let buyer_dic = match sanitize_alnum_opt(req.buyer_dic.clone(), "DIČ odběratele") {
        Ok(v) => v,
        Err(e) => return (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response(),
    };

    let input = SaleInput {
        items,
        payment_method: req.payment_method.clone(),
        buyer_ico,
        buyer_dic,
        is_storno: false,
        storno_of: None,
    };
    let mut sale = {
        let mut db = s.db.lock().unwrap();
        let rates = crate::config::VatRates::from_cfg(&s.cfg().vat).unwrap_or_default();
        match db::commit_sale(&mut db, &input, &rates) {
            Ok(s) => s,
            Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response(),
        }
    };

    // Fast bounded EET send attempt (non-blocking checkout), then hardware.
    // C-8a: populate sale.pok_code BEFORE rendering the receipt, so an online
    // sale never prints "offline fronta".
    let outbox_id = {
        let db = s.db.lock().unwrap();
        db.query_row(
            "SELECT id FROM eet_outbox WHERE sale_id=?1",
            rusqlite::params![sale.id],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or(0)
    };
    if outbox_id > 0 {
        if let Ok(pok) = eet_worker::send_outbox_row(&s, outbox_id).await {
            sale.pok_code = Some(pok);
        }
    }

    let receipt = render_receipt(&s.cfg(), &sale);
    // EET: sale is recorded electronically either way; paper print only when enabled.
    // Hardware failures are non-fatal (sale already committed) but recorded as HW_PRINT_FAIL.
    if s.cfg().server.printer_enabled {
        if let Err(e) = s.hardware.print_receipt(&receipt) {
            crate::ops::record(&s, "warn", crate::ops::Code::HwPrintFail.as_str(), "hardware", &format!("tiskárna účtenky {}: {e}", sale.receipt_no));
        }
    }
    if sale.payment_method == "cash" {
        if let Err(e) = s.hardware.kick_drawer() {
            crate::ops::record(&s, "warn", crate::ops::Code::HwPrintFail.as_str(), "hardware", &format!("pokladní zásuvka účtenky {}: {e}", sale.receipt_no));
        }
    }
    if let Err(e) = s.hardware.pole_display(
        &format!("Účtenka {}", sale.receipt_no),
        &format!("{} Kč", crate::vat::fmt_czk_comma(sale.total_hale)),
    ) {
        crate::ops::record(&s, "warn", crate::ops::Code::HwPrintFail.as_str(), "hardware", &format!("displej zákazníka účtenky {}: {e}", sale.receipt_no));
    }

    let pok = sale.pok_code.clone();
    Json(json!({
        "ok": true, "receipt_no": sale.receipt_no, "total_hale": sale.total_hale,
        "kh_section": sale.kh_section, "pok": pok, "playground": s.cfg().is_playground(),
        "receipt": receipt,
    }))
    .into_response()
}

#[derive(Deserialize)]
struct StornoRequest {
    receipt_no: i64,
}

async fn api_storno(State(s): State<Arc<AppState>>, Json(req): Json<StornoRequest>) -> Response {
    let original = {
        let db = s.db.lock().unwrap();
        match db::get_sale(&db, req.receipt_no) {
            Ok(Some(sale)) => sale,
            Ok(None) => return (StatusCode::NOT_FOUND, Json(json!({"error": "účtenka nenalezena"}))).into_response(),
            Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response(),
        }
    };
    let input = SaleInput {
        items: original
            .items
            .iter()
            .map(|i| SaleItemInput {
                position: i.position,
                label: i.label.clone(),
                vat_rate: i.vat_rate,
                qty: i.qty,
                line_hale: -i.line_hale,
            })
            .collect(),
        payment_method: original.payment_method.clone(),
        buyer_ico: original.buyer_ico.clone(),
        buyer_dic: original.buyer_dic.clone(),
        is_storno: true,
        storno_of: Some(original.receipt_no),
    };
    let mut sale = {
        let mut db = s.db.lock().unwrap();
        let rates = crate::config::VatRates::from_cfg(&s.cfg().vat).unwrap_or_default();
        match db::commit_sale(&mut db, &input, &rates) {
            Ok(s) => s,
            Err(db::DbError::Invalid(msg)) => {
                return (StatusCode::CONFLICT, Json(json!({"error": msg}))).into_response()
            }
            Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response(),
        }
    };
    let outbox_id = {
        let db = s.db.lock().unwrap();
        db.query_row(
            "SELECT id FROM eet_outbox WHERE sale_id=?1",
            rusqlite::params![sale.id],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or(0)
    };
    // C-8a: POK before rendering (a storno now returns its real pok, not null).
    if outbox_id > 0 {
        if let Ok(pok) = eet_worker::send_outbox_row(&s, outbox_id).await {
            sale.pok_code = Some(pok);
        }
    }
    let receipt = render_receipt(&s.cfg(), &sale);
    // N-6: respect printer_enabled, log failures, update the pole display.
    if s.cfg().server.printer_enabled {
        if let Err(e) = s.hardware.print_receipt(&receipt) {
            crate::ops::record(&s, "warn", crate::ops::Code::HwPrintFail.as_str(), "hardware", &format!("tiskárna účtenky {}: {e}", sale.receipt_no));
        }
    }
    if let Err(e) = s.hardware.pole_display(
        &format!("Storno {}", sale.receipt_no),
        &format!("{} Kč", crate::vat::fmt_czk_comma(sale.total_hale)),
    ) {
        crate::ops::record(&s, "warn", crate::ops::Code::HwPrintFail.as_str(), "hardware", &format!("displej zákazníka účtenky {}: {e}", sale.receipt_no));
    }
    Json(json!({
        "ok": true, "storno_of": req.receipt_no, "receipt_no": sale.receipt_no,
        "total_hale": sale.total_hale, "kh_section": sale.kh_section,
        "pok": sale.pok_code, "receipt": receipt,
    }))
    .into_response()
}

async fn api_hw_preview(State(s): State<Arc<AppState>>) -> Json<Value> {
    Json(s.hardware.preview())
}

async fn api_outbox(State(s): State<Arc<AppState>>) -> Json<Value> {
    let db = s.db.lock().unwrap();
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
        .query_row("SELECT pok_code FROM eet_outbox WHERE status='sent' ORDER BY sent_at DESC LIMIT 1", [], |r| r.get(0))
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
    Json(json!({
        "pending": pending, "retry": retry, "waiting_for_cert": waiting, "failed": failed,
        "last_pok": last_pok, "cert": cert, "cert_days_left": days_left,
        "mode": s.cfg().server.mode, "endpoint": s.cfg().eet_endpoint(),
    }))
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
    let cert_not_after = {
        let db = s.db.lock().unwrap();
        db.query_row(
            "SELECT cert_not_after FROM eet_config WHERE id=1",
            [],
            |r| r.get::<_, Option<String>>(0),
        )
        .unwrap_or(None)
    };
    let cfg = s.cfg();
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
    let mut eet_patch = json!({
        "eic": eic,
        "evidencni_jednotka": ej,
        "pokladni_zarizeni": pz,
    });
    if let Some(pw) = req.cert_password.as_deref().filter(|p| !p.is_empty()) {
        eet_patch["cert_password"] = json!(pw);
    }
    // Persist to the overrides file FIRST (validated atomically inside
    // save_overrides), then mirror to SQLite — never the other way round (C-9).
    {
        let mut cfg = s.config.write().unwrap();
        if let Err(e) = cfg.save_overrides(&json!({"eet": eet_patch})) {
            return save_err_response(e);
        }
    }
    {
        let cfg = s.cfg();
        let db = s.db.lock().unwrap();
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
        .unwrap_or_else(|| s.cfg().eet.eic.clone())
        .trim()
        .to_string();
    if let Err(e) = crate::config::validate_eic(&eic) {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response();
    }
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let info = match crate::eet::p12val::validate_for_swap(&bytes, &pw, &eic, now) {
        Ok(info) => info,
        Err(e) => {
            return (StatusCode::BAD_REQUEST, Json(json!({"error": e.to_string()}))).into_response()
        }
    };
    // Store under cert_dir with an EIČ-derived name; resolve against base_dir.
    let rel_cert = format!(
        "{}/eet_{}.p12",
        s.cfg().paths.cert_dir.trim_end_matches(['/', '\\']),
        eic
    );
    let cert_path = s.cfg().resolve_path(&rel_cert);
    // keep previous working cert as .bak rollback, then swap
    if let Some(parent) = cert_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if cert_path.exists() {
        let _ = std::fs::copy(&cert_path, cert_path.with_extension("p12.bak"));
    }
    if let Err(e) = std::fs::write(&cert_path, &bytes) {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response();
    }
    // Persist eic + cert_path + password to the overrides file (survives
    // restart — C-9) AFTER the file exists so validation sees it.
    {
        let mut cfg = s.config.write().unwrap();
        if let Err(e) =
            cfg.save_overrides(&json!({"eet": {"eic": eic, "cert_path": rel_cert, "cert_password": pw}}))
        {
            return save_err_response(e);
        }
    }
    let na = time::OffsetDateTime::from_unix_timestamp(info.not_after_unix)
        .map(|d| d.format(&time::format_description::well_known::Rfc3339).unwrap())
        .unwrap_or_default();
    {
        let (ej, pz) = {
            let cfg = s.cfg();
            (
                cfg.eet.evidencni_jednotka.clone(),
                cfg.eet.pokladni_zarizeni.clone(),
            )
        };
        let db = s.db.lock().unwrap();
        let nows = db::now_rfc3339();
        let _ = db.execute(
            r#"INSERT INTO eet_config (id, eic, evidencni_jednotka, pokladni_zarizeni, cert_path, cert_not_after, cert_updated_at)
               VALUES (1, ?1, ?5, ?6, ?2, ?3, ?4)
               ON CONFLICT(id) DO UPDATE SET eic=?1, cert_path=?2, cert_not_after=?3, cert_updated_at=?4"#,
            rusqlite::params![eic, rel_cert, na, nows, ej, pz],
        );
    }
    crate::reload_signer(&s);
    // Reset queued waiting_for_cert rows so they send immediately.
    {
        let db = s.db.lock().unwrap();
        let _ = db.execute(
            "UPDATE eet_outbox SET status='pending', next_retry_at=?1 WHERE status='waiting_for_cert'",
            rusqlite::params![db::now_utc_iso()],
        );
    }
    crate::ops::set_status(&s, "eet_signer", "ok", None, "certifikát nahrán a načten");
    Json(json!({"ok": true, "not_after": na, "cn": info.subject_cn})).into_response()
}

async fn api_test_sale(State(s): State<Arc<AppState>>) -> Response {
    // H-10: a test sale in production would pollute the live DB and Finanční
    // správa — refuse outside playground mode.
    if !s.cfg().is_playground() {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"error": "Testovací prodej lze spustit pouze v režimu PLAYGROUND"})),
        )
            .into_response();
    }
    // Queue a 1 Kč test sale and try to send it immediately (Playground).
    let input = SaleInput {
        items: vec![SaleItemInput {
            position: 1,
            label: "EET TEST".into(),
            vat_rate: s.cfg().vat.basic_rate,
            qty: 1,
            line_hale: 100,
        }],
        payment_method: "cash".into(),
        buyer_ico: None,
        buyer_dic: None,
        is_storno: false,
        storno_of: None,
    };
    let sale = {
        let mut db = s.db.lock().unwrap();
        let rates = crate::config::VatRates::from_cfg(&s.cfg().vat).unwrap_or_default();
        match db::commit_sale(&mut db, &input, &rates) {
            Ok(s) => s,
            Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response(),
        }
    };
    let outbox_id = {
        let db = s.db.lock().unwrap();
        db.query_row("SELECT id FROM eet_outbox WHERE sale_id=?1", rusqlite::params![sale.id], |r| r.get::<_, i64>(0)).unwrap_or(0)
    };
    let result = eet_worker::send_outbox_row(&s, outbox_id).await;
    match result {
        Ok(pok) => {
            Json(json!({"ok": true, "receipt_no": sale.receipt_no, "pok": pok, "endpoint": s.cfg().eet_endpoint()})).into_response()
        }
        Err(e) => (StatusCode::BAD_GATEWAY, Json(json!({"error": e.to_string(), "receipt_no": sale.receipt_no, "queued": true}))).into_response(),
    }
}

async fn api_resend_month(State(s): State<Arc<AppState>>, Path(ym): Path<String>) -> Response {
    // ym = "YYYY-MM"
    let parts: Vec<&str> = ym.split('-').collect();
    if parts.len() != 2 {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "use YYYY-MM"}))).into_response();
    }
    let (Ok(y), Ok(m)) = (parts[0].parse::<i32>(), parts[1].parse::<u8>()) else {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "use YYYY-MM"}))).into_response();
    };
    // M-7: validate the range before touching the DB/mailer.
    if !(2020..=2100).contains(&y) || !(1..=12).contains(&m) {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "neplatný měsíc — použijte YYYY-MM"}))).into_response();
    }
    let (csv1, csv2) = {
        let db = s.db.lock().unwrap();
        let a = crate::mailer::build_prehled_dph_csv(&db, y, m);
        let b = crate::mailer::build_doklady_a4_csv(&db, y, m);
        match (a, b) {
            (Ok(a), Ok(b)) => (a, b),
            (Err(e), _) | (_, Err(e)) => {
                return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response()
            }
        }
    };
    let cfg = s.cfg().clone();
    match crate::mailer::send_report(
        &cfg,
        &format!("POS měsíční balíček {ym} (ruční odeslání)"),
        "V příloze měsíční DPH přehled a doklady A.4.",
        vec![
            (format!("prehled_DPH_{ym}.csv"), csv1.into_bytes()),
            (format!("doklady_A4_nad_10000_{ym}.csv"), csv2.into_bytes()),
        ],
    )
    .await
    {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, Json(json!({"error": e}))).into_response(),
    }
}

// --- cloud sidecar + OTA update admin endpoints ---

/// GET /api/admin/ops — overall health + last-known status per subsystem.
async fn api_ops(State(s): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({
        "health": crate::ops::overall_health(&s),
        "statuses": crate::ops::status_snapshot(&s),
        "version": env!("CARGO_PKG_VERSION"),
        "mode": s.cfg().server.mode,
    }))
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

async fn api_cloud_status(State(s): State<Arc<AppState>>) -> Json<Value> {
    let cfg = s.cfg().clone();
    Json(json!({
        "enabled": cfg.cloud.enabled,
        "worker_url": cfg.cloud.worker_url,
        "device_id": cfg.cloud.device_id,
        "push_sales": cfg.cloud.push_sales,
        "auto_update": cfg.cloud.auto_update,
        "github_repo": crate::updater::GITHUB_REPO,
        "has_backup_passphrase": !cfg.cloud.backup_passphrase.is_empty(),
        "version": env!("CARGO_PKG_VERSION"),
        "status": s.cloud_status.read().unwrap().clone(),
    }))
}

async fn api_backup_now(State(s): State<Arc<AppState>>) -> Response {
    if !s.cfg().cloud.enabled {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "cloud.enabled=false"}))).into_response();
    }
    match crate::cloud::upload_backup(&s).await {
        Ok(v) => Json(json!({"ok": true, "uploaded": v["uploaded"]})).into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, Json(json!({"error": e}))).into_response(),
    }
}

async fn api_backups_list(State(s): State<Arc<AppState>>) -> Response {
    let (url, dev_id, dev_key) = {
        let c = s.cfg();
        (format!("{}/api/backups", c.cloud.worker_url.trim_end_matches('/')), c.cloud.device_id.clone(), c.cloud.device_key.clone())
    };
    let req = s.http_client().get(&url)
        .header("X-Device-Id", dev_id)
        .header("X-Device-Key", dev_key);
    match req.send().await {
        Ok(r) if r.status().is_success() => {
            let v: Value = r.json().await.unwrap_or(json!({"backups": []}));
            Json(v).into_response()
        }
        Ok(r) => (StatusCode::BAD_GATEWAY, Json(json!({"error": format!("worker {}", r.status())}))).into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, Json(json!({"error": e.to_string()}))).into_response(),
    }
}

#[derive(Deserialize)]
struct RestoreReq {
    passphrase: String,
    confirm: bool,
}

async fn api_restore_latest(State(s): State<Arc<AppState>>, Json(req): Json<RestoreReq>) -> Response {
    if !req.confirm {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": "nastav confirm=true — obnovení přepíše živou databázi"}))).into_response();
    }
    match crate::cloud::restore_latest(&s, &req.passphrase).await {
        Ok(msg) => Json(json!({"ok": true, "msg": msg})).into_response(),
        Err(e) => {
            crate::ops::record(
                &s,
                "error",
                crate::ops::Code::CloudRestoreFail.as_str(),
                "cloud",
                &format!("restore failed: {e}"),
            );
            (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response()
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

async fn api_update_apply(State(s): State<Arc<AppState>>) -> Response {
    match crate::updater::apply_update(&s).await {
        Ok(msg) => Json(json!({"ok": true, "msg": msg})).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response(),
    }
}

async fn api_rollback() -> Response {
    match crate::updater::rollback() {
        Ok(msg) => Json(json!({"ok": true, "msg": msg})).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response(),
    }
}

// --- user-entered settings (mail / cloud / mode), persisted at runtime ---
// Per docs/UX_REQUIREMENTS.md users never edit config.toml; they use these.

async fn api_mail_get(State(s): State<Arc<AppState>>) -> Json<Value> {
    let c = s.cfg();
    Json(json!({
        "enabled": c.mail.enabled,
        "smtp_host": c.mail.smtp_host, "smtp_port": c.mail.smtp_port,
        "smtp_user": c.mail.smtp_user,
        "has_password": !c.mail.smtp_password.is_empty(),
        "accountant_email": c.mail.accountant_email,
        "test_recipient_email": c.mail.test_recipient_email,
        "report_period": c.mail.report_period,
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
    report_period: Option<String>,
}

async fn api_mail_post(State(s): State<Arc<AppState>>, Json(req): Json<MailPost>) -> Response {
    let mut patch = json!({"mail": {}});
    if let Some(v) = req.enabled { patch["mail"]["enabled"] = json!(v); }
    if let Some(v) = req.smtp_user { patch["mail"]["smtp_user"] = json!(v); }
    if let Some(v) = req.smtp_password { if !v.is_empty() { patch["mail"]["smtp_password"] = json!(v); } }
    if let Some(v) = req.accountant_email { patch["mail"]["accountant_email"] = json!(v); }
    if let Some(v) = req.test_recipient_email { patch["mail"]["test_recipient_email"] = json!(v); }
    if let Some(v) = req.report_period {
        if v == "monthly" || v == "quarterly" { patch["mail"]["report_period"] = json!(v); }
    }
    let mut cfg = s.config.write().unwrap();
    match cfg.save_overrides(&patch) {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => save_err_response(e),
    }
}

async fn api_mail_test(State(s): State<Arc<AppState>>) -> Response {
    let cfg = s.cfg().clone();
    let recipient = cfg.mail_recipient().map(|s| s.to_string());
    match crate::mailer::send_report(
        &cfg,
        "POS testovací e-mail",
        "Toto je testovací e-mail z POS aplikace. Pokud přišel, nastavení SMTP funguje správně.",
        vec![("test.csv".into(), b"test;hodnota\n1;2\n".to_vec())],
    ).await {
        Ok(()) => Json(json!({"ok": true, "recipient": recipient})).into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, Json(json!({"error": e, "recipient": recipient}))).into_response(),
    }
}

async fn api_cloud_get(State(s): State<Arc<AppState>>) -> Json<Value> {
    let c = s.cfg();
    Json(json!({
        "enabled": c.cloud.enabled, "worker_url": c.cloud.worker_url,
        "device_id": c.cloud.device_id, "has_device_key": !c.cloud.device_key.is_empty(),
        "has_backup_passphrase": !c.cloud.backup_passphrase.is_empty(),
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
    backup_passphrase: Option<String>,
    push_sales: Option<bool>,
    auto_update: Option<bool>,
    health_interval_secs: Option<u64>,
}

async fn api_cloud_post(State(s): State<Arc<AppState>>, Json(req): Json<CloudPost>) -> Response {
    let mut patch = json!({"cloud": {}});
    if let Some(v) = req.enabled { patch["cloud"]["enabled"] = json!(v); }
    if let Some(v) = req.worker_url { patch["cloud"]["worker_url"] = json!(v); }
    if let Some(v) = req.device_id { patch["cloud"]["device_id"] = json!(v); }
    if let Some(v) = req.device_key { if !v.is_empty() { patch["cloud"]["device_key"] = json!(v); } }
    if let Some(v) = req.backup_passphrase { if !v.is_empty() { patch["cloud"]["backup_passphrase"] = json!(v); } }
    if let Some(v) = req.push_sales { patch["cloud"]["push_sales"] = json!(v); }
    if let Some(v) = req.auto_update { patch["cloud"]["auto_update"] = json!(v); }
    if let Some(v) = req.health_interval_secs { patch["cloud"]["health_interval_secs"] = json!(v); }
    let mut cfg = s.config.write().unwrap();
    match cfg.save_overrides(&patch) {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => save_err_response(e),
    }
}

async fn api_mode_get(State(s): State<Arc<AppState>>) -> Json<Value> {
    let c = s.cfg();
    Json(json!({"mode": c.server.mode, "mock_hardware": c.server.mock_hardware, "printer_enabled": c.server.printer_enabled, "playground": c.is_playground()}))
}

#[derive(Deserialize)]
struct ModePost {
    mode: Option<String>,
    mock_hardware: Option<bool>,
    printer_enabled: Option<bool>,
}

async fn api_mode_post(State(s): State<Arc<AppState>>, Json(req): Json<ModePost>) -> Response {
    if let Some(m) = &req.mode {
        if m != "playground" && m != "production" {
            return (StatusCode::BAD_REQUEST, Json(json!({"error": "mode musí být playground nebo production"}))).into_response();
        }
    }
    let mut patch = json!({"server": {}});
    if let Some(v) = req.mode { patch["server"]["mode"] = json!(v); }
    if let Some(v) = req.mock_hardware { patch["server"]["mock_hardware"] = json!(v); }
    if let Some(v) = req.printer_enabled { patch["server"]["printer_enabled"] = json!(v); }
    let mut cfg = s.config.write().unwrap();
    match cfg.save_overrides(&patch) {
        Ok(()) => Json(json!({"ok": true, "restart_required": true,
            "note": "Režim a hardware se projeví až po restartu pos.exe (jiná databáze/endpoint)."})).into_response(),
        Err(e) => save_err_response(e),
    }
}

async fn api_shop_get(State(s): State<Arc<AppState>>) -> Json<Value> {
    let c = s.cfg();
    Json(json!({
        "name": c.shop.name, "address": c.shop.address, "ico": c.shop.ico, "dic": c.shop.dic,
        "provozovatel": c.shop.provozovatel, "provozovna_cislo": c.shop.provozovna_cislo,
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
}

async fn api_shop_post(State(s): State<Arc<AppState>>, Json(req): Json<ShopPost>) -> Response {
    let ico = req.ico.clone().unwrap_or_else(|| s.cfg().shop.ico.clone());
    let dic = req.dic.clone().unwrap_or_else(|| s.cfg().shop.dic.clone());
    if let Err(e) = crate::config::validate_shop_identity(&ico, &dic) {
        return (StatusCode::BAD_REQUEST, Json(json!({"error": e}))).into_response();
    }
    let mut patch = json!({"shop": {}});
    if let Some(v) = req.name { patch["shop"]["name"] = json!(v); }
    if let Some(v) = req.address { patch["shop"]["address"] = json!(v); }
    if let Some(v) = req.ico { patch["shop"]["ico"] = json!(v); }
    if let Some(v) = req.dic { patch["shop"]["dic"] = json!(v); }
    if let Some(v) = req.provozovatel { patch["shop"]["provozovatel"] = json!(v); }
    if let Some(v) = req.provozovna_cislo { patch["shop"]["provozovna_cislo"] = json!(v); }
    let mut cfg = s.config.write().unwrap();
    match cfg.save_overrides(&patch) {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => save_err_response(e),
    }
}

/// Reprint a receipt on request (EET: paper receipt is optional; sale is already
/// recorded electronically). POST /api/print/{receipt_no}
async fn api_print_receipt(State(s): State<Arc<AppState>>, Path(no): Path<i64>) -> Response {
    let sale = {
        let db = s.db.lock().unwrap();
        // C-11c: {receipt_no} is the public receipt number, not the row id.
        match db::get_sale(&db, no) {
            Ok(Some(s)) => s,
            Ok(None) => return (StatusCode::NOT_FOUND, Json(json!({"error": "účtenka nenalezena"}))).into_response(),
            Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e.to_string()}))).into_response(),
        }
    };
    let receipt = render_receipt(&s.cfg(), &sale);
    match s.hardware.print_receipt(&receipt) {
        Ok(()) => Json(json!({"ok": true, "receipt_no": no})).into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, Json(json!({"error": e.to_string()}))).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::{sanitize_alnum_opt, setup_completeness};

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
    fn setup_status_cert_file_plus_password_counts_without_signer() {
        let mut cfg = dev_cfg();
        // point at a file that exists in the package dir (tests run with cwd = pos-app)
        cfg.eet.cert_path = "Cargo.toml".into();
        cfg.eet.cert_password = "tajne-heslo".into();
        let v = setup_completeness(&cfg, false);
        assert_eq!(v["eet_cert_ok"], true);
        // password alone without the file must NOT count
        cfg.eet.cert_path = "neexistuje/cert.p12".into();
        let v = setup_completeness(&cfg, false);
        assert_eq!(v["eet_cert_ok"], false);
    }

    #[test]
    fn setup_status_production_requires_accountant_email() {
        let mut cfg = dev_cfg();
        cfg.server.mode = "production".into();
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
        assert_eq!(v["cloud_ok"], false, "missing device_key + passphrase");
        cfg.cloud.device_key = "k".into();
        cfg.cloud.backup_passphrase = "p".into();
        let v = setup_completeness(&cfg, false);
        assert_eq!(v["cloud_ok"], true);
        // cloud alone never makes setup complete
        assert_eq!(v["complete"], false);
        let s = serde_json::to_string(&v).unwrap();
        assert!(!s.contains("\"k\"") && !s.contains("\"p\""), "status leaked cloud secrets: {s}");
    }
}
