//! Dedicated background device execution:
//! - `run_device_worker`: drains persisted `print_jobs` (receipt printing & cash drawer kicks)
//!   strictly off the checkout HTTP response path and off Tokio async worker threads.
//! - `run_pole_worker`: latest-value coalescing slot for the customer pole display so rapid
//!   cart edits never build up a backlog of stale blocking writes.

use super::HardwareError;
use crate::db;
use crate::receipt::render_receipt;
use crate::AppState;
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::Duration;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;

pub const PRINT_TIMEOUT: Duration = Duration::from_secs(15);
pub const DRAWER_TIMEOUT: Duration = Duration::from_secs(15);
pub const POLE_TIMEOUT: Duration = Duration::from_secs(5);

/// The physical device a call goes to. Each device has its own lane, so a hung
/// printer never delays the cash drawer or the customer display.
#[derive(Clone, Copy)]
pub enum Device {
    Printer,
    Drawer,
    Pole,
}

impl Device {
    fn lane(self) -> &'static DeviceLane {
        static PRINTER: OnceLock<DeviceLane> = OnceLock::new();
        static DRAWER: OnceLock<DeviceLane> = OnceLock::new();
        static POLE: OnceLock<DeviceLane> = OnceLock::new();
        match self {
            Device::Printer => PRINTER.get_or_init(|| DeviceLane::new("tiskárna")),
            Device::Drawer => DRAWER.get_or_init(|| DeviceLane::new("zásuvka")),
            Device::Pole => POLE.get_or_init(|| DeviceLane::new("displej")),
        }
    }
}

/// Runs one driver call on the device's lane, giving up after `timeout`.
pub async fn device_call<T, F>(device: Device, timeout: Duration, f: F) -> Result<T, HardwareError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, HardwareError> + Send + 'static,
{
    device.lane().call(timeout, f).await
}

/// One device's call lane. Calls run one at a time, each on its own OS thread, so a
/// wedged driver call holds only that thread and never a Tokio blocking-pool slot.
/// While a call is past its deadline, new calls fail at once; the lane frees itself
/// when that call finally returns.
pub struct DeviceLane {
    name: &'static str,
    turn: Arc<Semaphore>,
    /// Deadline of the call on the device thread, `None` while the lane is idle.
    running_until: Arc<StdMutex<Option<Instant>>>,
}

/// Holds the lane for one call. Dropping it frees the lane: when the call returns,
/// panics, or never gets a thread.
struct Turn {
    running_until: Arc<StdMutex<Option<Instant>>>,
    _permit: OwnedSemaphorePermit,
}

impl Drop for Turn {
    fn drop(&mut self) {
        if let Ok(mut running) = self.running_until.lock() {
            *running = None;
        }
    }
}

impl DeviceLane {
    pub fn new(name: &'static str) -> Self {
        Self {
            name,
            turn: Arc::new(Semaphore::new(1)),
            running_until: Arc::new(StdMutex::new(None)),
        }
    }

    pub async fn call<T, F>(&self, timeout: Duration, f: F) -> Result<T, HardwareError>
    where
        T: Send + 'static,
        F: FnOnce() -> Result<T, HardwareError> + Send + 'static,
    {
        if self.wedged() {
            return Err(self.error(
                "předchozí příkaz stále neskončil, zkontrolujte kabel, papír a zapnutí".into(),
            ));
        }
        let permit = match tokio::time::timeout(timeout, self.turn.clone().acquire_owned()).await {
            Ok(Ok(permit)) => permit,
            _ => {
                return Err(self.error(format!(
                    "předchozí příkaz stále běží, čekání vypršelo po {} s",
                    timeout.as_secs()
                )))
            }
        };

        let deadline = Instant::now() + timeout;
        let turn = Turn {
            running_until: self.running_until.clone(),
            _permit: permit,
        };
        if let Ok(mut running) = self.running_until.lock() {
            *running = Some(deadline);
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        let spawned = std::thread::Builder::new()
            .name(format!("{}-device", self.name))
            .spawn(move || {
                let result = f();
                drop(turn);
                let _ = tx.send(result);
            });
        if spawned.is_err() {
            return Err(self.error("nelze spustit obsluhu zařízení".into()));
        }

        match tokio::time::timeout_at(deadline, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(self.error("ovladač selhal při příkazu".into())),
            Err(_) => Err(self.error(format!(
                "neodpovídá do {} s — zkontrolujte kabel, papír a zapnutí",
                timeout.as_secs()
            ))),
        }
    }

    fn wedged(&self) -> bool {
        self.running_until
            .lock()
            .is_ok_and(|running| matches!(*running, Some(until) if Instant::now() >= until))
    }

    fn error(&self, detail: String) -> HardwareError {
        HardwareError::Printer(format!("{}: {detail}", self.name))
    }
}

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
    let outcome = device_call(Device::Drawer, DRAWER_TIMEOUT, move || hw.kick_drawer()).await;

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
    let outcome = device_call(Device::Printer, PRINT_TIMEOUT, move || {
        hw.print_receipt_with_job_id(&receipt)
    })
    .await;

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
            let outcome = device_call(Device::Pole, POLE_TIMEOUT, move || hw.pole_display(&line1, &line2)).await;
            let state_c = state.clone();
            let _ = tokio::task::spawn_blocking(move || match outcome {
                Ok(()) => {
                    let has_pole = state_c
                        .read_cfg()
                        .map(|c| c.hardware.pole_transport != "none")
                        .unwrap_or(false);
                    if has_pole {
                        crate::ops::set_status(&state_c, "hw_pole", "ok", None, "displej OK");
                    }
                }
                Err(e) => {
                    let msg = e.to_string();
                    crate::ops::set_status(
                        &state_c,
                        "hw_pole",
                        "warn",
                        Some(crate::ops::Code::HwPrintFail.as_str()),
                        &format!("displej selhal: {msg}"),
                    );
                }
            })
            .await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::HardwareAdapter;
    use std::sync::{Condvar, Mutex};

