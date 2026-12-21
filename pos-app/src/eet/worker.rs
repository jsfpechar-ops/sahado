//! Background EET outbox worker: drains eet_outbox with bounded sends and
//! exponential backoff, well within the 48-hour statutory window.
//!
//! ALL outbox status transitions (waiting_for_cert / retry / failed / sent)
//! happen inside `send_outbox_row` — callers never overwrite status afterwards
//! (C-8c: the worker must not race the api_sale fast-path send).

use crate::db::{format_utc_iso, get_sale_by_id, now_utc_iso};
use crate::{eet::xml, AppState};
use rusqlite::params;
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

fn backoff_seconds(attempts: i64) -> i64 {
    let base = 30i64 * 2i64.saturating_pow(attempts.max(0) as u32);
    base.min(3600)
}

/// Refresh ops_status counts for the EET outbox (pending / retry / waiting /
/// failed). Single shared implementation for the outbox worker and the ops
/// loop (N-8) — failed rows are surfaced as eet_failed.
pub fn refresh_outbox_ops_status(state: &AppState) {
    let (pending, retry, waiting, failed) = {
        let db = state.db.lock().unwrap();
        let q = |sql: &str| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap_or(0);
        (
            q("SELECT COUNT(*) FROM eet_outbox WHERE status='pending'"),
            q("SELECT COUNT(*) FROM eet_outbox WHERE status='retry'"),
            q("SELECT COUNT(*) FROM eet_outbox WHERE status='waiting_for_cert'"),
            q("SELECT COUNT(*) FROM eet_outbox WHERE status='failed'"),
        )
    };
    crate::ops::set_status(state, "eet_pending", "ok", None, &format!("{pending} čeká na odeslání"));
    crate::ops::set_status(
        state,
        "eet_retry",
        if retry > 0 { "warn" } else { "ok" },
        if retry > 0 { Some(crate::ops::Code::EetSendFail.as_str()) } else { None },
        &format!("{retry} čeká na opakování"),
    );
    crate::ops::set_status(
        state,
        "eet_waiting",
        if waiting > 0 { "warn" } else { "ok" },
        if waiting > 0 { Some(crate::ops::Code::EetCertMissing.as_str()) } else { None },
        &format!("{waiting} čeká na certifikát"),
    );
    crate::ops::set_status(
        state,
        "eet_failed",
        if failed > 0 { "error" } else { "ok" },
        if failed > 0 { Some(crate::ops::Code::EetSendFail.as_str()) } else { None },
        &format!("{failed} trvale odmítnuto EET"),
    );
}

/// Update only `last_error`; status / attempts / next_retry_at were already
/// set at claim time inside `send_outbox_row`.
fn set_last_error(state: &AppState, outbox_id: i64, error: &str) {
    let db = state.db.lock().unwrap();
    let _ = db.execute(
        "UPDATE eet_outbox SET last_error=?1 WHERE id=?2 AND status NOT IN ('sent','failed')",
        params![error, outbox_id],
    );
}

