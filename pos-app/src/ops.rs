//! Structured diagnostics (brief 01): every background failure gets a stable
//! machine-readable error code persisted in SQLite (ops_events ring buffer +
//! ops_status last-known-state table), so /admin can show health and events
//! via /api/admin/ops and /api/admin/ops/events.
//!
//! All writes go through the existing `state.db` mutex, synchronous and tiny
//! (single INSERT / UPSERT), so they can never block checkout meaningfully.

use crate::db::now_rfc3339;
use crate::AppState;
use rusqlite::params;
use serde_json::{json, Value};
use std::sync::Arc;
use time::OffsetDateTime;

/// Auto-enable low-spec mode on machines with <= 6 GiB physical RAM (e.g. the
/// 4 GB Dell OptiPlex 790 shop PC) when `POS_LOWSPEC` is not set explicitly.
const LOWSPEC_AUTO_RAM_BYTES: u64 = 6 * 1024 * 1024 * 1024;

/// Total and available physical RAM in bytes `(total, available)`, or None if unavailable.
#[cfg(windows)]
pub fn memory_status_bytes() -> Option<(u64, u64)> {
    #[repr(C)]
    struct MemoryStatusEx {
        dw_length: u32,
        dw_memory_load: u32,
        ull_total_phys: u64,
        ull_avail_phys: u64,
        ull_total_page_file: u64,
        ull_avail_page_file: u64,
        ull_total_virtual: u64,
        ull_avail_virtual: u64,
        ull_avail_extended_virtual: u64,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalMemoryStatusEx(buf: *mut MemoryStatusEx) -> i32;
    }
    let mut st = MemoryStatusEx {
        dw_length: std::mem::size_of::<MemoryStatusEx>() as u32,
        dw_memory_load: 0,
        ull_total_phys: 0,
        ull_avail_phys: 0,
        ull_total_page_file: 0,
        ull_avail_page_file: 0,
        ull_total_virtual: 0,
        ull_avail_virtual: 0,
        ull_avail_extended_virtual: 0,
    };
    let ok = unsafe { GlobalMemoryStatusEx(&mut st) };
    (ok != 0 && st.ull_total_phys > 0).then_some((st.ull_total_phys, st.ull_avail_phys))
}

#[cfg(not(windows))]
pub fn memory_status_bytes() -> Option<(u64, u64)> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let mut total = None;
    let mut avail = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total = rest.split_whitespace().next()?.parse::<u64>().ok().map(|kb| kb * 1024);
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            avail = rest.split_whitespace().next()?.parse::<u64>().ok().map(|kb| kb * 1024);
        }
    }
    let t = total?;
    Some((t, avail.unwrap_or(t)))
}

/// Total physical RAM in bytes, or None if unavailable.
pub fn total_ram_bytes() -> Option<u64> {
    memory_status_bytes().map(|(t, _)| t)
}

/// Available (free/reclaimable) physical RAM in bytes, or None if unavailable.
pub fn available_ram_bytes() -> Option<u64> {
    memory_status_bytes().map(|(_, a)| a)
}

/// Resident working-set RAM used by this `pos.exe` process in bytes, or None if unavailable.
#[cfg(windows)]
pub fn process_rss_bytes() -> Option<u64> {
    #[repr(C)]
    struct ProcessMemoryCounters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut core::ffi::c_void;
        fn K32GetProcessMemoryInfo(
            process: *mut core::ffi::c_void,
            ppsmem_counters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
    }
    let mut pmc = ProcessMemoryCounters {
        cb: std::mem::size_of::<ProcessMemoryCounters>() as u32,
        page_fault_count: 0,
        peak_working_set_size: 0,
        working_set_size: 0,
        quota_peak_paged_pool_usage: 0,
        quota_paged_pool_usage: 0,
        quota_peak_non_paged_pool_usage: 0,
        quota_non_paged_pool_usage: 0,
        pagefile_usage: 0,
        peak_pagefile_usage: 0,
    };
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) };
    (ok != 0 && pmc.working_set_size > 0).then_some(pmc.working_set_size as u64)
}

#[cfg(target_os = "linux")]
pub fn process_rss_bytes() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/self/status").ok()?;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            return rest.split_whitespace().next()?.parse::<u64>().ok().map(|kb| kb * 1024);
        }
    }
    None
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn process_rss_bytes() -> Option<u64> {
    None
}

static BOOT_INSTANT: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

/// Record process start time so `uptime_secs()` measures elapsed runtime from boot.
pub fn init_boot_time() {
    let _ = BOOT_INSTANT.get_or_init(std::time::Instant::now);
}

/// Whole seconds since `init_boot_time()` (or first call).
pub fn uptime_secs() -> u64 {
    BOOT_INSTANT.get_or_init(std::time::Instant::now).elapsed().as_secs()
}

/// System-wide CPU usage percentage (0.0..=100.0) since the previous call, or None on first call.
#[cfg(windows)]
pub fn cpu_usage_pct() -> Option<f64> {
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct FileTime {
        lo: u32,
        hi: u32,
    }
    impl FileTime {
        fn as_u64(self) -> u64 {
            ((self.hi as u64) << 32) | (self.lo as u64)
        }
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemTimes(idle: *mut FileTime, kernel: *mut FileTime, user: *mut FileTime) -> i32;
    }
    let mut idle = FileTime { lo: 0, hi: 0 };
    let mut kernel = FileTime { lo: 0, hi: 0 };
    let mut user = FileTime { lo: 0, hi: 0 };
    let ok = unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) };
    if ok == 0 {
        return None;
    }
    let cur = (idle.as_u64(), kernel.as_u64(), user.as_u64());
    static PREV: std::sync::Mutex<Option<(u64, u64, u64)>> = std::sync::Mutex::new(None);
    let prev = {
        let mut g = PREV.lock().ok()?;
        let old = *g;
        *g = Some(cur);
        old?
    };
    let d_idle = cur.0.saturating_sub(prev.0);
    let d_kernel = cur.1.saturating_sub(prev.1);
    let d_user = cur.2.saturating_sub(prev.2);
    // On Windows, kernel time includes idle time.
    let total = d_kernel.saturating_add(d_user);
    if total == 0 {
        return None;
    }
    let busy = total.saturating_sub(d_idle);
    Some(((busy as f64 / total as f64) * 100.0).clamp(0.0, 100.0))
}

#[cfg(target_os = "linux")]
pub fn cpu_usage_pct() -> Option<f64> {
    let text = std::fs::read_to_string("/proc/stat").ok()?;
    let line = text.lines().next()?.strip_prefix("cpu ")?;
    let nums: Vec<u64> = line.split_whitespace().filter_map(|s| s.parse().ok()).collect();
    let idle = nums.get(3).copied()?.saturating_add(nums.get(4).copied().unwrap_or(0));
    let total: u64 = nums.iter().copied().sum();
    static PREV: std::sync::Mutex<Option<(u64, u64)>> = std::sync::Mutex::new(None);
    let prev = {
        let mut g = PREV.lock().ok()?;
        let old = *g;
        *g = Some((idle, total));
        old?
    };
    let d_idle = idle.saturating_sub(prev.0);
    let d_total = total.saturating_sub(prev.1);
    if d_total == 0 {
        return None;
    }
    let busy = d_total.saturating_sub(d_idle);
    Some(((busy as f64 / d_total as f64) * 100.0).clamp(0.0, 100.0))
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn cpu_usage_pct() -> Option<f64> {
    None
}

/// Free and total disk space `(free_bytes, total_bytes)` for the volume holding `path`.
#[cfg(windows)]
pub fn disk_space_bytes(path: &std::path::Path) -> Option<(u64, u64)> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDiskFreeSpaceExW(
            dir: *const u16,
            free_bytes_available: *mut u64,
            total_bytes: *mut u64,
            total_free_bytes: *mut u64,
        ) -> i32;
    }
    let target = if path.is_dir() {
        path
    } else {
        path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."))
    };
    let wide: Vec<u16> = target.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut avail = 0u64;
    let mut total = 0u64;
    let mut free = 0u64;
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut free) };
    (ok != 0 && total > 0).then_some((avail, total))
}

#[cfg(not(windows))]
pub fn disk_space_bytes(_path: &std::path::Path) -> Option<(u64, u64)> {
    None
}

/// Whole seconds since the host OS booted.
#[cfg(windows)]
pub fn os_uptime_secs() -> Option<u64> {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetTickCount64() -> u64;
    }
    Some(unsafe { GetTickCount64() } / 1000)
}

#[cfg(not(windows))]
pub fn os_uptime_secs() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/uptime").ok()?;
    text.split_whitespace().next()?.parse::<f64>().ok().map(|s| s.max(0.0) as u64)
}

/// Number of open OS handles (Windows) or file descriptors (Linux) held by `pos.exe`.
#[cfg(windows)]
pub fn process_handle_count() -> Option<u32> {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut core::ffi::c_void;
        fn GetProcessHandleCount(process: *mut core::ffi::c_void, count: *mut u32) -> i32;
    }
    let mut count = 0u32;
    let ok = unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut count) };
    (ok != 0).then_some(count)
}

#[cfg(not(windows))]
pub fn process_handle_count() -> Option<u32> {
    std::fs::read_dir("/proc/self/fd").ok().map(|rd| rd.count() as u32)
}

/// True when `POS_LOWSPEC` is truthy, or when `POS_LOWSPEC` is unset and the
/// host has <= 6 GiB physical RAM (weak-hardware profile, brief 06).
/// Read once per process.
pub fn lowspec() -> bool {
    static LOWSPEC: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *LOWSPEC.get_or_init(|| match std::env::var("POS_LOWSPEC") {
        Ok(v) if !v.trim().is_empty() => parse_truthy(&v),
        _ => total_ram_bytes()
            .map(|b| b <= LOWSPEC_AUTO_RAM_BYTES)
            .unwrap_or(false),
    })
}

fn parse_truthy(v: &str) -> bool {
    matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes")
}

/// Parse "HH:MM" into minutes since midnight. Malformed input -> None.
fn parse_hhmm(s: &str) -> Option<u32> {
    let (h, m) = s.trim().split_once(':')?;
    let h: u32 = h.parse().ok()?;
    let m: u32 = m.parse().ok()?;
    if h > 23 || m > 59 {
        return None;
    }
    Some(h * 60 + m)
}

/// True when local time-of-day is inside [start, end) (end exclusive).
/// Handles overnight windows (e.g. 23:00–02:00). Malformed strings -> false.
pub fn in_maintenance_window(now_local: OffsetDateTime, start: &str, end: &str) -> bool {
    let (Some(s), Some(e)) = (parse_hhmm(start), parse_hhmm(end)) else {
        return false;
    };
    let t = now_local.hour() as u32 * 60 + now_local.minute() as u32;
    if s == e {
        return false; // empty window
    }
    if s < e {
        s <= t && t < e
    } else {
        // overnight wrap: 23:00-02:00 covers t >= 23:00 or t < 02:00
        t >= s || t < e
    }
}

/// Free bytes on the volume holding `path`, or None when it cannot be determined.
#[cfg(windows)]
fn free_space_bytes(path: &std::path::Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetDiskFreeSpaceExW(
            dir: *const u16,
            avail: *mut u64,
            total: *mut u64,
            free: *mut u64,
        ) -> i32;
    }
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut avail = 0u64;
    let ok = unsafe {
        GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, std::ptr::null_mut(), std::ptr::null_mut())
    };
    (ok != 0).then_some(avail)
}

#[cfg(not(windows))]
fn free_space_bytes(path: &std::path::Path) -> Option<u64> {
    let path_str = path.to_string_lossy().to_string();
    let out = std::process::Command::new("df")
        .args(["-k", &path_str])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().nth(1)?;
    // df -k: Filesystem 1K-blocks Used Available Use% Mounted
    let avail_kb: u64 = line.split_whitespace().nth(3)?.parse().ok()?;
    Some(avail_kb * 1024)
}

/// Run `PRAGMA quick_check` in a background blocking thread on its own read
/// connection (when on disk) so a large database never holds up HTTP startup
/// or checkout. Failures set `ops_status("db", "error", ...)` and turn the
/// cashier traffic light red.
pub fn spawn_boot_db_check(state: Arc<AppState>) {
    tokio::task::spawn_blocking(move || {
        run_boot_db_check_sync(&state);
    });
}

pub fn run_boot_db_check_sync(state: &Arc<AppState>) {
    let db_path = state.read_cfg().ok().map(|c| c.db_path());
    let res: Result<String, String> = match db_path.filter(|p| p.is_file()).map(|p| crate::db::open(&p)) {
        Some(Ok(own)) => own
            .query_row("PRAGMA quick_check", [], |r| r.get(0))
            .map_err(|e| e.to_string()),
        _ => match state.lock_db() {
            Ok(db) => db
                .query_row("PRAGMA quick_check", [], |r| r.get(0))
                .map_err(|e| e.to_string()),
            Err(e) => Err(e),
        },
    };
    match res {
        Ok(v) if v == "ok" => {
            tracing::info!("boot self-check: db quick_check ok");
            set_status(state, "db", "ok", None, "quick_check OK");
        }
        other => {
            let msg = format!("quick_check: {:?}", other);
            tracing::error!("boot self-check: db quick_check FAILED: {msg}");
            set_status(state, "db", "error", Some(Code::OpsBootCheckFail.as_str()), &msg);
            record(
                state,
                "error",
                Code::OpsBootCheckFail.as_str(),
                "db",
                &format!("boot self-check selhal: {msg}"),
            );
        }
    }
}

/// Fast local boot self-checks (EET cert, free disk, free RAM) that complete
/// in a few milliseconds without blocking HTTP startup. The full SQLite
/// `PRAGMA quick_check` runs in the background via `spawn_boot_db_check` so a
/// multi-gigabyte database never delays startup past the watchdog timeout (P1-4).
pub fn boot_self_check_fast(state: &Arc<AppState>) {
    // 1. DB integrity: mark pending here; `spawn_boot_db_check` updates it.
    set_status(state, "db", "ok", None, "kontrola databáze probíhá…");

    // 2. EET cert: missing signer -> EET_CERT_MISSING; EIČ/CA/validity mismatch -> EET_CERT_INVALID;
    //    expiring soon although it should have renewed itself -> warn.
    {
        let signer_opt = state.read_signer().ok().and_then(|g| g.clone());
        let cfg_snap = state.read_cfg().ok().map(|c| c.clone());
        let configured_eic = cfg_snap.as_ref().map(|c| c.eet.eic.clone()).unwrap_or_default();
        let now = OffsetDateTime::now_utc().unix_timestamp();
        if let Some(signer) = signer_opt {
            let trust_ok = cfg_snap.as_ref().is_some_and(|cfg| {
                let trust = signer.cert_trust(cfg, now);
                if cfg.is_playground() {
                    matches!(trust, crate::eet::p12val::CertTrust::Production | crate::eet::p12val::CertTrust::Playground)
                } else {
                    trust == crate::eet::p12val::CertTrust::Production
                }
            });
            if !signer.is_valid_at(now) {
                let msg = "nahraný EET certifikát není v době platnosti";
                tracing::error!("boot self-check: {msg}");
                set_status(state, "eet_signer", "error", Some(Code::EetCertInvalid.as_str()), msg);
                record(state, "error", Code::EetCertInvalid.as_str(), "eet", &format!("boot self-check: {msg}"));
            } else if !trust_ok {
                let msg = "nahraný EET certifikát není vydán důvěryhodnou autoritou CA EET pro tento režim";
                tracing::error!("boot self-check: {msg}");
                set_status(state, "eet_signer", "error", Some(Code::EetCertInvalid.as_str()), msg);
                record(state, "error", Code::EetCertInvalid.as_str(), "eet", &format!("boot self-check: {msg}"));
            } else if !signer.matches_eic(&configured_eic) {
                let cn_desc = signer.subject_cn().unwrap_or_else(|| "neznámé".into());
                let msg = format!(
                    "EIČ v nastavení ({configured_eic}) neodpovídá certifikátu ({cn_desc})"
                );
                tracing::error!("boot self-check: {msg}");
                set_status(state, "eet_signer", "error", Some(Code::EetCertInvalid.as_str()), &msg);
                record(state, "error", Code::EetCertInvalid.as_str(), "eet", &format!("boot self-check: {msg}"));
            } else {
                let cert_not_after: Option<String> = state.lock_db().ok().and_then(|db| {
                    db.query_row("SELECT cert_not_after FROM eet_config WHERE id=1", [], |r| r.get(0))
                        .unwrap_or(None)
                });
                if let Some(na) = cert_not_after {
                    if let Ok(d) = OffsetDateTime::parse(&na, &time::format_description::well_known::Rfc3339) {
                        let days_left = (d.unix_timestamp() - now) / 86400;
                        if days_left <= crate::eet::renewal::WARN_DAYS {
                            let msg = format!("EET certifikát expiruje za {days_left} dní");
                            tracing::warn!("boot self-check: {msg}");
                            set_status(state, "eet_signer", "warn", Some(Code::EetCertExpiry.as_str()), &msg);
                            record(state, "warn", Code::EetCertExpiry.as_str(), "eet", &format!("boot self-check: {msg}"));
                        } else {
                            tracing::info!("boot self-check: EET cert locally verified ({days_left} days left)");
                            set_status(state, "eet_signer", "ok", None, &format!("certifikát místně ověřen (CA EET, {days_left} dní do expirace)"));
                        }
                    }
                }
            }
        } else {
            tracing::warn!("boot self-check: no EET signer loaded (EET_CERT_MISSING)");
            set_status(state, "eet_signer", "error", Some(Code::EetCertMissing.as_str()), "nebyl načten žádný platný EET certifikát");
            record(state, "error", Code::EetCertMissing.as_str(), "eet", "boot self-check: žádný platný EET certifikát není načten");
        }
    }

    // 3. Free disk space on the data_dir volume.
    if let Some((level, msg)) = check_disk_space(state) {
        record(state, level, Code::OpsBootCheckFail.as_str(), "disk", &format!("boot self-check: {msg}"));
    }

    // 4. Available RAM check: warn < 350 MB, error < 150 MB (critical on 4 GB shop PCs).
    check_memory_health(state);
}

/// Full self-check (brief 03): local checks plus live hardware presence probe.
/// Every failure becomes an ops_status row + ops_events record — never a crash.
pub fn boot_self_check(state: &Arc<AppState>) {
    boot_self_check_fast(state);
    // 5. Configured POS hardware presence (warns if a USB/TCP printer
    //    or COM pole display is unplugged so /admin spots loose cables).
    check_hardware_health(state);
}

fn disk_space_problem(free_bytes: u64) -> Option<(&'static str, String)> {
    let mb = free_bytes / (1024 * 1024);
    match mb {
        0..=99 => Some(("error", format!("na disku došlo místo: {mb} MB volných (< 100 MB)"))),
        100..=499 => Some(("warn", format!("málo místa na disku: {mb} MB volných (< 500 MB)"))),
        _ => None,
    }
}

