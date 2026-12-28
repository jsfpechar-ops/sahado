//! Hard OS-level process isolation between Core (`pos.exe`: POS checkout, VAT,
//! local SQLite, hardware, EET 2.0 outbox) and Ops (`pos.exe --ops-worker`:
//! cloud backups, salelog, accountant mail, yearly archive, OTA updater, NTP
//! clock check, automatic EET cert renewal).
//!
//! Because release builds use `panic = "abort"`, running background automations
//! in a separate OS child process guarantees that a panic, OOM, or deadlock in
//! any background automation can NEVER terminate or stall POS selling or EET.

use crate::config::Config;
use crate::AppState;
use std::io::Read;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

/// CLI flag passed by Core when spawning the isolated Ops child process.
pub const OPS_WORKER_FLAG: &str = "--ops-worker";

/// Exit code signaling a planned restart (e.g. staged OTA update applied).
pub const RESTART_EXIT_CODE: i32 = 42;

/// Exponential restart backoff (seconds) when `--ops-worker` crashes.
const BACKOFF_SECS: &[u64] = &[5, 15, 60, 300];

/// A worker that stays up at least this long resets the crash backoff counter.
const HEALTHY_RUN_SECS: u64 = 60;

static OPS_WORKER_PID: AtomicU32 = AtomicU32::new(0);
static OPS_WORKER_RESTARTS: AtomicU32 = AtomicU32::new(0);

/// Current OS PID of the isolated `--ops-worker` child process (0 if not running).
pub fn ops_worker_pid() -> u32 {
    OPS_WORKER_PID.load(Ordering::Relaxed)
}

/// Number of unexpected restarts of `--ops-worker` since Core booted.
pub fn ops_worker_restarts() -> u32 {
    OPS_WORKER_RESTARTS.load(Ordering::Relaxed)
}

fn backoff_for_failure(consecutive_failures: u32) -> Duration {
    let idx = (consecutive_failures as usize).min(BACKOFF_SECS.len().saturating_sub(1));
    let secs = BACKOFF_SECS.get(idx).copied().unwrap_or(300);
    Duration::from_secs(secs)
}

/// Runs inside `--ops-worker`: exits immediately if Core closes or dies (stdin EOF).
/// Works on all operating systems as a belt-and-suspenders guard alongside the
/// Windows Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`).
pub fn spawn_parent_exit_guard() {
    let _ = std::thread::Builder::new()
        .name("ops-parent-guard".into())
        .spawn(|| {
            let mut stdin = std::io::stdin().lock();
            let mut buf = [0u8; 64];
            loop {
                match stdin.read(&mut buf) {
                    Ok(0) | Err(_) => {
                        tracing::info!("core process disconnected (stdin EOF); exiting ops worker");
                        std::process::exit(0);
                    }
                    Ok(_) => {}
                }
            }
        });
}

fn file_stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// Reload `settings_overrides.json` into `state.config` while keeping the
/// process's active `server.mode` and `server.mock_hardware` unchanged (those
/// always require a process restart so playground/production DBs never mix).
pub fn reload_config_preserving_mode(state: &AppState) -> bool {
    let Ok(mut fresh) = Config::load_with_overrides() else {
        return false;
    };
    let cert_changed = {
        let Ok(mut cur) = state.write_cfg() else {
            return false;
        };
        fresh.server.mode = cur.server.mode.clone();
        fresh.server.mock_hardware = cur.server.mock_hardware;
        let changed = fresh.eet.cert_path != cur.eet.cert_path
            || fresh.eet.cert_password != cur.eet.cert_password
            || fresh.eet.eic != cur.eet.eic;
        *cur = fresh;
        changed
    };
    if cert_changed {
        crate::reload_signer(state);
    }
    true
}

