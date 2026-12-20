//! Background EET outbox worker: drains eet_outbox with bounded sends and
//! exponential backoff, well within the 48-hour statutory window.

use crate::db::{get_sale_by_id, now_rfc3339};
use crate::{eet::xml, AppState};
use rusqlite::params;
use std::time::Duration;
use time::OffsetDateTime;

/// RFC3339 "YYYY-MM-DDTHH:MM:SSZ" for EET dat_odesl / dat_trzby.
pub fn eet_datetime(ts_rfc3339: &str) -> String {
    use time::format_description::well_known::Rfc3339;
    match OffsetDateTime::parse(ts_rfc3339, &Rfc3339) {
        Ok(dt) => dt
            .format(&time::macros::format_description!(
                "[year]-[month]-[day]T[hour]:[minute]:[second]Z"
            ))
            .unwrap_or_else(|_| ts_rfc3339.to_string()),
        Err(_) => ts_rfc3339.to_string(),
    }
}

fn backoff_seconds(attempts: i64) -> i64 {
    let base = 30i64 * 2i64.saturating_pow(attempts.max(0) as u32);
    base.min(3600)
}

/// Try to send one outbox row. Returns Ok(true) when sent (POK stored).
pub async fn send_outbox_row(state: &AppState, outbox_id: i64) -> Result<bool, crate::eet::EetError> {
    let (uuid, sale_id) = {
        let db = state.db.lock().unwrap();
        let mut stmt = db
            .prepare("SELECT message_uuid, sale_id FROM eet_outbox WHERE id=?1")
            .map_err(|e| crate::eet::EetError::Http(e.to_string()))?;
        let mut rows = stmt
            .query(params![outbox_id])
            .map_err(|e| crate::eet::EetError::Http(e.to_string()))?;
        let row = rows
            .next()
            .map_err(|e| crate::eet::EetError::Http(e.to_string()))?
            .ok_or_else(|| crate::eet::EetError::Http("outbox row missing".into()))?;
        (row.get::<_, String>(0).unwrap(), row.get::<_, i64>(1).unwrap())
    };

    let sale = {
        let db = state.db.lock().unwrap();
        get_sale_by_id(&db, sale_id)
            .map_err(|e| crate::eet::EetError::Http(e.to_string()))?
            .ok_or_else(|| crate::eet::EetError::Http("sale missing".into()))?
    };

    let (signer, endpoint, timeout_ms, data) = {
        let cfg = state.cfg();
        let signer = state.signer.read().unwrap().clone();
        let data = xml::ReceiptData {
            uuid_zpravy: uuid.clone(),
            dat_odesl: eet_datetime(&now_rfc3339()),
            dat_trzby: eet_datetime(&sale.ts),
            eic_popl: cfg.eet.eic.clone(),
            id_jednotky: cfg.eet.evidencni_jednotka.clone(),
            id_pokl: cfg.eet.pokladni_zarizeni.clone(),
            porad_cis: sale.receipt_no.to_string(),
            celk_trzba_hale: sale.total_hale,
        };
        (
            signer,
            cfg.eet_endpoint().to_string(),
            cfg.eet.send_timeout_ms,
            data,
        )
    };
    let Some(signer) = signer else {
        mark_status(state, outbox_id, "waiting_for_cert", 0, "no certificate loaded", None)?;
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

    let body_id_hex = uuid::Uuid::new_v4().simple().to_string().to_uppercase();
    let rand_hex = uuid::Uuid::new_v4().simple().to_string().to_uppercase();
    let envelope = signer.sign_envelope(&data, &body_id_hex, &rand_hex);

    let client = state.http_client();
    let resp = client
        .post(endpoint)
        .header("Content-Type", "text/xml; charset=utf-8")
        .header("SOAPAction", xml::SOAP_ACTION)
        .timeout(Duration::from_millis(timeout_ms as u64))
        .body(envelope)
        .send()
        .await
        .map_err(|e| crate::eet::EetError::Http(e.to_string()))?;
    let text = resp
        .text()
        .await
        .map_err(|e| crate::eet::EetError::Http(e.to_string()))?;

    if let Some(pok) = xml::extract_pok(&text) {
        mark_status(state, outbox_id, "sent", 0, "", Some(&pok))?;
        store_pok_on_sale(state, sale_id, &pok)?;
        for w in xml::extract_warnings(&text) {
            tracing::warn!("EET warning {w} for receipt {}", sale.receipt_no);
        }
        Ok(true)
    } else if let Some((kod, msg)) = xml::extract_error(&text) {
        Err(crate::eet::EetError::Server(kod, msg))
    } else {
        Err(crate::eet::EetError::Http("unparseable EET response".into()))
    }
}

fn mark_status(
    state: &AppState,
    outbox_id: i64,
    status: &str,
    extra_attempts: i64,
    error: &str,
    pok: Option<&str>,
) -> Result<(), crate::eet::EetError> {
    let db = state.db.lock().unwrap();
    let now = now_rfc3339();
    let next = if status == "retry" || status == "waiting_for_cert" {
        let attempts: i64 = db
            .query_row(
                "SELECT attempts FROM eet_outbox WHERE id=?1",
                params![outbox_id],
                |r| r.get(0),
            )
            .unwrap_or(0)
            + 1 + extra_attempts;
        let secs = backoff_seconds(attempts);
        OffsetDateTime::now_utc()
            .saturating_add(time::Duration::seconds(secs))
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or(now.clone())
    } else {
        now.clone()
    };
    db.execute(
        r#"UPDATE eet_outbox SET status=?1,
             attempts = attempts + ?2,
             next_retry_at=?3,
             last_error=?4,
             pok_code=COALESCE(?5, pok_code),
             sent_at = CASE WHEN ?1='sent' THEN ?6 ELSE sent_at END
           WHERE id=?7"#,
        params![status, 1 + extra_attempts, next, error, pok, now, outbox_id],
    )
    .map_err(|e| crate::eet::EetError::Http(e.to_string()))?;
    Ok(())
}

fn store_pok_on_sale(state: &AppState, sale_id: i64, pok: &str) -> Result<(), crate::eet::EetError> {
    let db = state.db.lock().unwrap();
    db.execute("UPDATE sales SET pok_code=?1 WHERE id=?2", params![pok, sale_id])
        .map_err(|e| crate::eet::EetError::Http(e.to_string()))?;
    Ok(())
}

/// Mark a failed attempt with exponential backoff.
pub fn mark_failed(state: &AppState, outbox_id: i64, error: &str) {
    crate::ops::record(
        state,
        "error",
        crate::ops::Code::EetSendFail.as_str(),
        "eet",
        &format!("outbox #{outbox_id} se nepodařilo odeslat (bude opakováno): {error}"),
    );
    let _ = mark_status(state, outbox_id, "retry", 0, error, None);
}

fn due_outbox_ids(state: &AppState) -> Vec<i64> {
    let db = state.db.lock().unwrap();
    let now = now_rfc3339();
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
pub async fn run_outbox_worker(state: std::sync::Arc<AppState>) {
    let poll_secs = if crate::ops::lowspec() { 30 } else { 5 };
    loop {
        let due = due_outbox_ids(&state);
        // ops_status counts every tick
        {
            let db = state.db.lock().unwrap();
            let q = |sql: &str| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap_or(0);
            let pending = q("SELECT COUNT(*) FROM eet_outbox WHERE status='pending'");
            let retry = q("SELECT COUNT(*) FROM eet_outbox WHERE status='retry'");
            let waiting = q("SELECT COUNT(*) FROM eet_outbox WHERE status='waiting_for_cert'");
            drop(db);
            crate::ops::set_status(&state, "eet_pending", "ok", None, &format!("{pending} čeká na odeslání"));
            crate::ops::set_status(
                &state,
                "eet_retry",
                if retry > 0 { "warn" } else { "ok" },
                if retry > 0 { Some(crate::ops::Code::EetSendFail.as_str()) } else { None },
                &format!("{retry} čeká na opakování"),
            );
            crate::ops::set_status(
                &state,
                "eet_waiting",
                if waiting > 0 { "warn" } else { "ok" },
                if waiting > 0 { Some(crate::ops::Code::EetCertMissing.as_str()) } else { None },
                &format!("{waiting} čeká na certifikát"),
            );
        }
        for id in due {
            match send_outbox_row(&state, id).await {
                Ok(true) => tracing::info!("EET sent: outbox #{id}"),
                Ok(false) => {}
                Err(e) => {
                    tracing::warn!("EET outbox #{id} failed: {e}");
                    mark_failed(&state, id, &e.to_string());
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(poll_secs)).await;
    }
}