/// Refreshes the `disk` status and returns the problem, if there is one.
pub fn check_disk_space(state: &AppState) -> Option<(&'static str, String)> {
    let data_dir = state.read_cfg().map(|cfg| cfg.resolve_path(&cfg.paths.data_dir)).ok()?;
    let Some(free) = free_space_bytes(&data_dir) else {
        set_status(state, "disk", "ok", None, "volné místo nezjištěno (přeskočeno)");
        return None;
    };
    let problem = disk_space_problem(free);
    match &problem {
        Some((level, msg)) => set_status(state, "disk", level, Some(Code::OpsBootCheckFail.as_str()), msg),
        None => set_status(state, "disk", "ok", None, &format!("{} MB volno", free / (1024 * 1024))),
    }
    problem
}

/// Windows reports 0 = healthy, 1 = the drive predicts a failure, 2 = failing.
/// Other numbers mean it does not know.
fn worst_disk_health(output: &str) -> Option<u8> {
    output.split_whitespace().filter_map(|v| v.parse().ok()).filter(|v| *v <= 2).max()
}

/// The drives' own verdict (SMART) as Windows sees it. USB sticks (bus type 7) are left out.
#[cfg(windows)]
async fn read_disk_health() -> Option<u8> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const SCRIPT: &str = "Get-CimInstance -Namespace root/Microsoft/Windows/Storage -ClassName MSFT_PhysicalDisk | Where-Object BusType -ne 7 | ForEach-Object { [int]$_.HealthStatus }";
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let exe = std::path::PathBuf::from(root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let run = tokio::process::Command::new(exe)
        .args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT])
        .creation_flags(CREATE_NO_WINDOW)
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(std::time::Duration::from_secs(60), run).await.ok()?.ok()?;
    worst_disk_health(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(not(windows))]
async fn read_disk_health() -> Option<u8> {
    None
}

async fn check_disk_health(state: &AppState) {
    let (level, msg) = match read_disk_health().await {
        Some(0) => ("ok", "disk je v pořádku"),
        Some(1) => ("warn", "disk hlásí, že brzy selže"),
        Some(_) => ("error", "disk selhává"),
        None => ("ok", "stav disku se nepodařilo zjistit"),
    };
    set_status(state, "disk_health", level, None, msg);
}

/// Quiet notes for the light. None of them stops selling, so none may hide a red one.
fn background_warning(
    level: &str,
    clock_wrong: bool,
    disk_failing: bool,
    backup_broken: bool,
) -> Option<(&'static str, &'static str)> {
    // A wrong clock also breaks the connection to the tax office, so it goes before
    // the other amber messages: it is their cause.
    if clock_wrong && level != "error" {
        return Some((
            "Zkontrolujte čas v počítači",
            "Prodávejte dál, ale na účtenkách je špatné datum nebo čas. Opravte ho v nastavení Windows, nebo zavolejte technika.",
        ));
    }
    if level != "ok" {
        return None;
    }
    if disk_failing {
        return Some(("Disk v počítači odchází", "Prodávejte dál a zavolejte technika. Disk je potřeba brzy vyměnit."));
    }
    backup_broken.then_some(("Zálohu nejde obnovit", "Prodávejte dál a zavolejte technika."))
}

pub fn check_memory_health(state: &Arc<AppState>) {
    match available_ram_bytes() {
        Some(avail) if avail < 150 * 1024 * 1024 => {
            let mb = avail / (1024 * 1024);
            let msg = format!("kriticky málo volné RAM: {mb} MB (< 150 MB)");
            set_status(state, "ram", "error", Some(Code::OpsBootCheckFail.as_str()), &msg);
        }
        Some(avail) if avail < 350 * 1024 * 1024 => {
            let mb = avail / (1024 * 1024);
            let msg = format!("málo volné RAM: {mb} MB (< 350 MB)");
            set_status(state, "ram", "warn", Some(Code::OpsBootCheckFail.as_str()), &msg);
        }
        Some(avail) => {
            let mb = avail / (1024 * 1024);
            set_status(state, "ram", "ok", None, &format!("{mb} MB volné RAM"));
        }
        None => {}
    }
}

