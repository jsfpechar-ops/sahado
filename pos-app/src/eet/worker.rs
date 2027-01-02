//! Background EET outbox worker: drains eet_outbox with bounded sends and
//! exponential backoff, well within the 48-hour statutory window.
//!
//! Ownership & atomicity invariants:
//! - At most one worker owns a send attempt at a time via a short-lived
//!   `claim_token` + `claim_expires_at` lease acquired inside an `IMMEDIATE`
//!   transaction (`claim_outbox_row`).
//! - Acknowledgements (POK) update `eet_outbox` and `sales` in ONE `IMMEDIATE`
//!   SQLite transaction (`commit_outbox_ack`), verifying `claim_token` and
//!   propagating write errors instead of silently ignoring them.
//! - Each queued sale retains the original registered EET identity (`eic`,
//!   `evidencni_jednotka`, `pokladni_zarizeni`) captured at sale commit time.

use crate::config::Config;
use crate::db::{format_utc_iso, get_sale_by_id, now_utc_iso};
use crate::eet::p12val::{CertTrust, TrustAnchors};
use crate::eet::signer::Signer;
use crate::{eet::xml, AppState};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::Serialize;
use std::time::Duration;
use time::OffsetDateTime;

/// UTC "YYYY-MM-DDTHH:MM:SSZ" for EET dat_odesl / dat_trzby.
/// H-11: always convert to UTC first — appending "Z" onto a local time would
/// assert a wrong instant to Finanční správa.
pub fn eet_datetime(ts_rfc3339: &str) -> String {
    use time::format_description::well_known::Rfc3339;
    match OffsetDateTime::parse(ts_rfc3339, &Rfc3339) {
        Ok(dt) => crate::db::format_utc_iso(dt),
        Err(_) => ts_rfc3339.to_string(),
    }
}

/// Unix time until which checkout must not wait for EET, because the last
/// attempt failed on the network. The background worker keeps retrying.
static CHECKOUT_SKIP_UNTIL: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
const CHECKOUT_SKIP_SECS: i64 = 60;

/// May checkout wait (max `send_timeout_ms`) for the EET answer right now?
#[cfg(test)]
pub fn checkout_may_wait_for_eet() -> bool {
    OffsetDateTime::now_utc().unix_timestamp()
        >= CHECKOUT_SKIP_UNTIL.load(std::sync::atomic::Ordering::Relaxed)
}

fn note_eet_network_result(reachable: bool) {
    let until = if reachable {
        0
    } else {
        OffsetDateTime::now_utc().unix_timestamp() + CHECKOUT_SKIP_SECS
    };
    CHECKOUT_SKIP_UNTIL.store(until, std::sync::atomic::Ordering::Relaxed);
}

