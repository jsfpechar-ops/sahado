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

/// Explicit runtime identity flags passed by Core to every `--ops-worker` spawn
/// so a respawned worker can NEVER switch modes/DBs while Core stays on its
/// boot mode until restart.
pub const CORE_MODE_FLAG: &str = "--core-mode";
pub const CORE_MOCK_FLAG: &str = "--core-mock-hardware";
pub const CORE_DB_FLAG: &str = "--core-db";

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

fn flag_value(args: &[String], flag: &str) -> Option<String> {
    let mut iter = args.iter();
    while let Some(a) = iter.next() {
        if a == flag {
            return iter.next().cloned();
        }
    }
    None
}

/// Apply Core's active runtime identity (`--core-mode`, `--core-mock-hardware`,
/// `--core-db`) to the worker's loaded config and verify that the resolved DB
/// path matches Core's DB path before opening SQLite.
pub fn apply_and_verify_core_identity(cfg: &mut Config, args: &[String]) -> Result<(), String> {
    if let Some(mode) = flag_value(args, CORE_MODE_FLAG) {
        if mode != "playground" && mode != "production" {
            return Err(format!("neplatný režim jádra: {mode}"));
        }
        cfg.server.mode = mode;
    }
    if let Some(mock) = flag_value(args, CORE_MOCK_FLAG) {
        cfg.server.mock_hardware = mock == "true";
    }
    if let Some(expected_db) = flag_value(args, CORE_DB_FLAG) {
        let actual = cfg.db_path();
        let expected = std::path::PathBuf::from(&expected_db);
        if actual != expected {
            return Err(format!(
                "nesoulad databáze ops procesu ({}) oproti jádru ({})",
                actual.display(),
                expected.display()
            ));
        }
    }
    Ok(())
}

/// Reload ONLY certificate fields into Core's `state.config` (never touching
/// restart-only settings such as `vat`, `server.mode`, `server.mock_hardware`,
/// `server.bind`, or `server.port`), then reload the EET signer.
pub fn reload_cert_only(state: &AppState) -> bool {
    let Ok(fresh) = Config::load_with_overrides() else {
        return false;
    };
    let cert_changed = {
        let Ok(mut cur) = state.write_cfg() else {
            return false;
        };
        let changed = fresh.eet.cert_path != cur.eet.cert_path
            || fresh.eet.cert_password != cur.eet.cert_password
            || fresh.eet.eic != cur.eet.eic
            || fresh.eet.prev_cert_path != cur.eet.prev_cert_path
            || fresh.eet.prev_cert_password != cur.eet.prev_cert_password
            || fresh.eet.prev_eic != cur.eet.prev_eic;
        cur.eet.cert_path = fresh.eet.cert_path;
        cur.eet.cert_password = fresh.eet.cert_password;
        cur.eet.eic = fresh.eet.eic;
        cur.eet.prev_cert_path = fresh.eet.prev_cert_path;
        cur.eet.prev_cert_password = fresh.eet.prev_cert_password;
        cur.eet.prev_eic = fresh.eet.prev_eic;
        changed
    };
    if cert_changed {
        crate::reload_signer(state);
    }
    true
}

/// Reload live `/admin` overrides inside `--ops-worker` while explicitly
/// preserving EVERY restart-only setting (`server.mode`, `server.mock_hardware`,
/// `server.bind`, `server.port`, and `vat`).
pub fn reload_ops_config(state: &AppState) -> bool {
    let Ok(mut fresh) = Config::load_with_overrides() else {
        return false;
    };
    let cert_changed = {
        let Ok(mut cur) = state.write_cfg() else {
            return false;
        };
        preserve_restart_only_fields(&mut fresh, &cur);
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

fn preserve_restart_only_fields(fresh: &mut Config, active: &Config) {
    fresh.server.mode = active.server.mode.clone();
    fresh.server.mock_hardware = active.server.mock_hardware;
    fresh.server.bind = active.server.bind.clone();
    fresh.server.port = active.server.port;
    fresh.vat = active.vat.clone();
}

/// Runs inside `--ops-worker`: watches `settings_overrides.json` so `/admin`
/// edits saved by Core (cloud keys, SMTP, EET cert, auto-update, shop info)
/// take effect live in the isolated Ops process without activating restart-only
/// fields (mode, mock_hardware, VAT rates).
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
            if reload_ops_config(&state) {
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
        let identity = state.read_cfg().ok().map(|c| {
            (
                c.server.mode.clone(),
                c.server.mock_hardware,
                c.db_path().display().to_string(),
            )
        });
        let Some((core_mode, core_mock, core_db)) = identity else {
            tokio::time::sleep(Duration::from_secs(5)).await;
            continue;
        };
        let mut cmd = tokio::process::Command::new(&exe);
        cmd.arg(OPS_WORKER_FLAG)
            .arg(CORE_MODE_FLAG)
            .arg(&core_mode)
            .arg(CORE_MOCK_FLAG)
            .arg(if core_mock { "true" } else { "false" })
            .arg(CORE_DB_FLAG)
            .arg(&core_db);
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
                    // hot-reload ONLY Core's certificate fields + signer (never
                    // activating pending VAT rates or mode changes mid-shift).
                    let cur_seq = read_cert_seq(&state);
                    if cur_seq != last_cert_seq {
                        last_cert_seq = cur_seq;
                        if reload_cert_only(&state) {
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

    #[test]
    fn core_identity_pins_ops_worker_mode_and_rejects_db_mismatch() {
        let mut cfg = Config::load().unwrap();
        cfg.server.mode = "production".into();
        cfg.server.mock_hardware = false;
        let mut expected_cfg = cfg.clone();
        expected_cfg.server.mode = "playground".into();
        let expected_db = expected_cfg.db_path().display().to_string();

        let args = vec![
            "pos.exe".into(),
            OPS_WORKER_FLAG.into(),
            CORE_MODE_FLAG.into(),
            "playground".into(),
            CORE_MOCK_FLAG.into(),
            "true".into(),
            CORE_DB_FLAG.into(),
            expected_db,
        ];
        apply_and_verify_core_identity(&mut cfg, &args).unwrap();
        assert_eq!(cfg.server.mode, "playground");
        assert!(cfg.server.mock_hardware);

        let bad_args = vec![
            "pos.exe".into(),
            CORE_MODE_FLAG.into(),
            "playground".into(),
            CORE_DB_FLAG.into(),
            "wrong_other.db".into(),
        ];
        assert!(apply_and_verify_core_identity(&mut cfg, &bad_args).is_err());
    }

    #[test]
    fn preserve_restart_only_fields_keeps_vat_and_mode_unchanged_mid_shift() {
        let mut active = Config::load().unwrap();
        active.server.mode = "playground".into();
        active.server.mock_hardware = true;
        active.vat.basic_rate = 21;
        active.vat.reduced_rate = 12;

        let mut fresh = active.clone();
        fresh.server.mode = "production".into();
        fresh.server.mock_hardware = false;
        fresh.vat.basic_rate = 23;
        fresh.vat.reduced_rate = 10;
        fresh.eet.cert_path = "certs/new.p12".into();

        preserve_restart_only_fields(&mut fresh, &active);
        assert_eq!(fresh.server.mode, "playground");
        assert!(fresh.server.mock_hardware);
        assert_eq!(fresh.vat.basic_rate, 21);
        assert_eq!(fresh.vat.reduced_rate, 12);
        assert_eq!(fresh.eet.cert_path, "certs/new.p12");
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