/// Extract `host:port` from an http/https endpoint URL for a lightweight TCP reachability probe.
pub fn parse_endpoint_host_port(url: &str) -> Option<String> {
    let (default_port, rest) = if let Some(r) = url.trim().strip_prefix("https://") {
        (443u16, r)
    } else {
        (80u16, url.trim().strip_prefix("http://")?)
    };
    let authority = rest.split('/').next()?.trim();
    if authority.is_empty() {
        return None;
    }
    if authority.contains(':') {
        Some(authority.to_string())
    } else {
        Some(format!("{authority}:{default_port}"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EetLink {
    Ok,
    ServerDown,
    NoInternet,
}

/// `server_trouble`: the server accepts connections but did not process the last receipt.
async fn eet_link(host_port: &str, server_trouble: bool, internet: [&str; 2]) -> EetLink {
    let connected = matches!(
        tokio::time::timeout(
            std::time::Duration::from_secs(3),
            tokio::net::TcpStream::connect(host_port),
        )
        .await,
        Ok(Ok(_))
    );
    match (connected, server_trouble) {
        (true, false) => EetLink::Ok,
        (true, true) => EetLink::ServerDown,
        (false, _) if crate::clock::internet_works(internet).await => EetLink::ServerDown,
        (false, _) => EetLink::NoInternet,
    }
}

/// Connectivity check of the configured EET host, so the cashier's status label
/// tells about an outage even before the next sale.
pub async fn probe_eet_connectivity(state: &Arc<AppState>) -> bool {
    let Ok(endpoint) = state.read_cfg().map(|c| c.eet_endpoint().to_string()) else {
        return false;
    };
    let Some(host_port) = parse_endpoint_host_port(&endpoint) else {
        return false;
    };
    let link = eet_link(
        &host_port,
        crate::eet::worker::server_trouble_db(state),
        crate::clock::TIME_SOURCES,
    )
    .await;
    let (level, code, msg) = match link {
        EetLink::Ok => ("ok", None, format!("připojení k EET OK ({host_port})")),
        EetLink::ServerDown => (
            "warn",
            Some(Code::EetServerDown.as_str()),
            format!("internet funguje, server EET neodpovídá ({host_port})"),
        ),
        EetLink::NoInternet => {
            // What failed without internet says nothing about the server.
            crate::eet::worker::note_server_trouble_db(state, false);
            ("warn", Some(Code::EetSendFail.as_str()), format!("internet nefunguje ({host_port})"))
        }
    };
    set_status(state, "eet_online", level, code, &msg);
    link == EetLink::Ok
}

/// Pure traffic-light decision for the cashier top-bar pill (easy to unit-test).
#[allow(clippy::too_many_arguments)]
pub fn evaluate_traffic_light(
    signer_loaded: bool,
    unsent_count: i64,
    failed_count: i64,
    hours_left_48h: Option<i64>,
    link: EetLink,
    db_level: &str,
    ram_level: &str,
    disk_level: &str,
    hw_level: &str,
    cert_level: &str,
) -> (&'static str, String, String) {
    // --- RED: compliance or crash risk ---
    if db_level == "error" {
        return ("error", "Neprodávejte, zavolejte technika".into(), "Uložená data pokladny jsou poškozená. Neprodávejte a zavolejte technika.".into());
    }
    if ram_level == "error" {
        return ("error", "Restartujte počítač".into(), "Počítač je přetížený. Dokončete prodej, počítač vypněte a znovu zapněte.".into());
    }
    if disk_level == "error" {
        return ("error", "Počítač je plný".into(), "V počítači došlo místo a účtenky by se nemusely uložit. Zavolejte technika.".into());
    }
    if !signer_loaded {
        return ("error", "Chybí certifikát EET".into(), "Účtenky se teď neodesílají na finanční úřad. Zavolejte technika.".into());
    }
    if cert_level == "error" {
        return (
            "error",
            "Chyba certifikátu EET".into(),
            "Certifikát EET neodpovídá nastavenému EIČ nebo je neplatný. Zkontrolujte nastavení EET nebo zavolejte technika.".into(),
        );
    }
    if failed_count > 0 {
        return (
            "error",
            format!("EET odmítlo účtenky: {failed_count}"),
            "Prodávat můžete dál. Finanční úřad některé účtenky nepřijal. Důvod a tlačítko Odeslat znovu najdete v Dnešním přehledu.".into(),
        );
    }
    if let Some(h) = hours_left_48h {
        if h <= 6 && link == EetLink::ServerDown {
            return (
                "error",
                format!("Server EET nejde, zbývá {h} h"),
                format!("Internet funguje, ale server finančního úřadu neodpovídá. Účtenky čekají na odeslání: {unsent_count}. Zavolejte technika."),
            );
        }
        if h <= 6 {
            return (
                "error",
                format!("Zapněte internet, zbývá {h} h"),
                format!("Účtenky čekají na odeslání: {unsent_count}. Musí odejít do {h} h. Zkontrolujte internet, nebo zavolejte technika."),
            );
        }
    }

    // --- AMBER: 48h offline clock running or non-fatal warning ---
    if unsent_count > 0 {
        let h = hours_left_48h.unwrap_or(48);
        if link == EetLink::ServerDown {
            return (
                "warn",
                "Server EET nejde, prodávejte dál".into(),
                format!("Prodávejte dál. Internet funguje, ale server finančního úřadu neodpovídá. Účtenky čekají na odeslání: {unsent_count}. Odešlou se samy, zbývá {h} h."),
            );
        }
        return (
            "warn",
            if link == EetLink::NoInternet { "Internet nejde, prodávejte dál".into() } else { format!("Odesílám účtenky: {unsent_count}") },
            format!("Prodávejte dál. Účtenky čekají na odeslání: {unsent_count}. Odešlou se samy, zbývá {h} h. Zkontrolujte internet."),
        );
    }
    if link == EetLink::ServerDown {
        return (
            "warn",
            "Server EET nejde, prodávejte dál".into(),
            "Prodávejte dál. Internet funguje, ale server finančního úřadu neodpovídá. Účtenky se odešlou samy, až zase půjde.".into(),
        );
    }
    if link == EetLink::NoInternet {
        return (
            "warn",
            "Internet nejde, prodávejte dál".into(),
            "Prodávejte dál. Účtenky se odešlou samy, až internet zase půjde.".into(),
        );
    }
    if ram_level == "warn" {
        return ("warn", "Zavřete ostatní programy".into(), "Počítač je pomalý. Zavřete ostatní programy.".into());
    }
    if disk_level == "warn" {
        return ("warn", "V počítači dochází místo".into(), "Prodávejte dál a zavolejte technika.".into());
    }
    if hw_level != "ok" {
        return ("warn", "Zkontrolujte tiskárnu".into(), "Tiskárna nebo displej nereaguje. Zkontrolujte kabel, papír a zapnutí.".into());
    }
    if cert_level == "warn" {
        return ("warn", "Certifikát EET brzy skončí".into(), "Prodávejte dál. Do 14 dnů je potřeba nový certifikát, zavolejte technika.".into());
    }

    // --- GREEN: all good ---
    ("ok", "Vše v pořádku".into(), "Pokladna, internet i tiskárna fungují.".into())
}

/// Build the live traffic-light JSON object served to the cashier top bar.
pub fn traffic_light_signal(state: &Arc<AppState>) -> Value {
    let signer_loaded = state.read_signer().is_ok_and(|g| g.is_some());
    let (unsent_count, failed_count, oldest_created, levels) = {
        let Ok(db) = state.lock_db() else {
            return json!({
                "level": "error",
                "title": "Chyba databáze",
                "detail": "Restartujte pokladnu nebo zavolejte podporu.",
                "unsent_count": 0,
                "failed_count": 0,
                "hours_left_48h": null,
            });
        };
        let unsent: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM eet_outbox WHERE status IN ('pending','retry','waiting_for_cert')",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let failed: i64 = db
            .query_row("SELECT COUNT(*) FROM eet_outbox WHERE status='failed'", [], |r| r.get(0))
            .unwrap_or(0);
        let oldest: Option<String> = db
            .query_row(
                "SELECT MIN(created_at) FROM eet_outbox WHERE status IN ('pending','retry','waiting_for_cert')",
                [],
                |r| r.get(0),
            )
            .unwrap_or(None);
        let get_lvl = |k: &str| -> Option<String> {
            db.query_row("SELECT level FROM ops_status WHERE key=?1", params![k], |r| r.get(0)).ok()
        };
        let eet_warning: Option<(String, String)> = db
            .query_row(
                "SELECT level, message FROM ops_status WHERE key='eet_warning'",
                [],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .ok();
        let server_down = db
            .query_row("SELECT code FROM ops_status WHERE key='eet_online'", [], |r| r.get::<_, Option<String>>(0))
            .is_ok_and(|c| c.as_deref() == Some(Code::EetServerDown.as_str()));
        let lvls = (
            (get_lvl("eet_online"), server_down),
            get_lvl("db").unwrap_or_else(|| "ok".into()),
            get_lvl("ram").unwrap_or_else(|| "ok".into()),
            get_lvl("disk").unwrap_or_else(|| "ok".into()),
            get_lvl("hardware").unwrap_or_else(|| "ok".into()),
            get_lvl("eet_signer").unwrap_or_else(|| "ok".into()),
            eet_warning,
        );
        (unsent, failed, oldest, lvls)
    };

    let hours_left_48h = if unsent_count > 0 {
        oldest_created
            .as_deref()
            .and_then(|s| OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339).ok())
            .map(|dt| {
                let age_secs = (OffsetDateTime::now_utc().unix_timestamp() - dt.unix_timestamp()).max(0);
                (48 * 3600 - age_secs).max(0) / 3600
            })
            .or(Some(48))
    } else {
        None
    };

    let eet_online = levels.0 .0.as_deref().map(|l| l == "ok");
    let link = match (eet_online, levels.0 .1) {
        (Some(false), true) => EetLink::ServerDown,
        (Some(false), false) => EetLink::NoInternet,
        _ => EetLink::Ok,
    };
    let (mut level, mut label, mut detail) = evaluate_traffic_light(
        signer_loaded,
        unsent_count,
        failed_count,
        hours_left_48h,
        link,
        &levels.1,
        &levels.2,
        &levels.3,
        &levels.4,
        &levels.5,
    );
    if level != "error" {
        if let Some((w_lvl, w_detail)) = levels.6.as_ref() {
            if w_lvl == "error" {
                level = "error";
                label = "Varování EET od úřadu".into();
                detail = format!(
                    "Finanční správa hlásí varování u odeslané účtenky ({w_detail}). Zkontrolujte EIČ a nastavení EET nebo zavolejte technika."
                );
            }
        }
    }
    let (clock_wrong, disk_failing, backup_broken) = state
        .lock_db()
        .map(|db| {
            let level_of = |key: &str| -> String {
                db.query_row("SELECT level FROM ops_status WHERE key=?1", params![key], |r| r.get(0))
                    .unwrap_or_else(|_| "ok".into())
            };
            let last_sale: Option<String> =
                db.query_row("SELECT ts FROM sales ORDER BY id DESC LIMIT 1", [], |r| r.get(0)).ok();
            (
                level_of("clock") != "ok"
                    || crate::clock::looks_behind(last_sale.as_deref(), OffsetDateTime::now_utc().unix_timestamp()),
                level_of("disk_health") != "ok",
                level_of("backup_test") == "error",
            )
        })
        .unwrap_or_default();
    if let Some((l, d)) = background_warning(level, clock_wrong, disk_failing, backup_broken) {
        level = "warn";
        label = l.into();
        detail = d.into();
    }
    let ram_avail_mb = available_ram_bytes().map(|b| b / (1024 * 1024));
    // Shown on the selling screen even when a more urgent message holds the light.
    let hardware_alert = missing_device_label(state);
    let (label, detail) = match &hardware_alert {
        Some(missing) if label == "Zkontrolujte tiskárnu" => (
            missing.clone(),
            "Zkontrolujte kabel, papír a zapnutí. Po výměně zařízení ho vyberte v Nastavení.".to_string(),
        ),
        _ => (label, detail),
    };
    json!({
        "hardware_alert": hardware_alert,
        "level": level,
        "label": label,
        "detail": detail,
        "eet_online": eet_online,
        "signer_loaded": signer_loaded,
        "unsent_count": unsent_count,
        "failed_count": failed_count,
        "hours_left_48h": hours_left_48h,
        "ram_avail_mb": ram_avail_mb,
    })
}

/// Per-device hardware health record for `hw_printer`, `hw_drawer`, `hw_pole`, `hw_scanner`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceHealth {
    pub key: &'static str,
    pub level: &'static str,
    pub code: Option<&'static str>,
    pub message: String,
}

/// Evaluate each configured peripheral individually against a live OS scan
/// using strict COM/USB identity verification (never falls back to a different
/// adapter or an unverified COM name).
pub fn evaluate_hardware_devices(
    hw: &crate::config::HardwareCfg,
    mock_hardware: bool,
    scan: &crate::hardware::discovery::HardwareScanResult,
) -> Vec<DeviceHealth> {
    if mock_hardware {
        return vec![
            DeviceHealth { key: "hw_printer", level: "ok", code: None, message: "mock režim".into() },
            DeviceHealth { key: "hw_drawer", level: "ok", code: None, message: "mock režim".into() },
            DeviceHealth { key: "hw_pole", level: "ok", code: None, message: "mock režim".into() },
            DeviceHealth { key: "hw_scanner", level: "ok", code: None, message: "mock režim".into() },
        ];
    }

    let check_serial = |port: &str,
                        vid: Option<u16>,
                        pid: Option<u16>,
                        sn: Option<&str>,
                        loc: Option<&str>|
     -> Result<String, String> {
        crate::hardware::discovery::resolve_serial_port_strict_from(
            crate::hardware::discovery::SerialIdentity {
                configured_port: port,
                vid,
                pid,
                serial: sn,
                location: loc,
            },
            &scan.serial_ports,
        )
    };

    // 1. Printer
    let printer = match hw.printer_transport.as_str() {
        "none" => DeviceHealth {
            key: "hw_printer",
            level: "ok",
            code: None,
            message: "vypnuto (bez tiskárny)".into(),
        },
        "windows_spooler" => match scan
            .windows_printers
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(&hw.printer_port))
        {
            Some(p) if p.is_offline => DeviceHealth {
                key: "hw_printer",
                level: "warn",
                code: Some(Code::HwPrintFail.as_str()),
                message: format!("tiskárna '{}' je offline (odpojená)", hw.printer_port),
            },
            Some(_) => DeviceHealth {
                key: "hw_printer",
                level: "ok",
                code: None,
                message: format!("tiskárna {}", hw.printer_port),
            },
            None => DeviceHealth {
                key: "hw_printer",
                level: "warn",
                code: Some(Code::HwPrintFail.as_str()),
                message: format!("tiskárna '{}' nenalezena", hw.printer_port),
            },
        },
        "serial" => match check_serial(
            &hw.printer_port,
            hw.printer_usb_vid,
            hw.printer_usb_pid,
            hw.printer_usb_serial.as_deref(),
            hw.printer_usb_location.as_deref(),
        ) {
            Ok(p) => DeviceHealth {
                key: "hw_printer",
                level: "ok",
                code: None,
                message: format!("tiskárna {p}"),
            },
            Err(e) => DeviceHealth {
                key: "hw_printer",
                level: "warn",
                code: Some(Code::HwPrintFail.as_str()),
                message: format!("tiskárna: {e}"),
            },
        },
        "tcp" => {
            if hw.printer_port.trim().is_empty() {
                DeviceHealth {
                    key: "hw_printer",
                    level: "warn",
                    code: Some(Code::HwPrintFail.as_str()),
                    message: "síťová tiskárna nemá zadanou IP".into(),
                }
            } else {
                DeviceHealth {
                    key: "hw_printer",
                    level: "ok",
                    code: None,
                    message: format!("tiskárna LAN {}", hw.printer_port),
                }
            }
        }
        _ => DeviceHealth {
            key: "hw_printer",
            level: "ok",
            code: None,
            message: "vypnuto".into(),
        },
    };

    // 2. Cash drawer
    let drawer = match hw.drawer_mode.as_str() {
        "none" => DeviceHealth {
            key: "hw_drawer",
            level: "ok",
            code: None,
            message: "vypnuto (bez zásuvky)".into(),
        },
        "serial" => match check_serial(
            &hw.drawer_port,
            hw.drawer_usb_vid,
            hw.drawer_usb_pid,
            hw.drawer_usb_serial.as_deref(),
            hw.drawer_usb_location.as_deref(),
        ) {
            Ok(p) => DeviceHealth {
                key: "hw_drawer",
                level: "ok",
                code: None,
                message: format!("zásuvka {p}"),
            },
            Err(e) => DeviceHealth {
                key: "hw_drawer",
                level: "warn",
                code: Some(Code::HwPrintFail.as_str()),
                message: format!("zásuvka: {e}"),
            },
        },
        _ => {
            // RJ11 via printer inherits printer availability.
            if hw.printer_transport == "none" {
                DeviceHealth {
                    key: "hw_drawer",
                    level: "warn",
                    code: Some(Code::HwPrintFail.as_str()),
                    message: "zásuvka (RJ11): tiskárna není nastavena".into(),
                }
            } else if printer.level != "ok" {
                DeviceHealth {
                    key: "hw_drawer",
                    level: "warn",
                    code: Some(Code::HwPrintFail.as_str()),
                    message: format!("zásuvka (RJ11 přes tiskárnu): {}", printer.message),
                }
            } else {
                DeviceHealth {
                    key: "hw_drawer",
                    level: "ok",
                    code: None,
                    message: "zásuvka RJ11 přes tiskárnu".into(),
                }
            }
        }
    };

    // 3. Customer pole display
    let pole = if hw.pole_transport == "serial" && !hw.pole_port.trim().is_empty() {
        match check_serial(
            &hw.pole_port,
            hw.pole_usb_vid,
            hw.pole_usb_pid,
            hw.pole_usb_serial.as_deref(),
            hw.pole_usb_location.as_deref(),
        ) {
            Ok(p) => DeviceHealth {
                key: "hw_pole",
                level: "ok",
                code: None,
                message: format!("displej {p}"),
            },
            Err(e) => DeviceHealth {
                key: "hw_pole",
                level: "warn",
                code: Some(Code::HwPrintFail.as_str()),
                message: format!("displej: {e}"),
            },
        }
    } else {
        DeviceHealth {
            key: "hw_pole",
            level: "ok",
            code: None,
            message: "vypnuto (bez displeje)".into(),
        }
    };

    // 4. Barcode scanner
    let scanner = match hw.scanner_mode.as_str() {
        "serial" => match check_serial(
            &hw.scanner_port,
            hw.scanner_usb_vid,
            hw.scanner_usb_pid,
            hw.scanner_usb_serial.as_deref(),
            hw.scanner_usb_location.as_deref(),
        ) {
            Ok(p) => DeviceHealth {
                key: "hw_scanner",
                level: "ok",
                code: None,
                message: format!("čtečka {p}"),
            },
            Err(e) => DeviceHealth {
                key: "hw_scanner",
                level: "warn",
                code: Some(Code::HwPrintFail.as_str()),
                message: format!("čtečka: {e}"),
            },
        },
        "keyboard_wedge" => DeviceHealth {
            key: "hw_scanner",
            level: "ok",
            code: None,
            message: "čtečka USB HID".into(),
        },
        _ => DeviceHealth {
            key: "hw_scanner",
            level: "ok",
            code: None,
            message: "vypnuto".into(),
        },
    };

    vec![printer, drawer, pole, scanner]
}

/// Evaluate configured hardware against a live OS scan result (pure function
/// for unit testing). Returns `(level, optional_code, Czech summary)`.
pub fn evaluate_hardware_health(
    hw: &crate::config::HardwareCfg,
    mock_hardware: bool,
    scan: &crate::hardware::discovery::HardwareScanResult,
) -> (&'static str, Option<&'static str>, String) {
    if mock_hardware {
        return ("ok", None, "mock režim (testovací hardware)".into());
    }
    let devices = evaluate_hardware_devices(hw, mock_hardware, scan);
    let missing: Vec<String> = devices
        .iter()
        .filter(|d| d.level != "ok")
        .map(|d| d.message.clone())
        .collect();
    if !missing.is_empty() {
        return ("warn", Some(Code::HwPrintFail.as_str()), missing.join("; "));
    }
    let ok_parts: Vec<String> = devices
        .iter()
        .filter(|d| !d.message.starts_with("vypnuto"))
        .map(|d| d.message.clone())
        .collect();
    let summary = if ok_parts.is_empty() {
        "bez připojených periferií".into()
    } else {
        format!("OK ({})", ok_parts.join(", "))
    };
    ("ok", None, summary)
}

pub fn check_hardware_health(state: &Arc<AppState>) {
    let (hw, mock) = {
        let Ok(cfg) = state.read_cfg() else { return };
        (cfg.hardware.clone(), cfg.server.mock_hardware)
    };
    let scan = if mock {
        crate::hardware::discovery::HardwareScanResult {
            platform: std::env::consts::OS,
            windows_printers: Vec::new(),
            serial_ports: Vec::new(),
            presets: crate::hardware::discovery::presets(),
        }
    } else {
        crate::hardware::discovery::scan_hardware()
    };
    let mut devices = evaluate_hardware_devices(&hw, mock, &scan);
    let (mut level, mut code, mut msg) = evaluate_hardware_health(&hw, mock, &scan);
    // Present in Windows is not enough: the network printer must answer and the
    // display must not be taken by another program.
    if !mock {
        for dev in devices.iter_mut().filter(|d| d.level == "ok") {
            let problem = match dev.key {
                "hw_printer" if hw.printer_transport == "tcp" && !network_printer_answers(&hw.printer_port) => {
                    Some(format!("síťová tiskárna {} neodpovídá", hw.printer_port))
                }
                "hw_pole" => state.hardware.pole_busy().map(|e| format!("displej nejde otevřít (používá ho jiný program?): {e}")),
                _ => None,
            };
            if let Some(problem) = problem {
                (dev.level, dev.code, dev.message) = ("warn", Some(Code::HwPrintFail.as_str()), problem.clone());
                if level == "ok" {
                    (level, code, msg) = ("warn", Some(Code::HwPrintFail.as_str()), problem);
                }
            }
        }
    }
    for dev in devices {
        set_status(state, dev.key, dev.level, dev.code, &dev.message);
    }
    // Checked every few seconds: log a problem once, not on every pass.
    let before: Option<String> = state.lock_db().ok().and_then(|db| {
        db.query_row("SELECT message FROM ops_status WHERE key='hardware'", [], |r| r.get(0)).ok()
    });
    set_status(state, "hardware", level, code, &msg);
    if level != "ok" && before.as_deref() != Some(msg.as_str()) {
        record(
            state,
            "warn",
            Code::HwPrintFail.as_str(),
            "hardware",
            &format!("kontrola hardwaru: {msg}"),
        );
    }
}

fn network_printer_answers(address: &str) -> bool {
    use std::net::ToSocketAddrs;
    let address = if address.contains(':') { address.to_string() } else { format!("{address}:9100") };
    address.to_socket_addrs().ok().and_then(|mut a| a.next()).is_some_and(|a| {
        std::net::TcpStream::connect_timeout(&a, std::time::Duration::from_secs(2)).is_ok()
    })
}

/// A receipt printer by its name; office printers must never be picked by themselves.
fn is_receipt_printer(name: &str, driver: &str) -> bool {
    let text = format!("{name} {driver}").to_ascii_lowercase();
    ["tm-", "srp-", "xp-", "tsp1", "pos-", "receipt", "thermal", "80mm", "58mm", "pokladn", "posiflex"]
        .iter()
        .any(|k| text.contains(k))
}

/// New settings for devices that are missing while exactly one obvious
/// replacement is plugged in. With two possibilities nothing is guessed.
fn find_replacement(
    hw: &crate::config::HardwareCfg,
    scan: &crate::hardware::discovery::HardwareScanResult,
) -> Option<(crate::config::HardwareCfg, Vec<&'static str>)> {
    let devices = evaluate_hardware_devices(hw, false, scan);
    let missing = |key: &str| devices.iter().any(|d| d.key == key && d.level != "ok");
    // Ports of devices that work belong to them.
    let resolved = |port: &str, vid, pid, sn: Option<&str>, loc: Option<&str>| {
        crate::hardware::discovery::resolve_serial_port_strict_from(
            crate::hardware::discovery::SerialIdentity { configured_port: port, vid, pid, serial: sn, location: loc },
            &scan.serial_ports,
        )
        .ok()
    };
    let taken: Vec<String> = [
        (hw.printer_transport == "serial")
            .then(|| resolved(&hw.printer_port, hw.printer_usb_vid, hw.printer_usb_pid, hw.printer_usb_serial.as_deref(), hw.printer_usb_location.as_deref())),
        (hw.drawer_mode == "serial")
            .then(|| resolved(&hw.drawer_port, hw.drawer_usb_vid, hw.drawer_usb_pid, hw.drawer_usb_serial.as_deref(), hw.drawer_usb_location.as_deref())),
        (hw.pole_transport != "none")
            .then(|| resolved(&hw.pole_port, hw.pole_usb_vid, hw.pole_usb_pid, hw.pole_usb_serial.as_deref(), hw.pole_usb_location.as_deref())),
        (hw.scanner_mode == "serial")
            .then(|| resolved(&hw.scanner_port, hw.scanner_usb_vid, hw.scanner_usb_pid, hw.scanner_usb_serial.as_deref(), hw.scanner_usb_location.as_deref())),
    ]
    .into_iter()
    .flatten()
    .flatten()
    .collect();
    let only_new = |role: &str| {
        let mut found = scan
            .serial_ports
            .iter()
            .filter(|p| p.is_usb && p.suggested_role == role && !taken.contains(&p.port_name));
        found.next().filter(|_| found.next().is_none())
    };

    let mut new = hw.clone();
    let mut changed = Vec::new();
    macro_rules! adopt {
        ($applies:expr, $key:literal, $role:literal, $name:literal, $port:ident, $vid:ident, $pid:ident, $sn:ident, $loc:ident) => {
            if $applies && missing($key) {
                if let Some(p) = only_new($role) {
                    new.$port = p.port_name.clone();
                    new.$vid = p.usb_vid;
                    new.$pid = p.usb_pid;
                    new.$sn = p.serial_number.clone();
                    new.$loc = p.usb_location.clone();
                    changed.push($name);
                }
            }
        };
    }
    adopt!(hw.printer_transport == "serial", "hw_printer", "printer", "tiskárna", printer_port, printer_usb_vid, printer_usb_pid, printer_usb_serial, printer_usb_location);
    adopt!(hw.drawer_mode == "serial", "hw_drawer", "drawer", "zásuvka", drawer_port, drawer_usb_vid, drawer_usb_pid, drawer_usb_serial, drawer_usb_location);
    adopt!(hw.pole_transport != "none", "hw_pole", "pole", "displej", pole_port, pole_usb_vid, pole_usb_pid, pole_usb_serial, pole_usb_location);
    adopt!(hw.scanner_mode == "serial", "hw_scanner", "scanner", "čtečka", scanner_port, scanner_usb_vid, scanner_usb_pid, scanner_usb_serial, scanner_usb_location);

    if hw.printer_transport == "windows_spooler" && missing("hw_printer") {
        let mut found = scan.windows_printers.iter().filter(|p| {
            !p.is_offline
                && !p.name.eq_ignore_ascii_case(&hw.printer_port)
                && p.port_name.to_ascii_uppercase().starts_with("USB")
                && is_receipt_printer(&p.name, &p.driver_name)
        });
        if let Some(p) = found.next().filter(|_| found.next().is_none()) {
            new.printer_port = p.name.clone();
            changed.push("tiskárna");
        }
    }
    (!changed.is_empty() && new.validate().is_ok()).then_some((new, changed))
}

/// Switch to a replacement device once it has been there on two checks in a row.
fn adopt_replacement(state: &Arc<AppState>, seen_before: &mut Option<String>) {
    let (hw, mock) = {
        let Ok(cfg) = state.read_cfg() else { return };
        (cfg.hardware.clone(), cfg.server.mock_hardware)
    };
    let missing = missing_device_label(state).is_some();
    let proposal = (!mock && missing)
        .then(|| find_replacement(&hw, &crate::hardware::discovery::scan_hardware()))
        .flatten();
    let Some((new, names)) = proposal else {
        *seen_before = None;
        return;
    };
    let value = serde_json::to_value(&new).unwrap_or_default();
    let fingerprint = value.to_string();
    if seen_before.as_deref() != Some(fingerprint.as_str()) {
        *seen_before = Some(fingerprint);
        return;
    }
    *seen_before = None;
    let saved = state
        .write_cfg()
        .and_then(|mut cfg| {
            cfg.save_overrides(&serde_json::json!({ "hardware": value }))
                .map_err(|e| e.to_string())
        });
    if let Err(e) = saved {
        tracing::warn!("replacement device not saved: {e}");
        return;
    }
    state.hardware.reload_config(&new);
    state.scanner.reconfigure(&new, true);
    record(state, "info", Code::HwPrintFail.as_str(), "hardware", &format!("nové zařízení připojeno samo: {}", names.join(", ")));
    check_hardware_health(state);
}

/// Notices a pulled cable or a switched-off printer during the day.
/// Runs an initial hardware probe right away in the background so boot never
/// stalls on an unplugged TCP printer or busy COM port.
pub async fn watch_hardware(state: Arc<AppState>) {
    let s0 = state.clone();
    let _ = tokio::task::spawn_blocking(move || check_hardware_health(&s0)).await;
    let every = std::time::Duration::from_secs(if lowspec() { 60 } else { 20 });
    let mut seen_before = None;
    loop {
        tokio::time::sleep(every).await;
        let s = state.clone();
        let mut seen = seen_before.take();
        let done = tokio::task::spawn_blocking(move || {
            check_hardware_health(&s);
            adopt_replacement(&s, &mut seen);
            seen
        })
        .await;
        match done {
            Ok(seen) => seen_before = seen,
            Err(e) => tracing::warn!("hardware check failed: {e}"),
        }
    }
}

/// Which configured device is missing, in the shopkeeper's words.
fn missing_device_label(state: &AppState) -> Option<String> {
    let db = state.lock_db().ok()?;
    let names: Vec<&str> = [("hw_printer", "tiskárna"), ("hw_drawer", "zásuvka"), ("hw_pole", "displej"), ("hw_scanner", "čtečka")]
        .into_iter()
        .filter(|(key, _)| {
            db.query_row("SELECT level FROM ops_status WHERE key=?1", [key], |r| r.get::<_, String>(0))
                .is_ok_and(|level| level != "ok")
        })
        .map(|(_, name)| name)
        .collect();
    (!names.is_empty()).then(|| format!("Nepřipojeno: {}", names.join(", ")))
}

/// Build a secret-free plain-text diagnostic report for 1-click download from
/// `/admin` (`GET /api/admin/diagnostics.txt`). Never outputs any password,
/// or device key.
pub fn build_diagnostics_report(state: &Arc<AppState>) -> String {
    let Ok(cfg) = state.read_cfg().map(|c| c.clone()) else {
        return "interní chyba zámku konfigurace\n".into();
    };
    let scan = crate::hardware::discovery::scan_hardware();
    let ram_mb = total_ram_bytes().map(|b| b / (1024 * 1024));
    let disk_mb = free_space_bytes(&cfg.resolve_path(&cfg.paths.data_dir)).map(|b| b / (1024 * 1024));
    let statuses = status_snapshot(state);
    let recent_events = events(state, 100, None);
    let has_rollback = crate::updater::has_rollback();

    let mut out = String::new();
    out.push_str("=== POS DIAGNOSTIKA (bez hesel a tajných klíčů) ===\n");
    out.push_str(&format!("Vygenerováno : {}\n", now_rfc3339()));
    out.push_str(&format!("Verze pos.exe: {}\n", env!("CARGO_PKG_VERSION")));
    out.push_str(&format!("Režim        : {} (mock_hardware={})\n", cfg.server.mode, cfg.server.mock_hardware));
    out.push_str(&format!("Platforma    : {} | lowspec={} | RAM={} MB | Volný disk={} MB\n",
        std::env::consts::OS,
        lowspec(),
        ram_mb.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
        disk_mb.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
    ));
    out.push_str(&format!("Rollback .old: {}\n", if has_rollback { "dostupný" } else { "ne" }));
    out.push_str(&format!("Provozovna   : {} | IČO {} | DIČ {}\n", cfg.shop.name, cfg.shop.ico, cfg.shop.dic));
    out.push_str(&format!(
        "E-mail       : enabled={} | user={} | heslo_nastaveno={}\n",
        cfg.mail.enabled,
        cfg.mail.smtp_user,
        !cfg.mail.smtp_password.is_empty()
    ));
    out.push_str(&format!(
        "Cloud        : enabled={} | device_id={} | key_nastaven={}\n",
        cfg.cloud.enabled,
        cfg.cloud.device_id,
        !cfg.cloud.device_key.is_empty()
    ));
    out.push_str(&format!(
        "EET          : eic={} | jednotka={} | zarizeni={} | signer_nacten={} | heslo_nastaveno={}\n",
        cfg.eet.eic,
        cfg.eet.evidencni_jednotka,
        cfg.eet.pokladni_zarizeni,
        state.read_signer().is_ok_and(|g| g.is_some()),
        !cfg.eet.cert_password.is_empty()
    ));

    out.push_str("\n=== NASTAVENÝ HARDWARE ===\n");
    out.push_str(&format!(
        "Tiskárna : {} | {} (baud={}, cols={}, cp={})\n",
        cfg.hardware.printer_transport, cfg.hardware.printer_port,
        cfg.hardware.printer_baud, cfg.hardware.printer_cols, cfg.hardware.codepage
    ));
    out.push_str(&format!(
        "Zásuvka  : {} | pin={} | port={}\n",
        cfg.hardware.drawer_mode,
        if cfg.hardware.drawer_pin == 1 { 5 } else { 2 },
        cfg.hardware.drawer_port
    ));
    out.push_str(&format!(
        "Displej  : {} | {} (baud={}, proto={}, cp={})\n",
        cfg.hardware.pole_transport, cfg.hardware.pole_port,
        cfg.hardware.pole_baud, cfg.hardware.pole_protocol, cfg.hardware.effective_pole_codepage()
    ));
    out.push_str(&format!(
        "Čtečka   : {} | port={}\n",
        cfg.hardware.scanner_mode, cfg.hardware.scanner_port
    ));

    out.push_str("\n=== DETEKOVANÝ HARDWARE OS ===\n");
    out.push_str(&format!("Windows tiskárny ({}):\n", scan.windows_printers.len()));
    for p in &scan.windows_printers {
        out.push_str(&format!("  - {} (port={}, default={}, pos={})\n", p.name, p.port_name, p.is_default, p.likely_pos));
    }
    out.push_str(&format!("Sériové/USB porty ({}):\n", scan.serial_ports.len()));
    for p in &scan.serial_ports {
        out.push_str(&format!("  - {} [role={}]\n", p.display_label, p.suggested_role));
    }

    out.push_str("\n=== STAV SUBSYSTÉMŮ (ops_status) ===\n");
    if let Some(arr) = statuses.as_array() {
        for s in arr {
            out.push_str(&format!(
                "  - {}: {} ({}) — {} [{}]\n",
                s["key"].as_str().unwrap_or("?"),
                s["level"].as_str().unwrap_or("?"),
                s["code"].as_str().unwrap_or("-"),
                s["message"].as_str().unwrap_or(""),
                s["updated_at"].as_str().unwrap_or(""),
            ));
        }
    }

    out.push_str("\n=== POSLEDNÍCH 100 UDÁLOSTÍ (ops_events) ===\n");
    if let Some(arr) = recent_events.as_array() {
        for e in arr {
            out.push_str(&format!(
                "  {} {} [{}] {} — {}\n",
                e["ts"].as_str().unwrap_or(""),
                e["level"].as_str().unwrap_or(""),
                e["code"].as_str().unwrap_or(""),
                e["subsystem"].as_str().unwrap_or(""),
                e["message"].as_str().unwrap_or(""),
            ));
        }
    }

    let log_path = cfg.log_dir().join("pos.log");
    if let Ok(log_text) = std::fs::read_to_string(&log_path) {
        let tail: Vec<&str> = log_text.lines().rev().take(150).collect();
        out.push_str(&format!("\n=== POSLEDNÍCH {} ŘÁDKŮ pos.log ===\n", tail.len()));
        for line in tail.into_iter().rev() {
            out.push_str(line);
            out.push('\n');
        }
    }

    out
}

/// Runs `f` on a read-only connection to the live database file. Long reads (exports,
/// archive copies) go through their own connection, so checkout does not wait for
/// them. An in-memory database has no file to open and is read under the lock.
pub fn with_live_snapshot<T>(
    state: &AppState,
    f: impl FnOnce(&rusqlite::Connection) -> Result<T, String>,
) -> Result<T, String> {
    let path = state.read_cfg()?.db_path();
    if path.exists() {
        let conn = crate::db::open_read_only(&path).map_err(|e| e.to_string())?;
        f(&conn)
    } else {
        let db = state.lock_db()?;
        f(&db)
    }
}

/// Move years older than the live window into zip files. Takes a safety copy
/// first; any failure leaves the live database as it was. The copy, the zip and its
/// read-back run on a snapshot. `state.db` is held only to pick the years and to
/// remove each archived year, after the archive has been checked against the data.
pub fn run_yearly_archive(state: &Arc<AppState>) {
    let (backup_dir, mode) = {
        let Ok(cfg) = state.read_cfg() else {
            return;
        };
        let mode = if cfg.is_playground() { "playground" } else { "production" };
        (cfg.backup_dir(), mode)
    };
    let this_year = crate::db::prague_now().year();
    let result: Result<Vec<i32>, String> = (|| {
        let years = {
            let db = state.lock_db()?;
            let mut years = crate::archive::interrupted_archive_years(&db).map_err(|e| e.to_string())?;
            for y in crate::archive::years_to_archive(&db, this_year).map_err(|e| e.to_string())? {
                if !years.contains(&y) {
                    years.push(y);
                }
            }
            years.sort_unstable();
            years
        };
        let archive_dir = backup_dir.join("archive");
        for &year in &years {
            let resumed = {
                let mut db = state.lock_db()?;
                crate::archive::resume_interrupted_delete(&mut db, &archive_dir, year, mode)?
            };
            if resumed {
                continue;
            }
            let built = with_live_snapshot(state, |src| {
                crate::archive::require_unarchived_year(src, year)?;
                crate::db::verified_backup_to(src, &backup_dir, &format!("pre_archive_{mode}_{year}"))?;
                crate::archive::build_archive(src, &archive_dir, mode, year)
            })?;
            let mut db = state.lock_db()?;
            crate::archive::remove_archived_year(&mut db, year, &built)?;
        }
        Ok(years)
    })();
    match result {
        Ok(years) if years.is_empty() => {}
        Ok(years) => set_status(state, "archive", "ok", None, &format!("roční archiv vytvořen: {years:?}")),
        Err(e) => {
            tracing::warn!("yearly archive failed: {e}");
            set_status(state, "archive", "error", None, &format!("roční archiv selhal: {e}"));
        }
    }
    refresh_archive_blocker(state);
}

/// Update `ops_status("archive_blocker", ...)` for the technician view.
pub fn refresh_archive_blocker(state: &Arc<AppState>) {
    let blockers = state
        .lock_db()
        .ok()
        .and_then(|db| crate::archive::archive_blockers(&db, crate::db::prague_now().year()).ok())
        .unwrap_or_default();
    let (level, msg) = archive_blocker_message(&blockers, OffsetDateTime::now_utc());
    set_status(state, "archive_blocker", level, None, &msg);
}

/// Why yearly archives are waiting, for the technician view: which year, how many
/// receipts are unconfirmed, and how old the oldest of them is.
pub fn archive_blocker_message(blockers: &[crate::archive::ArchiveBlocker], now: OffsetDateTime) -> (&'static str, String) {
    if blockers.is_empty() {
        return ("ok", "roční archiv nečeká na žádnou účtenku".to_string());
    }
    let parts: Vec<String> = blockers
        .iter()
        .map(|b| {
            if let (0, Some(older)) = (b.unconfirmed, b.waits_for_year) {
                return format!("rok {}: storno odkazuje na účtenku z roku {older}, která ještě není archivována", b.year);
            }
            let age = b
                .oldest_created_at
                .as_deref()
                .and_then(|s| OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339).ok())
                .map(|dt| format!("nejstarší {} dní", (now - dt).whole_days()))
                .unwrap_or_else(|| "stáří neznámé".into());
            format!("rok {}: {} účtenek bez potvrzení GFŘ ({})", b.year, b.unconfirmed, age)
        })
        .collect();
    ("warn", format!("roční archiv čeká: {}", parts.join("; ")))
}

/// Run one integrity-verified local backup without holding `state.db` across
/// error logging. A backup failure never blocks startup or checkout — it logs
/// DB_BACKUP_FAIL and sets `local_backup` to warn so support is alerted.
pub fn run_local_daily_backup(state: &Arc<AppState>) -> bool {
    let (backup_dir, mode, db_path) = {
        let Ok(cfg) = state.read_cfg() else { return false };
        let mode = if cfg.is_playground() { "playground" } else { "production" };
        (cfg.backup_dir(), mode, cfg.db_path())
    };
    let today = crate::db::prague_today_ymd();
    let tag = format!("{mode}_{today}");
    // Scope the DB mutex guard strictly around the backup call so it is ALWAYS
    // dropped before ops::record / ops::set_status acquire the same mutex.
    // A connection of its own: copying and zipping must not hold up the till.
    let res = match db_path.exists().then(|| crate::db::open(&db_path)) {
        Some(Ok(own)) => crate::db::verified_backup_to(&own, &backup_dir, &tag),
        _ => match state.lock_db() {
            Ok(db) => crate::db::verified_backup_to(&db, &backup_dir, &tag),
            Err(e) => Err(e),
        },
    };
    match res {
        Ok(path) => {
            let fname = path
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| format!("pos_{tag}.db"));
            if let Ok(db) = state.lock_db() {
                let _ = crate::db::set_meta(&db, "last_local_backup_ts", &now_rfc3339());
                let _ = crate::db::set_meta(&db, "last_local_backup_name", &fname);
            }
            set_status(
                state,
                "local_backup",
                "ok",
                None,
                &format!("lokální ověřená záloha OK ({fname})"),
            );
            true
        }
        Err(e) => {
            tracing::warn!("daily backup failed: {e}");
            record(
                state,
                "error",
                Code::DbBackupFail.as_str(),
                "db",
                &format!("denní záloha selhala: {e}"),
            );
            set_status(
                state,
                "local_backup",
                "warn",
                Some(Code::DbBackupFail.as_str()),
                &format!("lokální záloha selhala: {e}"),
            );
            false
        }
    }
}