    /// A printer whose driver call blocks until the test releases it, like a jammed
    /// or unplugged USB printer.
    #[derive(Clone)]
    struct WedgedPrinter {
        gate: Arc<(Mutex<bool>, Condvar)>,
    }

    impl WedgedPrinter {
        fn new() -> Self {
            Self {
                gate: Arc::new((Mutex::new(false), Condvar::new())),
            }
        }

        fn release(&self) {
            let (open, cv) = &*self.gate;
            *open.lock().unwrap() = true;
            cv.notify_all();
        }
    }

    impl HardwareAdapter for WedgedPrinter {
        fn print_receipt(&self, _receipt_text: &str) -> Result<(), HardwareError> {
            let (open, cv) = &*self.gate;
            let mut open = open.lock().unwrap();
            while !*open {
                open = cv.wait(open).unwrap();
            }
            Ok(())
        }
        fn print_payment_slip(&self, _text: &str, _qr_text: &str) -> Result<(), HardwareError> {
            Ok(())
        }
        fn kick_drawer(&self) -> Result<(), HardwareError> {
            Ok(())
        }
        fn pole_display(&self, _line1: &str, _line2: &str) -> Result<(), HardwareError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn hung_printer_times_out_fails_fast_meanwhile_and_recovers_when_it_returns() {
        let lane = DeviceLane::new("tiskárna");
        let printer = WedgedPrinter::new();
        let hw: Arc<dyn HardwareAdapter> = Arc::new(printer.clone());

        let first_hw = hw.clone();
        let first = lane
            .call(Duration::from_millis(100), move || first_hw.print_receipt_with_job_id("účtenka"))
            .await;
        assert!(
            matches!(&first, Err(HardwareError::Printer(m)) if m.contains("neodpovídá")),
            "{first:?}"
        );

        let started = std::time::Instant::now();
        let second_hw = hw.clone();
        let second = lane
            .call(Duration::from_secs(5), move || second_hw.print_receipt_with_job_id("účtenka"))
            .await;
        assert!(
            matches!(&second, Err(HardwareError::Printer(m)) if m.contains("neskončil")),
            "{second:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(1), "a wedged lane must fail fast");

        printer.release();
        let mut recovered = false;
        for _ in 0..200 {
            let next_hw = hw.clone();
            let next = lane
                .call(Duration::from_secs(5), move || next_hw.print_receipt_with_job_id("účtenka"))
                .await;
            if next.is_ok() {
                recovered = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(recovered, "the lane must recover once the driver call returns");
    }

    #[test]
    fn hung_printer_leaves_the_tokio_blocking_pool_free() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .max_blocking_threads(1)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let lane = DeviceLane::new("tiskárna");
            let printer = WedgedPrinter::new();
            let hw: Arc<dyn HardwareAdapter> = Arc::new(printer.clone());
            let _ = lane
                .call(Duration::from_millis(100), move || hw.print_receipt_with_job_id("účtenka"))
                .await;

            let free = tokio::time::timeout(Duration::from_secs(2), tokio::task::spawn_blocking(|| 42)).await;
            assert_eq!(free.expect("blocking pool stalled").expect("join"), 42);
            printer.release();
        });
    }

    #[tokio::test]
    async fn hung_printer_does_not_hold_up_the_cash_drawer_lane() {
        let printer_lane = DeviceLane::new("tiskárna");
        let drawer_lane = DeviceLane::new("zásuvka");
        let printer = WedgedPrinter::new();
        let hw: Arc<dyn HardwareAdapter> = Arc::new(printer.clone());

        let print_hw = hw.clone();
        let print = printer_lane
            .call(Duration::from_millis(100), move || print_hw.print_receipt_with_job_id("účtenka"))
            .await;
        assert!(print.is_err());

        let drawer_hw = hw.clone();
        let kick = drawer_lane.call(Duration::from_secs(1), move || drawer_hw.kick_drawer()).await;
        assert!(kick.is_ok(), "{kick:?}");
        printer.release();
    }

    #[tokio::test]
    async fn panicking_driver_call_is_reported_and_frees_the_lane() {
        let lane = DeviceLane::new("displej");
        let crashed = lane
            .call(Duration::from_secs(5), || -> Result<(), HardwareError> { panic!("driver fault") })
            .await;
        assert!(
            matches!(&crashed, Err(HardwareError::Printer(m)) if m.contains("ovladač selhal")),
            "{crashed:?}"
        );
        let ok = lane.call(Duration::from_secs(5), || Ok::<_, HardwareError>(1)).await;
        assert_eq!(ok.unwrap(), 1);
    }

    #[tokio::test]
    async fn driver_call_returning_just_after_its_timeout_frees_the_lane() {
        let lane = DeviceLane::new("displej");
        let late = lane
            .call(Duration::from_millis(50), || {
                std::thread::sleep(Duration::from_millis(120));
                Ok::<_, HardwareError>(1)
            })
            .await;
        assert!(late.is_err());

        let mut recovered = false;
        for _ in 0..200 {
            if lane.call(Duration::from_secs(1), || Ok::<_, HardwareError>(2)).await.is_ok() {
                recovered = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(recovered, "the lane must accept the next job once the late call returns");
    }
}