/// The last receipt reached the EET server, but the server did not process it.
static SERVER_TROUBLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
pub fn server_trouble() -> bool {
    SERVER_TROUBLE.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn note_server_trouble(trouble: bool) {
    SERVER_TROUBLE.store(trouble, std::sync::atomic::Ordering::Relaxed);
}

/// Cross-process EET server-trouble flag persisted in `app_meta` so the
/// isolated `--ops-worker` process sees trouble recorded by Core's EET worker.
pub fn note_server_trouble_db(state: &AppState, trouble: bool) {
    note_server_trouble(trouble);
    if let Ok(db) = state.lock_db() {
        let _ = crate::db::set_meta(&db, "eet_server_trouble", if trouble { "1" } else { "0" });
    }
}

pub fn server_trouble_db(state: &AppState) -> bool {
    if let Ok(db) = state.lock_db() {
        if let Ok(Some(v)) = crate::db::get_meta(&db, "eet_server_trouble") {
            return v == "1";
        }
    }
    SERVER_TROUBLE.load(std::sync::atomic::Ordering::Relaxed)
}

fn backoff_seconds(attempts: i64) -> i64 {
    // Cap the exponent: 30 * 2^7 = 3840 s already exceeds the 1 h ceiling.
    // Without the cap the multiplication overflows from attempt 59 and aborts
    // the whole register (release profile uses panic=abort).
    let base = 30i64 * 2i64.pow(attempts.clamp(0, 7) as u32);
    base.min(3600)
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct OldestUnconfirmed {
    pub outbox_id: i64,
    pub receipt_no: i64,
    pub created_at: String,
    pub status: String,
    pub age_hours: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct FailedOutboxItem {
    pub outbox_id: i64,
    pub sale_id: i64,
    pub receipt_no: i64,
    pub sale_ts: String,
    pub total_hale: i64,
    pub attempts: i64,
    pub last_error: String,
    pub eet_reason: String,
    pub created_at: String,
    pub eic: Option<String>,
    pub evidencni_jednotka: Option<String>,
    pub pokladni_zarizeni: Option<String>,
}

/// Plain Czech explanation of a stored EET outbox error for the shopkeeper
/// (never exposes raw codes or English; translated 1-to-1 in `i18n-vi.js`).
pub fn operator_reason(last_error: &str) -> String {
    let raw = last_error.trim();
    if raw.eq_ignore_ascii_case("no certificate loaded") {
        return "Chybí certifikát EET. Nahrajte ho v Nastavení → Firma a EET.".into();
    }
    let code = raw
        .strip_prefix("EET chyba ")
        .and_then(|rest| rest.split([':', ' ']).next())
        .and_then(|tok| tok.parse::<i64>().ok());
    match code {
        Some(4) => "Úřad nepřijal certifikát EET. V Nastavení → Firma a EET nahrajte platný ostrý certifikát a pak účtenku odešlete znovu.".into(),
        Some(6) => "Špatně zadané EIČ. Opravte ho v Nastavení → Firma a EET a pak účtenku odešlete znovu.".into(),
        Some(3) => "Údaje pro EET nesedí (EIČ, číslo provozovny nebo pokladny). Zkontrolujte je v Nastavení → Firma a EET a pak účtenku odešlete znovu.".into(),
        Some(8) => "Úřad účtenku nezpracoval. Zkuste ji odeslat znovu, a když to nepůjde, zavolejte technika.".into(),
        _ => "Úřad účtenku odmítl. Zkontrolujte certifikát a údaje v Nastavení → Firma a EET, případně zavolejte technika.".into(),
    }
}

/// Find the oldest unconfirmed receipt (`pending` / `retry` / `waiting_for_cert`).
pub fn oldest_unconfirmed_receipt(conn: &Connection) -> Option<OldestUnconfirmed> {
    let row = conn
        .query_row(
            OLDEST_UNCONFIRMED_SQL,
            [],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            },
        )
        .ok()?;
    let now = OffsetDateTime::now_utc();
    let age_hours = time::OffsetDateTime::parse(
        &row.2,
        &time::format_description::well_known::Rfc3339,
    )
    .ok()
    .map(|dt| (now - dt).whole_hours().max(0))
    .unwrap_or(0);
    Some(OldestUnconfirmed {
        outbox_id: row.0,
        receipt_no: row.1,
        created_at: row.2,
        status: row.3,
        age_hours,
    })
}

/// List permanently rejected (`failed`) outbox rows so support can inspect and
/// either re-queue (`retry`) or record a manual resolution (`resolve`).
pub fn list_failed_outbox(conn: &Connection) -> Result<Vec<FailedOutboxItem>, String> {
    let mut stmt = conn
        .prepare(
            r#"SELECT o.id, o.sale_id, s.receipt_no, s.ts, s.total_hale, o.attempts,
                      COALESCE(o.last_error, ''), o.created_at,
                      o.eic, o.evidencni_jednotka, o.pokladni_zarizeni
               FROM eet_outbox o
               JOIN sales s ON s.id = o.sale_id
               WHERE o.status = 'failed'
               ORDER BY o.created_at ASC, o.id ASC"#,
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            let last_error: String = r.get(6)?;
            let eet_reason = operator_reason(&last_error);
            Ok(FailedOutboxItem {
                outbox_id: r.get(0)?,
                sale_id: r.get(1)?,
                receipt_no: r.get(2)?,
                sale_ts: r.get(3)?,
                total_hale: r.get(4)?,
                attempts: r.get(5)?,
                last_error,
                eet_reason,
                created_at: r.get(7)?,
                eic: r.get(8)?,
                evidencni_jednotka: r.get(9)?,
                pokladni_zarizeni: r.get(10)?,
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
}

/// Re-queue a `failed` outbox row for another send attempt (keeps `attempts` so
/// EET still receives `prvni_zaslani=false` and a fresh `uuid_zpravy`).
#[cfg(test)]
pub fn retry_failed_outbox_row(conn: &mut Connection, outbox_id: i64) -> Result<(), String> {
    retry_failed_outbox_row_with_identity(conn, outbox_id, None).map(|_| ())
}

/// Re-queue a `failed` outbox row, optionally replacing its stored EET identity
/// `(eic, evidencni_jednotka, pokladni_zarizeni)` with corrected values from
/// current settings. Returns a short audit description when the stored identity
/// was changed.
pub fn retry_failed_outbox_row_with_identity(
    conn: &mut Connection,
    outbox_id: i64,
    new_identity: Option<(&str, &str, &str)>,
) -> Result<Option<String>, String> {
    let prev: Option<(Option<String>, Option<String>, Option<String>)> = conn
        .query_row(
            "SELECT eic, evidencni_jednotka, pokladni_zarizeni FROM eet_outbox WHERE id = ?1 AND status = 'failed'",
            params![outbox_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((old_eic, old_ej, old_pz)) = prev else {
        return Err("Položka nebyla nalezena ve stavu 'failed'.".into());
    };
    let now = now_utc_iso();
    let audit = if let Some((new_eic, new_ej, new_pz)) = new_identity {
        conn.execute(
            r#"UPDATE eet_outbox
                  SET status = 'pending',
                      next_retry_at = ?1,
                      last_error = '',
                      claim_token = NULL,
                      claim_expires_at = NULL,
                      eic = ?2,
                      evidencni_jednotka = ?3,
                      pokladni_zarizeni = ?4
                WHERE id = ?5 AND status = 'failed'"#,
            params![now, new_eic, new_ej, new_pz, outbox_id],
        )
        .map_err(|e| e.to_string())?;
        Some(format!(
            "identita upravena: ({}/{}/{}) -> ({new_eic}/{new_ej}/{new_pz})",
            old_eic.as_deref().unwrap_or(""),
            old_ej.as_deref().unwrap_or(""),
            old_pz.as_deref().unwrap_or(""),
        ))
    } else {
        conn.execute(
            r#"UPDATE eet_outbox
                  SET status = 'pending',
                      next_retry_at = ?1,
                      last_error = '',
                      claim_token = NULL,
                      claim_expires_at = NULL
                WHERE id = ?2 AND status = 'failed'"#,
            params![now, outbox_id],
        )
        .map_err(|e| e.to_string())?;
        None
    };
    Ok(audit)
}

/// Mark a permanently rejected (`failed`) outbox row as resolved by support with
/// a mandatory audit note (e.g. manual registration reference).
pub fn resolve_failed_outbox_row(
    conn: &mut Connection,
    outbox_id: i64,
    note: &str,
) -> Result<(), String> {
    let trimmed = note.trim();
    if trimmed.is_empty() {
        return Err("Zadejte krátkou poznámku k vyřešení odmítnuté účtenky.".into());
    }
    let now = now_utc_iso();
    let changed = conn
        .execute(
            r#"UPDATE eet_outbox
                  SET status = 'resolved',
                      resolved_at = ?1,
                      resolution_note = ?2,
                      claim_token = NULL,
                      claim_expires_at = NULL
                WHERE id = ?3 AND status = 'failed'"#,
            params![now, trimmed, outbox_id],
        )
        .map_err(|e| e.to_string())?;
    if changed == 0 {
        return Err("Položka nebyla nalezena ve stavu 'failed'.".into());
    }
    Ok(())
}

/// Refresh ops_status counts for the EET outbox (pending / retry / waiting /
/// failed / oldest unconfirmed). Single shared implementation for the outbox
/// worker and the ops loop (N-8).
pub fn refresh_outbox_ops_status(state: &AppState) {
    let (pending, retry, waiting, failed, oldest) = {
        let Ok(db) = state.lock_db() else {
            return;
        };
        let q = |sql: &str| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap_or(0);
        (
            q("SELECT COUNT(*) FROM eet_outbox WHERE status='pending'"),
            q("SELECT COUNT(*) FROM eet_outbox WHERE status='retry'"),
            q("SELECT COUNT(*) FROM eet_outbox WHERE status='waiting_for_cert'"),
            q("SELECT COUNT(*) FROM eet_outbox WHERE status='failed'"),
            oldest_unconfirmed_receipt(&db),
        )
    };
    crate::ops::set_status(
        state,
        "eet_pending",
        "ok",
        None,
        &format!("{pending} čeká na odeslání"),
    );
    crate::ops::set_status(
        state,
        "eet_retry",
        if retry > 0 { "warn" } else { "ok" },
        if retry > 0 {
            Some(crate::ops::Code::EetSendFail.as_str())
        } else {
            None
        },
        &format!("{retry} čeká na opakování"),
    );
    crate::ops::set_status(
        state,
        "eet_waiting",
        if waiting > 0 { "warn" } else { "ok" },
        if waiting > 0 {
            Some(crate::ops::Code::EetCertMissing.as_str())
        } else {
            None
        },
        &format!("{waiting} čeká na certifikát"),
    );
    crate::ops::set_status(
        state,
        "eet_failed",
        if failed > 0 { "error" } else { "ok" },
        if failed > 0 {
            Some(crate::ops::Code::EetSendFail.as_str())
        } else {
            None
        },
        &format!("{failed} trvale odmítnuto EET"),
    );
    match oldest {
        None => {
            crate::ops::set_status(
                state,
                "eet_oldest_unconfirmed",
                "ok",
                None,
                "všechny účtenky potvrzeny",
            );
        }
        Some(o) => {
            let level = if o.age_hours >= 42 { "error" } else { "warn" };
            crate::ops::set_status(
                state,
                "eet_oldest_unconfirmed",
                level,
                Some(crate::ops::Code::EetSendFail.as_str()),
                &format!(
                    "účtenka č. {} čeká {} h (od {})",
                    o.receipt_no, o.age_hours, o.created_at
                ),
            );
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimedOutbox {
    pub outbox_id: i64,
    pub claim_token: String,
    pub active_uuid: String,
    pub sale_id: i64,
    pub prev_attempts: i64,
    pub prvni_zaslani: bool,
    pub eic: Option<String>,
    pub evidencni_jednotka: Option<String>,
    pub pokladni_zarizeni: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaimOutcome {
    Claimed(ClaimedOutbox),
    AlreadySent(String),
    AlreadyClaimed,
    Terminal(String),
    Missing,
}

/// Atomically claim exclusive send ownership for one outbox row inside an
/// `IMMEDIATE` transaction. If another worker holds an unexpired lease,
/// returns `ClaimOutcome::AlreadyClaimed` without mutating attempts or UUID.
pub fn claim_outbox_row(
    conn: &mut Connection,
    outbox_id: i64,
    now_utc: OffsetDateTime,
    lease_secs: i64,
) -> Result<ClaimOutcome, String> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let row = tx.query_row(
        r#"SELECT message_uuid, sale_id, attempts, status, pok_code,
                  claim_token, claim_expires_at,
                  eic, evidencni_jednotka, pokladni_zarizeni
           FROM eet_outbox WHERE id = ?1"#,
        params![outbox_id],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, Option<String>>(8)?,
                r.get::<_, Option<String>>(9)?,
            ))
        },
    );
    let (
        message_uuid,
        sale_id,
        attempts,
        status,
        pok_code,
        existing_token,
        existing_exp,
        eic,
        evidencni_jednotka,
        pokladni_zarizeni,
    ) = match row {
        Ok(v) => v,
        Err(rusqlite::Error::QueryReturnedNoRows) => return Ok(ClaimOutcome::Missing),
        Err(e) => return Err(e.to_string()),
    };

    if status == "sent" {
        return Ok(ClaimOutcome::AlreadySent(pok_code.unwrap_or_default()));
    }
    if status == "failed" || status == "resolved" {
        return Ok(ClaimOutcome::Terminal(status));
    }

    let now_iso = format_utc_iso(now_utc);
    if existing_token.is_some() {
        if let Some(ref exp) = existing_exp {
            if exp.as_str() > now_iso.as_str() {
                return Ok(ClaimOutcome::AlreadyClaimed);
            }
        }
    }

    // C-8b: retries require prvni_zaslani=false + a FRESH uuid_zpravy.
    let prvni_zaslani = attempts == 0;
    let active_uuid = if prvni_zaslani {
        message_uuid
    } else {
        uuid::Uuid::new_v4().to_string()
    };
    let claim_token = uuid::Uuid::new_v4().to_string();
    let claim_expires_at = format_utc_iso(now_utc + time::Duration::seconds(lease_secs.max(30)));
    let next_retry_at =
        format_utc_iso(now_utc + time::Duration::seconds(backoff_seconds(attempts + 1)));

    let updated = tx
        .execute(
            r#"UPDATE eet_outbox
                  SET attempts = attempts + 1,
                      message_uuid = ?1,
                      next_retry_at = ?2,
                      status = 'retry',
                      claim_token = ?3,
                      claim_expires_at = ?4
                WHERE id = ?5
                  AND status IN ('pending','retry','waiting_for_cert')
                  AND (claim_token IS NULL OR claim_expires_at IS NULL OR claim_expires_at <= ?6)"#,
            params![
                active_uuid,
                next_retry_at,
                claim_token,
                claim_expires_at,
                outbox_id,
                now_iso
            ],
        )
        .map_err(|e| e.to_string())?;
    if updated == 0 {
        return Ok(ClaimOutcome::AlreadyClaimed);
    }
    tx.commit().map_err(|e| e.to_string())?;

    Ok(ClaimOutcome::Claimed(ClaimedOutbox {
        outbox_id,
        claim_token,
        active_uuid,
        sale_id,
        prev_attempts: attempts,
        prvni_zaslani,
        eic,
        evidencni_jednotka,
        pokladni_zarizeni,
    }))
}

/// Persist the EET acknowledgement (POK) to BOTH `eet_outbox` and `sales` in a
/// single `IMMEDIATE` transaction, verifying the caller still holds `claim_token`.
pub fn commit_outbox_ack(
    conn: &mut Connection,
    outbox_id: i64,
    sale_id: i64,
    claim_token: &str,
    pok: &str,
    sent_at: &str,
) -> Result<(), String> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let updated_outbox = tx
        .execute(
            r#"UPDATE eet_outbox
                  SET status = 'sent',
                      sent_at = ?1,
                      last_error = '',
                      pok_code = ?2,
                      claim_token = NULL,
                      claim_expires_at = NULL
                WHERE id = ?3 AND claim_token = ?4"#,
            params![sent_at, pok, outbox_id, claim_token],
        )
        .map_err(|e| e.to_string())?;
    if updated_outbox == 0 {
        return Err("claim_token mismatch while committing EET acknowledgement".into());
    }
    let updated_sale = tx
        .execute(
            "UPDATE sales SET pok_code = ?1 WHERE id = ?2",
            params![pok, sale_id],
        )
        .map_err(|e| e.to_string())?;
    if updated_sale == 0 {
        return Err(format!(
            "sale #{sale_id} missing while committing EET acknowledgement"
        ));
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(())
}

/// Record a transient send error and release our exclusive claim lease.
pub fn release_outbox_retry(
    conn: &mut Connection,
    outbox_id: i64,
    claim_token: &str,
    error: &str,
) -> Result<(), String> {
    conn.execute(
        r#"UPDATE eet_outbox
              SET last_error = ?1,
                  claim_token = NULL,
                  claim_expires_at = NULL
            WHERE id = ?2
              AND claim_token = ?3
              AND status NOT IN ('sent','failed','resolved')"#,
        params![error, outbox_id, claim_token],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Mark a row permanently `failed` after a non-transient EET rejection and
/// release our exclusive claim lease.
pub fn mark_outbox_failed(
    conn: &mut Connection,
    outbox_id: i64,
    claim_token: &str,
    error: &str,
) -> Result<(), String> {
    conn.execute(
        r#"UPDATE eet_outbox
              SET status = 'failed',
                  last_error = ?1,
                  claim_token = NULL,
                  claim_expires_at = NULL
            WHERE id = ?2 AND claim_token = ?3"#,
        params![error, outbox_id, claim_token],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// The tax office's public practice certificate (valid until May 2027). It is built into the
/// program because an update replaces only `pos.exe`.
const PRACTICE_P12: &[u8] = include_bytes!("../../certs/CA_EET-Playground-CZ00000019.p12");
const PRACTICE_PASSWORD: &str = "aaaa1111";

/// The test server refuses a receipt signed with a live certificate (error 4). A register put
/// back into test mode therefore signs with the practice certificate. The shop's own certificate
/// stays loaded and saved, and is used again in production.
pub fn practice_signer(cfg: &Config, signer: &Signer, now_unix: i64) -> Option<Signer> {
    practice_signer_with_anchors(cfg, signer, now_unix, &TrustAnchors::for_config(cfg))
}

fn practice_signer_with_anchors(
    cfg: &Config,
    signer: &Signer,
    now_unix: i64,
    anchors: &TrustAnchors,
) -> Option<Signer> {
    if !cfg.is_playground() || signer.cert_trust_with_anchors(now_unix, anchors) != CertTrust::Production {
        return None;
    }
    Signer::from_p12(PRACTICE_P12, PRACTICE_PASSWORD)
        .ok()
        .filter(|practice| practice.is_valid_at(now_unix))
}

/// Send one outbox row and own its ENTIRE status state machine.
/// Returns the POK code on success.
pub async fn send_outbox_row(
    state: &AppState,
    outbox_id: i64,
) -> Result<String, crate::eet::EetError> {
    // 1. No signer -> waiting_for_cert (do NOT increment attempts, C-8c).
    let signer = state
        .read_signer()
        .map_err(crate::eet::EetError::Http)?
        .clone();
    let Some(signer) = signer else {
        {
            if let Ok(db) = state.lock_db() {
                let next = format_utc_iso(OffsetDateTime::now_utc() + time::Duration::seconds(60));
                let _ = db.execute(
                    r#"UPDATE eet_outbox
                          SET status='waiting_for_cert', next_retry_at=?1, last_error='no certificate loaded'
                        WHERE id=?2
                          AND status NOT IN ('sent','failed','resolved')
                          AND (claim_token IS NULL OR claim_expires_at <= ?3)"#,
                    params![next, outbox_id, now_utc_iso()],
                );
            }
        }
        crate::ops::set_status(
            state,
            "eet_signer",
            "error",
            Some(crate::ops::Code::EetCertMissing.as_str()),
            "nebyl načten žádný platný EET certifikát (waiting_for_cert)",
        );
        crate::ops::record(
            state,
            "error",
            crate::ops::Code::EetCertMissing.as_str(),
            "eet",
            &format!("outbox #{outbox_id}: no valid signer loaded -> waiting_for_cert"),
        );
        return Err(crate::eet::EetError::NoSigner);
    };

    // 2. Acquire exclusive ownership BEFORE network I/O (single attempts increment).
    let timeout_ms = state
        .read_cfg()
        .map_err(crate::eet::EetError::Http)?
        .eet
        .send_timeout_ms;
    let lease_secs = ((timeout_ms / 1000) as i64 * 2).max(90);
    let claimed = {
        let mut db = state.lock_db().map_err(crate::eet::EetError::Http)?;
        match claim_outbox_row(&mut db, outbox_id, OffsetDateTime::now_utc(), lease_secs) {
            Ok(ClaimOutcome::Claimed(c)) => c,
            Ok(ClaimOutcome::AlreadySent(pok)) => return Ok(pok),
            Ok(ClaimOutcome::AlreadyClaimed) => {
                return Err(crate::eet::EetError::Http(
                    "outbox row already owned by another worker".into(),
                ))
            }
            Ok(ClaimOutcome::Terminal(st)) => {
                return Err(crate::eet::EetError::Server(
                    0,
                    format!("terminal outbox status: {st}"),
                ))
            }
            Ok(ClaimOutcome::Missing) => {
                return Err(crate::eet::EetError::Http("outbox row missing".into()))
            }
            Err(e) => return Err(crate::eet::EetError::Http(e)),
        }
    };

    let sale = {
        let mut db = state.lock_db().map_err(crate::eet::EetError::Http)?;
        match get_sale_by_id(&db, claimed.sale_id) {
            Ok(Some(s)) => s,
            Ok(None) => {
                let _ = release_outbox_retry(&mut db, outbox_id, &claimed.claim_token, "sale missing");
                return Err(crate::eet::EetError::Http("sale missing".into()));
            }
            Err(e) => {
                let msg = e.to_string();
                let _ = release_outbox_retry(&mut db, outbox_id, &claimed.claim_token, &msg);
                return Err(crate::eet::EetError::Http(msg));
            }
        }
    };

    // 3. Build the v4 message using the original registered EET identity stored
    //    with the queued sale (falling back to live config only for pre-v7 rows).
    let (endpoint, data, signer) = {
        let cfg = state.read_cfg().map_err(crate::eet::EetError::Http)?;
        let practice = practice_signer(&cfg, &signer, OffsetDateTime::now_utc().unix_timestamp());
        // The EIČ in the message has to be the one of the certificate that signs it.
        let eic_popl = practice
            .as_ref()
            .and_then(Signer::subject_cn)
            .or_else(|| claimed.eic.clone().filter(|v| !v.trim().is_empty()))
            .unwrap_or_else(|| cfg.eet.eic.clone());
        let id_jednotky = claimed
            .evidencni_jednotka
            .clone()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| cfg.eet.evidencni_jednotka.clone());
        let id_pokl = claimed
            .pokladni_zarizeni
            .clone()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| cfg.eet.pokladni_zarizeni.clone());
        let data = xml::ReceiptData {
            uuid_zpravy: claimed.active_uuid.clone(),
            prvni_zaslani: claimed.prvni_zaslani,
            dat_odesl: now_utc_iso(),
            dat_trzby: eet_datetime(&sale.ts),
            eic_popl,
            id_jednotky,
            id_pokl,
            porad_cis: sale.receipt_no.to_string(),
            celk_trzba_hale: sale.received_hale(),
        };
        (cfg.eet_endpoint().to_string(), data, practice.unwrap_or(signer))
    };

    let body_id_hex = uuid::Uuid::new_v4().simple().to_string().to_uppercase();
    let rand_hex = uuid::Uuid::new_v4().simple().to_string().to_uppercase();
    let envelope = match signer.sign_envelope(&data, &body_id_hex, &rand_hex) {
        Ok(env) => env,
        Err(e) => {
            let msg = e.to_string();
            if let Ok(mut db) = state.lock_db() {
                let _ = release_outbox_retry(&mut db, outbox_id, &claimed.claim_token, &msg);
            }
            crate::ops::record(
                state,
                "error",
                crate::ops::Code::EetSendFail.as_str(),
                "eet",
                &format!("outbox #{outbox_id}: {msg}"),
            );
            return Err(e);
        }
    };

    // 4. Bounded SOAP send (per-request timeout keeps checkout fast; the
    //    client-wide 30 s timeout is only a safety net).
    let client = state.http_client();
    let text = match client
        .post(endpoint)
        .header("Content-Type", "text/xml; charset=utf-8")
        .header("SOAPAction", xml::SOAP_ACTION)
        .timeout(Duration::from_millis(timeout_ms))
        .body(envelope)
        .send()
        .await
    {
        Ok(resp) => match resp.text().await {
            Ok(t) => {
                note_eet_network_result(true);
                t
            }
            Err(e) => {
                note_eet_network_result(false);
                note_server_trouble_db(state, true);
                let msg = e.to_string();
                if let Ok(mut db) = state.lock_db() {
                    let _ = release_outbox_retry(&mut db, outbox_id, &claimed.claim_token, &msg);
                }
                crate::ops::record(
                    state,
                    "error",
                    crate::ops::Code::EetSendFail.as_str(),
                    "eet",
                    &format!("outbox #{outbox_id}: {msg}"),
                );
                return Err(crate::eet::EetError::Http(msg));
            }
        },
        Err(e) => {
            note_eet_network_result(false);
            note_server_trouble_db(state, !e.is_connect());
            let msg = e.to_string();
            if let Ok(mut db) = state.lock_db() {
                let _ = release_outbox_retry(&mut db, outbox_id, &claimed.claim_token, &msg);
            }
            crate::ops::record(
                state,
                "error",
                crate::ops::Code::EetSendFail.as_str(),
                "eet",
                &format!("outbox #{outbox_id}: {msg}"),
            );
            return Err(crate::eet::EetError::Http(msg));
        }
    };

    if let Some(pok) = xml::extract_pok(&text) {
        note_server_trouble_db(state, false);
        let ack_res = match state.lock_db() {
            Ok(mut db) => commit_outbox_ack(
                &mut db,
                outbox_id,
                claimed.sale_id,
                &claimed.claim_token,
                &pok,
                &now_utc_iso(),
            ),
            Err(e) => Err(e),
        };
        if let Err(e) = ack_res {
            crate::ops::record(
                state,
                "error",
                crate::ops::Code::EetSendFail.as_str(),
                "eet",
                &format!("outbox #{outbox_id}: nepodařilo se uložit POK do SQLite: {e}"),
            );
            return Err(crate::eet::EetError::Http(format!(
                "failed to persist EET acknowledgement: {e}"
            )));
        }
        let warnings = xml::extract_warnings(&text);
        if !warnings.is_empty() {
            let joined = warnings
                .iter()
                .map(|w| format!("varování {w}"))
                .collect::<Vec<_>>()
                .join(", ");
            let msg = format!("účtenka č. {}: {joined}", sale.receipt_no);
            tracing::warn!("EET warning for receipt {}: {joined}", sale.receipt_no);
            crate::ops::set_status(
                state,
                "eet_warning",
                "error",
                Some(crate::ops::Code::EetWarning.as_str()),
                &msg,
            );
            crate::ops::record(
                state,
                "error",
                crate::ops::Code::EetWarning.as_str(),
                "eet",
                &format!("varování GFŘ u účtenky č. {}: {joined}", sale.receipt_no),
            );
            let dedup_key = format!("eet_warning:{}:{joined}", crate::db::prague_today_ymd());
            let body = format!(
                "Finanční správa vrátila varování u účtenky č. {}.\n\n\
                 Varování: {joined}\n\
                 Odeslané EIČ: {}\n\n\
                 Zkontrolujte v /admin -> EET, zda EIČ přesně odpovídá nahranému certifikátu a údajům provozovny.",
                sale.receipt_no, data.eic_popl
            );
            crate::mailer::send_owner_alert_once(
                state,
                &dedup_key,
                "POZOR: Varování EET od Finanční správy",
                &body,
            )
            .await;
        } else {
            crate::ops::set_status(state, "eet_warning", "ok", None, "bez varování GFŘ");
        }
        return Ok(pok);
    }

    if let Some((kod, msg)) = xml::extract_error(&text) {
        note_server_trouble_db(state, kod < 0);
        // `prev_attempts` is the PRE-increment count: ambiguous code 8 gets up to
        // 3 total tries per EET 2.0 spec; negative codes are transient.
        // Permanent GFŘ rejections (2, 3, 4, 6, 7, …) move to 'failed' (H-11).
        let is_transient = kod < 0 || (kod == 8 && claimed.prev_attempts < 3);
        let err_text = format!("EET chyba {kod}: {msg}");
        if is_transient {
            if let Ok(mut db) = state.lock_db() {
                let _ = release_outbox_retry(&mut db, outbox_id, &claimed.claim_token, &err_text);
            }
            crate::ops::record(
                state,
                "error",
                crate::ops::Code::EetSendFail.as_str(),
                "eet",
                &format!("outbox #{outbox_id}: {err_text} (bude opakováno)"),
            );
        } else {
            let fail_res = match state.lock_db() {
                Ok(mut db) => mark_outbox_failed(&mut db, outbox_id, &claimed.claim_token, &err_text),
                Err(e) => Err(e),
            };
            if let Err(e) = fail_res {
                tracing::error!("outbox #{outbox_id}: failed to persist failed status: {e}");
            }
            crate::ops::record(
                state,
                "error",
                crate::ops::Code::EetSendFail.as_str(),
                "eet",
                &format!("outbox #{outbox_id}: {err_text} (trvalé odmítnutí)"),
            );
            refresh_outbox_ops_status(state);
        }
        return Err(crate::eet::EetError::Server(kod, msg));
    }

    note_server_trouble_db(state, true);
    if let Ok(mut db) = state.lock_db() {
        let _ = release_outbox_retry(
            &mut db,
            outbox_id,
            &claimed.claim_token,
            "unparseable EET response",
        );
    }
    crate::ops::record(
        state,
        "error",
        crate::ops::Code::EetSendFail.as_str(),
        "eet",
        &format!("outbox #{outbox_id}: unparseable EET response"),
    );
    Err(crate::eet::EetError::Http("unparseable EET response".into()))
}

/// Outbox rows taken per batch. Each batch is one short lock and one allocation of at
/// most this many ids, however large the backlog is.
pub const DUE_BATCH: i64 = 64;

/// Due rows, earliest retry first. `INDEXED BY` is needed: without statistics the planner
/// prefers `idx_outbox_status` and sorts the whole backlog into a temp table.
const DUE_OUTBOX_SQL: &str = r#"SELECT id FROM eet_outbox INDEXED BY idx_eet_outbox_actionable_due
    WHERE status IN ('pending','retry','waiting_for_cert')
      AND next_retry_at <= ?1
      AND (claim_token IS NULL OR claim_expires_at IS NULL OR claim_expires_at <= ?1)
    ORDER BY next_retry_at ASC, id ASC
    LIMIT ?2"#;

/// Oldest unconfirmed receipt. Pinned to its partial index for the same reason as `DUE_OUTBOX_SQL`.
const OLDEST_UNCONFIRMED_SQL: &str = r#"SELECT o.id,
        (SELECT s.receipt_no FROM sales s WHERE s.id = o.sale_id),
        o.created_at, o.status
    FROM eet_outbox o INDEXED BY idx_eet_outbox_unconfirmed_oldest
    WHERE o.status IN ('pending','retry','waiting_for_cert')
      AND EXISTS (SELECT 1 FROM sales s WHERE s.id = o.sale_id)
    ORDER BY o.created_at ASC, o.id ASC
    LIMIT 1"#;

pub fn due_outbox_ids_in(conn: &Connection, now: &str, limit: i64) -> rusqlite::Result<Vec<i64>> {
    let mut stmt = conn.prepare_cached(DUE_OUTBOX_SQL)?;
    let rows = stmt.query_map(params![now, limit], |r| r.get::<_, i64>(0))?;
    rows.collect()
}

fn due_outbox_ids(state: &AppState, limit: i64) -> Vec<i64> {
    let Ok(db) = state.lock_db() else {
        return Vec::new();
    };
    due_outbox_ids_in(&db, &now_utc_iso(), limit).unwrap_or_default()
}

/// Maximum batches drained in one pass before yielding to refresh ops status.
const MAX_BATCHES_PER_PASS: usize = 32;

/// Sends due rows in batches of `DUE_BATCH` until a batch comes back short,
/// nothing in a batch could be delivered (e.g. EET outage), or the pass cap is
/// reached (the outer loop refreshes status and resumes on the next tick).
async fn drain_due_outbox(state: &AppState) {
    let mut seen = std::collections::HashSet::new();
    let mut sent = 0usize;
    let mut batches = 0usize;
    while batches < MAX_BATCHES_PER_PASS {
        let due = due_outbox_ids(state, DUE_BATCH);
        let full = due.len() as i64 == DUE_BATCH;
        let fresh: Vec<i64> = due.into_iter().filter(|id| seen.insert(*id)).collect();
        if fresh.is_empty() {
            break;
        }
        batches += 1;
        let mut batch_sent = 0usize;
        for id in fresh {
            match send_outbox_row(state, id).await {
                Ok(pok) => {
                    sent += 1;
                    batch_sent += 1;
                    tracing::info!("EET sent: outbox #{id} pok={pok}");
                }
                Err(e) => tracing::warn!("EET outbox #{id} failed: {e}"),
            }
        }
        if !full || batch_sent == 0 {
            break;
        }
    }
    if batches > 0 {
        tracing::info!("EET outbox drain: {sent} sent in {batches} batch(es) of up to {DUE_BATCH}");
    }
}

/// Background loop: drain due outbox rows immediately when woken by checkout
/// (`eet_notify`) and on a fallback poll every 5 s (30 s under POS_LOWSPEC=1).
/// Status after `send_outbox_row` returns is NEVER overwritten here (C-8c).
pub async fn run_outbox_worker(state: std::sync::Arc<AppState>) {
    let poll_secs = if crate::ops::lowspec() { 30 } else { 5 };
    loop {
        refresh_outbox_ops_status(&state);
        drain_due_outbox(&state).await;
        refresh_outbox_ops_status(&state);
        tokio::select! {
            _ = state.eet_notify.notified() => {}
            _ = tokio::time::sleep(Duration::from_secs(poll_secs)) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::VatRates;
    use crate::db::{
        self, commit_sale_idempotent_with_identity, EetIdentity, SaleInput, SaleItemInput,
    };

    #[test]
    fn checkout_stops_waiting_after_network_failure_and_resumes_after_success() {
        note_eet_network_result(false);
        assert!(!checkout_may_wait_for_eet());
        note_eet_network_result(true);
        assert!(checkout_may_wait_for_eet());
    }

    #[test]
    fn only_test_mode_with_a_live_certificate_signs_with_the_practice_one() {
        let anchors = TrustAnchors {
            prod_roots: crate::eet::p12val::parse_pem_certs(include_bytes!("../../testdata/renewal-ca.pem")),
            prod_intermediates: vec![],
            playground_roots: TrustAnchors::official().playground_roots,
            playground_intermediates: TrustAnchors::official().playground_intermediates,
        };
        let live = Signer::from_p12(include_bytes!("../../testdata/renewal-old.p12"), "oldPass1").unwrap();
        let practice = Signer::from_p12(PRACTICE_P12, PRACTICE_PASSWORD).unwrap();
        let mut cfg: Config = toml::from_str(include_str!("../../config.toml")).unwrap();
        let now = 1_798_761_600; // 2027-01-01

        cfg.server.mode = "playground".into();
        let chosen = practice_signer_with_anchors(&cfg, &live, now, &anchors).unwrap();
        assert_eq!(chosen.subject_cn().as_deref(), Some("CZ00000019"));
        assert!(chosen.is_playground_cert());
        // A practice certificate the shop loaded itself is used as it is.
        assert!(practice_signer_with_anchors(&cfg, &practice, now, &anchors).is_none());

        cfg.server.mode = "production".into();
        assert!(practice_signer_with_anchors(&cfg, &live, now, &anchors).is_none());
    }

    #[test]
    fn backoff_never_overflows_for_any_attempt_count() {
        assert_eq!(backoff_seconds(0), 30);
        assert_eq!(backoff_seconds(1), 60);
        assert_eq!(backoff_seconds(6), 1920);
        for attempts in [7, 58, 59, 60, 61, 62, 63, 64, 1_000, i64::MAX] {
            assert_eq!(backoff_seconds(attempts), 3600, "attempts={attempts}");
            // The exact computation claim_outbox_row does must stay in range.
            let _ = OffsetDateTime::now_utc() + time::Duration::seconds(backoff_seconds(attempts));
        }
        assert_eq!(backoff_seconds(-5), 30);
    }

    fn test_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        db::migrate(&conn).unwrap();
        conn
    }

    fn seed_sale_with_id(conn: &mut Connection, eic: &str, unit: &str, device: &str) -> (i64, i64) {
        let rates = VatRates::default();
        let identity = EetIdentity {
            eic: eic.into(),
            evidencni_jednotka: unit.into(),
            pokladni_zarizeni: device.into(),
        };
        let (sale, _) = commit_sale_idempotent_with_identity(
            conn,
            &SaleInput {
                items: vec![SaleItemInput {
                    position: 1,
                    label: "Položka".into(),
                    vat_rate: rates.basic,
                    qty: 1,
                    line_hale: 10_000,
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
            Some(&identity),
        )
        .unwrap();
        let outbox_id: i64 = conn
            .query_row(
                "SELECT id FROM eet_outbox WHERE sale_id = ?1",
                params![sale.id],
                |r| r.get(0),
            )
            .unwrap();
        (sale.id, outbox_id)
    }

    #[test]
    fn eet_datetime_converts_to_utc() {
        // H-11: +02:00 local must become the correct UTC instant, not "…14:30:00Z".
        assert_eq!(
            eet_datetime("2026-07-15T14:30:00+02:00"),
            "2026-07-15T12:30:00Z"
        );
        assert_eq!(eet_datetime("2026-01-15T10:00:00Z"), "2026-01-15T10:00:00Z");
        assert_eq!(
            eet_datetime("2026-01-15T10:00:00+01:00"),
            "2026-01-15T09:00:00Z"
        );
        // unparseable input passes through unchanged (never panics)
        assert_eq!(eet_datetime("garbage"), "garbage");
    }

    #[test]
    fn claim_outbox_enforces_exclusive_ownership_and_recovers_after_lease_expiry() {
        let mut conn = test_db();
        let (_sale_id, outbox_id) = seed_sale_with_id(&mut conn, "CZ00000019", "11", "POS1");
        let t0 = OffsetDateTime::now_utc();

        // Worker A claims the row exclusively.
        let c1 = match claim_outbox_row(&mut conn, outbox_id, t0, 90).unwrap() {
            ClaimOutcome::Claimed(c) => c,
            other => panic!("expected Claimed, got {other:?}"),
        };
        assert!(c1.prvni_zaslani);
        assert_eq!(c1.prev_attempts, 0);

        // Worker B tries to claim while lease is still active -> rejected, attempts unchanged.
        let c2 = claim_outbox_row(&mut conn, outbox_id, t0 + time::Duration::seconds(30), 90).unwrap();
        assert_eq!(c2, ClaimOutcome::AlreadyClaimed);
        let attempts_mid: i64 = conn
            .query_row(
                "SELECT attempts FROM eet_outbox WHERE id = ?1",
                params![outbox_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(attempts_mid, 1);

        // After lease expires (simulating a crashed Worker A), Worker B takes over
        // cleanly with prvni_zaslani=false and a fresh uuid_zpravy.
        let c3 = match claim_outbox_row(&mut conn, outbox_id, t0 + time::Duration::seconds(120), 90)
            .unwrap()
        {
            ClaimOutcome::Claimed(c) => c,
            other => panic!("expected Claimed after expiry, got {other:?}"),
        };
        assert!(!c3.prvni_zaslani);
        assert_ne!(c3.active_uuid, c1.active_uuid);
        assert_ne!(c3.claim_token, c1.claim_token);
    }

    #[test]
    fn commit_outbox_ack_updates_outbox_and_sale_atomically_and_requires_matching_claim() {
        let mut conn = test_db();
        let (sale_id, outbox_id) = seed_sale_with_id(&mut conn, "CZ00000019", "11", "POS1");
        let t0 = OffsetDateTime::now_utc();
        let claimed = match claim_outbox_row(&mut conn, outbox_id, t0, 90).unwrap() {
            ClaimOutcome::Claimed(c) => c,
            other => panic!("expected Claimed, got {other:?}"),
        };

        // Wrong claim_token is rejected and leaves both tables untouched.
        assert!(commit_outbox_ack(
            &mut conn,
            outbox_id,
            sale_id,
            "wrong-token",
            "POK-TEST-1",
            &format_utc_iso(t0),
        )
        .is_err());
        let sale_pok_before: Option<String> = conn
            .query_row("SELECT pok_code FROM sales WHERE id = ?1", params![sale_id], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(sale_pok_before.is_none());

        // Matching claim_token commits outbox + sale atomically and clears lease.
        commit_outbox_ack(
            &mut conn,
            outbox_id,
            sale_id,
            &claimed.claim_token,
            "POK-TEST-1",
            &format_utc_iso(t0),
        )
        .unwrap();
        let (st, pok, tok): (String, Option<String>, Option<String>) = conn
            .query_row(
                "SELECT status, pok_code, claim_token FROM eet_outbox WHERE id = ?1",
                params![outbox_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        let sale_pok: Option<String> = conn
            .query_row("SELECT pok_code FROM sales WHERE id = ?1", params![sale_id], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(st, "sent");
        assert_eq!(pok.as_deref(), Some("POK-TEST-1"));
        assert_eq!(sale_pok.as_deref(), Some("POK-TEST-1"));
        assert!(tok.is_none());
    }

    #[test]
    fn queued_sale_retains_original_registered_eet_identity() {
        let mut conn = test_db();
        let (_sale_id, outbox_id) = seed_sale_with_id(&mut conn, "CZ11111111", "UNIT-A", "REG-01");
        let claimed = match claim_outbox_row(&mut conn, outbox_id, OffsetDateTime::now_utc(), 90)
            .unwrap()
        {
            ClaimOutcome::Claimed(c) => c,
            other => panic!("expected Claimed, got {other:?}"),
        };
        assert_eq!(claimed.eic.as_deref(), Some("CZ11111111"));
        assert_eq!(claimed.evidencni_jednotka.as_deref(), Some("UNIT-A"));
        assert_eq!(claimed.pokladni_zarizeni.as_deref(), Some("REG-01"));
    }

    #[test]
    fn oldest_unconfirmed_and_failed_outbox_resolution_flow() {
        let mut conn = test_db();
        let (_s1, o1) = seed_sale_with_id(&mut conn, "CZ00000019", "11", "POS1");
        let (_s2, o2) = seed_sale_with_id(&mut conn, "CZ00000019", "11", "POS1");

        // Oldest unconfirmed points at receipt #1.
        let oldest = oldest_unconfirmed_receipt(&conn).unwrap();
        assert_eq!(oldest.outbox_id, o1);
        assert_eq!(oldest.receipt_no, 1);

        // Move o1 to permanent failed, then inspect list_failed_outbox.
        let c1 = match claim_outbox_row(&mut conn, o1, OffsetDateTime::now_utc(), 90).unwrap() {
            ClaimOutcome::Claimed(c) => c,
            other => panic!("expected Claimed, got {other:?}"),
        };
        mark_outbox_failed(&mut conn, o1, &c1.claim_token, "EET chyba 4: neplatný podpis").unwrap();
        let failed = list_failed_outbox(&conn).unwrap();
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].outbox_id, o1);
        assert_eq!(failed[0].receipt_no, 1);

        // Oldest unconfirmed now points at o2 (receipt #2).
        let oldest2 = oldest_unconfirmed_receipt(&conn).unwrap();
        assert_eq!(oldest2.outbox_id, o2);

        // Support can re-queue a failed item -> back to pending (attempts preserved).
        retry_failed_outbox_row(&mut conn, o1).unwrap();
        assert!(list_failed_outbox(&conn).unwrap().is_empty());

        // Fail o1 again and resolve it with an audit note -> empty note rejected, non-empty succeeds.
        let c1b = match claim_outbox_row(&mut conn, o1, OffsetDateTime::now_utc(), 90).unwrap() {
            ClaimOutcome::Claimed(c) => c,
            other => panic!("expected Claimed, got {other:?}"),
        };
        mark_outbox_failed(&mut conn, o1, &c1b.claim_token, "EET chyba 4").unwrap();
        assert!(resolve_failed_outbox_row(&mut conn, o1, "   ").is_err());
        resolve_failed_outbox_row(&mut conn, o1, "Vyřešeno s účetní — ruční evidence").unwrap();
        assert!(list_failed_outbox(&conn).unwrap().is_empty());
        let (st, note): (String, Option<String>) = conn
            .query_row(
                "SELECT status, resolution_note FROM eet_outbox WHERE id = ?1",
                params![o1],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(st, "resolved");
        assert_eq!(note.as_deref(), Some("Vyřešeno s účetní — ruční evidence"));
    }

    /// Bulk-seeds `sent` confirmed rows and `open` rows that are due now. Every row has
    /// a sale. Open rows get a scrambled retry time, so the due order differs from id
    /// order, and every row is older than the sent ones, so only the partial index can
    /// separate them.
    fn seed_outbox(conn: &Connection, sent: i64, open: i64) {
        let total = sent + open;
        conn.execute_batch("BEGIN").unwrap();
        conn.execute(
            "WITH RECURSIVE k(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM k WHERE i < ?1)
             INSERT INTO sales (id, receipt_no, ts, payment_method, total_hale)
             SELECT i, i, '2027-06-01T10:00:00+02:00', 'cash', 1000 FROM k",
            [total],
        )
        .unwrap();
        conn.execute(
            "WITH RECURSIVE k(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM k WHERE i < ?1)
             INSERT INTO eet_outbox (message_uuid, sale_id, status, attempts, next_retry_at, created_at)
             SELECT 'u' || i, i,
                    CASE WHEN i <= ?2 THEN 'sent' ELSE 'pending' END,
                    0,
                    strftime('%Y-%m-%dT%H:%M:%SZ', 1700000000 + (i * 7919) % 100000, 'unixepoch'),
                    strftime('%Y-%m-%dT%H:%M:%SZ', 1600000000 + i, 'unixepoch')
             FROM k",
            params![total, sent],
        )
        .unwrap();
        conn.execute_batch("COMMIT").unwrap();
    }

    fn plan(conn: &Connection, sql: &str, p: impl rusqlite::Params) -> String {
        let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        let rows = stmt.query_map(p, |r| r.get::<_, String>(3)).unwrap();
        rows.map(|r| r.unwrap()).collect::<Vec<_>>().join(" | ")
    }

    fn assert_indexed(label: &str, plan: &str, index: &str) {
        assert!(plan.contains(index), "{label}: expected {index}, got {plan}");
        assert!(!plan.contains("TEMP B-TREE"), "{label}: sorts a temp table: {plan}");
        assert!(
            !plan.split(" | ").any(|step| step.starts_with("SCAN ") && !step.contains("USING")),
            "{label}: full table scan: {plan}"
        );
    }

    fn timed_ms(mut f: impl FnMut()) -> f64 {
        let t = std::time::Instant::now();
        f();
        t.elapsed().as_secs_f64() * 1000.0
    }

    #[test]
    fn outbox_lookups_use_partial_indexes_before_and_after_analyze() {
        for (label, sent, open) in [("mostly sent", 300_000, 0), ("unconfirmed backlog", 300_000, 50_000)] {
            let conn = test_db();
            seed_outbox(&conn, sent, open);
            let now = now_utc_iso();
            for stage in ["without ANALYZE", "after ANALYZE"] {
                if stage == "after ANALYZE" {
                    conn.execute_batch("ANALYZE").unwrap();
                }
                let oldest = plan(&conn, OLDEST_UNCONFIRMED_SQL, []);
                let due = plan(&conn, DUE_OUTBOX_SQL, params![now, DUE_BATCH]);
                assert_indexed(&format!("{label} oldest {stage}"), &oldest, "idx_eet_outbox_unconfirmed_oldest");
                assert_indexed(&format!("{label} due {stage}"), &due, "idx_eet_outbox_actionable_due");

                let oldest_ms = timed_ms(|| {
                    oldest_unconfirmed_receipt(&conn);
                });
                let due_ms = timed_ms(|| {
                    due_outbox_ids_in(&conn, &now, DUE_BATCH).unwrap();
                });
                println!("[{label}, {stage}] oldest: {oldest}\n    due: {due}\n    oldest {oldest_ms:.3} ms, due batch {due_ms:.3} ms");
                assert!(oldest_ms < 50.0 && due_ms < 50.0, "{label} {stage}: {oldest_ms} / {due_ms} ms");
            }
            let oldest = oldest_unconfirmed_receipt(&conn);
            match open {
                0 => assert!(oldest.is_none(), "a fully sent register has nothing unconfirmed"),
                _ => assert_eq!(oldest.unwrap().outbox_id, 300_001, "oldest open row, not the older sent ones"),
            }
        }
    }

    #[test]
    fn due_batches_are_bounded_in_retry_order_and_drain_completely() {
        let mut conn = test_db();
        seed_outbox(&conn, 2_000, 500);
        let now = now_utc_iso();
        let expected: Vec<i64> = {
            let mut stmt = conn
                .prepare(
                    "SELECT id FROM eet_outbox WHERE status IN ('pending','retry','waiting_for_cert') \
                     AND next_retry_at <= ?1 ORDER BY next_retry_at, id",
                )
                .unwrap();
            stmt.query_map([&now], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect()
        };
        assert_eq!(expected.len(), 500);

        let mut drained = Vec::new();
        let mut batches = 0;
        loop {
            let ids = due_outbox_ids_in(&conn, &now_utc_iso(), DUE_BATCH).unwrap();
            assert!(ids.len() <= DUE_BATCH as usize);
            if ids.is_empty() {
                break;
            }
            batches += 1;
            for id in ids {
                let claimed = claim_outbox_row(&mut conn, id, OffsetDateTime::now_utc(), 90).unwrap();
                assert!(matches!(claimed, ClaimOutcome::Claimed(_)), "row {id}: {claimed:?}");
                drained.push(id);
            }
        }
        assert_eq!(drained, expected, "batches follow the retry order exactly");
        assert_eq!(batches, 8, "500 rows in batches of 64");
        assert!(due_outbox_ids_in(&conn, &now_utc_iso(), DUE_BATCH).unwrap().is_empty());
    }

    #[test]
    #[ignore = "replays a 300,000-row backlog; run with --release --ignored --nocapture"]
    fn replay_300k_outbox_backlog_in_bounded_batches() {
        let mut conn = test_db();
        seed_outbox(&conn, 0, 300_000);
        let now = now_utc_iso();
        println!("plan: {}", plan(&conn, DUE_OUTBOX_SQL, params![now, DUE_BATCH]));
        let started = std::time::Instant::now();
        let (mut batches, mut largest, mut sent) = (0usize, 0usize, 0usize);
        let mut batch_ms = Vec::new();
        loop {
            let t = std::time::Instant::now();
            let ids = due_outbox_ids_in(&conn, &now_utc_iso(), DUE_BATCH).unwrap();
            batch_ms.push(t.elapsed().as_secs_f64() * 1000.0);
            if ids.is_empty() {
                break;
            }
            batches += 1;
            largest = largest.max(ids.len());
            for id in ids {
                if matches!(claim_outbox_row(&mut conn, id, OffsetDateTime::now_utc(), 90), Ok(ClaimOutcome::Claimed(_))) {
                    sent += 1;
                }
            }
        }
        batch_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let pct = |p: f64| batch_ms[((batch_ms.len() - 1) as f64 * p) as usize];
        println!(
            "replayed {sent} rows in {batches} batches (largest {largest} ids = {} bytes) in {:.1} s",
            largest * std::mem::size_of::<i64>(),
            started.elapsed().as_secs_f64()
        );
        println!(
            "batch select latency over {} calls: p50 {:.3} ms, p95 {:.3} ms, p99 {:.3} ms, max {:.3} ms",
            batch_ms.len(),
            pct(0.50),
            pct(0.95),
            pct(0.99),
            pct(1.0)
        );
        assert_eq!(sent, 300_000);
        assert_eq!(batches, (300_000 + DUE_BATCH as usize - 1) / DUE_BATCH as usize);
        conn.execute_batch("ANALYZE").unwrap();
        println!("after ANALYZE, due plan: {}", plan(&conn, DUE_OUTBOX_SQL, params![now, DUE_BATCH]));
    }

    #[test]
    fn operator_reason_maps_all_eet_codes_to_plain_czech() {
        assert!(operator_reason("EET chyba 4: Neplatny podpis SOAP zpravy").contains("certifikát"));
        assert!(operator_reason("EET chyba 6: EIC poplatnika ma chybnou strukturu").contains("EIČ"));
        assert!(operator_reason("EET chyba 3: XML zprava nevyhovela kontrole XML schematu").contains("Údaje pro EET"));
        assert!(operator_reason("EET chyba 8: Technicka chyba").contains("nezpracoval"));
        assert!(operator_reason("EET chyba 2: Kodovani XML").contains("odmítl"));
        assert!(operator_reason("no certificate loaded").contains("Chybí certifikát"));
        assert!(operator_reason("").contains("odmítl"));
        for raw in [
            "EET chyba 4: Neplatny podpis SOAP zpravy",
            "EET chyba 6: EIC",
            "EET chyba 3: XML",
            "EET chyba 8: Chyba",
            "EET chyba 7: Moc velke",
            "no certificate loaded",
        ] {
            let msg = operator_reason(raw);
            assert!(!msg.contains("SOAP"), "must not leak jargon: {msg}");
            assert!(!msg.contains("XML"), "must not leak jargon: {msg}");
            assert!(!msg.contains("chyba "), "must not leak raw code: {msg}");
        }
    }
}