/// Evaluate the age of verified restore points (local + optional cloud).
/// - `<= 36 h`: ok
/// - `> 36 h`: warn
/// - `> 72 h` (or missing verified local backup once sales exist): error
pub fn evaluate_backup_freshness(
    now_utc: OffsetDateTime,
    has_sales: bool,
    last_local_ts: Option<&str>,
    cloud_enabled: bool,
    last_cloud_ts: Option<&str>,
) -> (&'static str, Option<&'static str>, String) {
    let parse_age_hours = |ts: Option<&str>| -> Option<i64> {
        ts.and_then(|s| OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339).ok())
            .map(|dt| (now_utc - dt).whole_hours().max(0))
    };

    let local_h = parse_age_hours(last_local_ts);
    let cloud_h = if cloud_enabled {
        parse_age_hours(last_cloud_ts)
    } else {
        None
    };

    if !has_sales && local_h.is_none() && (!cloud_enabled || cloud_h.is_none()) {
        return ("ok", None, "zatím bez prodejů — čeká se na první zálohu".into());
    }

    let mut worst_level = "ok";
    let mut worst_code: Option<&'static str> = None;
    let mut parts: Vec<String> = Vec::new();

    match local_h {
        Some(h) if h > 72 => {
            worst_level = "error";
            worst_code = Some(Code::DbBackupFail.as_str());
            parts.push(format!("lokální záloha stará {h} h (>72 h)"));
        }
        Some(h) if h > 36 => {
            if worst_level == "ok" {
                worst_level = "warn";
                worst_code = Some(Code::DbBackupFail.as_str());
            }
            parts.push(format!("lokální záloha stará {h} h (>36 h)"));
        }
        Some(h) => parts.push(format!("lokální {h} h")),
        None => {
            worst_level = "error";
            worst_code = Some(Code::DbBackupFail.as_str());
            parts.push("chybí ověřená lokální záloha".into());
        }
    }

    if cloud_enabled {
        match cloud_h {
            Some(h) if h > 72 => {
                worst_level = "error";
                worst_code = Some(Code::CloudBackupFail.as_str());
                parts.push(format!("cloudová záloha stará {h} h (>72 h)"));
            }
            Some(h) if h > 36 => {
                if worst_level == "ok" {
                    worst_level = "warn";
                    worst_code = Some(Code::CloudBackupFail.as_str());
                }
                parts.push(format!("cloudová záloha stará {h} h (>36 h)"));
            }
            Some(h) => parts.push(format!("cloud {h} h")),
            None => {
                if worst_level == "ok" {
                    worst_level = "warn";
                    worst_code = Some(Code::CloudBackupFail.as_str());
                }
                parts.push("chybí ověřená cloudová záloha".into());
            }
        }
    }

    (worst_level, worst_code, parts.join(" | "))
}

/// Refresh `ops_status("backup_age", ...)` and send a throttled owner email
/// alert whenever verified restore points become stale (>36h warn / >72h error).
pub async fn check_backup_freshness(state: &Arc<AppState>) {
    refresh_archive_blocker(state);
    let cloud_enabled = state.read_cfg().is_ok_and(|cfg| {
        cfg.cloud.enabled && !cfg.cloud.worker_url.is_empty() && !cfg.cloud.device_key.is_empty()
    });
    let (has_sales, last_local_ts, last_cloud_ts) = {
        let Ok(db) = state.lock_db() else {
            return;
        };
        let count: i64 = db
            .query_row("SELECT COUNT(*) FROM sales", [], |r| r.get(0))
            .unwrap_or(0);
        let llt = crate::db::get_meta(&db, "last_local_backup_ts").ok().flatten();
        let lct = crate::db::get_meta(&db, "last_cloud_backup_ts").ok().flatten();
        (count > 0, llt, lct)
    };

    let (level, code, msg) = evaluate_backup_freshness(
        OffsetDateTime::now_utc(),
        has_sales,
        last_local_ts.as_deref(),
        cloud_enabled,
        last_cloud_ts.as_deref(),
    );
    set_status(state, "backup_age", level, code, &msg);

    if level != "ok" {
        let dedup_key = format!("backup_age_{}_{}", crate::db::prague_today_ymd(), level);
        let subj = if level == "error" {
            "CHYBA: Záloha pokladny je zastaralá nebo chybí"
        } else {
            "POZOR: Záloha pokladny je starší než 36 hodin"
        };
        let body = format!(
            "Stav bodů obnovení pokladny: {msg}\n\nZkontrolujte připojení k internetu, volné místo na disku a záložní kartu v /admin."
        );
        crate::mailer::send_owner_alert_once(state, &dedup_key, subj, &body).await;
    }
}

/// Minimum idle time (no sales) required before an automatic overnight update
/// may swap binaries inside the scheduled maintenance window.
const AUTO_UPDATE_IDLE_SECS: i64 = 600;

/// Pure gate deciding whether an automatic OTA update may apply right now.
/// Never applies outside the configured maintenance window (even on first boot
/// with zero sales today), never applies while a checkout occurred within the
/// last 10 minutes, and never applies while a restore preview session is active.
pub fn should_apply_auto_update(
    now_local: OffsetDateTime,
    window_start: &str,
    window_end: &str,
    last_sale_age_secs: Option<i64>,
    restore_session_active: bool,
) -> bool {
    if !in_maintenance_window(now_local, window_start, window_end) {
        return false;
    }
    if restore_session_active {
        return false;
    }
    !matches!(last_sale_age_secs, Some(age) if age < AUTO_UPDATE_IDLE_SECS)
}

/// Countdown shown on the register screen before an automatic morning update
/// restarts the program while the shop already has the window open.
pub const MORNING_UPDATE_COUNTDOWN_SECS: i64 = 30;
const PENDING_AUTO_UPDATE_AT_META: &str = "pending_auto_update_at";
const PENDING_AUTO_UPDATE_TAG_META: &str = "pending_auto_update_tag";
const MORNING_UPDATE_ATTEMPT_META: &str = "morning_update_attempt";
/// Drop a pending countdown marker that outlived its scheduled time by more than
/// this (e.g. the ops worker crashed mid-countdown).
const PENDING_AUTO_UPDATE_STALE_SECS: i64 = 120;

/// Clear any scheduled morning auto-update countdown marker.
pub fn clear_pending_auto_update(db: &rusqlite::Connection) {
    let _ = db.execute(
        "DELETE FROM app_meta WHERE key IN (?1, ?2)",
        [PENDING_AUTO_UPDATE_AT_META, PENDING_AUTO_UPDATE_TAG_META],
    );
}

/// Pure evaluation of whether a scheduled morning auto-update countdown is active
/// right now. Returns `(tag, seconds_left)` when the cashier should be warned.
fn pending_auto_update_from_meta(
    now_unix: i64,
    at_unix: Option<i64>,
    tag: Option<&str>,
    staged_tag: Option<&str>,
    today: &str,
    last_sale_day: Option<&str>,
    restore_active: bool,
) -> Option<(String, i64)> {
    if restore_active || last_sale_day == Some(today) {
        return None;
    }
    let at = at_unix?;
    if now_unix > at + PENDING_AUTO_UPDATE_STALE_SECS {
        return None;
    }
    let tag = tag.filter(|t| !t.is_empty())?;
    let staged = staged_tag.filter(|t| !t.is_empty())?;
    if tag != staged {
        return None;
    }
    Some((tag.to_string(), (at - now_unix).max(0)))
}

/// Active morning auto-update countdown exposed via `/api/admin/ops` so the
/// cashier screen can warn the user instead of restarting by surprise.
pub fn pending_auto_update(state: &AppState) -> Option<Value> {
    let staged = crate::updater::staged_tag()?;
    let restore_active = crate::cloud::is_restore_preview_active(state);
    let today = crate::db::prague_today_ymd();
    let now = OffsetDateTime::now_utc().unix_timestamp();
    let Ok(db) = state.lock_db() else {
        return None;
    };
    let at_unix = crate::db::get_meta(&db, PENDING_AUTO_UPDATE_AT_META)
        .ok()
        .flatten()
        .and_then(|s| s.parse::<i64>().ok());
    let tag = crate::db::get_meta(&db, PENDING_AUTO_UPDATE_TAG_META)
        .ok()
        .flatten();
    let last_sale_day: Option<String> = db
        .query_row("SELECT MAX(substr(ts, 1, 10)) FROM sales", [], |r| r.get(0))
        .unwrap_or(None);
    if at_unix.is_some() && (restore_active || last_sale_day.as_deref() == Some(today.as_str())) {
        clear_pending_auto_update(&db);
        return None;
    }
    let (tag, seconds_left) = pending_auto_update_from_meta(
        now,
        at_unix,
        tag.as_deref(),
        Some(staged.as_str()),
        &today,
        last_sale_day.as_deref(),
        restore_active,
    )?;
    Some(json!({
        "tag": tag,
        "seconds_left": seconds_left,
        "at_unix": at_unix.unwrap_or(now),
    }))
}

/// Postpone today's automatic morning update (cashier tapped "Ne teď" or started
/// ringing up a customer). Manual installation from the top bar stays available.
pub fn postpone_auto_update(state: &AppState) -> Result<String, String> {
    let today = crate::db::prague_today_ymd();
    let staged = crate::updater::staged_tag();
    let postponed_tag = {
        let db = state.lock_db()?;
        let pending = crate::db::get_meta(&db, PENDING_AUTO_UPDATE_TAG_META)
            .ok()
            .flatten();
        clear_pending_auto_update(&db);
        let tag = pending.or(staged).unwrap_or_default();
        if !tag.is_empty() {
            crate::db::set_meta(&db, MORNING_UPDATE_ATTEMPT_META, &format!("{today} {tag}"))
                .map_err(|e| e.to_string())?;
        }
        tag
    };
    if !postponed_tag.is_empty() {
        record(
            state,
            "info",
            "UPDATE_POSTPONED",
            "update",
            &format!("automatická aktualizace {postponed_tag} odložena obsluhou"),
        );
    }
    Ok(postponed_tag)
}

/// May a waiting update be installed now, at the start of the shop's day?
/// Only before the first sale, and only once a day for each version: if a slow PC
/// needs longer than the watchdog allows, the shop must open with the old version.
fn may_update_before_opening(today: &str, tag: &str, last_sale_day: Option<&str>, last_attempt: Option<&str>) -> bool {
    last_sale_day != Some(today) && last_attempt != Some(format!("{today} {tag}").as_str())
}