/// Runs inside `--ops-worker`: watches `settings_overrides.json` so `/admin`
/// edits saved by Core (cloud keys, SMTP, EET cert, auto-update, shop info)
/// take effect live in the isolated Ops process.
pub async fn run_ops_config_watcher(state: Arc<AppState>) {
    let path = match state.read_cfg() {
        Ok(c) => c.overrides_path(),
        Err(_) => return,
    };
    let mut last_stamp = file_stamp(&path);
    loop {
        tokio::time::sleep(Duration::from_secs(3)).await;
        let stamp = file_stamp(&path);
        if stamp != last_stamp {
            last_stamp = stamp;
            if reload_config_preserving_mode(&state) {
                tracing::info!("ops worker reloaded settings_overrides.json");
            }
        }
    }
}

fn read_cert_seq(state: &AppState) -> Option<String> {
    let db = state.lock_db().ok()?;
    crate::db::get_meta(&db, "eet_cert_updated_seq").ok().flatten()
}

/// Runs inside Core (`pos.exe`): spawns and supervises the isolated OS child
/// process `pos.exe --ops-worker`. Any crash in the child is absorbed, logged,
/// and restarted with backoff — Core POS + EET never stops serving.
pub async fn run_ops_supervisor(state: Arc<AppState>) {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            tracing::error!("ops supervisor: cannot locate current_exe: {e}");
            crate::ops::set_status(
                &state,
                "ops_worker",
                "warn",
                Some("OPS_WORKER_EXITED"),
                &format!("nelze spustit izolovaný proces ops: {e}"),
            );
            return;
        }
    };
    let under_watchdog = std::env::args().any(|a| a == "--service");
    #[cfg(windows)]
    let job = win_job::create_kill_on_close_job();
    let mut last_cert_seq = read_cert_seq(&state);
    let mut consecutive_failures: u32 = 0;

    loop {
        let mut cmd = tokio::process::Command::new(&exe);
        cmd.arg(OPS_WORKER_FLAG);
        if under_watchdog {
            cmd.arg("--service");
        }
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                tracing::error!("ops supervisor: failed to spawn --ops-worker: {e}");
                crate::ops::set_status(
                    &state,
                    "ops_worker",
                    "warn",
                    Some("OPS_WORKER_EXITED"),
                    &format!("spuštění ops procesu selhalo: {e}"),
                );
                let wait = backoff_for_failure(consecutive_failures);
                consecutive_failures = consecutive_failures.saturating_add(1);
                tokio::time::sleep(wait).await;
                continue;
            }
        };

        #[cfg(windows)]
        if let Some(ref j) = job {
            if let Some(raw) = child.raw_handle() {
                if !j.assign(raw) {
                    tracing::warn!("ops supervisor: AssignProcessToJobObject failed (stdin guard still active)");
                }
            }
        }

        // Hold stdin write-end open for the child's lifetime so EOF signals parent exit.
        let _child_stdin = child.stdin.take();
        let pid = child.id().unwrap_or(0);
        OPS_WORKER_PID.store(pid, Ordering::Relaxed);
        let started_at = Instant::now();
        tracing::info!("ops supervisor: started isolated ops worker (PID {pid})");
        crate::ops::set_status(
            &state,
            "ops_worker",
            "ok",
            None,
            &format!("izolovaný proces ops běží (PID {pid})"),
        );

        let mut sync_tick = tokio::time::interval(Duration::from_secs(5));
        sync_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let exit_status = loop {
            tokio::select! {
                res = child.wait() => break res,
                _ = sync_tick.tick() => {
                    // If --ops-worker's EET cert renewal installed a new cert,
                    // hot-reload Core's config + signer and wake the EET outbox.
                    let cur_seq = read_cert_seq(&state);
                    if cur_seq != last_cert_seq {
                        last_cert_seq = cur_seq;
                        if reload_config_preserving_mode(&state) {
                            state.wake_eet();
                            tracing::info!("core reloaded renewed EET certificate from ops worker");
                        }
                    }
                }
            }
        };

        OPS_WORKER_PID.store(0, Ordering::Relaxed);
        drop(_child_stdin);

        let code = exit_status.as_ref().ok().and_then(|s| s.code());
        if code == Some(RESTART_EXIT_CODE) {
            tracing::info!(
                "ops worker exited with code {RESTART_EXIT_CODE} (planned restart / OTA update); checkpointing DB and restarting core"
            );
            if let Ok(db) = state.lock_db() {
                let _ = db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
            }
            if !under_watchdog {
                crate::ops::spawn_standalone_restart(&exe);
            }
            std::process::exit(RESTART_EXIT_CODE);
        }

        let ran_secs = started_at.elapsed().as_secs();
        if ran_secs >= HEALTHY_RUN_SECS {
            consecutive_failures = 0;
        }
        let restarts = OPS_WORKER_RESTARTS.fetch_add(1, Ordering::Relaxed) + 1;
        let wait = backoff_for_failure(consecutive_failures);
        consecutive_failures = consecutive_failures.saturating_add(1);
        let reason = match exit_status {
            Ok(s) => format!("ukončen ({s}) po {ran_secs} s"),
            Err(e) => format!("chyba čekání: {e}"),
        };
        tracing::warn!(
            "ops supervisor: isolated ops worker PID {pid} {reason}; POS + EET unaffected; restarting in {}s (restart #{restarts})",
            wait.as_secs()
        );
        crate::ops::record(
            &state,
            "warn",
            "OPS_WORKER_EXITED",
            "ops",
            &format!("izolovaný proces ops {reason} (restart #{restarts}) — prodej a EET běží dál"),
        );
        crate::ops::set_status(
            &state,
            "ops_worker",
            "warn",
            Some("OPS_WORKER_EXITED"),
            &format!("proces ops restartován #{restarts} ({reason})"),
        );
        tokio::time::sleep(wait).await;
    }
}

