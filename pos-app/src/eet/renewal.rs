//! Automatic renewal of the EET certificate through the CA EET API
//! (caeetapi_jwt.yml). Certificates live one year; without this somebody has to
//! download and upload a new one by hand every year.

use super::signer::Signer;
use crate::AppState;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use reqwest::{Method, StatusCode};
use rsa::Pkcs1v15Sign;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::Duration;

const PRODUCTION_URL: &str = "https://ca.caeet.gov.cz/api";
const META_KEY: &str = "eet_renewal";
const STATUS_KEY: &str = "eet_renewal";
const DAY: i64 = 86_400;

/// CA EET recommends renewing 2 to 3 weeks before the end.
const RENEW_DAYS: i64 = 21;
/// People are warned only from here on, when a week of attempts has not helped.
pub const WARN_DAYS: i64 = 14;

const RETRY: Duration = Duration::from_secs(3 * 3600);
const RETRY_OFFLINE: Duration = Duration::from_secs(15 * 60);

/// Survives a restart, so a request is never lost halfway. Tied to one certificate:
/// after a swap it no longer applies.
#[derive(Default, Serialize, Deserialize)]
struct Progress {
    cert: String,
    /// The CA accepted a harmless read signed by this certificate.
    #[serde(default)]
    checked: bool,
    /// Day (unix) of the last new request. The CA limits certificates per day.
    #[serde(default)]
    requested_day: i64,
    #[serde(default)]
    req_id: Option<String>,
}

#[derive(Debug)]
enum RenewError {
    Offline,
    Http(u16, String),
    Other(String),
}

impl std::fmt::Display for RenewError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RenewError::Offline => f.write_str("server CA EET není dostupný"),
            RenewError::Http(code, msg) => write!(f, "CA EET odpověděla {code} {msg}"),
            RenewError::Other(msg) => f.write_str(msg),
        }
    }
}