/// The shop turns the PC off every evening, so the night window never comes.
/// Install the waiting update when the PC starts in the morning instead.
/// Does not return when the update was installed: the watchdog starts the new
/// version, and puts the old one back if the new one does not work.
pub async fn update_before_opening(state: &Arc<AppState>) {
    // Without the watchdog nobody would start the program again.
    let may_run = state
        .read_cfg()
        .is_ok_and(|c| c.cloud.auto_update && !c.settings_lost);
    if !std::env::args().any(|a| a == "--service") || !may_run {
        return;
    }
    if crate::cloud::is_restore_preview_active(state) {
        return;
    }
    let Some(tag) = crate::updater::staged_tag() else { return };
    let today = crate::db::prague_today_ymd();
    {
        let Ok(db) = state.lock_db() else {
            return;
        };
        let last_sale_day: Option<String> = db
            .query_row("SELECT MAX(substr(ts, 1, 10)) FROM sales", [], |r| r.get(0))
            .unwrap_or(None);
        let last_attempt = crate::db::get_meta(&db, MORNING_UPDATE_ATTEMPT_META).ok().flatten();
        if !may_update_before_opening(&today, &tag, last_sale_day.as_deref(), last_attempt.as_deref()) {
            return;
        }
        // Written first: a failed or interrupted attempt must not repeat today.
        if crate::db::set_meta(&db, MORNING_UPDATE_ATTEMPT_META, &format!("{today} {tag}")).is_err() {
            return;
        }
        clear_pending_auto_update(&db);
    }
    tracing::info!("installing the waiting update {tag} before opening");
    match crate::updater::apply_staged(state).await {
        Ok(msg) if msg.starts_with("up-to-date") => {}
        Ok(msg) => {
            record(state, "info", "UPDATE_APPLIED", "update", &msg);
            set_status(state, "update_staged", "ok", None, &format!("aktualizace {tag} nainstalována"));
            if let Ok(db) = state.lock_db() {
                let _ = db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
            }
            std::process::exit(42);
        }
        Err(e) => {
            tracing::error!("morning update failed: {e}");
            record(state, "error", Code::UpdateApplyFail.as_str(), "update", &format!("aplikace aktualizace selhala: {e}"));
        }
    }
}

/// Announce a morning update for `MORNING_UPDATE_COUNTDOWN_SECS` seconds before
/// restarting, so a cashier looking at an already-open screen is never surprised
/// and can postpone with one tap (or by ringing up a customer).
pub async fn schedule_morning_update_countdown(state: &Arc<AppState>, tag: &str) {
    let may_run = state
        .read_cfg()
        .is_ok_and(|c| c.cloud.auto_update && !c.settings_lost);
    if !std::env::args().any(|a| a == "--service") || !may_run {
        return;
    }
    if crate::cloud::is_restore_preview_active(state) {
        return;
    }
    let today = crate::db::prague_today_ymd();
    let at_unix = OffsetDateTime::now_utc().unix_timestamp() + MORNING_UPDATE_COUNTDOWN_SECS;
    {
        let Ok(db) = state.lock_db() else {
            return;
        };
        let last_sale_day: Option<String> = db
            .query_row("SELECT MAX(substr(ts, 1, 10)) FROM sales", [], |r| r.get(0))
            .unwrap_or(None);
        let last_attempt = crate::db::get_meta(&db, MORNING_UPDATE_ATTEMPT_META).ok().flatten();
        if !may_update_before_opening(&today, tag, last_sale_day.as_deref(), last_attempt.as_deref()) {
            return;
        }
        if crate::db::set_meta(&db, PENDING_AUTO_UPDATE_AT_META, &at_unix.to_string()).is_err()
            || crate::db::set_meta(&db, PENDING_AUTO_UPDATE_TAG_META, tag).is_err()
        {
            clear_pending_auto_update(&db);
            return;
        }
    }
    tracing::info!(
        "scheduled morning update {tag} in {MORNING_UPDATE_COUNTDOWN_SECS}s (cancelable on screen)"
    );
    loop {
        let now = OffsetDateTime::now_utc().unix_timestamp();
        if now >= at_unix {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        if crate::cloud::is_restore_preview_active(state)
            || crate::updater::staged_tag().as_deref() != Some(tag)
        {
            if let Ok(db) = state.lock_db() {
                clear_pending_auto_update(&db);
            }
            return;
        }
        let Ok(db) = state.lock_db() else {
            return;
        };
        let still_pending = crate::db::get_meta(&db, PENDING_AUTO_UPDATE_AT_META)
            .ok()
            .flatten()
            .is_some();
        let last_sale_day: Option<String> = db
            .query_row("SELECT MAX(substr(ts, 1, 10)) FROM sales", [], |r| r.get(0))
            .unwrap_or(None);
        if !still_pending || last_sale_day.as_deref() == Some(today.as_str()) {
            clear_pending_auto_update(&db);
            tracing::info!("morning update {tag} canceled before restart");
            return;
        }
    }
    update_before_opening(state).await;
    if let Ok(db) = state.lock_db() {
        clear_pending_auto_update(&db);
    }
}

/// True only when the PC slept across a Prague calendar day boundary for more
/// than 30 minutes (Windows fast-startup overnight wake), not on a same-day
/// sleep or NTP clock step during opening hours.
fn is_morning_wake(elapsed_secs: i64, last_day: &str, today: &str) -> bool {
    elapsed_secs > 30 * 60 && today != last_day
}

/// With Windows "fast startup" a shutdown only puts background programs to
/// sleep, so in the morning this process wakes up instead of starting. A jump of
/// the clock across a Prague calendar day gives it away.
pub async fn watch_for_morning_wake(state: Arc<AppState>) {
    const TICK_SECS: u64 = 5;
    let mut last = OffsetDateTime::now_utc().unix_timestamp();
    let mut last_day = crate::db::prague_today_ymd();
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(TICK_SECS)).await;
        let now = OffsetDateTime::now_utc().unix_timestamp();
        let today = crate::db::prague_today_ymd();
        if is_morning_wake(now - last, &last_day, &today) {
            tracing::info!("the PC slept overnight for {} min", (now - last) / 60);
            if let Some(tag) = crate::updater::staged_tag() {
                schedule_morning_update_countdown(&state, &tag).await;
            }
        }
        last = OffsetDateTime::now_utc().unix_timestamp();
        last_day = today;
    }
}

/// Core-only lightweight maintenance loop (runs inside Core `pos.exe`).
/// Monitors Core's own RSS, EET outbox counts, and prints scheduled auto
/// Z-reports (only Core owns physical printer/COM hardware). Zero cloud,
/// mail, archive, or OTA network I/O runs here.
pub async fn run_core_maintenance_loop(state: Arc<AppState>) {
    let interval_secs = if lowspec() {
        300
    } else {
        state.read_cfg().map(|cfg| cfg.ops.check_interval_secs.max(1)).unwrap_or(60)
    };
    let mut last_auto_z_attempt = 0i64;
    let mut last_auto_monthly_attempt = 0i64;
    let mut last_tick = 0i64;
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(interval_secs)).await;
        crate::eet::worker::refresh_outbox_ops_status(&state);
        check_memory_health(&state);
        let now = OffsetDateTime::now_utc().unix_timestamp();
        if now < last_tick {
            last_auto_z_attempt = 0;
            last_auto_monthly_attempt = 0;
        }
        last_tick = now;
        maybe_print_auto_z_report(&state, now, &mut last_auto_z_attempt).await;
        maybe_print_auto_monthly_z_report(&state, now, &mut last_auto_monthly_attempt).await;
    }
}

/// Consolidated ops loop (brief 03, runs inside isolated `--ops-worker` OS
/// process): periodic disk/EET-reachability checks, local daily backup,
/// yearly archive, daily owner summary emails, and maintenance-window OTA
/// updates. Downloads and sha256-verifies updates in the background, and swaps
/// the binary ONLY inside the maintenance window when the register is idle and
/// a verified pre-update backup succeeds, exiting with code 42 so Core
/// checkpoints the WAL and restarts cleanly.
pub async fn run_ops_loop(state: Arc<AppState>) {
    let interval_secs = if lowspec() {
        300
    } else {
        state.read_cfg().map(|cfg| cfg.ops.check_interval_secs.max(1)).unwrap_or(60)
    };
    tracing::info!("isolated ops loop started (check interval {interval_secs}s)");
    let mut last_update_check = 0i64;
    let mut last_local_backup_attempt = 0i64;
    let mut last_auto_email_attempt = 0i64;
    let mut last_archive_day = String::new();
    let mut last_disk_health_day = String::new();
    let mut last_tick = 0i64;
    let mut clock_checked: Option<std::time::Instant> = None;
    // Initial EET reachability probe shortly after boot so the cashier pill is live right away.
    probe_eet_connectivity(&state).await;
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(interval_secs)).await;

        if clock_checked.is_none_or(|t| t.elapsed().as_secs() >= 3600) {
            if let Some(check) = crate::clock::check_and_fix().await {
                clock_checked = Some(std::time::Instant::now());
                crate::clock::report(&state, &check);
            }
        }
        if let Ok(db) = state.lock_db() {
            let _ = crate::clock::release_far_waits(&db, OffsetDateTime::now_utc());
        }

        // 1. refresh disk space and live EET internet reachability
        check_disk_space(&state);
        probe_eet_connectivity(&state).await;

        // 1b. Routine verified local backup during uptime (daily, then hourly
        //     while new sales arrive; never blocks startup or checkout).
        let now_utc = OffsetDateTime::now_utc();
        let now = now_utc.unix_timestamp();
        if now < last_tick {
            // The clock was moved back: what was tried "later" must not hold anything up.
            last_update_check = 0;
            last_local_backup_attempt = 0;
            last_auto_email_attempt = 0;
        }
        last_tick = now;
        let today = crate::db::prague_today_ymd();
        if last_disk_health_day != today {
            last_disk_health_day = today.clone();
            check_disk_health(&state).await;
        }
        let (last_local_ts, latest_sale_ts) = state
            .lock_db()
            .ok()
            .map(|db| {
                let llt = crate::db::get_meta(&db, "last_local_backup_ts").ok().flatten();
                let lst: Option<String> = db
                    .query_row("SELECT MAX(ts) FROM sales", [], |r| r.get(0))
                    .ok()
                    .flatten();
                (llt, lst)
            })
            .unwrap_or((None, None));
        if crate::cloud::should_upload_cloud_backup(
            now_utc,
            &today,
            last_local_ts.as_deref(),
            latest_sale_ts.as_deref(),
            last_local_backup_attempt,
        ) {
            last_local_backup_attempt = now;
            let s2 = state.clone();
            let _ = tokio::task::spawn_blocking(move || run_local_daily_backup(&s2)).await;
        }
        // Archiving only before the first sale of the day.
        let sold_today: bool = state
            .lock_db()
            .ok()
            .map(|db| {
                db.query_row("SELECT COUNT(*) FROM sales WHERE substr(ts,1,10) = ?1", [&today], |r| r.get::<_, i64>(0))
                    .map_or(true, |n| n > 0)
            })
            .unwrap_or(true);
        if !sold_today && last_archive_day != today {
            last_archive_day = today.clone();
            let s2 = state.clone();
            let _ = tokio::task::spawn_blocking(move || run_yearly_archive(&s2)).await;
        }
        check_backup_freshness(&state).await;
        maybe_send_auto_daily_summary_email(&state, now, &mut last_auto_email_attempt).await;
        let auto_update = state.read_cfg().is_ok_and(|c| c.cloud.auto_update);

        // 2. update check every 30 min: download + sha256-verify into <exe>.new
        //    so a 1-click update banner appears on the register (swaps automatically
        //    in the maintenance window, or immediately when the user clicks Update).
        if auto_update && now - last_update_check >= 30 * 60 {
            last_update_check = now;
            match crate::updater::download_staged(&state).await {
                Ok(tag) => {
                    if crate::updater::has_staged() {
                        set_status(
                            &state,
                            "update_staged",
                            "ok",
                            None,
                            &format!("nová verze {tag} je připravená k instalaci"),
                        );
                        // If a release came out after yesterday's closing and no sale
                        // has happened yet today, offer a 30 s countdown instead of
                        // waiting until tomorrow morning.
                        if let Some(staged) = crate::updater::staged_tag() {
                            schedule_morning_update_countdown(&state, &staged).await;
                        }
                    }
                }
                Err(e) => {
                    // Retry in 10 min if network wasn't ready yet.
                    last_update_check = now - 20 * 60;
                    tracing::warn!("ops loop: staged update download failed: {e}");
                    record(&state, "warn", Code::UpdateDownloadFail.as_str(), "update", &format!("stažení aktualizace selhalo: {e}"));
                }
            }
        }

        // 2a. A new version did not work and the old one is back: tell the owner, the
        //     shop itself will not notice.
        if let Some(tag) = crate::updater::failed_newer_version() {
            let msg = format!("nová verze {tag} nefungovala, pokladna běží dál se starou verzí {}", env!("CARGO_PKG_VERSION"));
            set_status(&state, "update_staged", "warn", None, &msg);
            crate::mailer::send_owner_alert_once(
                &state,
                &format!("update_failed_{tag}"),
                &format!("Pokladna: verze {tag} nefungovala, běží stará"),
                &format!("{msg}.\n\nProdávat se dá normálně. Verze {tag} se už znovu nenainstaluje, vydejte opravu s vyšším číslem."),
            )
            .await;
        }

        // 2b. Installs at the next PC start or at night, so after a week something is wrong.
        if auto_update {
            if let Some(days) = crate::updater::staged_waiting_days().filter(|d| *d >= 7) {
                let msg = format!(
                    "nová verze čeká už {days} dní. Vypněte počítač a znovu ho zapněte"
                );
                set_status(&state, "update_staged", "warn", None, &msg);
                let dedup_key = format!("update_waiting_{}", today.get(..7).unwrap_or(&today));
                crate::mailer::send_owner_alert_once(
                    &state,
                    &dedup_key,
                    "Pokladna: vypněte počítač a znovu ho zapněte",
                    &format!("Stav: {msg}.\n\nNová verze se nainstaluje sama hned po zapnutí. Když to nepomůže, podívejte se do Nastavení, Pro technika."),
                )
                .await;
            }
        }

        // 3. apply the staged, verified update ONLY inside the scheduled
        //    maintenance window when the register is idle (never during opening hours).
        if auto_update && crate::updater::has_staged() {
            let (start, end) = match state.read_cfg() {
                Ok(cfg) => (
                    cfg.ops.maintenance_window_start.clone(),
                    cfg.ops.maintenance_window_end.clone(),
                ),
                Err(_) => continue,
            };
            let now_local = crate::db::prague_now();
            let last_sale_age_secs: Option<i64> = state.lock_db().ok().and_then(|db| {
                let ts: Option<String> = db
                    .query_row("SELECT MAX(ts) FROM sales", [], |r| r.get(0))
                    .ok()
                    .flatten();
                ts.and_then(|s| {
                    OffsetDateTime::parse(&s, &time::format_description::well_known::Rfc3339).ok()
                })
                .map(|dt| (OffsetDateTime::now_utc() - dt).whole_seconds().max(0))
            });
            let restore_active = crate::cloud::is_restore_preview_active(&state);
            if should_apply_auto_update(now_local, &start, &end, last_sale_age_secs, restore_active) {
                tracing::info!("ops loop: applying staged update");
                match crate::updater::apply_staged(&state).await {
                    Ok(msg) if msg.starts_with("up-to-date") => {
                        tracing::info!("ops loop: staged update skipped ({msg})");
                    }
                    Ok(msg) => {
                        record(&state, "info", "UPDATE_APPLIED", "update", &msg);
                        set_status(&state, "update_staged", "ok", None, &format!("{msg} — restartuji proces"));
                        tracing::info!("staged update applied ({msg}); exiting ops worker with code 42 so core checkpoints WAL and restarts");
                        std::process::exit(crate::supervisor::RESTART_EXIT_CODE);
                    }
                    Err(e) => {
                        tracing::error!("ops loop: apply staged update failed: {e}");
                        record(&state, "error", Code::UpdateApplyFail.as_str(), "update", &format!("aplikace aktualizace selhala: {e}"));
                        set_status(&state, "update_staged", "error", Some(Code::UpdateApplyFail.as_str()), &e);
                    }
                }
            }
        }
    }
}

/// Spawn a detached hidden PowerShell helper to relaunch `exe` after exit(42)
/// when running standalone (outside `watchdog.ps1 --service`).
#[cfg(windows)]
pub fn spawn_standalone_restart(exe: &std::path::Path) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = exe
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let ps = std::path::PathBuf::from(root)
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let script = concat!(
        "Start-Sleep -Milliseconds 1500; ",
        "$a = @(); ",
        "if ($env:POS_RESTART_ARGS) { ",
        "  $p = $env:POS_RESTART_ARGS | ConvertFrom-Json; ",
        "  if ($p) { $a = @($p) | ForEach-Object { $s = [string]$_; if ($s -match '[\\s\"]') { '\"' + ($s -replace '\"','\\\"') + '\"' } else { $s } } } ",
        "}; ",
        "if ($a.Count -gt 0) { Start-Process -FilePath $env:POS_RESTART_EXE -ArgumentList $a -WorkingDirectory $env:POS_RESTART_DIR } ",
        "else { Start-Process -FilePath $env:POS_RESTART_EXE -WorkingDirectory $env:POS_RESTART_DIR }"
    );
    let _ = std::process::Command::new(ps)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            script,
        ])
        .env("POS_RESTART_EXE", exe)
        .env("POS_RESTART_DIR", &dir)
        .env(
            "POS_RESTART_ARGS",
            serde_json::to_string(&args).unwrap_or_default(),
        )
        .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS)
        .spawn();
}

#[cfg(not(windows))]
pub fn spawn_standalone_restart(_exe: &std::path::Path) {}

/// True when the register has a configured printer (or mock printer in dev/tests).
pub fn has_configured_printer(cfg: &crate::config::Config) -> bool {
    cfg.server.mock_hardware || cfg.hardware.printer_transport != "none"
}

/// Pure decision helper for automatic end-of-day Z-report printing.
/// Prints at most once per Prague calendar day when `enabled`, once the local
/// hour reaches `target_hour`, and only if the shop had at least one sale or
/// storno that day. On printer error, retries after a 10-minute cooldown.
#[allow(clippy::too_many_arguments)]
pub fn should_run_auto_z_report(
    enabled: bool,
    target_hour: u8,
    now_hour: u8,
    today: &str,
    last_printed_date: Option<&str>,
    has_activity: bool,
    now_unix: i64,
    last_attempt_unix: i64,
) -> bool {
    if !enabled || target_hour > 23 || now_hour < target_hour || !has_activity {
        return false;
    }
    if last_printed_date == Some(today) {
        return false;
    }
    if last_attempt_unix > 0 && now_unix.saturating_sub(last_attempt_unix) < 10 * 60 {
        return false;
    }
    true
}