/// Send one outbox row and own its ENTIRE status state machine.
/// Returns the POK code on success.
pub async fn send_outbox_row(
    state: &AppState,
    outbox_id: i64,
) -> Result<String, crate::eet::EetError> {
    // 1. No signer -> waiting_for_cert (do NOT increment attempts, C-8c).
    let signer = state.signer.read().unwrap().clone();
    let Some(signer) = signer else {
        {
            let db = state.db.lock().unwrap();
            let next = format_utc_iso(OffsetDateTime::now_utc() + time::Duration::seconds(60));
            let _ = db.execute(
                "UPDATE eet_outbox SET status='waiting_for_cert', next_retry_at=?1, last_error='no certificate loaded' WHERE id=?2 AND status NOT IN ('sent','failed')",
                params![next, outbox_id],
            );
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

    // 2. Claim the row BEFORE network I/O (single attempts increment here).
    let (active_uuid, sale_id, attempts, prvni_zaslani) = {
        let db = state.db.lock().unwrap();
        let row = db.query_row(
            "SELECT message_uuid, sale_id, attempts, status, pok_code FROM eet_outbox WHERE id=?1",
            params![outbox_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<String>>(4)?,
                ))
            },
        );
        let (message_uuid, sale_id, attempts, status, pok_code) = match row {
            Ok(v) => v,
            Err(_) => return Err(crate::eet::EetError::Http("outbox row missing".into())),
        };
        if status == "sent" {
            return Ok(pok_code.unwrap_or_default());
        }
        if status == "failed" {
            return Err(crate::eet::EetError::Server(0, "permanent failure".into()));
        }
        // C-8b: retries require prvni_zaslani=false + a FRESH uuid_zpravy.
        let prvni_zaslani = attempts == 0;
        let active_uuid = if prvni_zaslani {
            message_uuid
        } else {
            uuid::Uuid::new_v4().to_string()
        };
        let claim_until = format_utc_iso(
            OffsetDateTime::now_utc() + time::Duration::seconds(backoff_seconds(attempts + 1)),
        );
        match db.execute(
            "UPDATE eet_outbox SET attempts = attempts + 1, message_uuid=?1, next_retry_at=?2, status='retry' WHERE id=?3 AND status NOT IN ('sent','failed')",
            params![active_uuid, claim_until, outbox_id],
        ) {
            Ok(0) => {
                return Err(crate::eet::EetError::Http(
                    "outbox row already claimed/sent".into(),
                ))
            }
            Ok(_) => {}
            Err(e) => return Err(crate::eet::EetError::Http(e.to_string())),
        }
        (active_uuid, sale_id, attempts, prvni_zaslani)
    };

    let sale = {
        let db = state.db.lock().unwrap();
        get_sale_by_id(&db, sale_id)
            .map_err(|e| crate::eet::EetError::Http(e.to_string()))?
            .ok_or_else(|| crate::eet::EetError::Http("sale missing".into()))?
    };

    // 3. Build the v4 message.
    let (endpoint, timeout_ms, data) = {
        let cfg = state.cfg();
        let data = xml::ReceiptData {
            uuid_zpravy: active_uuid,
            prvni_zaslani,
            dat_odesl: now_utc_iso(),
            dat_trzby: eet_datetime(&sale.ts),
            eic_popl: cfg.eet.eic.clone(),
            id_jednotky: cfg.eet.evidencni_jednotka.clone(),
            id_pokl: cfg.eet.pokladni_zarizeni.clone(),
            porad_cis: sale.receipt_no.to_string(),
            celk_trzba_hale: sale.total_hale,
        };
        (
            cfg.eet_endpoint().to_string(),
            cfg.eet.send_timeout_ms,
            data,
        )
    };

    let body_id_hex = uuid::Uuid::new_v4().simple().to_string().to_uppercase();
    let rand_hex = uuid::Uuid::new_v4().simple().to_string().to_uppercase();
    let envelope = signer.sign_envelope(&data, &body_id_hex, &rand_hex);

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
            Ok(t) => t,
            Err(e) => {
                let msg = e.to_string();
                set_last_error(state, outbox_id, &msg);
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
            let msg = e.to_string();
            set_last_error(state, outbox_id, &msg);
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
        {
            let db = state.db.lock().unwrap();
            let _ = db.execute(
                "UPDATE eet_outbox SET status='sent', sent_at=?1, last_error='', pok_code=?2 WHERE id=?3",
                params![now_utc_iso(), pok, outbox_id],
            );
            let _ = db.execute("UPDATE sales SET pok_code=?1 WHERE id=?2", params![pok, sale_id]);
        }
        for w in xml::extract_warnings(&text) {
            tracing::warn!("EET warning {w} for receipt {}", sale.receipt_no);
        }
        return Ok(pok);
    }

    if let Some((kod, msg)) = xml::extract_error(&text) {
        // `attempts` is the PRE-increment count: ambiguous code 8 gets up to
        // 3 total tries per EET 2.0 spec; negative codes are transient.
        // Permanent GFŘ rejections (2, 3, 4, 6, 7, …) move to 'failed' (H-11).
        let is_transient = kod < 0 || (kod == 8 && attempts < 3);
        let err_text = format!("EET chyba {kod}: {msg}");
        if is_transient {
            set_last_error(state, outbox_id, &err_text);
            crate::ops::record(
                state,
                "error",
                crate::ops::Code::EetSendFail.as_str(),
                "eet",
                &format!("outbox #{outbox_id}: {err_text} (bude opakováno)"),
            );
        } else {
            {
                let db = state.db.lock().unwrap();
                let _ = db.execute(
                    "UPDATE eet_outbox SET status='failed', last_error=?1 WHERE id=?2",
                    params![err_text, outbox_id],
                );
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

    set_last_error(state, outbox_id, "unparseable EET response");
    crate::ops::record(
        state,
        "error",
        crate::ops::Code::EetSendFail.as_str(),
        "eet",
        &format!("outbox #{outbox_id}: unparseable EET response"),
    );
    Err(crate::eet::EetError::Http("unparseable EET response".into()))
}

fn due_outbox_ids(state: &AppState) -> Vec<i64> {
    let db = state.db.lock().unwrap();
    let now = now_utc_iso();
    let mut stmt = match db.prepare(
        r#"SELECT id FROM eet_outbox
           WHERE status IN ('pending','retry','waiting_for_cert')
             AND next_retry_at <= ?1 ORDER BY id"#,
    ) {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };
    let mapped = stmt.query_map(params![now], |r| r.get(0));
    let out: Vec<i64> = match mapped {
        Ok(m) => m.filter_map(|r| r.ok()).collect(),
        Err(_) => Vec::new(),
    };
    out
}

/// Background loop: drain due outbox rows every 5 s (30 s under POS_LOWSPEC=1,
/// brief 06 — weak-hardware profile relaxes the poll interval).
/// Status after `send_outbox_row` returns is NEVER overwritten here (C-8c).
pub async fn run_outbox_worker(state: std::sync::Arc<AppState>) {
    let poll_secs = if crate::ops::lowspec() { 30 } else { 5 };
    loop {
        let due = due_outbox_ids(&state);
        refresh_outbox_ops_status(&state);
        for id in due {
            match send_outbox_row(&state, id).await {
                Ok(pok) => tracing::info!("EET sent: outbox #{id} pok={pok}"),
                Err(e) => tracing::warn!("EET outbox #{id} failed: {e}"),
            }
        }
        refresh_outbox_ops_status(&state);
        tokio::time::sleep(Duration::from_secs(poll_secs)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::eet_datetime;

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
}
