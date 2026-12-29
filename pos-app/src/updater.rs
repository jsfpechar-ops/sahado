//! Over-the-air self-update + one-click rollback via GitHub Releases.
//!
//! Flow:
//!   1. check_latest() reads the latest release of the configured repo.
//!   2. apply_update() downloads the asset to `<exe>.new`, verifies its
//!      SHA-256, writes an `update_pending.json` marker, then swaps:
//!      current exe -> `<exe>.old`, staged -> current exe. Restart required.
//!   3. On next start finalize_pending_update() sees the marker: if the
//!      running version matches, the update is confirmed and `<exe>.old` is
//!      deleted. If not, the old binary is kept for manual rollback().
//!   4. rollback() swaps `<exe>.old` back over the current exe (restart).
//!
//! The running Windows exe cannot be overwritten but CAN be renamed, which
//! is why the swap uses two renames instead of a copy.

use crate::AppState;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MARKER: &str = "update_pending.json";
const QUARANTINE: &str = "update_quarantine.json";

/// GitHub repo whose Releases feed the self-updater. Hardcoded on purpose:
/// the repo must never be changeable at runtime (via /admin or
/// settings_overrides.json), otherwise anyone with admin access could point
/// the updater at a repo they control and ship a malicious "update" —
/// the sha256 check would not help since they would also control SHA256SUMS.
pub const GITHUB_REPO: &str = "jsfpechar-ops/sahado";

/// SHA-1 thumbprint of the Authenticode certificate that signs official releases.
/// The release workflow pins it at compile time from the signing certificate. A build
/// without it trusts only the signer of the running pos.exe, and only if that is valid.
#[cfg_attr(not(windows), allow(dead_code))]
const PINNED_PUBLISHER_THUMBPRINT: Option<&str> = option_env!("POS_PUBLISHER_THUMBPRINT");
const PINNED_PUBLISHER_NEXT_THUMBPRINT: Option<&str> = option_env!("POS_PUBLISHER_NEXT_THUMBPRINT");

fn apply_github_auth(req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
    match std::env::var("POS_GITHUB_TOKEN")
        .ok()
        .filter(|s| !s.trim().is_empty())
    {
        Some(tok) => req.header("Authorization", format!("Bearer {}", tok.trim())),
        None => req,
    }
}

#[derive(Debug, Clone)]
pub struct ReleaseInfo {
    pub tag: String,
    pub version: (u64, u64, u64),
    pub asset_name: String,
    pub asset_url: String,
    pub sha256: Option<String>,
}

pub fn parse_version(tag: &str) -> Option<(u64, u64, u64)> {
    let t = tag.trim().trim_start_matches(['v', 'V']);
    let mut parts = t.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().unwrap_or(0);
    let patch = parts
        .next()
        .unwrap_or("0")
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .unwrap_or(0);
    Some((major, minor, patch))
}

fn current_version() -> (u64, u64, u64) {
    parse_version(env!("CARGO_PKG_VERSION")).unwrap_or((0, 0, 0))
}

fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn exe_path() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("pos.exe"))
}

fn staged_path() -> PathBuf {
    let cur = exe_path();
    cur.with_extension(if cfg!(windows) { "exe.new" } else { "new" })
}

fn old_path() -> PathBuf {
    let cur = exe_path();
    cur.with_extension(if cfg!(windows) { "exe.old" } else { "old" })
}

fn marker_path() -> PathBuf {
    exe_dir().join(MARKER)
}

fn quarantine_path() -> PathBuf {
    exe_dir().join(QUARANTINE)
}

/// watchdog.ps1 runs in Windows PowerShell 5.1, whose UTF-8 files start with an
/// invisible byte-order mark that serde_json rejects.
fn parse_json_file_text(text: &str) -> Result<Value, serde_json::Error> {
    serde_json::from_str(text.trim_start_matches('\u{feff}'))
}

fn normalize_version_tag(tag: &str) -> String {
    tag.trim().trim_start_matches(['v', 'V']).to_ascii_lowercase()
}

/// True when `tag` (or its normalized `X.Y.Z` version) was previously rolled
/// back by the watchdog or operator and must not be auto-installed again.
/// A newer version that did not work here and was taken back.
pub fn failed_newer_version() -> Option<String> {
    failed_newer_version_at(&quarantine_path(), current_version())
}

fn failed_newer_version_at(path: &Path, running: (u64, u64, u64)) -> Option<String> {
    let v = parse_json_file_text(&std::fs::read_to_string(path).ok()?).ok()?;
    v.get("quarantined_tags")?
        .as_array()?
        .iter()
        .filter_map(|t| t.as_str())
        .filter(|t| parse_version(t).is_some_and(|v| v > running))
        .max_by_key(|t| parse_version(t))
        .map(str::to_string)
}

pub fn is_quarantined(tag: &str) -> bool {
    is_quarantined_at(&quarantine_path(), tag)
}

fn is_quarantined_at(path: &Path, tag: &str) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(v) = parse_json_file_text(&text) else {
        return false;
    };
    let wanted = normalize_version_tag(tag);
    if wanted.is_empty() {
        return false;
    }
    v.get("quarantined_tags")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str())
                .any(|t| normalize_version_tag(t) == wanted)
        })
        .unwrap_or(false)
}

/// Record a failed/rolled-back tag in `update_quarantine.json` so neither
/// `download_staged` nor `apply_staged` re-installs it in a loop.
pub fn quarantine_tag(tag: &str, reason: &str) -> Result<(), String> {
    quarantine_tag_at(&quarantine_path(), tag, reason)
}

fn quarantine_tag_at(path: &Path, tag: &str, reason: &str) -> Result<(), String> {
    let norm = normalize_version_tag(tag);
    if norm.is_empty() {
        return Ok(());
    }
    let mut tags: Vec<String> = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| parse_json_file_text(&t).ok())
        .and_then(|v| {
            v.get("quarantined_tags").and_then(Value::as_array).map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect()
            })
        })
        .unwrap_or_default();
    if !tags.iter().any(|t| normalize_version_tag(t) == norm) {
        tags.push(tag.trim().to_string());
    }
    let payload = json!({
        "quarantined_tags": tags,
        "last_reason": reason,
        "updated_at": crate::db::now_rfc3339(),
    });
    let text = serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("write quarantine: {e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("rename quarantine: {e}"))
}