async fn maybe_print_auto_z_report(state: &Arc<AppState>, now_unix: i64, last_attempt: &mut i64) {
    let (enabled, target_hour, has_printer) = {
        let Ok(cfg) = state.read_cfg() else { return };
        (
            cfg.ops.auto_z_report_enabled,
            cfg.ops.auto_z_report_hour,
            has_configured_printer(&cfg),
        )
    };
    if !enabled || !has_printer {
        return;
    }
    let prague = crate::db::prague_now();
    let today = format!("{:04}-{:02}-{:02}", prague.year(), prague.month() as u8, prague.day());
    let now_hour = prague.hour();
    let (last_printed, report) = {
        let Ok(db) = state.lock_db() else { return };
        let lp = crate::db::get_meta(&db, "last_auto_z_report_date").ok().flatten();
        let rep = crate::db::daily_report(&db, &today).ok();
        (lp, rep)
    };
    let Some(report) = report else { return };
    let has_activity = report.sale_count > 0 || report.storno_count > 0;
    if !should_run_auto_z_report(
        enabled,
        target_hour,
        now_hour,
        &today,
        last_printed.as_deref(),
        has_activity,
        now_unix,
        *last_attempt,
    ) {
        return;
    }
    *last_attempt = now_unix;
    let text = {
        let Ok(cfg) = state.read_cfg() else { return };
        crate::receipt::render_z_report(&cfg, &report)
    };
    let hw = state.hardware.clone();
    let res = crate::hardware::worker::device_call(
        crate::hardware::worker::Device::Printer,
        crate::hardware::worker::PRINT_TIMEOUT,
        move || hw.print_receipt(&text),
    )
    .await;
    match res {
        Ok(()) => {
            if let Ok(db) = state.lock_db() {
                let _ = crate::db::set_meta(&db, "last_auto_z_report_date", &today);
            }
            record(
                state,
                "info",
                "AUTO_Z_PRINTED",
                "ops",
                &format!("automatická denní uzávěrka za {today} vytištěna ({:02}:00)", target_hour),
            );
            let s2 = state.clone();
            tokio::spawn(async move {
                let _ = tokio::task::spawn_blocking(move || run_local_daily_backup(&s2)).await;
            });
        }
        Err(e) => {
            record(
                state,
                "warn",
                Code::HwPrintFail.as_str(),
                "hardware",
                &format!("automatický tisk denní uzávěrky {today}: {e}"),
            );
        }
    }
}

/// Format a concise end-of-day sales summary email for the shop owner.
pub fn format_daily_owner_summary(shop_name: &str, report: &crate::db::DailyReport) -> String {
    let fmt = |hale: i64| -> String {
        let sign = if hale < 0 { "-" } else { "" };
        let a = hale.unsigned_abs();
        format!("{sign}{},{:02} Kč", a / 100, a % 100)
    };
    let cash_drawer = report.cash_net_hale + report.cash_rounding_hale;
    let mut body = format!(
        "Denní přehled prodeje — {} ({})\n\n\
         Celkem tržby (čisté): {}\n\
         - Hotově (v zásuvce): {}\n\
         - Kartou: {}\n",
        shop_name,
        report.date,
        fmt(report.total_net_hale),
        fmt(cash_drawer),
        fmt(report.card_net_hale),
    );
    if report.qr_net_hale != 0 {
        body.push_str(&format!("- QR platby: {}\n", fmt(report.qr_net_hale)));
    }
    let unlinked = if report.unlinked_return_count > 0 {
        format!(
            " (z toho bez účtenky: {}, {})",
            report.unlinked_return_count,
            fmt(report.unlinked_return_hale)
        )
    } else {
        String::new()
    };
    body.push_str(&format!(
        "\nÚčtenek: {} prodejů, {} storn{unlinked}\nEET 2.0: odesláno {}, ve frontě {}\n",
        report.sale_count, report.storno_count, report.eet_sent_count, report.eet_pending_count
    ));
    body
}

async fn maybe_send_auto_daily_summary_email(
    state: &Arc<AppState>,
    now_unix: i64,
    last_attempt: &mut i64,
) {
    let (enabled, target_hour, can_send) = {
        let Ok(cfg) = state.read_cfg() else { return };
        (
            cfg.ops.auto_daily_summary_email,
            cfg.ops.auto_z_report_hour,
            cfg.can_send_mail() && cfg.owner_alert_recipient().is_some(),
        )
    };
    if !enabled || !can_send {
        return;
    }
    let prague = crate::db::prague_now();
    let today = format!("{:04}-{:02}-{:02}", prague.year(), prague.month() as u8, prague.day());
    let now_hour = prague.hour();
    let (last_sent, report) = {
        let Ok(db) = state.lock_db() else { return };
        let ls = crate::db::get_meta(&db, "last_auto_daily_email_date").ok().flatten();
        let rep = crate::db::daily_report(&db, &today).ok();
        (ls, rep)
    };
    let Some(report) = report else { return };
    let has_activity = report.sale_count > 0 || report.storno_count > 0;
    if !should_run_auto_z_report(
        enabled,
        target_hour,
        now_hour,
        &today,
        last_sent.as_deref(),
        has_activity,
        now_unix,
        *last_attempt,
    ) {
        return;
    }
    *last_attempt = now_unix;
    let Ok(cfg) = state.read_cfg().map(|c| c.clone()) else { return };
    let subject = format!("Denní přehled {} — {}", today, cfg.shop.name);
    let body = format_daily_owner_summary(&cfg.shop.name, &report);
    match crate::mailer::send_owner_alert(&cfg, &subject, &body).await {
        Ok(recip) => {
            if let Ok(db) = state.lock_db() {
                let _ = crate::db::set_meta(&db, "last_auto_daily_email_date", &today);
            }
            record(
                state,
                "info",
                "AUTO_DAILY_EMAIL_SENT",
                "mail",
                &format!("denní přehled za {today} odeslán na {recip}"),
            );
        }
        Err(e) => {
            record(
                state,
                "warn",
                Code::MailSendFail.as_str(),
                "mail",
                &format!("automatický denní přehled {today}: {e}"),
            );
        }
    }
}

/// Previous completed calendar month as `"YYYY-MM"` (e.g. Jan 2027 -> `"2026-12"`).
pub fn prev_calendar_ym(year: i32, month: u8) -> String {
    let (py, pm) = if month <= 1 { (year - 1, 12) } else { (year, month - 1) };
    format!("{py:04}-{pm:02}")
}

/// Pure decision helper for automatic monthly Z-report printing on the 1st of the new month
/// (or the first opening day of the new month if the shop was closed on the 1st).
pub fn should_run_auto_monthly_z_report(
    enabled: bool,
    prev_ym: &str,
    last_printed_ym: Option<&str>,
    has_activity: bool,
    now_unix: i64,
    last_attempt_unix: i64,
) -> bool {
    if !enabled || !has_activity || last_printed_ym == Some(prev_ym) {
        return false;
    }
    if last_attempt_unix > 0 && now_unix.saturating_sub(last_attempt_unix) < 10 * 60 {
        return false;
    }
    true
}

async fn maybe_print_auto_monthly_z_report(
    state: &Arc<AppState>,
    now_unix: i64,
    last_attempt: &mut i64,
) {
    let (enabled, has_printer, backup_dir, mode) = {
        let Ok(cfg) = state.read_cfg() else { return };
        let mode = if cfg.is_playground() { "playground" } else { "production" };
        (
            cfg.ops.auto_monthly_z_report_enabled,
            has_configured_printer(&cfg),
            cfg.backup_dir(),
            mode,
        )
    };
    if !enabled || !has_printer {
        return;
    }
    let prague = crate::db::prague_now();
    let prev_ym = prev_calendar_ym(prague.year(), prague.month() as u8);
    let last_printed = state
        .lock_db()
        .ok()
        .and_then(|db| crate::db::get_meta(&db, "last_auto_monthly_z_report_ym").ok().flatten());
    if last_printed.as_deref() == Some(prev_ym.as_str()) {
        return;
    }
    if *last_attempt > 0 && now_unix.saturating_sub(*last_attempt) < 10 * 60 {
        return;
    }
    let (py, pm) = if (prague.month() as u8) <= 1 {
        (prague.year() - 1, 12u8)
    } else {
        (prague.year(), prague.month() as u8 - 1)
    };
    let archive_dir = backup_dir.join("archive");
    let st = state.clone();
    let prev_ym_q = prev_ym.clone();
    let report = tokio::task::spawn_blocking(move || {
        with_live_snapshot(&st, |db| {
            crate::archive::with_month(db, &archive_dir, mode, py, pm, |c| {
                crate::db::monthly_report(c, &prev_ym_q)
            })
        })
    })
    .await
    .ok()
    .and_then(Result::ok);
    let Some(report) = report else { return };
    let has_activity = report.sale_count > 0 || report.storno_count > 0;
    if !should_run_auto_monthly_z_report(
        enabled,
        &prev_ym,
        last_printed.as_deref(),
        has_activity,
        now_unix,
        *last_attempt,
    ) {
        return;
    }
    *last_attempt = now_unix;
    let text = {
        let Ok(cfg) = state.read_cfg() else { return };
        crate::receipt::render_monthly_report(&cfg, &report)
    };
    let hw = state.hardware.clone();
    let res = crate::hardware::worker::device_call(
        crate::hardware::worker::Device::Printer,
        crate::hardware::worker::PRINT_TIMEOUT,
        move || hw.print_receipt(&text),
    )
    .await;
    match res {
        Ok(()) => {
            if let Ok(db) = state.lock_db() {
                let _ = crate::db::set_meta(&db, "last_auto_monthly_z_report_ym", &prev_ym);
            }
            record(
                state,
                "info",
                "AUTO_MONTHLY_Z_PRINTED",
                "ops",
                &format!("automatická měsíční uzávěrka za {prev_ym} vytištěna"),
            );
        }
        Err(e) => {
            record(
                state,
                "warn",
                Code::HwPrintFail.as_str(),
                "hardware",
                &format!("automatický tisk měsíční uzávěrky {prev_ym}: {e}"),
            );
        }
    }
}

/// Maximum number of rows kept in ops_events (ring buffer retention).
pub const EVENTS_RETENTION: i64 = 2000;

/// Stable machine-readable error codes. The STRING FORM is the contract —
/// never renumber/rename existing codes once shipped. The full taxonomy ships
/// now; variants not yet produced by any loop are wired by later briefs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Code {
    EetSendFail,
    EetServerDown,
    EetWarning,
    EetCertMissing,
    EetCertExpiry,
    EetCertInvalid,
    MailSendFail,
    CloudHealthFail,
    CloudBackupFail,
    CloudSalesFail,
    CloudRestoreFail,
    UpdateCheckFail,
    UpdateDownloadFail,
    UpdateShaMismatch,
    UpdateApplyFail,
    DbBackupFail,
    DbOpenFail,
    HwPrintFail,
    OpsBootCheckFail,
}

impl Code {
    pub fn as_str(&self) -> &'static str {
        match self {
            Code::EetSendFail => "EET_SEND_FAIL",
            Code::EetServerDown => "EET_SERVER_DOWN",
            Code::EetWarning => "EET_WARNING",
            Code::EetCertMissing => "EET_CERT_MISSING",
            Code::EetCertExpiry => "EET_CERT_EXPIRY",
            Code::EetCertInvalid => "EET_CERT_INVALID",
            Code::MailSendFail => "MAIL_SEND_FAIL",
            Code::CloudHealthFail => "CLOUD_HEALTH_FAIL",
            Code::CloudBackupFail => "CLOUD_BACKUP_FAIL",
            Code::CloudSalesFail => "CLOUD_SALES_FAIL",
            Code::CloudRestoreFail => "CLOUD_RESTORE_FAIL",
            Code::UpdateCheckFail => "UPDATE_CHECK_FAIL",
            Code::UpdateDownloadFail => "UPDATE_DOWNLOAD_FAIL",
            Code::UpdateShaMismatch => "UPDATE_SHA_MISMATCH",
            Code::UpdateApplyFail => "UPDATE_APPLY_FAIL",
            Code::DbBackupFail => "DB_BACKUP_FAIL",
            Code::DbOpenFail => "DB_OPEN_FAIL",
            Code::HwPrintFail => "HW_PRINT_FAIL",
            Code::OpsBootCheckFail => "OPS_BOOT_CHECK_FAIL",
        }
    }
}

impl std::fmt::Display for Code {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Append one event to the ops_events ring buffer (retention: most recent
/// EVENTS_RETENTION rows) and mirror warn/error to tracing.
pub fn record(state: &AppState, level: &str, code: &str, subsystem: &str, message: &str) {
    match level {
        "error" => tracing::error!("[{code}] {subsystem}: {message}"),
        "warn" => tracing::warn!("[{code}] {subsystem}: {message}"),
        _ => tracing::info!("[{code}] {subsystem}: {message}"),
    }
    let Ok(db) = state.lock_db() else {
        return;
    };
    let now = now_rfc3339();
    let _ = db.execute(
        "INSERT INTO ops_events (ts, level, code, subsystem, message) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![now, level, code, subsystem, message],
    );
    // cheap batch retention: keep only the most recent EVENTS_RETENTION events
    let _ = db.execute(
        "DELETE FROM ops_events WHERE id NOT IN (SELECT id FROM ops_events ORDER BY id DESC LIMIT ?1)",
        params![EVENTS_RETENTION],
    );
}

/// Upsert the last-known state of one subsystem in ops_status.
pub fn set_status(state: &AppState, key: &str, level: &str, code: Option<&str>, message: &str) {
    let Ok(db) = state.lock_db() else {
        return;
    };
    let _ = db.execute(
        r#"INSERT INTO ops_status (key, level, code, message, updated_at)
           VALUES (?1, ?2, ?3, ?4, ?5)
           ON CONFLICT(key) DO UPDATE SET level=?2, code=?3, message=?4, updated_at=?5"#,
        params![key, level, code, message, now_rfc3339()],
    );
}

/// All ops_status rows as a JSON array, ordered by key.
pub fn status_snapshot(state: &AppState) -> Value {
    let Ok(db) = state.lock_db() else {
        return json!([]);
    };
    let mut stmt = match db.prepare(
        "SELECT key, level, code, message, updated_at FROM ops_status ORDER BY key",
    ) {
        Ok(s) => s,
        Err(_) => return json!([]),
    };
    let rows = stmt
        .query_map([], |r| {
            Ok(json!({
                "key": r.get::<_, String>(0)?,
                "level": r.get::<_, String>(1)?,
                "code": r.get::<_, Option<String>>(2)?,
                "message": r.get::<_, String>(3)?,
                "updated_at": r.get::<_, String>(4)?,
            }))
        })
        .map(|m| m.filter_map(|r| r.ok()).collect::<Vec<_>>())
        .unwrap_or_default();
    json!(rows)
}

/// Recent ops_events as a JSON array, newest first, optionally filtered by code.
pub fn events(state: &AppState, limit: usize, code_filter: Option<&str>) -> Value {
    let limit = (limit.clamp(1, EVENTS_RETENTION as usize)) as i64;
    let Ok(db) = state.lock_db() else {
        return json!([]);
    };
    let map_row = |r: &rusqlite::Row| -> rusqlite::Result<Value> {
        Ok(json!({
            "id": r.get::<_, i64>(0)?,
            "ts": r.get::<_, String>(1)?,
            "level": r.get::<_, String>(2)?,
            "code": r.get::<_, String>(3)?,
            "subsystem": r.get::<_, String>(4)?,
            "message": r.get::<_, String>(5)?,
        }))
    };
    let rows: Vec<Value> = match code_filter {
        Some(code) => db
            .prepare("SELECT id, ts, level, code, subsystem, message FROM ops_events WHERE code=?1 ORDER BY id DESC LIMIT ?2")
            .and_then(|mut s| {
                s.query_map(params![code, limit], map_row)
                    .map(|m| m.filter_map(|r| r.ok()).collect::<Vec<_>>())
            })
            .unwrap_or_default(),
        None => db
            .prepare("SELECT id, ts, level, code, subsystem, message FROM ops_events ORDER BY id DESC LIMIT ?1")
            .and_then(|mut s| {
                s.query_map(params![limit], map_row)
                    .map(|m| m.filter_map(|r| r.ok()).collect::<Vec<_>>())
            })
            .unwrap_or_default(),
    };
    json!(rows)
}

/// Worst level across all ops_status rows: "error" > "warn" > "ok".
pub fn overall_health(state: &AppState) -> &'static str {
    let Ok(db) = state.lock_db() else {
        return "error";
    };
    let mut stmt = match db.prepare("SELECT level FROM ops_status") {
        Ok(s) => s,
        Err(_) => return "ok",
    };
    let mut worst = "ok";
    if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
        for level in rows.flatten() {
            match level.as_str() {
                "error" => return "error",
                "warn" if worst == "ok" => worst = "warn",
                _ => {}
            }
        }
    }
    worst
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::db;
    use crate::hardware::mock::MockHardware;
    use rusqlite::Connection;
    use std::sync::{Arc, Mutex, RwLock};