fn other(msg: impl Into<String>) -> RenewError {
    RenewError::Other(msg.into())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Created {
    req_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RequestStatus {
    state: String,
    #[serde(default)]
    poll_after_seconds: Option<u64>,
    #[serde(default)]
    rejected_reason: Option<String>,
}

#[derive(Deserialize)]
struct Download {
    pkcs12: String,
    password: String,
}

pub async fn run_renewal_loop(state: Arc<AppState>) {
    tokio::time::sleep(Duration::from_secs(120)).await;
    loop {
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let wait = match step(&state, PRODUCTION_URL, now).await {
            Ok(wait) => wait,
            Err(e) => {
                tracing::warn!("EET certificate renewal: {e}");
                crate::ops::set_status(
                    &state,
                    STATUS_KEY,
                    "warn",
                    Some(crate::ops::Code::EetCertExpiry.as_str()),
                    &format!("automatická obnova se nepodařila, zkusím to znovu ({e})"),
                );
                if matches!(e, RenewError::Offline) { RETRY_OFFLINE } else { RETRY }
            }
        };
        tokio::time::sleep(wait).await;
    }
}

/// Moves the renewal one step forward and returns when to come back.
async fn step(state: &AppState, base: &str, now: i64) -> Result<Duration, RenewError> {
    let anchors = {
        let cfg = state.read_cfg().map_err(other)?;
        super::p12val::TrustAnchors::for_config(&cfg)
    };
    step_with_anchors(state, base, now, &anchors).await
}

async fn step_with_anchors(
    state: &AppState,
    base: &str,
    now: i64,
    anchors: &super::p12val::TrustAnchors,
) -> Result<Duration, RenewError> {
    let eic = {
        let cfg = state.read_cfg().map_err(other)?;
        if cfg.is_playground() || cfg.settings_lost {
            return Ok(RETRY);
        }
        cfg.eet.eic.clone()
    };
    let Some(signer) = state.read_signer().map_err(other)?.clone() else {
        return Ok(RETRY);
    };
    let Some((_, not_after)) = validity(&signer) else {
        return Ok(RETRY);
    };
    // An expired or untrusted certificate cannot renew through production CA EET.
    if signer.cert_trust_with_anchors(now, anchors) != super::p12val::CertTrust::Production
        || !signer.matches_eic(&eic)
        || not_after <= now
    {
        return Ok(RETRY);
    }

    let cert = thumbprint(&signer);
    let mut progress = load(state).filter(|p| p.cert == cert).unwrap_or(Progress { cert, ..Default::default() });

    if not_after - now > RENEW_DAYS * DAY {
        // Proves months ahead that the CA is reachable and accepts this certificate.
        if !progress.checked {
            call(state, &signer, Method::GET, &format!("{base}/request/not-finished"), now).await?;
            progress.checked = true;
            save(state, &progress)?;
            set_ok(state, "automatická obnova je připravená");
        }
        return Ok(RETRY);
    }

    let req_id = match progress.req_id.clone() {
        Some(id) => id,
        None => {
            if progress.requested_day == now / DAY {
                return Ok(RETRY);
            }
            let created = match call(state, &signer, Method::POST, &format!("{base}/request/renew"), now).await {
                Ok(resp) => read::<Created>(resp).await,
                Err(e) => Err(e),
            };
            if matches!(created, Err(RenewError::Offline)) {
                return Err(RenewError::Offline);
            }
            progress.requested_day = now / DAY;
            // The id goes into later URLs, so accept nothing but a UUID.
            let id = created.and_then(|c| {
                uuid::Uuid::parse_str(&c.req_id).map(|u| u.to_string()).map_err(|_| other("CA EET vrátila neplatné číslo žádosti"))
            });
            progress.req_id = id.as_ref().ok().cloned();
            save(state, &progress)?;
            id?
        }
    };

    let status = match call(state, &signer, Method::GET, &format!("{base}/request/{req_id}/status"), now).await {
        Ok(resp) => read::<RequestStatus>(resp).await?,
        Err(e) => {
            if matches!(e, RenewError::Http(404, _)) {
                progress.req_id = None;
                save(state, &progress)?;
            }
            return Err(e);
        }
    };
    match status.state.as_str() {
        "INPROCESS" => {
            set_ok(state, "žádost o nový certifikát se zpracovává");
            Ok(Duration::from_secs(status.poll_after_seconds.unwrap_or(60).clamp(5, RETRY.as_secs())))
        }
        "ISSUED" | "DELIVERING" => {
            let resp = call(state, &signer, Method::POST, &format!("{base}/request/{req_id}/claim-download"), now).await?;
            let download = read::<Download>(resp).await?;
            install(state, &signer, &download, &eic, not_after, now, anchors)?;
            // Only after everything is on disk: the CA deletes its copy on confirmation.
            confirm(state, &signer, &format!("{base}/request/{req_id}/ack-download"), now).await;
            Ok(RETRY)
        }
        ended => {
            progress.req_id = None;
            save(state, &progress)?;
            Err(other(match ended {
                "REJECTED" => format!("CA EET žádost zamítla: {}", status.rejected_reason.unwrap_or_default()),
                _ => format!("žádost skončila ve stavu {ended}"),
            }))
        }
    }
}

fn install(
    state: &AppState,
    current: &Signer,
    download: &Download,
    eic: &str,
    current_not_after: i64,
    now: i64,
    anchors: &super::p12val::TrustAnchors,
) -> Result<(), RenewError> {
    let p12 = STANDARD.decode(download.pkcs12.trim()).map_err(|_| other("stažený certifikát je poškozený"))?;
    let new = Signer::from_p12(&p12, &download.password).map_err(|e| other(e.to_string()))?;
    let (not_before, not_after) = validity(&new).ok_or_else(|| other("stažený certifikát je poškozený"))?;
    if new.cert_trust_with_anchors(now, anchors) != super::p12val::CertTrust::Production
        || not_after <= current_not_after
        || not_before > now
    {
        return Err(other("stažený certifikát nemá očekávanou platnost nebo důvěryhodnou autoritu CA EET"));
    }
    let (expires, _) = crate::web::install_renewed_cert_with_anchors(
        state,
        &p12,
        &download.password,
        eic,
        now,
        &current.cert_der,
        anchors,
    )
    .map_err(|e| other(e.to_string()))?;
    let until = expires.get(..10).unwrap_or_default();
    set_ok(state, &format!("certifikát se sám obnovil, platí do {until}"));
    crate::ops::record(state, "info", "EET_CERT_RENEWED", "eet", &format!("certifikát se sám obnovil, platí do {until}"));
    Ok(())
}

/// The new certificate already works, and the CA cleans up by itself after 30 days,
/// so a failure here is not worth bothering anybody with.
async fn confirm(state: &AppState, signer: &Signer, url: &str, now: i64) {
    for _ in 0..3 {
        match call(state, signer, Method::POST, url, now).await {
            Ok(_) => return,
            Err(e) => tracing::warn!("EET certificate download not confirmed: {e}"),
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

async fn call(state: &AppState, signer: &Signer, method: Method, url: &str, now: i64) -> Result<reqwest::Response, RenewError> {
    let resp = state
        .http_client()
        .request(method, url)
        .bearer_auth(token(signer, now)?)
        .send()
        .await
        .map_err(|e| if e.is_connect() { RenewError::Offline } else { other("spojení s CA EET se přerušilo") })?;
    if resp.status().is_success() {
        return Ok(resp);
    }
    #[derive(Deserialize)]
    struct ApiError {
        message: String,
    }
    let code: StatusCode = resp.status();
    let message = resp.json::<ApiError>().await.map(|e| e.message.chars().take(200).collect()).unwrap_or_default();
    Err(RenewError::Http(code.as_u16(), message))
}

/// Parser errors can quote the body, which may hold the certificate password.
async fn read<T: serde::de::DeserializeOwned>(resp: reqwest::Response) -> Result<T, RenewError> {
    resp.json().await.map_err(|_| other("odpověď CA EET nelze přečíst"))
}

/// Short-lived JWT signed by the certificate that is being renewed.
fn token(signer: &Signer, now: i64) -> Result<String, RenewError> {
    let header = serde_json::json!({"alg": "RS256", "typ": "JWT", "x5t#S256": thumbprint(signer)});
    // The CA refuses more than 300 s. Starting a minute ago helps a PC whose clock is a bit
    // fast: a token from the future could be refused.
    let payload = serde_json::json!({"iat": now - 60, "exp": now + 180});
    let input = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(header.to_string()),
        URL_SAFE_NO_PAD.encode(payload.to_string())
    );
    let signature = signer
        .key
        .sign(Pkcs1v15Sign::new::<Sha256>(), &Sha256::digest(input.as_bytes()))
        .map_err(|e| other(format!("podpis žádosti selhal: {e}")))?;
    Ok(format!("{input}.{}", URL_SAFE_NO_PAD.encode(signature)))
}

fn thumbprint(signer: &Signer) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(&signer.cert_der))
}

/// (notBefore, notAfter) as unix timestamps.
fn validity(signer: &Signer) -> Option<(i64, i64)> {
    use x509_parser::prelude::{FromDer, X509Certificate};
    let (_, cert) = X509Certificate::from_der(&signer.cert_der).ok()?;
    Some((cert.validity().not_before.timestamp(), cert.validity().not_after.timestamp()))
}

fn load(state: &AppState) -> Option<Progress> {
    let db = state.lock_db().ok()?;
    serde_json::from_str(&crate::db::get_meta(&db, META_KEY).ok()??).ok()
}

fn save(state: &AppState, progress: &Progress) -> Result<(), RenewError> {
    let text = serde_json::to_string(progress).map_err(|e| other(e.to_string()))?;
    let db = state.lock_db().map_err(other)?;
    crate::db::set_meta(&db, META_KEY, &text).map_err(|e| other(e.to_string()))
}

fn set_ok(state: &AppState, message: &str) {
    crate::ops::set_status(state, STATUS_KEY, "ok", None, message);
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::{Path as UrlPath, State};
    use axum::http::HeaderMap;
    use axum::response::{IntoResponse, Response};
    use axum::routing::{get, post};
    use axum::Json;
    use serde_json::{json, Value};
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, RwLock};

    /// testdata/renewal-*.p12: throwaway CA-chained certificates (Root CA in
    /// `testdata/renewal-ca.pem` -> SubCA -> Leaf) in the CA's legacy 3DES format,
    /// all valid from 2026-01-01.
    ///   old: CN=CZ12345678, until 2040-01-01, password oldPass1
    ///   new: CN=CZ12345678, until 2041-01-01, password newPass1
    ///   other: CN=CZ87654321, until 2041-01-01, password newPass1
    const CA_PEM: &[u8] = include_bytes!("../../testdata/renewal-ca.pem");
    const OLD: &[u8] = include_bytes!("../../testdata/renewal-old.p12");
    const NEW: &[u8] = include_bytes!("../../testdata/renewal-new.p12");
    const OTHER: &[u8] = include_bytes!("../../testdata/renewal-other.p12");
    const UNTRUSTED: &[u8] = include_bytes!("../../testdata/legacy.p12");
    const OLD_END: i64 = 2_208_988_800;
    const REQ_ID: &str = "3f0c8f0e-9b7a-4c55-8a39-0d5f3d1f7a11";

    fn test_anchors() -> crate::eet::p12val::TrustAnchors {
        crate::eet::p12val::TrustAnchors {
            prod_roots: crate::eet::p12val::parse_pem_certs(CA_PEM),
            prod_intermediates: vec![],
            playground_roots: vec![],
            playground_intermediates: vec![],
        }
    }

    struct Ca {
        calls: Vec<String>,
        states: Vec<Value>,
        p12: Vec<u8>,
        ack_status: u16,
        renew_status: u16,
        signer: Signer,
        now: i64,
    }

    type Shared = Arc<Mutex<Ca>>;

    /// Checks the token the way the CA specification describes it.
    fn authorized(ca: &Ca, headers: &HeaderMap) {
        let bearer = headers["authorization"].to_str().unwrap().strip_prefix("Bearer ").unwrap();
        let parts: Vec<&str> = bearer.split('.').collect();
        assert_eq!(parts.len(), 3);
        let part = |i: usize| -> Value { serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[i]).unwrap()).unwrap() };
        assert_eq!(
            part(0),
            json!({"alg": "RS256", "typ": "JWT", "x5t#S256": URL_SAFE_NO_PAD.encode(Sha256::digest(&ca.signer.cert_der))})
        );
        let (iat, exp) = (part(1)["iat"].as_i64().unwrap(), part(1)["exp"].as_i64().unwrap());
        assert!(iat <= ca.now - 60 && exp >= ca.now + 60, "a clock a minute off is still fine");
        assert!(exp - iat <= 300);
        rsa::RsaPublicKey::from(&ca.signer.key)
            .verify(
                Pkcs1v15Sign::new::<Sha256>(),
                &Sha256::digest(format!("{}.{}", parts[0], parts[1]).as_bytes()),
                &URL_SAFE_NO_PAD.decode(parts[2]).unwrap(),
            )
            .expect("signed by the renewed certificate");
    }

    fn status(code: u16) -> axum::http::StatusCode {
        axum::http::StatusCode::from_u16(code).unwrap()
    }

    async fn renew(State(ca): State<Shared>, headers: HeaderMap) -> Response {
        let mut ca = ca.lock().unwrap();
        authorized(&ca, &headers);
        ca.calls.push("renew".into());
        if ca.renew_status != 201 {
            return (status(ca.renew_status), Json(json!({"code": "X", "message": "nejde to"}))).into_response();
        }
        (status(201), Json(json!({"reqId": REQ_ID}))).into_response()
    }

    async fn not_finished(State(ca): State<Shared>, headers: HeaderMap) -> Response {
        let mut ca = ca.lock().unwrap();
        authorized(&ca, &headers);
        ca.calls.push("not-finished".into());
        Json(json!({"count": 0, "data": []})).into_response()
    }

    async fn request_status(State(ca): State<Shared>, UrlPath(id): UrlPath<String>, headers: HeaderMap) -> Response {
        let mut ca = ca.lock().unwrap();
        authorized(&ca, &headers);
        assert_eq!(id, REQ_ID);
        ca.calls.push("status".into());
        let next = ca.states.remove(0);
        if next.is_null() {
            return (status(404), Json(json!({"code": "NF", "message": "nenalezeno"}))).into_response();
        }
        Json(next).into_response()
    }

    async fn claim(State(ca): State<Shared>, headers: HeaderMap) -> Response {
        let mut ca = ca.lock().unwrap();
        authorized(&ca, &headers);
        ca.calls.push("claim".into());
        Json(json!({"pkcs12": STANDARD.encode(&ca.p12), "password": "newPass1", "certificate": {}})).into_response()
    }

    async fn ack(State(ca): State<Shared>, headers: HeaderMap) -> Response {
        let mut ca = ca.lock().unwrap();
        authorized(&ca, &headers);
        ca.calls.push("ack".into());
        status(ca.ack_status).into_response()
    }

    struct Shop {
        state: Arc<AppState>,
        ca: Shared,
        base: String,
        dir: PathBuf,
    }

    impl Shop {
        async fn open(name: &str, states: Vec<Value>) -> Shop {
            let dir = std::env::temp_dir().join(format!("pos_renewal_{name}_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("certs")).unwrap();
            std::fs::write(dir.join("certs/eet_old.p12"), OLD).unwrap();
            let mut cfg: crate::config::Config = toml::from_str(include_str!("../../config.toml")).unwrap();
            cfg.server.mode = "production".into();
            cfg.paths.data_dir = dir.to_string_lossy().into_owned();
            cfg.paths.cert_dir = dir.join("certs").to_string_lossy().into_owned();
            cfg.eet.eic = "CZ12345678".into();
            cfg.eet.cert_path = dir.join("certs/eet_old.p12").to_string_lossy().into_owned();
            cfg.eet.cert_password = "oldPass1".into();
            let signer = Signer::from_p12(OLD, "oldPass1").unwrap();
            let ca = Arc::new(Mutex::new(Ca {
                calls: Vec::new(),
                states,
                p12: NEW.to_vec(),
                ack_status: 204,
                renew_status: 201,
                signer: signer.clone(),
                now: 0,
            }));
            let app = axum::Router::new()
                .route("/request/renew", post(renew))
                .route("/request/not-finished", get(not_finished))
                .route("/request/{id}/status", get(request_status))
                .route("/request/{id}/claim-download", post(claim))
                .route("/request/{id}/ack-download", post(ack))
                .with_state(ca.clone());
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            tokio::spawn(async move { axum::serve(listener, app).await });
            let state = app_state(cfg, &dir, Some(signer));
            Shop { state, ca, base, dir }
        }

        async fn step(&self, days_left: i64) -> Result<Duration, String> {
            let now = OLD_END - days_left * DAY;
            self.ca.lock().unwrap().now = now;
            step_with_anchors(&self.state, &self.base, now, &test_anchors())
                .await
                .map_err(|e| e.to_string())
        }

        fn calls(&self) -> Vec<String> {
            std::mem::take(&mut self.ca.lock().unwrap().calls)
        }

        fn active(&self) -> Vec<u8> {
            self.state.read_signer().unwrap().as_ref().unwrap().cert_der.clone()
        }

        fn is_renewed(&self) -> bool {
            self.active() == Signer::from_p12(NEW, "newPass1").unwrap().cert_der
        }
    }

    impl Drop for Shop {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn app_state(cfg: crate::config::Config, dir: &Path, signer: Option<Signer>) -> Arc<AppState> {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrate(&conn).unwrap();
        Arc::new(AppState {
            config: RwLock::new(cfg),
            db: Mutex::new(conn),
            hardware: Arc::new(crate::hardware::mock::MockHardware::new(&dir.join("logs")).unwrap()),
            scanner: crate::hardware::scanner::ScannerHub::new(),
            signer: RwLock::new(signer),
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

    #[tokio::test]
    async fn long_before_the_end_it_only_checks_once_that_the_ca_accepts_the_certificate() {
        let shop = Shop::open("early", vec![]).await;
        shop.step(300).await.unwrap();
        shop.step(299).await.unwrap();
        assert_eq!(shop.calls(), ["not-finished"]);
        assert!(!shop.is_renewed());
    }

    #[tokio::test]
    async fn renews_waits_as_told_and_installs_before_confirming() {
        let shop = Shop::open("full", vec![json!({"state": "INPROCESS", "pollAfterSeconds": 42}), json!({"state": "ISSUED"})]).await;
        assert_eq!(shop.step(20).await.unwrap(), Duration::from_secs(42));
        assert_eq!(shop.calls(), ["renew", "status"]);
        assert!(!shop.is_renewed());

        // A restart loses everything but the database: the same request continues.
        shop.step(20).await.unwrap();
        assert_eq!(shop.calls(), ["status", "claim", "ack"]);
        assert!(shop.is_renewed());

        // What the next start will load from disk.
        let cfg = shop.state.read_cfg().unwrap().clone();
        let bytes = std::fs::read(cfg.resolve_path(&cfg.eet.cert_path)).unwrap();
        assert_eq!(bytes, NEW);
        assert_eq!(cfg.eet.cert_password, "newPass1");
        assert_eq!(cfg.eet.prev_cert_password, "oldPass1");
        assert!(cfg.resolve_path(&cfg.eet.prev_cert_path).exists(), "the old one stays for rollback");
        let saved = std::fs::read_to_string(cfg.overrides_path()).unwrap();
        assert!(saved.contains("newPass1"));
    }

    #[tokio::test]
    async fn an_unconfirmed_download_still_leaves_the_new_certificate_working() {
        let shop = Shop::open("noack", vec![json!({"state": "DELIVERING"})]).await;
        shop.ca.lock().unwrap().ack_status = 500;
        shop.step(20).await.unwrap();
        assert_eq!(shop.calls(), ["renew", "status", "claim", "ack", "ack", "ack"]);
        assert!(shop.is_renewed());
    }

    #[tokio::test]
    async fn a_certificate_for_somebody_else_is_neither_installed_nor_confirmed() {
        let shop = Shop::open("other", vec![json!({"state": "ISSUED"})]).await;
        shop.ca.lock().unwrap().p12 = OTHER.to_vec();
        let before = shop.active();
        assert!(shop.step(20).await.unwrap_err().contains("CZ12345678"));
        assert_eq!(shop.calls(), ["renew", "status", "claim"]);
        assert_eq!(shop.active(), before);
    }

    #[tokio::test]
    async fn an_older_certificate_is_refused() {
        let shop = Shop::open("same", vec![json!({"state": "ISSUED"})]).await;
        shop.ca.lock().unwrap().p12 = OLD.to_vec();
        assert!(shop.step(20).await.is_err());
        assert_eq!(shop.calls(), ["renew", "status", "claim"]);
    }

    #[tokio::test]
    async fn an_untrusted_certificate_from_renewal_is_neither_installed_nor_confirmed() {
        let shop = Shop::open("untrusted", vec![json!({"state": "ISSUED"})]).await;
        shop.ca.lock().unwrap().p12 = UNTRUSTED.to_vec();
        let before = shop.active();
        assert!(shop.step(20).await.is_err());
        assert_eq!(shop.calls(), ["renew", "status", "claim"]);
        assert_eq!(shop.active(), before);
    }

    #[tokio::test]
    async fn a_failed_save_keeps_the_old_certificate_and_the_download_can_be_repeated() {
        let shop = Shop::open("nosave", vec![json!({"state": "ISSUED"}), json!({"state": "DELIVERING"})]).await;
        let overrides = shop.state.read_cfg().unwrap().overrides_path();
        std::fs::create_dir_all(&overrides).unwrap();
        let before = shop.active();
        assert!(shop.step(20).await.is_err());
        assert_eq!(shop.calls(), ["renew", "status", "claim"], "never confirmed");
        assert_eq!(shop.active(), before);

        std::fs::remove_dir_all(&overrides).unwrap();
        shop.step(20).await.unwrap();
        assert_eq!(shop.calls(), ["status", "claim", "ack"]);
        assert!(shop.is_renewed());
    }

    #[tokio::test]
    async fn after_a_rejection_or_a_lost_request_it_asks_again_the_next_day_only() {
        for (name, end) in [("rejected", json!({"state": "REJECTED", "rejectedReason": "neplatné EIČ"})), ("lost", Value::Null)] {
            let shop = Shop::open(name, vec![end, json!({"state": "ISSUED"})]).await;
            assert!(shop.step(20).await.is_err());
            shop.step(20).await.unwrap();
            assert_eq!(shop.calls(), ["renew", "status"], "{name}: no second request the same day");
            shop.step(19).await.unwrap();
            assert_eq!(shop.calls(), ["renew", "status", "claim", "ack"], "{name}");
            assert!(shop.is_renewed());
        }
    }

    #[tokio::test]
    async fn a_refused_request_waits_a_day_but_no_internet_does_not() {
        let mut shop = Shop::open("refused", vec![json!({"state": "ISSUED"})]).await;
        let good = std::mem::replace(&mut shop.base, "http://127.0.0.1:1".into());
        assert!(shop.step(20).await.is_err());
        shop.base = good;
        shop.ca.lock().unwrap().renew_status = 429;
        let err = shop.step(20).await.unwrap_err();
        assert!(err.contains("429") && err.contains("nejde to"), "{err}");
        shop.ca.lock().unwrap().renew_status = 201;
        shop.step(20).await.unwrap();
        assert_eq!(shop.calls(), ["renew"]);
        shop.step(19).await.unwrap();
        assert!(shop.is_renewed());
    }

    #[tokio::test]
    async fn stays_quiet_in_test_mode_without_a_certificate_and_after_expiry() {
        let shop = Shop::open("quiet", vec![]).await;
        shop.step(-1).await.unwrap();
        shop.state.write_cfg().unwrap().server.mode = "playground".into();
        shop.step(10).await.unwrap();
        shop.state.write_cfg().unwrap().server.mode = "production".into();
        *shop.state.write_signer().unwrap() = None;
        shop.step(10).await.unwrap();
        assert!(shop.calls().is_empty());
    }
}