/// Create and integrity-verify (`PRAGMA quick_check == "ok"`) a pre-update
/// SQLite backup before allowing any binary swap.
pub fn create_verified_pre_update_backup(
    conn: &rusqlite::Connection,
    backup_dir: &Path,
    safe_tag: &str,
) -> Result<PathBuf, String> {
    let label = format!("pre_update_{safe_tag}");
    let path = backup_dir.join(format!("pos_{label}.db"));
    if path.exists() {
        let _ = std::fs::remove_file(&path);
    }
    crate::db::daily_backup(conn, backup_dir, &label)
        .map_err(|e| format!("záloha DB před aktualizací selhala: {e}"))?;
    let verify_conn = rusqlite::Connection::open_with_flags(
        &path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .map_err(|e| format!("ověření zálohy DB před aktualizací selhalo: {e}"))?;
    let qc: String = verify_conn
        .query_row("PRAGMA quick_check", [], |r| r.get(0))
        .map_err(|e| format!("PRAGMA quick_check na záloze před aktualizací selhal: {e}"))?;
    if qc != "ok" {
        let _ = std::fs::remove_file(&path);
        return Err(format!(
            "záloha DB před aktualizací neprošla kontrolou integrity (quick_check={qc})"
        ));
    }
    Ok(path)
}

/// Latest GitHub release: tag, best asset (prefers a pos*.exe), sha256 from
/// the API `digest` field or a SHA256SUMS/checksums.txt asset.
pub async fn check_latest(state: &AppState) -> Result<Option<ReleaseInfo>, String> {
    let url = format!("https://api.github.com/repos/{}/releases/latest", GITHUB_REPO);
    let req = state
        .http_client()
        .get(&url)
        .header("User-Agent", "pos-app-updater")
        .header("Accept", "application/vnd.github+json");
    let resp = apply_github_auth(req)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("github api {}", resp.status()));
    }
    let v: Value = resp.json().await.map_err(|e| e.to_string())?;
    // Policy (CTO verdict): pre-releases are never offered to the shop.
    if v.get("prerelease").and_then(Value::as_bool).unwrap_or(false)
        || v.get("draft").and_then(Value::as_bool).unwrap_or(false)
    {
        return Ok(None);
    }
    let tag = v.get("tag_name").and_then(Value::as_str).unwrap_or("").to_string();
    let version = match parse_version(&tag) {
        Some(v) => v,
        None => return Ok(None),
    };
    let assets = v
        .get("assets")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if assets.is_empty() {
        return Ok(None);
    }
    let pick = |name: &str| name.contains("pos") && name.ends_with(".exe");
    let Some(asset) = assets
        .iter()
        .find(|a| a.get("name").and_then(Value::as_str).is_some_and(pick))
        .cloned()
    else {
        return Ok(None);
    };
    let asset_name = asset.get("name").and_then(Value::as_str).unwrap_or("").to_string();
    let asset_url = asset
        .get("browser_download_url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut sha256 = asset
        .get("digest")
        .and_then(Value::as_str)
        .and_then(|d| d.strip_prefix("sha256:"))
        .map(|s| s.to_string());
    // fallback: fetch checksums asset if present
    if sha256.is_none() {
        if let Some(cs) = assets.iter().find(|a| {
            matches!(
                a.get("name").and_then(Value::as_str),
                Some(n) if n == "SHA256SUMS" || n == "checksums.txt"
            )
        }) {
            if let Some(url) = cs.get("browser_download_url").and_then(Value::as_str) {
                let req = state.http_client().get(url);
                let txt = match apply_github_auth(req).send().await {
                    Ok(r) if r.status().is_success() => r.text().await.ok(),
                    _ => None,
                };
                if let Some(txt) = txt {
                    for line in txt.lines() {
                        let parts: Vec<&str> = line.split_whitespace().collect();
                        if let [hash, fname] = parts.as_slice() {
                            if fname.trim_matches('*') == asset_name {
                                sha256 = Some(hash.to_lowercase());
                                break;
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(Some(ReleaseInfo { tag, version, asset_name, asset_url, sha256 }))
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    hex::encode(h.finalize())
}

/// Refuse the download unless the sha256 matches. Never skippable.
fn verify_sha256(bytes: &[u8], expected: &str) -> Result<(), String> {
    let actual = sha256_hex(bytes);
    if actual != expected.to_lowercase() {
        return Err(format!("sha256 mismatch: expected {expected}, got {actual}"));
    }
    Ok(())
}

/// Authenticode verdict for one file, as Windows reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
struct Authenticode {
    /// `Get-AuthenticodeSignature` status such as `Valid`, `NotSigned` or `UnknownError`.
    status: String,
    /// SHA-1 thumbprint of the signer certificate when the file carries a signature.
    thumbprint: Option<String>,
}

#[cfg_attr(not(windows), allow(dead_code))]
fn normalize_thumbprint(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_whitespace() && *c != ':')
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

#[cfg_attr(not(windows), allow(dead_code))]
fn parse_thumbprints(raw: &str) -> Vec<String> {
    raw.split([',', ';'])
        .map(normalize_thumbprint)
        .filter(|t| !t.is_empty())
        .collect()
}

/// Trust rule on top of the OS verdict: Windows must report `Valid` (intact file, chain
/// to a trusted root) AND the signer must match one of the expected publisher certificates
/// (supports pinning current + next certificate for seamless renewal, P1-9).
#[cfg_attr(not(windows), allow(dead_code))]
fn check_publisher_any(sig: &Authenticode, trusted_thumbprints: &[String]) -> Result<(), String> {
    let trusted: Vec<String> = trusted_thumbprints
        .iter()
        .flat_map(|t| parse_thumbprints(t))
        .collect();
    if trusted.is_empty() {
        return Err("no trusted publisher configured".into());
    }
    if sig.status != "Valid" {
        return Err(format!("Authenticode signature is not valid (status {})", sig.status));
    }
    match sig.thumbprint.as_deref().map(normalize_thumbprint) {
        Some(signer) if trusted.iter().any(|t| t == &signer) => Ok(()),
        Some(signer) => Err(format!(
            "signed by another publisher (certificate {signer}, expected one of {})",
            trusted.join(", ")
        )),
        None => Err("signature has no signer certificate".into()),
    }
}

#[cfg(test)]
fn check_publisher(sig: &Authenticode, trusted_thumbprint: &str) -> Result<(), String> {
    check_publisher_any(sig, &[trusted_thumbprint.to_string()])
}

#[cfg(windows)]
fn powershell_path() -> PathBuf {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    PathBuf::from(root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe")
}

/// Windows' own verdict: Get-AuthenticodeSignature runs WinVerifyTrust. The file reaches
/// the script through the environment, never spliced into the script text.
#[cfg(windows)]
fn read_authenticode(path: &Path) -> Result<Authenticode, String> {
    const SCRIPT: &str = "$s = Get-AuthenticodeSignature -LiteralPath $env:POS_SIGNED_FILE; $t = $null; if ($s.SignerCertificate) { $t = $s.SignerCertificate.Thumbprint }; [pscustomobject]@{ status = [string]$s.Status; thumbprint = $t } | ConvertTo-Json -Compress";
    let out = std::process::Command::new(powershell_path())
        .args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT])
        .env_remove("PSModulePath")
        .env("POS_SIGNED_FILE", path)
        .output()
        .map_err(|e| format!("Authenticode check could not start: {e}"))?;
    if !out.status.success() {
        return Err("Authenticode check failed".into());
    }
    let v: Value = serde_json::from_slice(&out.stdout)
        .map_err(|e| format!("Authenticode check returned unreadable output: {e}"))?;
    Ok(Authenticode {
        status: v
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("Unknown")
            .to_string(),
        thumbprint: v
            .get("thumbprint")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

/// The publisher certificates this build accepts when signed: the pinned current
/// (and optional next) certificate(s), or else the signer of the running pos.exe
/// when that binary is itself validly signed.
/// Returns `Ok(vec![])` for unsigned builds so SHA256SUMS + smoke-check updates still work.
#[cfg(windows)]
fn trusted_publishers() -> Result<Vec<String>, String> {
    let mut pins = Vec::new();
    if let Some(raw) = PINNED_PUBLISHER_THUMBPRINT {
        pins.extend(parse_thumbprints(raw));
    }
    if let Some(raw) = PINNED_PUBLISHER_NEXT_THUMBPRINT {
        pins.extend(parse_thumbprints(raw));
    }
    if !pins.is_empty() {
        return Ok(pins);
    }
    let running = read_authenticode(&exe_path())?;
    match running.thumbprint {
        Some(t) if running.status == "Valid" => Ok(vec![normalize_thumbprint(&t)]),
        _ => Ok(Vec::new()),
    }
}

#[cfg(all(windows, test))]
fn verify_publisher_with(path: &Path, trusted_thumbprint: &str) -> Result<(), String> {
    check_publisher(&read_authenticode(path)?, trusted_thumbprint)
}

/// When this build pins or carries a valid Authenticode publisher, refuses any file
/// that is not validly signed by one of the trusted publishers. Unsigned builds skip
/// the signature check and rely on SHA256SUMS + `--version` smoke verification.
#[cfg(windows)]
fn verify_publisher(path: &Path) -> Result<(), String> {
    let trusted = trusted_publishers()?;
    if trusted.is_empty() {
        Ok(())
    } else {
        check_publisher_any(&read_authenticode(path)?, &trusted)
    }
}

/// Accepts downloaded bytes as the staged update only if the sha256 matches, the file
/// is signed by the trusted publisher and it answers `--version`. Rejected files are removed.
fn accept_staged_bytes(staged: &Path, bytes: &[u8], sha256: &str) -> Result<(), String> {
    verify_sha256(bytes, sha256)?;
    std::fs::write(staged, bytes).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    {
        if let Err(e) = verify_publisher(staged) {
            let _ = std::fs::remove_file(staged);
            return Err(e);
        }
        let smoke = std::process::Command::new(staged).arg("--version").output();
        let valid = smoke
            .as_ref()
            .map(|output| {
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).starts_with("pos ")
            })
            .unwrap_or(false);
        if !valid {
            let _ = std::fs::remove_file(staged);
            return Err("staged binary failed --version smoke test".into());
        }
    }
    Ok(())
}

/// True when a previously downloaded + sha256-verified `<exe>.new` exists.
pub fn has_staged() -> bool {
    staged_path().exists()
}

/// Version tag of the downloaded update that waits for installation.
pub fn staged_tag() -> Option<String> {
    has_staged().then(|| marker_release().ok().map(|r| r.tag)).flatten()
}

/// Whole days the downloaded update has been waiting for installation.
pub fn staged_waiting_days() -> Option<u64> {
    let modified = std::fs::metadata(staged_path()).ok()?.modified().ok()?;
    let age = std::time::SystemTime::now().duration_since(modified).ok()?;
    Some(age.as_secs() / 86_400)
}

/// Download the asset of `release`, verify its sha256, write it to
/// `<exe>.new` and write the pending-update marker — WITHOUT swapping.
/// Returns the release tag.
async fn stage_release(state: &AppState, release: &ReleaseInfo) -> Result<String, String> {
    if is_marker_swapped(&marker_path()) {
        return Err("aktualizace je již připravená po přepnutí — nejprve restartujte pokladnu".into());
    }
    let sha = release.sha256.clone().ok_or(
        "release asset has no sha256 digest (add `digest` or a SHA256SUMS asset) — refusing to update",
    )?;
    let staged = staged_path();
    let req = state
        .http_client()
        .get(&release.asset_url)
        .timeout(crate::BIG_TRANSFER_TIMEOUT)
        .header("User-Agent", "pos-app-updater");
    let resp = apply_github_auth(req)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("download {}", resp.status()));
    }
    let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
    accept_staged_bytes(&staged, &bytes, &sha)?;
    // marker BEFORE swapping so a crash mid-swap is detectable
    write_marker_at(&marker_path(), release, &staged, &old_path(), false)?;
    Ok(release.tag.clone())
}

fn write_marker_at(
    marker_file: &Path,
    release: &ReleaseInfo,
    staged: &Path,
    old: &Path,
    swapped: bool,
) -> Result<(), String> {
    use std::io::Write;
    let marker = json!({
        "version": format!("{}.{}.{}", release.version.0, release.version.1, release.version.2),
        "tag": release.tag,
        "asset": release.asset_name,
        "staged": staged.display().to_string(),
        "old": old.display().to_string(),
        "swapped": swapped,
    });
    let text = serde_json::to_string_pretty(&marker).map_err(|e| e.to_string())?;
    let tmp = marker_file.with_extension("json.tmp");
    let written = std::fs::File::create(&tmp).and_then(|mut f| {
        f.write_all(text.as_bytes())?;
        f.sync_all()
    });
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    if let Err(e) = std::fs::rename(&tmp, marker_file) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    Ok(())
}

/// Swap the staged `<exe>.new` over the running exe using the SAME marker +
/// rename logic as apply_update (current -> .old, staged -> current).
/// Returns a human-readable result.
fn swap_staged(release: &ReleaseInfo) -> Result<String, String> {
    swap_staged_at(
        &exe_path(),
        &staged_path(),
        &old_path(),
        &marker_path(),
        release,
        env!("CARGO_PKG_VERSION"),
    )
}

static UPDATE_MUTEX: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();

fn update_lock_path() -> PathBuf {
    exe_dir().join("update.lock")
}

struct FileLockGuard {
    path: PathBuf,
}

impl Drop for FileLockGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Cross-process atomic lock file (`update.lock`) shared by stage, apply, and
/// rollback across Core and `--ops-worker`. Automatically clears stale locks
/// older than 10 minutes left by a hard power cut.
fn acquire_file_lock_at(path: &Path) -> Result<FileLockGuard, String> {
    use std::io::Write;
    const STALE_SECS: u64 = 10 * 60;
    for attempt in 0..2 {
        match std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(path)
        {
            Ok(mut f) => {
                let _ = writeln!(f, "{}", std::process::id());
                return Ok(FileLockGuard {
                    path: path.to_path_buf(),
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let is_stale = std::fs::metadata(path)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| std::time::SystemTime::now().duration_since(t).ok())
                    .is_some_and(|age| age.as_secs() >= STALE_SECS);
                if attempt == 0 && is_stale {
                    let _ = std::fs::remove_file(path);
                    continue;
                }
                return Err("aktualizace už probíhá v jiném procesu — zkuste to za chvíli".into());
            }
            Err(e) => return Err(format!("update lock {}: {e}", path.display())),
        }
    }
    Err("aktualizace už probíhá v jiném procesu — zkuste to za chvíli".into())
}

async fn acquire_update_lock() -> Result<(tokio::sync::MutexGuard<'static, ()>, FileLockGuard), String> {
    let mem = UPDATE_MUTEX
        .get_or_init(|| tokio::sync::Mutex::new(()))
        .lock()
        .await;
    let file = acquire_file_lock_at(&update_lock_path())?;
    Ok((mem, file))
}

fn is_marker_swapped(marker_file: &Path) -> bool {
    std::fs::read_to_string(marker_file)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|m| m.get("swapped").and_then(Value::as_bool))
        .unwrap_or(false)
}

fn clear_staged_at(staged: &Path, marker_file: &Path) {
    let _ = std::fs::remove_file(staged);
    // Keep a marker with swapped=true intact so the watchdog can still roll back.
    if !is_marker_swapped(marker_file) {
        let _ = std::fs::remove_file(marker_file);
    }
}

/// Crash-safe write-ahead swap that never deletes the previous `.old` rollback
/// binary until the new swap has succeeded:
/// 1. If a previous `.old` exists, move it aside to `.old.prev` (preserving it
///    while ensuring `.old` is absent before the write-ahead marker is written).
/// 2. Atomically persist `update_pending.json` with `swapped=true`.
/// 3. Rename `cur -> old`.
/// 4. Rename `staged -> cur`, then remove `.old.prev`.
///
/// On any failure before step 4 completes, `.old.prev` is restored back to `.old`
/// so one-click rollback is never lost.
fn swap_staged_at(
    cur: &Path,
    staged: &Path,
    old: &Path,
    marker_file: &Path,
    release: &ReleaseInfo,
    running_version: &str,
) -> Result<String, String> {
    if !staged.exists() {
        return Err("no staged update (<exe>.new) found".into());
    }
    let old_prev = old.with_extension("old.prev");
    let mut moved_old = false;
    if old.exists() {
        let _ = std::fs::remove_file(&old_prev);
        std::fs::rename(old, &old_prev)
            .map_err(|e| format!("preserve previous .old exe: {e}"))?;
        moved_old = true;
    }
    // Step 2: write-ahead swapped=true marker atomically before touching binaries.
    if let Err(e) = write_marker_at(marker_file, release, staged, old, true) {
        if moved_old {
            let _ = std::fs::rename(&old_prev, old);
        }
        return Err(format!("write swapped marker: {e}"));
    }
    // Step 3: move current exe aside to .old.
    if let Err(e) = std::fs::rename(cur, old) {
        if moved_old {
            let _ = std::fs::rename(&old_prev, old);
        }
        let _ = write_marker_at(marker_file, release, staged, old, false);
        return Err(format!("rename current exe: {e}"));
    }
    // Step 4: activate staged exe.
    if let Err(e) = std::fs::rename(staged, cur) {
        match std::fs::rename(old, cur) {
            Ok(()) => {
                if moved_old {
                    let _ = std::fs::rename(&old_prev, old);
                }
                let _ = write_marker_at(marker_file, release, staged, old, false);
                return Err(format!("rename staged exe: {e} (old binary restored)"));
            }
            Err(e2) => {
                // Keep swapped=true so watchdog restores .old -> cur on next boot.
                return Err(format!(
                    "rename staged exe: {e}; failed to restore old binary: {e2}"
                ));
            }
        }
    }
    if moved_old {
        let _ = std::fs::remove_file(&old_prev);
    }
    Ok(format!(
        "updated {} -> {} ({}); restart pos.exe to complete",
        running_version, release.tag, release.asset_name
    ))
}

/// Read the release info recorded in the pending-update marker (written when
/// the update was staged). Needed by apply_staged so it swaps the exact
/// verified artifact.
fn marker_release() -> Result<ReleaseInfo, String> {
    marker_release_at(&marker_path())
}

fn marker_release_at(marker_file: &Path) -> Result<ReleaseInfo, String> {
    let text = std::fs::read_to_string(marker_file).map_err(|e| format!("read marker: {e}"))?;
    let m: Value = serde_json::from_str(&text).map_err(|e| format!("parse marker: {e}"))?;
    let tag = m.get("tag").and_then(Value::as_str).unwrap_or("").to_string();
    let version = parse_version(&tag).ok_or("marker tag unparseable")?;
    Ok(ReleaseInfo {
        tag,
        version,
        asset_name: m.get("asset").and_then(Value::as_str).unwrap_or("").to_string(),
        asset_url: String::new(),
        sha256: None,
    })
}

/// Download + sha256-verify into `<exe>.new` WITHOUT swapping (brief 03).
/// Returns Ok(tag) if a newer release was staged; Ok("up-to-date ...") when
/// the running binary is already the latest. Refuses any quarantined version.
pub async fn download_staged(state: &Arc<AppState>) -> Result<String, String> {
    let _lock = acquire_update_lock().await?;
    // Never overwrite an active swapped=true rollback marker before restart.
    if is_marker_swapped(&marker_path()) {
        return Ok("update already swapped — awaiting restart".into());
    }
    let release = check_latest(state)
        .await?
        .ok_or("no release assets found")?;
    if release.version <= current_version() {
        clear_staged_at(&staged_path(), &marker_path());
        return Ok(format!("up-to-date ({})", env!("CARGO_PKG_VERSION")));
    }
    if is_quarantined(&release.tag) {
        clear_staged_at(&staged_path(), &marker_path());
        return Err(format!(
            "verze {} je v karanténě (dříve selhala a byla vrácena rollbackem) — přeskočeno",
            release.tag
        ));
    }
    if has_staged() {
        if let Ok(existing) = marker_release() {
            if existing.tag == release.tag {
                return Ok(release.tag);
            }
        }
    }
    stage_release(state, &release).await
}

/// Swap a previously staged `<exe>.new` over the running exe. Caller must only
/// invoke this before the first sale of the day, inside the maintenance window, or
/// via explicit /admin action.
/// Requires a verified pre-update SQLite backup before swapping binaries.
pub async fn apply_staged(state: &Arc<AppState>) -> Result<String, String> {
    let _lock = acquire_update_lock().await?;
    apply_staged_locked(state).await
}

async fn apply_staged_locked(state: &Arc<AppState>) -> Result<String, String> {
    if !has_staged() {
        return Err("no staged update (<exe>.new) found".into());
    }
    let release = marker_release()?;
    if release.version <= current_version() {
        clear_staged_at(&staged_path(), &marker_path());
        return Ok(format!("up-to-date ({})", env!("CARGO_PKG_VERSION")));
    }
    if is_quarantined(&release.tag) {
        clear_staged_at(&staged_path(), &marker_path());
        return Err(format!(
            "verze {} je v karanténě — automatická instalace byla odmítnuta",
            release.tag
        ));
    }
    #[cfg(windows)]
    {
        // The staged file sat on disk since the download: check it again before the swap.
        let staged = staged_path();
        if let Err(e) = verify_publisher(&staged) {
            clear_staged_at(&staged, &marker_path());
            return Err(e);
        }
    }
    let safe_tag: String = release
        .tag
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let backup_dir = state.read_cfg()?.backup_dir();
    let state_c = state.clone();
    tokio::task::spawn_blocking(move || {
        let db = state_c.lock_db()?;
        create_verified_pre_update_backup(&db, &backup_dir, &safe_tag)
    })
    .await
    .map_err(|e| e.to_string())??;
    swap_staged(&release)
}

/// Download + verify + stage + swap under one exclusive cross-process lock.
pub async fn apply_update(state: &Arc<AppState>) -> Result<String, String> {
    let _lock = acquire_update_lock().await?;
    let release = check_latest(state)
        .await?
        .ok_or("no release assets found")?;
    if release.version <= current_version() {
        return Ok(format!("up-to-date ({})", env!("CARGO_PKG_VERSION")));
    }
    stage_release(state, &release).await?;
    apply_staged_locked(state).await
}

/// Reconcile a stale write-ahead `swapped=true` marker at boot BEFORE HTTP
/// binds, so an already-installed `v0.4.5` `watchdog.ps1` (which does not know
/// about write-ahead markers) can never enter a kill loop on a healthy old
/// binary if an OTA swap was interrupted before `cur -> old`.
pub fn reconcile_interrupted_swap() {
    reconcile_interrupted_swap_at(
        &marker_path(),
        &staged_path(),
        &old_path(),
        env!("CARGO_PKG_VERSION"),
    );
}

fn reconcile_interrupted_swap_at(
    marker_file: &Path,
    staged: &Path,
    old: &Path,
    running_version: &str,
) {
    let Ok(text) = std::fs::read_to_string(marker_file) else {
        return;
    };
    let Ok(m) = serde_json::from_str::<Value>(&text) else {
        return;
    };
    let swapped = m.get("swapped").and_then(Value::as_bool).unwrap_or(false);
    let pending_ver = m.get("version").and_then(Value::as_str).unwrap_or("");
    if !swapped || pending_ver == running_version || old.exists() {
        return;
    }
    // swapped=true, running_version != pending_ver, and no .old binary exists:
    // the swap was interrupted before `cur -> old` (or already rolled back by
    // the watchdog). Clear or revert to swapped=false before /api/ready opens.
    if staged.exists() {
        if let Ok(rel) = marker_release_at(marker_file) {
            let _ = write_marker_at(marker_file, &rel, staged, old, false);
            tracing::warn!(
                "reverted interrupted write-ahead update marker for {} back to swapped=false",
                rel.tag
            );
            return;
        }
    }
    let _ = std::fs::remove_file(marker_file);
    tracing::warn!("cleared stale write-ahead update marker (running {running_version}, no .old)");
}

/// Called once at startup (after DB + HTTP listener are healthy). If a pending
/// update marker exists and the running binary is the new version, confirm it
/// by clearing the marker — but ALWAYS keep `<exe>.old` on disk so 1-click
/// rollback stays available even if a bug only shows up later during a real
/// sale (overwritten on the next update).
pub fn finalize_pending_update() {
    finalize_pending_update_at(&marker_path(), env!("CARGO_PKG_VERSION"));
}

fn finalize_pending_update_at(marker_file: &Path, running_version: &str) {
    let Ok(text) = std::fs::read_to_string(marker_file) else { return };
    let Ok(m) = serde_json::from_str::<Value>(&text) else { return };
    let pending = m.get("version").and_then(Value::as_str).unwrap_or("");
    if pending == running_version {
        let _ = std::fs::remove_file(marker_file);
        tracing::info!("pending update to {pending} confirmed; keeping previous binary for one-click rollback");
    } else {
        tracing::warn!(
            "update marker says {pending} but running {}; keeping old binary at {:?} for rollback",
            running_version,
            m.get("old")
        );
    }
}

/// True when a previous `<exe>.old` binary exists for 1-click rollback.
pub fn has_rollback() -> bool {
    old_path().exists()
}

/// One-click rollback: swap the previous binary back over the current one and
/// quarantine the rolled-back version so auto-update does not re-install it.
pub fn rollback() -> Result<String, String> {
    let _lock = acquire_file_lock_at(&update_lock_path())?;
    let cur = exe_path();
    let failed = cur.with_extension(if cfg!(windows) { "exe.failed" } else { "failed" });
    let msg = rollback_at(&cur, &old_path(), &failed, &marker_path())?;
    let _ = quarantine_tag(
        &format!("v{}", env!("CARGO_PKG_VERSION")),
        "manual operator rollback",
    );
    Ok(msg)
}

fn rollback_at(
    cur: &Path,
    old: &Path,
    failed: &Path,
    marker_file: &Path,
) -> Result<String, String> {
    if !old.exists() {
        return Err("no previous binary (.old) found — nothing to roll back to".into());
    }
    if failed.exists() {
        let _ = std::fs::remove_file(failed);
    }
    std::fs::rename(cur, failed).map_err(|e| format!("rename current: {e}"))?;
    if let Err(e) = std::fs::rename(old, cur) {
        let _ = std::fs::rename(failed, cur);
        return Err(format!("rename old back: {e} (current binary restored)"));
    }
    let _ = std::fs::remove_file(marker_file);
    Ok(format!("rolled back; previous binary active after restart (failed copy: {})", failed.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_parsing() {
        assert_eq!(parse_version("v1.2.3"), Some((1, 2, 3)));
        assert_eq!(parse_version("1.0"), Some((1, 0, 0)));
        assert_eq!(parse_version("2.0.1-beta"), Some((2, 0, 1)));
        assert_eq!(parse_version("nonsense"), None);
    }

    /// Windows PowerShell 5.1 reads a .ps1 file without a byte-order mark as ANSI.
    /// The dashes in Czech texts then turn into quotes and the script cannot run.
    #[test]
    fn windows_scripts_start_with_utf8_byte_order_mark() {
        let deploy = Path::new(env!("CARGO_MANIFEST_DIR")).join("../deploy");
        for name in ["install.ps1", "uninstall.ps1", "watchdog.ps1", "audit.ps1", "nastavit-windows.ps1", "verify-bundle.ps1"] {
            let bytes = std::fs::read(deploy.join(name)).unwrap();
            assert!(
                bytes.starts_with(&[0xEF, 0xBB, 0xBF]),
                "{name} must be saved as UTF-8 WITH byte-order mark"
            );
        }
    }

    #[test]
    fn a_newer_version_that_failed_is_reported() {
        let path = std::env::temp_dir().join(format!("pos-q-{}.json", uuid::Uuid::new_v4()));
        assert_eq!(failed_newer_version_at(&path, (0, 3, 1)), None);
        std::fs::write(&path, r#"{"quarantined_tags":["v0.3.0","v0.4.0","v0.3.9"]}"#).unwrap();
        assert_eq!(failed_newer_version_at(&path, (0, 3, 1)).as_deref(), Some("v0.4.0"));
        assert_eq!(failed_newer_version_at(&path, (0, 4, 1)), None, "a later fix ends the warning");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn sha256_mismatch_refuses() {
        let bytes = b"pos-binary-bytes";
        let good = sha256_hex(bytes);
        assert!(verify_sha256(bytes, &good).is_ok());
        // uppercase expected digest must still match (case-insensitive)
        assert!(verify_sha256(bytes, &good.to_uppercase()).is_ok());
        let bad = sha256_hex(b"tampered");
        let err = verify_sha256(bytes, &bad).unwrap_err();
        assert!(err.contains("sha256 mismatch"), "unexpected error: {err}");
    }

    #[test]
    fn swap_finalize_and_rollback_lifecycle() {
        let dir = std::env::temp_dir().join(format!(
            "pos_updater_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cur = dir.join("pos.exe");
        let staged = dir.join("pos.exe.new");
        let old = dir.join("pos.exe.old");
        let failed = dir.join("pos.exe.failed");
        let marker = dir.join("update_pending.json");

        std::fs::write(&cur, b"v1-binary").unwrap();
        std::fs::write(&staged, b"v2-binary").unwrap();
        let rel = ReleaseInfo {
            tag: "v2.0.0".into(),
            version: (2, 0, 0),
            asset_name: "pos.exe".into(),
            asset_url: String::new(),
            sha256: None,
        };

        // 1. Stage marker starts with swapped=false.
        write_marker_at(&marker, &rel, &staged, &old, false).unwrap();
        let m_pre: Value = serde_json::from_str(&std::fs::read_to_string(&marker).unwrap()).unwrap();
        assert_eq!(m_pre["swapped"], Value::Bool(false));

        // 2. Swap moves cur -> old, staged -> cur, and marks swapped=true.
        let msg = swap_staged_at(&cur, &staged, &old, &marker, &rel, "1.0.0").unwrap();
        assert!(msg.contains("1.0.0 -> v2.0.0"));
        assert_eq!(std::fs::read(&cur).unwrap(), b"v2-binary");
        assert_eq!(std::fs::read(&old).unwrap(), b"v1-binary");
        assert!(!staged.exists());
        let m_post: Value = serde_json::from_str(&std::fs::read_to_string(&marker).unwrap()).unwrap();
        assert_eq!(m_post["swapped"], Value::Bool(true));

        // 3. Finalize with wrong version keeps marker + old.
        finalize_pending_update_at(&marker, "1.0.0");
        assert!(marker.exists());
        assert!(old.exists());

        // 4. Finalize with matching version clears marker but keeps .old for rollback.
        finalize_pending_update_at(&marker, "2.0.0");
        assert!(!marker.exists());
        assert!(old.exists());

        // 5. Rollback works even when an earlier .failed file already exists.
        std::fs::write(&failed, b"stale-failed").unwrap();
        let rb = rollback_at(&cur, &old, &failed, &marker).unwrap();
        assert!(rb.contains("rolled back"));
        assert_eq!(std::fs::read(&cur).unwrap(), b"v1-binary");
        assert_eq!(std::fs::read(&failed).unwrap(), b"v2-binary");
        assert!(!old.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quarantine_blocks_rolled_back_version() {
        let dir = std::env::temp_dir().join(format!(
            "pos_quarantine_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let qpath = dir.join("update_quarantine.json");
        assert!(!is_quarantined_at(&qpath, "v0.3.1"));

        quarantine_tag_at(&qpath, "v0.3.1", "watchdog rollback").unwrap();
        assert!(is_quarantined_at(&qpath, "v0.3.1"));
        assert!(is_quarantined_at(&qpath, "0.3.1"));
        assert!(!is_quarantined_at(&qpath, "v0.3.2"));

        // Same file as written by Windows PowerShell 5.1 (with byte-order mark).
        std::fs::write(&qpath, "\u{feff}{\"quarantined_tags\":[\"v0.4.0\"]}").unwrap();
        assert!(is_quarantined_at(&qpath, "v0.4.0"));
        quarantine_tag_at(&qpath, "v0.4.1", "x").unwrap();
        assert!(is_quarantined_at(&qpath, "v0.4.0"), "older entry must be kept");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn verified_pre_update_backup_creates_valid_sqlite_copy() {
        let dir = std::env::temp_dir().join(format!(
            "pos_preupdate_bkp_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::migrate(&conn).unwrap();
        let bkp = create_verified_pre_update_backup(&conn, &dir, "v0.3.2").unwrap();
        assert!(bkp.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn sig(status: &str, thumbprint: Option<&str>) -> Authenticode {
        Authenticode { status: status.into(), thumbprint: thumbprint.map(str::to_string) }
    }

    #[test]
    fn publisher_check_accepts_current_or_next_pinned_certificate() {
        let pins = vec!["AA:BB:CC:DD".to_string(), "11223344".to_string()];
        assert!(check_publisher_any(&sig("Valid", Some("AABBCCDD")), &pins).is_ok());
        assert!(check_publisher_any(&sig("Valid", Some("11223344")), &pins).is_ok());
        assert!(check_publisher_any(&sig("Valid", Some("99999999")), &pins).is_err());
        assert!(check_publisher_any(&sig("NotSigned", Some("11223344")), &pins).is_err());
    }

    #[test]
    fn publisher_check_accepts_valid_signature_from_the_trusted_certificate() {
        let trusted = "ab cd:ef 01";
        assert!(check_publisher(&sig("Valid", Some("ABCDEF01")), trusted).is_ok());
        assert!(check_publisher(&sig("Valid", Some("abcdef01")), trusted).is_ok());
        assert!(check_publisher(&sig("Valid", Some("AB:CD:EF:01")), trusted).is_ok());
    }

    #[test]
    fn publisher_check_rejects_every_status_that_is_not_valid() {
        for status in ["NotSigned", "HashMismatch", "NotTrusted", "UnknownError", "Incompatible"] {
            let err = check_publisher(&sig(status, Some("ABCDEF01")), "ABCDEF01").unwrap_err();
            assert!(err.contains(status), "{err}");
        }
    }

    #[test]
    fn publisher_check_rejects_another_publisher_and_missing_identity() {
        let err = check_publisher(&sig("Valid", Some("00112233")), "ABCDEF01").unwrap_err();
        assert!(err.contains("another publisher"), "{err}");
        assert!(check_publisher(&sig("Valid", None), "ABCDEF01").is_err());
        assert!(check_publisher(&sig("Valid", Some("ABCDEF01")), "  ").is_err(), "an empty pin trusts nobody");
    }

    #[test]
    fn staged_bytes_with_a_wrong_digest_are_never_written() {
        let path = std::env::temp_dir().join(format!("pos-stage-{}.exe.new", uuid::Uuid::new_v4()));
        assert!(accept_staged_bytes(&path, b"update", &sha256_hex(b"other")).is_err());
        assert!(!path.exists());
    }

    #[cfg(windows)]
    fn sign_with_throwaway_certificate(file: &Path) -> String {
        // The certificate is created in the current user's store only to sign, then
        // removed together with its key. No trust store is touched.
        const SCRIPT: &str = r#"$c = New-SelfSignedCertificate -Subject 'CN=POS updater test (untrusted)' -Type CodeSigningCert -CertStoreLocation 'Cert:\CurrentUser\My' -HashAlgorithm SHA256; try { $null = Set-AuthenticodeSignature -LiteralPath $env:POS_SIGNED_FILE -Certificate $c -HashAlgorithm SHA256; $c.Thumbprint } finally { Remove-Item -LiteralPath ('Cert:\CurrentUser\My\' + $c.Thumbprint) -DeleteKey -Force }"#;
        let out = std::process::Command::new(powershell_path())
            .args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT])
            .env_remove("PSModulePath")
            .env("POS_SIGNED_FILE", file)
            .output()
            .expect("start powershell");
        assert!(out.status.success(), "signing failed: {}", String::from_utf8_lossy(&out.stderr));
        let thumb = String::from_utf8_lossy(&out.stdout).trim().to_string();
        assert_eq!(thumb.len(), 40, "unexpected thumbprint output: {thumb}");
        thumb
    }

    #[cfg(windows)]
    #[test]
    fn unsigned_test_binary_is_reported_not_signed_and_refused_when_publisher_is_pinned() {
        let exe = std::env::current_exe().unwrap();
        let verdict = read_authenticode(&exe).unwrap();
        assert_eq!(verdict.status, "NotSigned");
        assert_eq!(verdict.thumbprint, None);
        assert!(verify_publisher_with(&exe, "ABCDEF01").is_err());
    }

    #[cfg(windows)]
    #[test]
    fn non_pos_binary_is_deleted_when_smoke_test_fails() {
        let bytes = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        let path = std::env::temp_dir().join(format!("pos-stage-{}.exe.new", uuid::Uuid::new_v4()));
        let err = accept_staged_bytes(&path, &bytes, &sha256_hex(&bytes)).unwrap_err();
        assert!(err.contains("smoke test"), "{err}");
        assert!(!path.exists(), "a rejected staged file must not stay on disk");
    }

    #[cfg(windows)]
    #[test]
    fn self_signed_copy_of_the_test_binary_is_rejected_by_windows() {
        let dir = std::env::temp_dir().join(format!("pos-authenticode-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let copy = dir.join("pos.exe");
        std::fs::copy(std::env::current_exe().unwrap(), &copy).unwrap();
        let thumb = sign_with_throwaway_certificate(&copy);

        let verdict = read_authenticode(&copy).unwrap();
        assert_ne!(verdict.status, "Valid", "Windows must not trust a self-signed publisher");
        assert_eq!(verdict.thumbprint.as_deref(), Some(thumb.as_str()));
        assert!(
            verify_publisher_with(&copy, &thumb).is_err(),
            "a matching thumbprint alone is not enough: the chain must be trusted"
        );
        assert!(verify_publisher_with(&copy, "0000000000000000000000000000000000000000").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn swap_staged_write_ahead_and_failure_recovery_paths() {
        let dir = std::env::temp_dir().join(format!("pos-swap-rollback-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let cur = dir.join("pos.exe");
        let staged = dir.join("pos.exe.new");
        let old = dir.join("pos.exe.old");
        let marker_dir = dir.join("marker_as_dir.json");
        let rel = ReleaseInfo {
            tag: "v0.9.0".into(),
            version: (0, 9, 0),
            asset_name: "pos.exe".into(),
            asset_url: String::new(),
            sha256: None,
        };

        // 1. Write-ahead marker failure leaves cur, staged, AND pre-existing .old untouched.
        std::fs::write(&cur, b"old-bin").unwrap();
        std::fs::write(&staged, b"new-bin").unwrap();
        std::fs::write(&old, b"prev-rollback-bin").unwrap();
        std::fs::create_dir_all(&marker_dir).unwrap();
        let err = swap_staged_at(&cur, &staged, &old, &marker_dir, &rel, "0.4.5").unwrap_err();
        assert!(err.contains("write swapped marker"), "{err}");
        assert_eq!(std::fs::read(&cur).unwrap(), b"old-bin");
        assert_eq!(std::fs::read(&staged).unwrap(), b"new-bin");
        assert_eq!(
            std::fs::read(&old).unwrap(),
            b"prev-rollback-bin",
            "existing rollback binary must be preserved when marker write fails"
        );

        // 2. Failure at cur -> old reverts write-ahead marker back to swapped=false and preserves .old.
        let marker = dir.join("update_pending.json");
        let missing_cur = dir.join("missing.exe");
        let err2 = swap_staged_at(&missing_cur, &staged, &old, &marker, &rel, "0.4.5").unwrap_err();
        assert!(err2.contains("rename current exe"), "{err2}");
        assert_eq!(std::fs::read(&old).unwrap(), b"prev-rollback-bin");
        let m2: Value = serde_json::from_str(&std::fs::read_to_string(&marker).unwrap()).unwrap();
        assert_eq!(m2["swapped"], json!(false));

        // 3. Normal swap atomically persists swapped=true, moves binaries cleanly, and removes .old.prev.
        let ok = swap_staged_at(&cur, &staged, &old, &marker, &rel, "0.4.5").unwrap();
        assert!(ok.contains("v0.9.0"));
        assert_eq!(std::fs::read(&cur).unwrap(), b"new-bin");
        assert_eq!(std::fs::read(&old).unwrap(), b"old-bin");
        assert!(!staged.exists());
        assert!(!old.with_extension("old.prev").exists());
        assert!(is_marker_swapped(&marker));
        let m3: Value = serde_json::from_str(&std::fs::read_to_string(&marker).unwrap()).unwrap();
        assert_eq!(m3["swapped"], json!(true));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cross_process_update_lock_blocks_concurrent_holder_and_releases_on_drop() {
        let dir = std::env::temp_dir().join(format!("pos-upd-lock-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let lock = dir.join("update.lock");
        let g1 = acquire_file_lock_at(&lock).unwrap();
        assert!(acquire_file_lock_at(&lock).is_err(), "second concurrent acquire must fail");
        drop(g1);
        assert!(!lock.exists(), "lock file must be removed on drop");
        let _g2 = acquire_file_lock_at(&lock).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reconcile_interrupted_swap_protects_v045_watchdog_without_touching_real_swaps() {
        let dir = std::env::temp_dir().join(format!("pos-reconcile-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("update_pending.json");
        let staged = dir.join("pos.exe.new");
        let old = dir.join("pos.exe.old");
        let rel = ReleaseInfo {
            tag: "v0.4.6".into(),
            version: (0, 4, 6),
            asset_name: "pos.exe".into(),
            asset_url: String::new(),
            sha256: None,
        };

        // Case 1: interrupted before cur->old (no .old, .new still exists) -> reverts to swapped=false.
        std::fs::write(&staged, b"new").unwrap();
        write_marker_at(&marker, &rel, &staged, &old, true).unwrap();
        reconcile_interrupted_swap_at(&marker, &staged, &old, "0.4.5");
        let m1: Value = serde_json::from_str(&std::fs::read_to_string(&marker).unwrap()).unwrap();
        assert_eq!(m1["swapped"], json!(false), "must revert to swapped=false for v0.4.5 watchdog");

        // Case 2: no .old and no .new -> removes stale marker completely.
        std::fs::remove_file(&staged).unwrap();
        write_marker_at(&marker, &rel, &staged, &old, true).unwrap();
        reconcile_interrupted_swap_at(&marker, &staged, &old, "0.4.5");
        assert!(!marker.exists(), "stale marker without .old or .new must be deleted");

        // Case 3: real completed swap (.old exists) -> leave swapped=true intact for watchdog!
        std::fs::write(&old, b"old").unwrap();
        write_marker_at(&marker, &rel, &staged, &old, true).unwrap();
        reconcile_interrupted_swap_at(&marker, &staged, &old, "0.4.6");
        let m3: Value = serde_json::from_str(&std::fs::read_to_string(&marker).unwrap()).unwrap();
        assert_eq!(m3["swapped"], json!(true), "confirmed/active swap marker must remain untouched");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clear_staged_removes_unswapped_marker_only() {
        let dir = std::env::temp_dir().join(format!("pos-clear-staged-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let staged = dir.join("pos.exe.new");
        let marker = dir.join("update_pending.json");
        let old = dir.join("pos.exe.old");
        let rel = ReleaseInfo {
            tag: "v0.9.0".into(),
            version: (0, 9, 0),
            asset_name: "pos.exe".into(),
            asset_url: String::new(),
            sha256: None,
        };

        std::fs::write(&staged, b"new-bin").unwrap();
        write_marker_at(&marker, &rel, &staged, &old, false).unwrap();
        clear_staged_at(&staged, &marker);
        assert!(!staged.exists());
        assert!(!marker.exists(), "orphan unswapped marker must be cleaned up");

        std::fs::write(&staged, b"new-bin").unwrap();
        write_marker_at(&marker, &rel, &staged, &old, true).unwrap();
        clear_staged_at(&staged, &marker);
        assert!(!staged.exists());
        assert!(marker.exists(), "swapped=true marker must remain for watchdog rollback");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