    fn test_state() -> Arc<AppState> {
        let conn = Connection::open_in_memory().unwrap();
        db::migrate(&conn).unwrap();
        let cfg: Config = toml::from_str(include_str!("../config.toml")).expect("embedded config.toml parses");
        let hw = MockHardware::new(&std::env::temp_dir().join("pos_ops_test_logs")).unwrap();
        Arc::new(AppState {
            config: RwLock::new(cfg),
            db: Mutex::new(conn),
            hardware: Arc::new(hw),
            scanner: crate::hardware::scanner::ScannerHub::new(),
            signer: RwLock::new(None),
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

    #[test]
    fn lowspec_parse_truthy_accepts_only_explicit_true_values() {
        for value in ["1", "true", "YES"] {
            assert!(parse_truthy(value), "{value} must enable lowspec");
        }
        for value in ["0", "false", ""] {
            assert!(!parse_truthy(value), "{value} must not enable lowspec");
        }
    }

    #[test]
    fn code_string_forms_are_stable() {
        assert_eq!(Code::EetSendFail.as_str(), "EET_SEND_FAIL");
        assert_eq!(Code::EetCertMissing.as_str(), "EET_CERT_MISSING");
        assert_eq!(Code::EetCertExpiry.as_str(), "EET_CERT_EXPIRY");
        assert_eq!(Code::EetCertInvalid.as_str(), "EET_CERT_INVALID");
        assert_eq!(Code::MailSendFail.as_str(), "MAIL_SEND_FAIL");
        assert_eq!(Code::CloudHealthFail.as_str(), "CLOUD_HEALTH_FAIL");
        assert_eq!(Code::CloudBackupFail.as_str(), "CLOUD_BACKUP_FAIL");
        assert_eq!(Code::CloudSalesFail.as_str(), "CLOUD_SALES_FAIL");
        assert_eq!(Code::CloudRestoreFail.as_str(), "CLOUD_RESTORE_FAIL");
        assert_eq!(Code::UpdateCheckFail.as_str(), "UPDATE_CHECK_FAIL");
        assert_eq!(Code::UpdateDownloadFail.as_str(), "UPDATE_DOWNLOAD_FAIL");
        assert_eq!(Code::UpdateShaMismatch.as_str(), "UPDATE_SHA_MISMATCH");
        assert_eq!(Code::UpdateApplyFail.as_str(), "UPDATE_APPLY_FAIL");
        assert_eq!(Code::DbBackupFail.as_str(), "DB_BACKUP_FAIL");
        assert_eq!(Code::DbOpenFail.as_str(), "DB_OPEN_FAIL");
        assert_eq!(Code::HwPrintFail.as_str(), "HW_PRINT_FAIL");
        assert_eq!(Code::OpsBootCheckFail.as_str(), "OPS_BOOT_CHECK_FAIL");
    }

    #[test]
    fn events_retention_trims_to_2000() {
        let state = test_state();
        for i in 0..(EVENTS_RETENTION + 5) {
            record(&state, "info", Code::EetSendFail.as_str(), "eet", &format!("event {i}"));
        }
        let db = state.db.lock().unwrap();
        let count: i64 = db
            .query_row("SELECT COUNT(*) FROM ops_events", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, EVENTS_RETENTION);
        // the oldest 5 were trimmed: remaining ids start at 6
        let min_id: i64 = db
            .query_row("SELECT MIN(id) FROM ops_events", [], |r| r.get(0))
            .unwrap();
        assert_eq!(min_id, 6);
    }

    #[test]
    fn overall_health_escalates_worst_status() {
        let state = test_state();
        assert_eq!(overall_health(&state), "ok");
        set_status(&state, "eet_pending", "ok", None, "0 čeká");
        assert_eq!(overall_health(&state), "ok");
        set_status(&state, "eet_signer", "warn", Some(Code::EetCertExpiry.as_str()), "expiruje za 20 dní");
        assert_eq!(overall_health(&state), "warn");
        set_status(&state, "last_health", "error", Some(Code::CloudHealthFail.as_str()), "ping selhal");
        assert_eq!(overall_health(&state), "error");
        // recovering one key does not clear the error from another key
        set_status(&state, "last_health", "ok", None, "OK");
        assert_eq!(overall_health(&state), "warn");
    }

    #[test]
    fn yearly_archive_keeps_rows_and_reports_error_when_the_marked_zip_is_truncated() {
        let state = test_state();
        let dir = std::env::temp_dir().join(format!("pos_ops_yearly_archive_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        {
            let mut cfg = state.write_cfg().unwrap();
            cfg.server.mode = "production".into();
            cfg.paths.data_dir = dir.display().to_string();
        }
        let this_year = db::prague_now().year();
        let archive_dir = dir.join("backups").join("archive");
        std::fs::create_dir_all(&archive_dir).unwrap();
        let name = "archive_production_2021.db.zip";
        let zipped = crate::archive::zip_bytes("pos.db", b"not really a database").unwrap();
        std::fs::write(archive_dir.join(name), &zipped[..zipped.len() / 2]).unwrap();
        {
            let conn = state.lock_db().unwrap();
            conn.execute(
                "INSERT INTO sales(id,receipt_no,ts,payment_method,total_hale) VALUES (1,1,'2021-06-15T10:00:00+02:00','cash',1000)",
                [],
            )
            .unwrap();
            conn.execute(
                &format!("INSERT INTO sales(id,receipt_no,ts,payment_method,total_hale) VALUES (2,2,'{this_year}-06-15T10:00:00+02:00','cash',1000)"),
                [],
            )
            .unwrap();
            db::set_meta(&conn, "archive_deleting_year_2021", name).unwrap();
        }

        run_yearly_archive(&state);

        let conn = state.lock_db().unwrap();
        let old_rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM sales WHERE substr(ts,1,4) = '2021'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(old_rows, 1, "the old receipt is kept");
        assert_eq!(db::get_meta(&conn, "archive_deleting_year_2021").unwrap().as_deref(), Some(name));
        let level: String = conn
            .query_row("SELECT level FROM ops_status WHERE key = 'archive'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(level, "error");
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn events_code_filter_and_newest_first() {
        let state = test_state();
        record(&state, "error", Code::EetSendFail.as_str(), "eet", "první");
        record(&state, "error", Code::CloudHealthFail.as_str(), "cloud", "druhá");
        record(&state, "error", Code::EetSendFail.as_str(), "eet", "třetí");
        let all = events(&state, 200, None);
        let arr = all.as_array().unwrap();
        assert_eq!(arr.len(), 3);
        assert_eq!(arr[0]["message"], "třetí"); // newest first
        let filtered = events(&state, 200, Some(Code::EetSendFail.as_str()));
        let farr = filtered.as_array().unwrap();
        assert_eq!(farr.len(), 2);
        assert!(farr.iter().all(|e| e["code"] == "EET_SEND_FAIL"));
        assert_eq!(farr[0]["message"], "třetí");
        // limit is honored
        let limited = events(&state, 1, None);
        assert_eq!(limited.as_array().unwrap().len(), 1);
    }

    #[test]
    fn eet_warning_and_cert_error_turn_traffic_light_red() {
        let state = test_state();
        let p12 = std::fs::read("docs/eet2/CA_EET-Playground-CZ00000019.p12").unwrap();
        let signer = crate::eet::signer::Signer::from_p12(&p12, "aaaa1111").unwrap();
        *state.write_signer().unwrap() = Some(signer);

        // Baseline green
        assert_eq!(traffic_light_signal(&state)["level"], "ok");

        // EET warning from GFŘ must turn traffic light red (P0-1)
        set_status(&state, "eet_warning", "error", Some(Code::EetWarning.as_str()), "účtenka č. 1: varování 1");
        let sig = traffic_light_signal(&state);
        assert_eq!(sig["level"], "error");
        assert!(sig["detail"].as_str().unwrap().contains("varování 1"));

        // Clear warning -> back to green
        set_status(&state, "eet_warning", "ok", None, "bez varování GFŘ");
        assert_eq!(traffic_light_signal(&state)["level"], "ok");

        // Cert CN mismatch (eet_signer = error) -> red
        set_status(&state, "eet_signer", "error", Some(Code::EetCertInvalid.as_str()), "EIČ nesedí");
        assert_eq!(traffic_light_signal(&state)["level"], "error");
    }

    #[test]
    fn migration_from_user_version_2_creates_ops_tables() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA user_version = 2;").unwrap();
        db::migrate(&conn).unwrap();
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(version, 27);
        for table in ["ops_status", "ops_events"] {
            let n: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
                    params![table],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(n, 1, "table {table} must exist after v2 -> v4 migration");
        }
        let idx: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name='idx_ops_events_ts'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(idx, 1);
    }

    fn at(hour: u8, minute: u8) -> OffsetDateTime {
        OffsetDateTime::now_utc()
            .replace_hour(hour)
            .unwrap()
            .replace_minute(minute)
            .unwrap()
            .replace_second(0)
            .unwrap()
    }

    #[test]
    fn maintenance_window_basic() {
        assert!(in_maintenance_window(at(3, 30), "03:00", "05:00"));
        assert!(in_maintenance_window(at(3, 0), "03:00", "05:00")); // start inclusive
        assert!(!in_maintenance_window(at(12, 0), "03:00", "05:00"));
        assert!(!in_maintenance_window(at(5, 0), "03:00", "05:00")); // end exclusive
        assert!(!in_maintenance_window(at(2, 59), "03:00", "05:00"));
    }

    #[test]
    fn maintenance_window_overnight_wrap() {
        assert!(in_maintenance_window(at(23, 30), "23:00", "02:00"));
        assert!(in_maintenance_window(at(1, 0), "23:00", "02:00"));
        assert!(in_maintenance_window(at(23, 0), "23:00", "02:00"));
        assert!(!in_maintenance_window(at(2, 0), "23:00", "02:00")); // end exclusive
        assert!(!in_maintenance_window(at(12, 0), "23:00", "02:00"));
    }

    #[test]
    fn maintenance_window_malformed_is_false() {
        assert!(!in_maintenance_window(at(3, 30), "3-00", "05:00"));
        assert!(!in_maintenance_window(at(3, 30), "abc", "05:00"));
        assert!(!in_maintenance_window(at(3, 30), "03:00", "25:00"));
        assert!(!in_maintenance_window(at(3, 30), "03:00", "03:60"));
        assert!(!in_maintenance_window(at(3, 30), "", ""));
        assert!(!in_maintenance_window(at(3, 30), "03:00", "03:00")); // empty window
    }

    #[test]
    fn morning_update_runs_once_before_the_first_sale() {
        let may = |sale: Option<&str>, tried: Option<&str>| may_update_before_opening("2026-12-23", "v0.4.0", sale, tried);
        assert!(may(None, None), "new shop");
        assert!(may(Some("2026-12-22"), Some("2026-12-22 v0.4.0")), "the next morning it tries again");
        assert!(may(Some("2026-12-22"), Some("2026-12-23 v0.3.9")), "another version");
        assert!(!may(Some("2026-12-23"), None), "already selling today");
        assert!(!may(Some("2026-12-22"), Some("2026-12-23 v0.4.0")), "never twice in one day");
    }

    #[test]
    fn pending_auto_update_meta_checks_countdown_sale_and_staleness() {
        let now = 1_800_000_000i64;
        assert_eq!(
            pending_auto_update_from_meta(now, Some(now + 24), Some("v0.5.7"), Some("v0.5.7"), "2027-01-02", Some("2027-01-01"), false),
            Some(("v0.5.7".to_string(), 24))
        );
        // Zero seconds left while swap is imminent stays visible briefly.
        assert_eq!(
            pending_auto_update_from_meta(now, Some(now - 5), Some("v0.5.7"), Some("v0.5.7"), "2027-01-02", None, false),
            Some(("v0.5.7".to_string(), 0))
        );
        // Stale marker (>120s overdue) is ignored.
        assert_eq!(
            pending_auto_update_from_meta(now, Some(now - 121), Some("v0.5.7"), Some("v0.5.7"), "2027-01-02", None, false),
            None
        );
        // Any sale today cancels the pending notice.
        assert_eq!(
            pending_auto_update_from_meta(now, Some(now + 20), Some("v0.5.7"), Some("v0.5.7"), "2027-01-02", Some("2027-01-02"), false),
            None
        );
        // Restore preview cancels it too.
        assert_eq!(
            pending_auto_update_from_meta(now, Some(now + 20), Some("v0.5.7"), Some("v0.5.7"), "2027-01-02", None, true),
            None
        );
        // Mismatched or missing staged tag is ignored.
        assert_eq!(
            pending_auto_update_from_meta(now, Some(now + 20), Some("v0.5.7"), Some("v0.5.8"), "2027-01-02", None, false),
            None
        );
        assert_eq!(
            pending_auto_update_from_meta(now, Some(now + 20), Some("v0.5.7"), None, "2027-01-02", None, false),
            None
        );
    }

    #[test]
    fn postpone_auto_update_clears_countdown_and_blocks_repeat_today() {
        let state = test_state();
        let today = crate::db::prague_today_ymd();
        {
            let db = state.lock_db().unwrap();
            crate::db::set_meta(&db, PENDING_AUTO_UPDATE_AT_META, "1900000000").unwrap();
            crate::db::set_meta(&db, PENDING_AUTO_UPDATE_TAG_META, "v0.5.7").unwrap();
        }
        let tag = postpone_auto_update(&state).unwrap();
        assert_eq!(tag, "v0.5.7");
        let db = state.lock_db().unwrap();
        assert_eq!(crate::db::get_meta(&db, PENDING_AUTO_UPDATE_AT_META).unwrap(), None);
        assert_eq!(crate::db::get_meta(&db, PENDING_AUTO_UPDATE_TAG_META).unwrap(), None);
        let attempt = crate::db::get_meta(&db, MORNING_UPDATE_ATTEMPT_META).unwrap();
        assert_eq!(attempt.as_deref(), Some(format!("{today} v0.5.7").as_str()));
        assert!(!may_update_before_opening(&today, "v0.5.7", None, attempt.as_deref()));
    }

    #[test]
    fn auto_update_requires_maintenance_window_and_idle_register() {
        // Opening hours (09:00) with zero sales must NEVER trigger an auto-update.
        assert!(!should_apply_auto_update(at(9, 0), "03:00", "05:00", None, false));
        // Inside maintenance window (03:30) but a sale happened 2 minutes ago -> busy, wait.
        assert!(!should_apply_auto_update(at(3, 30), "03:00", "05:00", Some(120), false));
        // Inside maintenance window but a restore preview session is active -> wait.
        assert!(!should_apply_auto_update(at(3, 30), "03:00", "05:00", Some(3600), true));
        // Inside maintenance window and idle (>= 10 min since last sale or no sales) -> allowed.
        assert!(should_apply_auto_update(at(3, 30), "03:00", "05:00", Some(600), false));
        assert!(should_apply_auto_update(at(3, 30), "03:00", "05:00", None, false));
    }

    #[test]
    fn boot_self_check_sets_db_status_ok_on_temp_db() {
        let state = test_state();
        boot_self_check(&state);
        let snap = status_snapshot(&state);
        let arr = snap.as_array().unwrap();
        let db_row = arr.iter().find(|r| r["key"] == "db").expect("db status row present");
        assert_eq!(db_row["level"], "ok");
        assert_eq!(db_row["code"], Value::Null);
        // no signer in the test state -> EET_CERT_MISSING must be surfaced
        let signer_row = arr.iter().find(|r| r["key"] == "eet_signer").expect("eet_signer row present");
        assert_eq!(signer_row["level"], "error");
        assert_eq!(signer_row["code"], "EET_CERT_MISSING");
    }

    #[test]
    fn set_status_upserts_and_snapshot_lists_rows() {
        let state = test_state();
        set_status(&state, "last_backup", "ok", None, "záloha OK");
        set_status(&state, "last_backup", "error", Some(Code::CloudBackupFail.as_str()), "upload selhal");
        let snap = status_snapshot(&state);
        let arr = snap.as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["key"], "last_backup");
        assert_eq!(arr[0]["level"], "error");
        assert_eq!(arr[0]["code"], "CLOUD_BACKUP_FAIL");
    }

    #[test]
    fn hardware_health_detects_present_and_missing_devices() {
        let mut hw = crate::config::HardwareCfg {
            printer_transport: "windows_spooler".into(),
            printer_port: "XP-80C".into(),
            pole_transport: "serial".into(),
            pole_port: "COM4".into(),
            pole_usb_vid: Some(0x10C4),
            pole_usb_pid: Some(0xEA60),
            scanner_mode: "keyboard_wedge".into(),
            ..Default::default()
        };

        // Mock mode is always OK.
        let empty_scan = crate::hardware::discovery::HardwareScanResult {
            platform: "windows",
            windows_printers: vec![],
            serial_ports: vec![],
            presets: crate::hardware::discovery::presets(),
        };
        assert_eq!(evaluate_hardware_health(&hw, true, &empty_scan).0, "ok");

        // Missing printer + pole display in real mode -> warn with HW_PRINT_FAIL.
        let (lvl, code, msg) = evaluate_hardware_health(&hw, false, &empty_scan);
        assert_eq!(lvl, "warn");
        assert_eq!(code, Some("HW_PRINT_FAIL"));
        assert!(msg.contains("XP-80C") && msg.contains("COM4"));

        // Both present (even if COM4 moved to COM6 via USB VID/PID rebind!) -> ok.
        let ok_scan = crate::hardware::discovery::HardwareScanResult {
            platform: "windows",
            windows_printers: vec![crate::hardware::winspool::WindowsPrinterInfo {
                name: "XP-80C".into(),
                port_name: "USB001".into(),
                driver_name: "XP-80C".into(),
                is_default: false,
                is_offline: false,
                likely_pos: true,
            }],
            serial_ports: vec![crate::hardware::discovery::DetectedSerialPort {
                port_name: "COM6".into(),
                is_usb: true,
                usb_vid: Some(0x10C4),
                usb_pid: Some(0xEA60),
                serial_number: Some("0001".into()),
                usb_location: None,
                manufacturer: Some("Silicon Laboratories".into()),
                product: Some("CP210x".into()),
                chip_hint: "Silicon Labs".into(),
                suggested_role: "pole".into(),
                suggested_preset_id: Some("virtuos_vfd".into()),
                display_label: "COM6 — CP210x".into(),
            }],
            presets: crate::hardware::discovery::presets(),
        };
        let (lvl2, code2, msg2) = evaluate_hardware_health(&hw, false, &ok_scan);
        assert_eq!(lvl2, "ok");
        assert_eq!(code2, None);
        assert!(msg2.contains("XP-80C") && msg2.contains("COM6"));

        // Per-device health gives printer, drawer, and display their own status
        // and reports missing serial even when another adapter with same VID/PID exists.
        hw.pole_usb_serial = Some("POLE-SN-1".into());
        let wrong_sn_scan = crate::hardware::discovery::HardwareScanResult {
            platform: "windows",
            windows_printers: ok_scan.windows_printers.clone(),
            serial_ports: vec![crate::hardware::discovery::DetectedSerialPort {
                port_name: "COM4".into(),
                is_usb: true,
                usb_vid: Some(0x10C4),
                usb_pid: Some(0xEA60),
                serial_number: Some("OTHER-SN-9".into()),
                usb_location: None,
                manufacturer: None,
                product: None,
                chip_hint: "CP210x".into(),
                suggested_role: "pole".into(),
                suggested_preset_id: None,
                display_label: "COM4".into(),
            }],
            presets: crate::hardware::discovery::presets(),
        };
        let devs = evaluate_hardware_devices(&hw, false, &wrong_sn_scan);
        let pr = devs.iter().find(|d| d.key == "hw_printer").unwrap();
        let dr = devs.iter().find(|d| d.key == "hw_drawer").unwrap();
        let po = devs.iter().find(|d| d.key == "hw_pole").unwrap();
        assert_eq!(pr.level, "ok");
        assert_eq!(dr.level, "ok");
        assert_eq!(po.level, "warn");
        assert!(po.message.contains("POLE-SN-1"));
    }

    #[test]
    fn diagnostics_report_never_leaks_secrets() {
        let state = test_state();
        {
            let mut cfg = state.config.write().unwrap();
            cfg.eet.cert_password = "SUPER_SECRET_CERT_PW".into();
            cfg.mail.smtp_password = "SUPER_SECRET_SMTP_PW".into();
            cfg.cloud.device_key = "SUPER_SECRET_DEV_KEY".into();
        }
        let report = build_diagnostics_report(&state);
        assert!(report.contains("=== POS DIAGNOSTIKA"));
        for secret in [
            "SUPER_SECRET_CERT_PW",
            "SUPER_SECRET_SMTP_PW",
            "SUPER_SECRET_DEV_KEY",
            "SUPER_SECRET_BACKUP_PW",
        ] {
            assert!(!report.contains(secret), "diagnostics leaked secret {secret}");
        }
    }

    #[test]
    fn endpoint_host_port_parser_handles_https_and_explicit_port() {
        assert_eq!(
            parse_endpoint_host_port("https://trzbyeet.gov.cz/eet/services/EETServiceSOAP/v4"),
            Some("trzbyeet.gov.cz:443".into())
        );
        assert_eq!(
            parse_endpoint_host_port("http://127.0.0.1:8080/soap"),
            Some("127.0.0.1:8080".into())
        );
        assert_eq!(parse_endpoint_host_port("not-a-url"), None);
    }

    #[test]
    fn traffic_light_reports_green_48h_amber_and_red_compliance_states() {
        // Everything healthy -> green
        let (lvl, lbl, _) = evaluate_traffic_light(true, 0, 0, None, EetLink::Ok, "ok", "ok", "ok", "ok", "ok");
        assert_eq!((lvl, lbl.as_str()), ("ok", "Vše v pořádku"));

        // Internet down with 0 queued -> amber
        let (lvl, lbl, _) = evaluate_traffic_light(true, 0, 0, None, EetLink::NoInternet, "ok", "ok", "ok", "ok", "ok");
        assert_eq!(lvl, "warn");
        assert!(lbl.contains("Internet nejde"));

        // 3 receipts queued offline with 46h left -> amber with countdown
        let (lvl, _, detail) = evaluate_traffic_light(true, 3, 0, Some(46), EetLink::NoInternet, "ok", "ok", "ok", "ok", "ok");
        assert_eq!(lvl, "warn");
        assert!(detail.contains("46 h") && detail.contains("3"));

        // <= 6h left on 48h window -> RED urgent warning
        let (lvl, lbl, _) = evaluate_traffic_light(true, 2, 0, Some(4), EetLink::NoInternet, "ok", "ok", "ok", "ok", "ok");
        assert_eq!(lvl, "error");
        assert!(lbl.contains("internet") && lbl.contains("4 h"));

        // Missing EET cert -> RED
        let (lvl, lbl, _) = evaluate_traffic_light(false, 0, 0, None, EetLink::Ok, "ok", "ok", "ok", "ok", "error");
        assert_eq!(lvl, "error");
        assert!(lbl.contains("certifikát"));

        // Critical RAM -> RED; low RAM -> AMBER
        assert_eq!(evaluate_traffic_light(true, 0, 0, None, EetLink::Ok, "ok", "error", "ok", "ok", "ok").0, "error");
        assert_eq!(evaluate_traffic_light(true, 0, 0, None, EetLink::Ok, "ok", "warn", "ok", "ok", "ok").0, "warn");
    }

    #[test]
    fn an_outage_of_the_tax_office_server_is_not_blamed_on_the_internet() {
        let light = |unsent, hours| {
            evaluate_traffic_light(true, unsent, 0, hours, EetLink::ServerDown, "ok", "ok", "ok", "ok", "ok")
        };
        for (unsent, hours, level) in [(0, None, "warn"), (3, Some(46), "warn"), (3, Some(4), "error")] {
            let (lvl, label, detail) = light(unsent, hours);
            assert_eq!(lvl, level);
            assert!(label.starts_with("Server EET nejde"), "{label}");
            assert!(detail.contains("Internet funguje"), "{detail}");
        }

        let state = test_state();
        *state.signer.write().unwrap() = Some(
            crate::eet::signer::Signer::from_p12(&std::fs::read("testdata/legacy.p12").unwrap(), "aaaa1111").unwrap(),
        );
        let label = |code: Code| {
            set_status(&state, "eet_online", "warn", Some(code.as_str()), "x");
            traffic_light_signal(&state)["label"].as_str().unwrap().to_string()
        };
        assert_eq!(label(Code::EetServerDown), "Server EET nejde, prodávejte dál");
        assert_eq!(label(Code::EetSendFail), "Internet nejde, prodávejte dál");
    }

    #[tokio::test]
    async fn no_internet_and_a_dead_server_are_told_apart() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        const DEAD: &str = "http://127.0.0.1:1/";
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let alive = listener.local_addr().unwrap().to_string();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let _ = s.read(&mut [0u8; 1024]).await;
                let _ = s
                    .write_all(b"HTTP/1.1 204 No Content\r\nDate: Mon, 28 Dec 2026 17:00:00 GMT\r\nConnection: close\r\n\r\n")
                    .await;
            }
        });
        let web = format!("http://{alive}/");
        assert_eq!(eet_link(&alive, false, [DEAD, DEAD]).await, EetLink::Ok);
        assert_eq!(eet_link(&alive, true, [DEAD, DEAD]).await, EetLink::ServerDown);
        assert_eq!(eet_link("127.0.0.1:1", false, [DEAD, &web]).await, EetLink::ServerDown);
        assert_eq!(eet_link("127.0.0.1:1", true, [DEAD, DEAD]).await, EetLink::NoInternet);
    }

