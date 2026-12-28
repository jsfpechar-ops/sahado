//! Dedicated background device execution:
//! - `run_device_worker`: drains persisted `print_jobs` (receipt printing & cash drawer kicks)
//!   strictly off the checkout HTTP response path and off Tokio async worker threads.
//! - `run_pole_worker`: latest-value coalescing slot for the customer pole display so rapid
//!   cart edits never build up a backlog of stale blocking writes.

use crate::db;
use crate::receipt::render_receipt;
use crate::AppState;
use std::sync::Arc;
use std::time::Duration;

/// Process one pending cash-drawer kick if present. Returns `true` if a job was processed.
pub async fn process_one_drawer_job(state: &Arc<AppState>) -> bool {
    let state_c = state.clone();
    let job = match tokio::task::spawn_blocking(move || {
        let mut db = state_c.lock_db().ok()?;
        db::claim_next_drawer_job(&mut db).ok().flatten()
    })
    .await
    {
        Ok(Some(j)) => j,
        _ => return false,
    };

    let hw = state.hardware.clone();
    // P2-18: bounded timeout so a hung USB/serial device never stalls the drawer worker forever.
    let kick_res = tokio::time::timeout(
        Duration::from_secs(15),
        tokio::task::spawn_blocking(move || hw.kick_drawer()),
    )
    .await;
    let outcome = match kick_res {
        Ok(Ok(res)) => res,
        Ok(Err(e)) => Err(super::HardwareError::Printer(format!(
            "úloha zásuvky přerušena: {e}"
        ))),
        Err(_) => Err(super::HardwareError::Printer(
            "otevření zásuvky vypršelo po 15 s (zařízení neodpovídá)".into(),
        )),
    };

    let state_c = state.clone();
    let receipt_no = job.receipt_no;
    let job_id = job.id;
    let kind = job.kind.clone();
    let _ = tokio::task::spawn_blocking(move || match outcome {
        Ok(()) => {
            if let Ok(db) = state_c.lock_db() {
                let _ = db::mark_drawer_job_done(&db, job_id);
            }
            crate::ops::set_status(&state_c, "hw_drawer", "ok", None, "zásuvka OK");
        }
        Err(e) => {
            let msg = e.to_string();
            if let Ok(db) = state_c.lock_db() {
                let _ = db::mark_drawer_job_failed(&db, job_id, &msg);
            }
            let label = if kind == "storno" { "storna" } else { "účtenky" };
            crate::ops::record(
                &state_c,
                "warn",
                crate::ops::Code::HwPrintFail.as_str(),
                "hardware",
                &format!("pokladní zásuvka {label} {receipt_no}: {msg}"),
            );
            crate::ops::set_status(
                &state_c,
                "hw_drawer",
                "warn",
                Some(crate::ops::Code::HwPrintFail.as_str()),
                &format!("zásuvka selhala: {msg}"),
            );
        }
    })
    .await;
    true
}

/// Process one pending receipt print job if present. Returns `true` if a job was processed.
pub async fn process_one_print_job(state: &Arc<AppState>) -> bool {
    let state_c = state.clone();
    let claimed = match tokio::task::spawn_blocking(move || -> Option<(db::PrintJob, String)> {
        let mut db = state_c.lock_db().ok()?;
        let job = db::claim_next_print_job(&mut db).ok().flatten()?;
        let sale = db::get_sale(&db, job.receipt_no).ok().flatten()?;
        drop(db);
        let cfg = state_c.read_cfg().ok()?.clone();
        let receipt = render_receipt(&cfg, &sale);
        Some((job, receipt))
    })
    .await
    {
        Ok(Some(v)) => v,
        _ => return false,
    };

    let (job, receipt) = claimed;
    let hw = state.hardware.clone();
    let print_res = tokio::time::timeout(
        Duration::from_secs(15),
        tokio::task::spawn_blocking(move || hw.print_receipt_with_job_id(&receipt)),
    )
    .await;
    let outcome = match print_res {
        Ok(Ok(res)) => res,
        Ok(Err(e)) => Err(super::HardwareError::Printer(format!(
            "tisková úloha přerušena: {e}"
        ))),
        Err(_) => Err(super::HardwareError::Printer(
            "tiskárna neodpověděla do 15 s — zkontrolujte kabel, papír a zapnutí".into(),
        )),
    };

    let state_c = state.clone();
    let receipt_no = job.receipt_no;
    let job_id = job.id;
    let _ = tokio::task::spawn_blocking(move || match outcome {
        Ok(spool_job_id) => {
            if let Ok(db) = state_c.lock_db() {
                let _ = db::mark_print_job_printed(&db, job_id, spool_job_id);
            }
            crate::ops::set_status(&state_c, "hw_printer", "ok", None, "tiskárna OK");
        }
        Err(e) => {
            let msg = e.to_string();
            if let Ok(db) = state_c.lock_db() {
                let _ = db::mark_print_job_failed(&db, job_id, &msg);
            }
            crate::ops::record(
                &state_c,
                "warn",
                crate::ops::Code::HwPrintFail.as_str(),
                "hardware",
                &format!("tiskárna účtenky {receipt_no}: {msg}"),
            );
            crate::ops::set_status(
                &state_c,
                "hw_printer",
                "warn",
                Some(crate::ops::Code::HwPrintFail.as_str()),
                &format!("tisk účtenky {receipt_no} selhal: {msg}"),
            );
        }
    })
    .await;
    true
}

/// Background device workers: printer and cash drawer run in separate concurrent
/// loops so a hung printer never blocks opening the cash drawer (P2-18).
pub async fn run_device_worker(state: Arc<AppState>) {
    let poll = Duration::from_secs(2);
    let drawer_loop = {
        let state = state.clone();
        async move {
            loop {
                while process_one_drawer_job(&state).await {}
                tokio::select! {
                    _ = state.print_notify.notified() => {}
                    _ = tokio::time::sleep(poll) => {}
                }
            }
        }
    };
    let print_loop = async move {
        loop {
            while process_one_print_job(&state).await {}
            tokio::select! {
                _ = state.print_notify.notified() => {}
                _ = tokio::time::sleep(poll) => {}
            }
        }
    };
    tokio::join!(drawer_loop, print_loop);
}

/// Dedicated coalescing worker for the customer pole display: always writes only
/// the most recent queued text so rapid cart edits never queue stale updates.
pub async fn run_pole_worker(state: Arc<AppState>) {
    loop {
        state.pole_notify.notified().await;
        loop {
            let next = match state.pole_slot.lock() {
                Ok(mut slot) => slot.take(),
                Err(_) => None,
            };
            let Some((line1, line2)) = next else {
                break;
            };
            let hw = state.hardware.clone();
            let res = tokio::task::spawn_blocking(move || hw.pole_display(&line1, &line2)).await;
            let state_c = state.clone();
            let _ = tokio::task::spawn_blocking(move || match res {
                Ok(Ok(())) => {
                    let has_pole = state_c
                        .read_cfg()
                        .map(|c| c.hardware.pole_transport != "none")
                        .unwrap_or(false);
                    if has_pole {
                        crate::ops::set_status(&state_c, "hw_pole", "ok", None, "displej OK");
                    }
                }
                Ok(Err(e)) => {
                    let msg = e.to_string();
                    crate::ops::set_status(
                        &state_c,
                        "hw_pole",
                        "warn",
                        Some(crate::ops::Code::HwPrintFail.as_str()),
                        &format!("displej selhal: {msg}"),
                    );
                }
                Err(_) => {}
            })
            .await;
        }
    }
}