#[cfg(windows)]
mod win_job {
    use std::ffi::c_void;

    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: u32 = 9;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;

    #[repr(C)]
    #[derive(Default)]
    struct JobObjectBasicLimitInformation {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    pub(super) struct JobObjectExtendedLimitInformation {
        basic_limit_information: JobObjectBasicLimitInformation,
        io_info: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    extern "system" {
        fn CreateJobObjectW(attrs: *const c_void, name: *const u16) -> isize;
        fn SetInformationJobObject(
            job: isize,
            info_class: u32,
            info: *const c_void,
            info_len: u32,
        ) -> i32;
        fn AssignProcessToJobObject(job: isize, process: isize) -> i32;
        fn CloseHandle(handle: isize) -> i32;
    }

    pub(super) struct JobHandle(isize);

    impl JobHandle {
        pub(super) fn assign(&self, raw_process_handle: *mut c_void) -> bool {
            unsafe { AssignProcessToJobObject(self.0, raw_process_handle as isize) != 0 }
        }
    }

    impl Drop for JobHandle {
        fn drop(&mut self) {
            if self.0 != 0 {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    pub(super) fn create_kill_on_close_job() -> Option<JobHandle> {
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle == 0 {
            return None;
        }
        let job = JobHandle(handle);
        let mut info = JobObjectExtendedLimitInformation::default();
        info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = unsafe {
            SetInformationJobObject(
                job.0,
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
                (&info as *const JobObjectExtendedLimitInformation).cast::<c_void>(),
                std::mem::size_of::<JobObjectExtendedLimitInformation>() as u32,
            ) != 0
        };
        if ok {
            Some(job)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_scales_and_caps_safely() {
        assert_eq!(backoff_for_failure(0), Duration::from_secs(5));
        assert_eq!(backoff_for_failure(1), Duration::from_secs(15));
        assert_eq!(backoff_for_failure(2), Duration::from_secs(60));
        assert_eq!(backoff_for_failure(3), Duration::from_secs(300));
        assert_eq!(backoff_for_failure(99), Duration::from_secs(300));
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    #[test]
    fn windows_job_object_layout_and_creation_work() {
        assert_eq!(
            std::mem::size_of::<win_job::JobObjectExtendedLimitInformation>(),
            144,
            "Win32 x64 JOBOBJECT_EXTENDED_LIMIT_INFORMATION must be 144 bytes"
        );
        let job = win_job::create_kill_on_close_job();
        assert!(job.is_some(), "CreateJobObjectW + SetInformationJobObject must succeed on Windows");
    }
}