    #[test]
    fn disk_space_is_fine_then_low_then_critical() {
        const MB: u64 = 1024 * 1024;
        assert!(disk_space_problem(500 * MB).is_none());
        assert_eq!(disk_space_problem(499 * MB).unwrap().0, "warn");
        assert_eq!(disk_space_problem(100 * MB).unwrap().0, "warn");
        assert_eq!(disk_space_problem(99 * MB).unwrap().0, "error");
    }

    #[test]
    fn the_worst_drive_decides_and_unknown_values_are_ignored() {
        assert_eq!(worst_disk_health("0\r\n"), Some(0));
        assert_eq!(worst_disk_health("0\r\n2\r\n1\r\n"), Some(2));
        assert_eq!(worst_disk_health("5\r\n"), None);
        assert_eq!(worst_disk_health("Access denied"), None);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_answers_the_disk_health_question() {
        assert!(read_disk_health().await.is_some());
    }

    #[test]
    fn a_wrong_clock_shows_a_note_and_clears_once_it_is_right() {
        let state = test_state();
        let label = || traffic_light_signal(&state)["label"].as_str().unwrap().to_string();
        const NOTE: &str = "Zkontrolujte čas v počítači";
        *state.signer.write().unwrap() = Some(
            crate::eet::signer::Signer::from_p12(&std::fs::read("testdata/legacy.p12").unwrap(), "aaaa1111").unwrap(),
        );
        let check = |off_secs, fixed| crate::clock::report(&state, &crate::clock::Check::new(off_secs, fixed));
        check(30, false);
        assert_ne!(label(), NOTE);
        for wrong in [120, -86_400] {
            check(wrong, false);
            assert_eq!(label(), NOTE, "the clock could not be set");
            check(wrong, true);
            assert_ne!(label(), NOTE, "it corrected itself");
        }
        // Without internet: earlier than the last receipt.
        state
            .lock_db()
            .unwrap()
            .execute(
                "INSERT INTO sales(id,receipt_no,ts,payment_method,total_hale) VALUES (1,1,'2099-01-01T12:00:00+01:00','cash',1000)",
                [],
            )
            .unwrap();
        assert_eq!(label(), NOTE);
    }

    #[test]
    fn background_notes_never_hide_something_more_urgent() {
        assert_eq!(background_warning("error", true, true, true), None);
        assert!(background_warning("warn", true, true, true).unwrap().0.contains("čas"));
        assert_eq!(background_warning("warn", false, true, true), None);
        assert!(background_warning("ok", false, true, true).unwrap().0.contains("Disk"));
        assert!(background_warning("ok", false, false, true).unwrap().0.contains("Zálohu"));
        assert_eq!(background_warning("ok", false, false, false), None);
    }

    #[test]
    fn local_daily_backup_failure_records_error_without_deadlocking() {
        let state = test_state();
        // Point backup_dir at a regular file so create_dir_all fails deterministically.
        let blocker = std::env::temp_dir().join(format!(
            "pos_backup_blocker_{}",
            std::process::id()
        ));
        std::fs::write(&blocker, b"not a directory").unwrap();
        {
            let mut cfg = state.config.write().unwrap();
            cfg.base_dir = std::path::PathBuf::from("/");
            cfg.paths.data_dir = blocker.to_string_lossy().to_string();
            cfg.paths.backup_dir = "sub".into();
        }
        // Previously deadlocked because db mutex was held while calling ops::record.
        let ok = run_local_daily_backup(&state);
        let _ = std::fs::remove_file(&blocker);
        assert!(!ok);

        let snap = status_snapshot(&state);
        let arr = snap.as_array().unwrap();
        let row = arr.iter().find(|r| r["key"] == "local_backup").expect("local_backup status present");
        assert_eq!(row["level"], "warn");
        assert_eq!(row["code"], "DB_BACKUP_FAIL");

        let evs = events(&state, 10, Some(Code::DbBackupFail.as_str()));
        assert_eq!(evs.as_array().unwrap().len(), 1);
    }

    #[test]
    fn archive_blocker_message_reports_year_count_and_oldest_age() {
        use crate::archive::ArchiveBlocker;
        use time::format_description::well_known::Rfc3339;
        let now = OffsetDateTime::parse("2026-07-15T12:00:00Z", &Rfc3339).unwrap();

        assert_eq!(archive_blocker_message(&[], now).0, "ok");

        let blockers = [ArchiveBlocker {
            year: 2025,
            unconfirmed: 3,
            oldest_created_at: Some("2026-07-05T12:00:00Z".into()),
            waits_for_year: None,
        }];
        let (lvl, msg) = archive_blocker_message(&blockers, now);
        assert_eq!(lvl, "warn");
        assert!(msg.contains("rok 2025"), "{msg}");
        assert!(msg.contains("3 účtenek"), "{msg}");
        assert!(msg.contains("nejstarší 10 dní"), "{msg}");

        let storno = [ArchiveBlocker { year: 2025, unconfirmed: 0, oldest_created_at: None, waits_for_year: Some(2024) }];
        let (_, msg) = archive_blocker_message(&storno, now);
        assert!(msg.contains("rok 2025") && msg.contains("roku 2024"), "{msg}");
    }

    #[test]
    fn backup_freshness_evaluates_missing_36h_warn_and_72h_error_thresholds() {
        use time::format_description::well_known::Rfc3339;
        let now = OffsetDateTime::parse("2026-07-15T12:00:00Z", &Rfc3339).unwrap();

        // Fresh install with no sales -> ok while waiting for first backup.
        let (lvl, code, _) = evaluate_backup_freshness(now, false, None, true, None);
        assert_eq!((lvl, code), ("ok", None));

        // Sales exist but verified local backup is missing -> error.
        let (lvl, code, msg) = evaluate_backup_freshness(now, true, None, false, None);
        assert_eq!((lvl, code), ("error", Some("DB_BACKUP_FAIL")));
        assert!(msg.contains("chybí"));

        // Local 10h + cloud 12h -> ok.
        let (lvl, code, _) = evaluate_backup_freshness(
            now,
            true,
            Some("2026-07-15T02:00:00Z"),
            true,
            Some("2026-07-15T00:00:00Z"),
        );
        assert_eq!((lvl, code), ("ok", None));

        // Local 40h (> 36h) -> warn.
        let (lvl, code, msg) = evaluate_backup_freshness(
            now,
            true,
            Some("2026-07-13T20:00:00Z"),
            false,
            None,
        );
        assert_eq!((lvl, code), ("warn", Some("DB_BACKUP_FAIL")));
        assert!(msg.contains(">36 h"));

        // Cloud 80h (> 72h) even with fresh local -> error.
        let (lvl, code, msg) = evaluate_backup_freshness(
            now,
            true,
            Some("2026-07-15T10:00:00Z"),
            true,
            Some("2026-07-12T04:00:00Z"),
        );
        assert_eq!((lvl, code), ("error", Some("CLOUD_BACKUP_FAIL")));
        assert!(msg.contains(">72 h"));
    }

    #[test]
    fn verified_local_backup_records_meta_timestamp_and_quick_checks_file() {
        let state = test_state();
        let dir = std::env::temp_dir().join(format!(
            "pos_verified_local_bkp_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        {
            let mut cfg = state.config.write().unwrap();
            cfg.base_dir = dir.clone();
            cfg.paths.data_dir = ".".into();
            cfg.paths.backup_dir = "backups".into();
        }
        assert!(run_local_daily_backup(&state));
        let (ts, name) = {
            let db = state.db.lock().unwrap();
            (
                crate::db::get_meta(&db, "last_local_backup_ts").unwrap(),
                crate::db::get_meta(&db, "last_local_backup_name").unwrap(),
            )
        };
        assert!(ts.is_some());
        let fname = name.expect("last_local_backup_name stored");
        assert!(dir.join("backups").join(&fname).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_single_new_device_replaces_a_missing_one() {
        use crate::hardware::winspool::WindowsPrinterInfo;
        let printer = |name: &str| WindowsPrinterInfo {
            name: name.into(),
            port_name: "USB001".into(),
            driver_name: name.into(),
            is_default: false,
            is_offline: false,
            likely_pos: true,
        };
        let hw = crate::config::HardwareCfg {
            printer_transport: "windows_spooler".into(),
            printer_port: "EPSON TM-T20".into(),
            drawer_mode: "printer_rj11".into(),
            pole_transport: "none".into(),
            ..Default::default()
        };
        let scan = |printers| crate::hardware::discovery::HardwareScanResult {
            platform: "windows",
            windows_printers: printers,
            serial_ports: Vec::new(),
            presets: crate::hardware::discovery::presets(),
        };
        let (new, names) = find_replacement(&hw, &scan(vec![printer("XP-80C")])).unwrap();
        assert_eq!(new.printer_port, "XP-80C");
        assert_eq!(names, vec!["tiskárna"]);
        // An office printer, two candidates or nothing missing: hands off.
        assert!(find_replacement(&hw, &scan(vec![printer("EPSON ET-2850")])).is_none());
        assert!(find_replacement(&hw, &scan(vec![printer("XP-80C"), printer("XP-58")])).is_none());
        assert!(find_replacement(&hw, &scan(vec![printer("EPSON TM-T20"), printer("XP-80C")])).is_none());
    }

    #[test]
    fn auto_z_report_schedule_respects_toggle_hour_activity_once_per_day_and_cooldown() {
        let today = "2026-12-27";
        // Disabled -> never prints.
        assert!(!should_run_auto_z_report(false, 20, 20, today, None, true, 1000, 0));
        // Before configured hour -> waits.
        assert!(!should_run_auto_z_report(true, 20, 19, today, None, true, 1000, 0));
        // Empty day (no sales or stornos) -> skips to avoid wasting paper.
        assert!(!should_run_auto_z_report(true, 20, 20, today, None, false, 1000, 0));
        // At exact hour with sales -> prints.
        assert!(should_run_auto_z_report(true, 20, 20, today, None, true, 1000, 0));
        // After hour if PC was off at 20:00 -> still prints once turned on at 21:00.
        assert!(should_run_auto_z_report(true, 20, 21, today, None, true, 1000, 0));
        // Already printed today -> never double-prints across restarts.
        assert!(!should_run_auto_z_report(true, 20, 21, today, Some(today), true, 5000, 0));
        // Printed yesterday -> prints today.
        assert!(should_run_auto_z_report(true, 20, 20, today, Some("2026-12-26"), true, 5000, 0));
        // Recent failed attempt -> waits 10-minute cooldown before retrying.
        assert!(!should_run_auto_z_report(true, 20, 20, today, None, true, 1300, 1000));
        assert!(should_run_auto_z_report(true, 20, 20, today, None, true, 1600, 1000));
        // Invalid hour > 23 -> never prints.
        assert!(!should_run_auto_z_report(true, 24, 23, today, None, true, 1000, 0));
    }

    #[test]
    fn auto_monthly_z_report_and_owner_summary_email_helpers() {
        assert_eq!(prev_calendar_ym(2027, 1), "2026-12");
        assert_eq!(prev_calendar_ym(2026, 7), "2026-06");
        assert!(!should_run_auto_monthly_z_report(false, "2026-12", None, true, 1000, 0));
        assert!(!should_run_auto_monthly_z_report(true, "2026-12", None, false, 1000, 0));
        assert!(should_run_auto_monthly_z_report(true, "2026-12", None, true, 1000, 0));
        assert!(!should_run_auto_monthly_z_report(true, "2026-12", Some("2026-12"), true, 5000, 0));
        assert!(should_run_auto_monthly_z_report(true, "2027-01", Some("2026-12"), true, 5000, 0));
        assert!(!should_run_auto_monthly_z_report(true, "2026-12", None, true, 1200, 1000));

        let rep = crate::db::DailyReport {
            date: "2026-12-27".into(),
            sale_count: 12,
            storno_count: 1,
            unlinked_return_count: 0,
            unlinked_return_hale: 0,
            first_receipt_no: Some(1),
            last_receipt_no: Some(13),
            cash_sales_hale: 100_000,
            cash_storno_hale: -10_000,
            cash_net_hale: 90_000,
            cash_rounding_hale: 40,
            card_sales_hale: 50_000,
            card_storno_hale: 0,
            card_net_hale: 50_000,
            qr_net_hale: 0,
            total_net_hale: 140_000,
            vat: Default::default(),
            vat_by_rate: Vec::new(),
            eet_sent_count: 13,
            eet_pending_count: 0,
        };
        let body = format_daily_owner_summary("Večerka U Mostu", &rep);
        assert!(body.contains("Večerka U Mostu"), "{body}");
        assert!(body.contains("1400,00 Kč"), "{body}");
        assert!(body.contains("900,40 Kč"), "{body}");
        assert!(body.contains("500,00 Kč"), "{body}");
        assert!(body.contains("12 prodejů, 1 storn"), "{body}");

        let mut cfg = crate::config::Config::load().unwrap();
        cfg.server.mock_hardware = false;
        cfg.hardware.printer_transport = "none".into();
        assert!(!has_configured_printer(&cfg));
        cfg.hardware.printer_transport = "windows_spooler".into();
        assert!(has_configured_printer(&cfg));
        cfg.hardware.printer_transport = "none".into();
        cfg.server.mock_hardware = true;
        assert!(has_configured_printer(&cfg));
    }

    #[test]
    fn process_rss_and_uptime_report_valid_metrics() {
        init_boot_time();
        assert!(uptime_secs() < 3600);
        let _ = cpu_usage_pct(); // primes baseline
        if let Some(pct) = cpu_usage_pct() {
            assert!((0.0..=100.0).contains(&pct));
        }
        #[cfg(any(windows, target_os = "linux"))]
        {
            let rss = process_rss_bytes().expect("process RSS is readable on Windows and Linux");
            assert!(rss > 0, "working set must be > 0 bytes");
            assert!(os_uptime_secs().is_some());
            assert!(process_handle_count().unwrap_or(0) > 0);
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        {
            assert!(process_rss_bytes().is_none(), "no RSS reading without a supported OS path");
            assert!(cpu_usage_pct().is_none(), "no CPU reading without a supported OS path");
        }
        #[cfg(windows)]
        {
            let (free, total) = disk_space_bytes(std::path::Path::new(".")).expect("disk space on Windows");
            assert!(total > 0 && free <= total);
        }
    }

    #[test]
    fn morning_wake_requires_overnight_prague_day_change() {
        assert!(!is_morning_wake(35 * 60, "2026-12-28", "2026-12-28"), "same-day sleep or NTP step is not morning wake");
        assert!(!is_morning_wake(10 * 60, "2026-12-28", "2026-12-29"), "short tick across midnight is not sleep");
        assert!(is_morning_wake(35 * 60, "2026-12-28", "2026-12-29"), "overnight sleep across Prague day is morning wake");
    }
}
