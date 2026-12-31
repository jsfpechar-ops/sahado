use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("cannot read config: {0}")]
    Io(#[from] std::io::Error),
    #[error("cannot parse config.toml: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("invalid configuration: {0}")]
    Validate(String),
}

/// Official EET playground identities. They must never be used in production.
const TEST_ICO: &str = "00000019";
const TEST_EICS: [&str; 3] = ["CZ00000019", "CZ683555118", "CZ8551015704"];

/// Bump when config.toml's shape changes; older binaries refuse newer configs.
pub const SUPPORTED_CONFIG_VERSION: u32 = 1;

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    /// Schema version of config.toml. A future change is a config upgrade
    /// path, not a silent parse of unknown fields.
    #[serde(default = "default_config_version")]
    pub config_version: u32,
    pub server: ServerCfg,
    pub paths: PathsCfg,
    pub shop: ShopCfg,
    pub eet: EetCfg,
    pub mail: MailCfg,
    #[serde(default)]
    pub cloud: CloudCfg,
    #[serde(default)]
    pub vat: VatCfg,
    #[serde(default)]
    pub ui: UiCfg,
    #[serde(default)]
    pub ops: OpsCfg,
    #[serde(default)]
    pub hardware: HardwareCfg,
    /// Directory the loaded config.toml lives in. All relative paths
    /// (data_dir, cert_path, …) resolve against it — never the process CWD,
    /// which is C:\Windows\System32 under the Windows Scheduled Task.
    /// Skipped during deserialization so unit tests keep base_dir = ".".
    #[serde(skip, default = "default_base_dir")]
    pub base_dir: PathBuf,
    /// Set when settings_overrides.json could not be read normally at boot.
    #[serde(skip)]
    pub settings_problem: Option<String>,
    /// True when BOTH copies of the saved settings are unreadable: selling is
    /// blocked, because the register would otherwise run with test defaults.
    #[serde(skip)]
    pub settings_lost: bool,
}

fn default_base_dir() -> PathBuf {
    PathBuf::from(".")
}

/// Real shop hardware configuration: receipt printer (USB Windows Spooler RAW,
/// serial COM, or LAN TCP:9100), RJ11 / standalone serial cash drawer,
/// multi-protocol customer pole display, and laser barcode scanner (USB HID
/// keyboard wedge or serial COM).
///
/// Only used when `server.mock_hardware = false` during checkout (hardware test
/// endpoints in /admin and /setup can test real hardware at any time). Every
/// field has a default so existing config.toml files keep working unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HardwareCfg {
    // --- Receipt Printer ---
    /// "serial" | "windows_spooler" | "tcp" | "none"
    pub printer_transport: String,
    /// COM port ("COM3"), Windows printer name ("EPSON TM-T20III Receipt"),
    /// or TCP host:port ("192.168.1.50:9100").
    pub printer_port: String,
    pub printer_baud: u32,
    pub printer_usb_vid: Option<u16>,
    pub printer_usb_pid: Option<u16>,
    pub printer_usb_serial: Option<String>,
    pub printer_usb_location: Option<String>,
    /// Characters per receipt line: 32 (58mm) or 42/48 (80mm).
    pub printer_cols: usize,
    /// "cp852" | "win1250" | "ascii" — printer Czech codepage.
    pub codepage: String,

    // --- Cash Drawer ---
    /// "printer_rj11" (RJ11 pulse via receipt printer) | "serial" (standalone
    /// USB-RS232 drawer trigger box) | "none"
    pub drawer_mode: String,
    /// RJ11 pulse pin: 0 = Pin 2 (standard), 1 = Pin 5 (alternative).
    pub drawer_pin: u8,
    /// Standalone COM port when drawer_mode == "serial".
    pub drawer_port: String,
    pub drawer_baud: u32,
    pub drawer_usb_vid: Option<u16>,
    pub drawer_usb_pid: Option<u16>,
    pub drawer_usb_serial: Option<String>,
    pub drawer_usb_location: Option<String>,

    // --- Customer Pole Display ("price screen") ---
    /// "serial" | "none"
    pub pole_transport: String,
    pub pole_port: String,
    pub pole_baud: u32,
    /// "epson" | "cd5220" | "aedex" | "plain"
    pub pole_protocol: String,
    /// "cp852" | "win1250" | "ascii" (empty => inherit `codepage`).
    pub pole_codepage: String,
    /// Optional custom 2×20 idle/welcome lines (both empty => shop name + "Vítejte!").
    pub pole_idle_line1: String,
    pub pole_idle_line2: String,
    pub pole_usb_vid: Option<u16>,
    pub pole_usb_pid: Option<u16>,
    pub pole_usb_serial: Option<String>,
    pub pole_usb_location: Option<String>,

    // --- Laser Barcode Scanner ---
    /// "keyboard_wedge" (USB HID keyboard emulation — default for 99% of USB
    /// laser scanners) | "serial" (COM / USB-VCP) | "none"
    pub scanner_mode: String,
    pub scanner_port: String,
    pub scanner_baud: u32,
    pub scanner_usb_vid: Option<u16>,
    pub scanner_usb_pid: Option<u16>,
    pub scanner_usb_serial: Option<String>,
    pub scanner_usb_location: Option<String>,
}

impl HardwareCfg {
    /// Effective codepage for the customer pole display (falls back to `codepage`).
    pub fn effective_pole_codepage(&self) -> &str {
        if self.pole_codepage.trim().is_empty() {
            &self.codepage
        } else {
            &self.pole_codepage
        }
    }

    /// Validate enum values and ranges before saving or booting.
    pub fn validate(&self) -> Result<(), String> {
        if !matches!(
            self.printer_transport.as_str(),
            "serial" | "windows_spooler" | "tcp" | "none"
        ) {
            return Err(format!(
                "neplatný typ tiskárny: {:?}",
                self.printer_transport
            ));
        }
        if !(24..=64).contains(&self.printer_cols) {
            return Err(format!(
                "šířka účtenky musí být 24 až 64 znaků, zadáno {}",
                self.printer_cols
            ));
        }
        if !matches!(self.codepage.as_str(), "cp852" | "win1250" | "ascii") {
            return Err(format!(
                "neplatné kódování tiskárny: {:?} (povoleno cp852, win1250, ascii)",
                self.codepage
            ));
        }
        if !matches!(self.drawer_mode.as_str(), "printer_rj11" | "serial" | "none") {
            return Err(format!(
                "neplatný režim pokladní zásuvky: {:?}",
                self.drawer_mode
            ));
        }
        if self.drawer_pin > 1 {
            return Err(format!(
                "pin pokladní zásuvky musí být 0 (Pin 2) nebo 1 (Pin 5), zadáno {}",
                self.drawer_pin
            ));
        }
        if !matches!(self.pole_transport.as_str(), "serial" | "none") {
            return Err(format!(
                "neplatný typ zákaznického displeje: {:?}",
                self.pole_transport
            ));
        }
        if !matches!(
            self.pole_protocol.as_str(),
            "epson" | "cd5220" | "aedex" | "plain"
        ) {
            return Err(format!(
                "neplatný protokol zákaznického displeje: {:?}",
                self.pole_protocol
            ));
        }
        let pcp = self.effective_pole_codepage();
        if !matches!(pcp, "cp852" | "win1250" | "ascii") {
            return Err(format!(
                "neplatné kódování zákaznického displeje: {:?}",
                pcp
            ));
        }
        if !matches!(
            self.scanner_mode.as_str(),
            "keyboard_wedge" | "serial" | "none"
        ) {
            return Err(format!(
                "neplatný režim čtečky čárových kódů: {:?}",
                self.scanner_mode
            ));
        }
        Ok(())
    }

    /// Checked only when an admin saves or tests the display. Kept out of `validate()`
    /// because that also runs at boot, and a shop with an empty saved port must still start.
    pub fn validate_pole_port_for_save(&self) -> Result<(), String> {
        if self.pole_transport == "serial" && self.pole_port.trim().is_empty() {
            return Err("Vyberte, kam je displej připojený.".into());
        }
        Ok(())
    }
}

impl Default for HardwareCfg {
    fn default() -> Self {
        HardwareCfg {
            printer_transport: "serial".into(),
            printer_port: "COM3".into(),
            printer_baud: 9600,
            printer_usb_vid: None,
            printer_usb_pid: None,
            printer_usb_serial: None,
            printer_usb_location: None,
            printer_cols: 32,
            codepage: "cp852".into(),

            drawer_mode: "printer_rj11".into(),
            drawer_pin: 0,
            drawer_port: String::new(),
            drawer_baud: 9600,
            drawer_usb_vid: None,
            drawer_usb_pid: None,
            drawer_usb_serial: None,
            drawer_usb_location: None,

            pole_transport: "serial".into(),
            pole_port: "COM4".into(),
            pole_baud: 9600,
            pole_protocol: "epson".into(),
            pole_codepage: String::new(),
            pole_idle_line1: String::new(),
            pole_idle_line2: String::new(),
            pole_usb_vid: None,
            pole_usb_pid: None,
            pole_usb_serial: None,
            pole_usb_location: None,

            scanner_mode: "none".into(),
            scanner_port: String::new(),
            scanner_baud: 9600,
            scanner_usb_vid: None,
            scanner_usb_pid: None,
            scanner_usb_serial: None,
            scanner_usb_location: None,
        }
    }
}

/// Ops scheduler settings (brief 03). All fields have serde defaults so an
/// existing config.toml without [ops] keeps working unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct OpsCfg {
    /// Maintenance window start, local time "HH:MM" — binary swaps happen
    /// only inside [start, end).
    #[serde(default = "default_window_start")]
    pub maintenance_window_start: String,
    /// Maintenance window end, local time "HH:MM" (exclusive).
    #[serde(default = "default_window_end")]
    pub maintenance_window_end: String,
    /// How often the consolidated ops loop runs its checks, seconds.
    #[serde(default = "default_check_interval_secs")]
    pub check_interval_secs: u64,
    /// Print the daily Z-report automatically once per day at `auto_z_report_hour` (Prague time).
    #[serde(default)]
    pub auto_z_report_enabled: bool,
    /// Prague local hour (0..=23) when the daily Z-report prints / emails automatically (default 20 = 20:00).
    #[serde(default = "default_auto_z_report_hour")]
    pub auto_z_report_hour: u8,
    /// Send a concise end-of-day sales summary email to the shop owner at `auto_z_report_hour`.
    #[serde(default)]
    pub auto_daily_summary_email: bool,
    /// Automatically print the previous month's monthly Z-report on the 1st of the new month.
    #[serde(default)]
    pub auto_monthly_z_report_enabled: bool,
}

fn default_window_start() -> String { "03:00".into() }
fn default_window_end() -> String { "05:00".into() }
fn default_check_interval_secs() -> u64 { 60 }
fn default_auto_z_report_hour() -> u8 { 20 }

impl Default for OpsCfg {
    fn default() -> Self {
        OpsCfg {
            maintenance_window_start: default_window_start(),
            maintenance_window_end: default_window_end(),
            check_interval_secs: default_check_interval_secs(),
            auto_z_report_enabled: false,
            auto_z_report_hour: default_auto_z_report_hour(),
            auto_daily_summary_email: false,
            auto_monthly_z_report_enabled: false,
        }
    }
}

fn default_config_version() -> u32 { SUPPORTED_CONFIG_VERSION }

/// VAT rate values mapped onto the fixed report buckets (basic / reduced /
/// exempt). EET v4 and Czech DPH reporting only ever have these three slots,
/// so a change in VAT law means editing the NUMBERS here, not the code.
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct VatCfg {
    /// Základní sazba DPH (EET "zakladni") — default 21.
    #[serde(default = "default_basic_rate")]
    pub basic_rate: u8,
    /// Snížená sazba DPH (EET "prvni snizena") — default 12.
    #[serde(default = "default_reduced_rate")]
    pub reduced_rate: u8,
}

fn default_basic_rate() -> u8 { 21 }
fn default_reduced_rate() -> u8 { 12 }

impl Default for VatCfg {
    fn default() -> Self {
        VatCfg { basic_rate: default_basic_rate(), reduced_rate: default_reduced_rate() }
    }
}

/// The three rate values in effect, as a validated set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VatRates {
    pub basic: u8,
    pub reduced: u8,
    pub exempt: u8, // always 0 — "osvobozeno" has no VAT by definition
}

impl VatRates {
    pub fn from_cfg(cfg: &VatCfg) -> Result<VatRates, String> {
        let r = VatRates { basic: cfg.basic_rate, reduced: cfg.reduced_rate, exempt: 0 };
        r.validate()?;
        Ok(r)
    }

    pub fn validate(&self) -> Result<(), String> {
        for (name, v) in [("basic_rate", self.basic), ("reduced_rate", self.reduced)] {
            if v == 0 || v > 99 {
                return Err(format!("vat.{name} must be in 1..=99, got {v}"));
            }
        }
        if self.basic == self.reduced {
            return Err(format!(
                "vat.basic_rate and vat.reduced_rate must differ (both {})",
                self.basic
            ));
        }
        Ok(())
    }

    /// Is `rate` one of the configured rates? Sales with any other rate are rejected.
    pub fn is_allowed(&self, rate: u8) -> bool {
        rate == self.basic || rate == self.reduced || rate == self.exempt
    }
}

impl Default for VatRates {
    fn default() -> Self {
        VatRates { basic: 21, reduced: 12, exempt: 0 }
    }
}

/// UI strings that live outside the binary. Code references stable keys;
/// only the display text here changes.
#[derive(Debug, Clone, Deserialize)]
pub struct UiCfg {
    /// Prefix for seeded button labels: "Položka 01".."Položka 30".
    #[serde(default = "default_button_label_prefix")]
    pub button_label_prefix: String,
}

fn default_button_label_prefix() -> String { "Položka".into() }

impl Default for UiCfg {
    fn default() -> Self {
        UiCfg { button_label_prefix: default_button_label_prefix() }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct CloudCfg {
    /// Master switch for all cloud sidecar traffic (encrypted backup,
    /// health pings, sales summaries, OTA update checks).
    pub enabled: bool,
    /// Cloudflare Worker URL, e.g. https://pos-helper.<account>.workers.dev
    pub worker_url: String,
    pub device_id: String,
    /// Shared secret checked by the Worker (X-Device-Key header).
    pub device_key: String,
    /// Push daily aggregated sales summary (totals only, no items) for
    /// remote visibility.
    pub push_sales: bool,
    pub health_interval_secs: u64,
    /// Check GitHub Releases for a newer pos.exe and offer/apply it.
    /// The repo itself is hardcoded (crate::updater::GITHUB_REPO) and is
    /// deliberately NOT a config field — see updater.rs for why.
    pub auto_update: bool,
}

pub const DEFAULT_WORKER_URL: &str = "https://pos-helper.pokladna-c800c1.workers.dev";

impl Default for CloudCfg {
    fn default() -> Self {
        CloudCfg {
            enabled: false,
            worker_url: DEFAULT_WORKER_URL.into(),
            device_id: "pos-01".into(),
            device_key: String::new(),
            push_sales: true,
            health_interval_secs: 300,
            auto_update: true,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct ServerCfg {
    /// "playground" | "production"
    pub mode: String,
    pub bind: String,
    pub port: u16,
    pub mock_hardware: bool,
    /// Auto-print receipt after each sale. EET records the sale electronically
    /// either way — paper receipt is on request (F9 / button on done screen).
    #[serde(default = "default_true")]
    pub printer_enabled: bool,
}

fn default_true() -> bool { true }

#[derive(Debug, Clone, Deserialize)]
pub struct PathsCfg {
    pub data_dir: String,
    pub db_playground: String,
    pub db_production: String,
    pub backup_dir: String,
    pub log_dir: String,
    pub cert_dir: String,
}

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
pub struct ShopCfg {
    pub name: String,
    pub address: String,
    pub ico: String,
    pub dic: String,
    /// Jméno osoby, která pokladnu obsluhuje (provozovatel) — do subjekt bloku reportů.
    #[serde(default)]
    pub provozovatel: String,
    #[serde(default)]
    pub provozovna_cislo: String,
    /// Registered seat, when different from the shop address (`address`).
    #[serde(default)]
    pub sidlo: String,
    /// Register entry printed on receipts (§ 435 OZ), e.g. "Zapsána v OR u MS v
    /// Praze, odd. C, vl. 12345" or "Zapsán v živnostenském rejstříku".
    #[serde(default)]
    pub zapis_rejstrik: String,
    /// Account for QR payments, as typed. Empty = QR payment is not offered.
    #[serde(default)]
    pub bank_account: String,
    /// Optional custom footer lines printed at the bottom of receipts
    /// (e.g. opening hours, recycling contribution notice under Act 542/2020 Coll.).
    #[serde(default)]
    pub receipt_footer: String,
    pub default_typical_max_czk: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EetCfg {
    pub playground_url: String,
    pub production_url: String,
    pub eic: String,
    pub evidencni_jednotka: String,
    pub pokladni_zarizeni: String,
    pub cert_path: String,
    pub cert_password: String,
    pub send_timeout_ms: u64,
    /// Previous working certificate path, password, and EIČ retained atomically
    /// on renewal so rollback restores file + settings together. Never exposed
    /// in HTTP responses or diagnostics.
    #[serde(default)]
    pub prev_cert_path: String,
    #[serde(default)]
    pub prev_cert_password: String,
    #[serde(default)]
    pub prev_eic: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MailCfg {
    pub enabled: bool,
    pub smtp_host: String,
    pub smtp_port: u16,
    pub smtp_user: String,
    pub smtp_password: String,
    pub accountant_email: String,
    pub test_recipient_email: String,
    /// Owner / support contact for operational alerts (e.g. EET certificate
    /// expiry), independent of accountant_email.
    #[serde(default)]
    pub owner_email: String,
    /// How often the accountant package (DPH přehled + A.4 doklady) is sent:
    /// "monthly" or "quarterly" — matches the VAT zdaňové období the shop
    /// is on (quarterly is only valid for payers eligible for it under ZDPH).
    #[serde(default = "default_report_period")]
    pub report_period: String,
}

fn default_report_period() -> String { "monthly".into() }

impl MailCfg {
    pub fn is_quarterly(&self) -> bool {
        self.report_period.eq_ignore_ascii_case("quarterly")
    }
}

struct SettingsLockGuard {
    path: PathBuf,
}

impl Drop for SettingsLockGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Cross-process lock file (`settings_overrides.json.lock`) serializing
/// read-modify-write saves between Core and `--ops-worker`.
fn acquire_settings_lock(overrides_path: &std::path::Path) -> Result<SettingsLockGuard, ConfigError> {
    use std::io::Write;
    const STALE_SECS: u64 = 60;
    let lock_path = overrides_path.with_extension("json.lock");
    if let Some(parent) = lock_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&lock_path)
        {
            Ok(mut f) => {
                let _ = writeln!(f, "{}", std::process::id());
                return Ok(SettingsLockGuard { path: lock_path });
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let is_stale = std::fs::metadata(&lock_path)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| std::time::SystemTime::now().duration_since(t).ok())
                    .is_some_and(|age| age.as_secs() >= STALE_SECS);
                if is_stale {
                    let _ = std::fs::remove_file(&lock_path);
                    continue;
                }
                if std::time::Instant::now() >= deadline {
                    return Err(ConfigError::Validate(
                        "Nastavení právě ukládá jiný proces — zkuste to znovu za okamžik.".into(),
                    ));
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(e) => return Err(ConfigError::Io(e)),
        }
    }
}

impl Config {
    /// Load config.toml from the binary's directory (fallback: CWD),
    /// then apply environment-variable overrides (secrets never need to
    /// live in the file). Precedence: TOML file < env vars < /admin overrides.
    pub fn load() -> Result<Config, ConfigError> {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|p| p.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."));
        let mut cfg: Option<Config> = None;
        for candidate in [exe_dir.join("config.toml"), PathBuf::from("config.toml")] {
            if candidate.exists() {
                let text = std::fs::read_to_string(&candidate)?;
                let mut c: Config = toml::from_str(&text)?;
                // Anchor all relative paths to the config file's directory,
                // not the process CWD (H-3 / C-7).
                let parent = candidate
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(std::path::Path::new("."));
                c.base_dir = parent.to_path_buf();
                cfg = Some(c);
                break;
            }
        }
        let mut cfg = cfg.unwrap_or_else(|| toml::from_str(include_str!("../config.toml")).expect("embedded config.toml must parse"));
        cfg.apply_env_overrides();
        if cfg.cloud.worker_url.trim().is_empty() {
            cfg.cloud.worker_url = DEFAULT_WORKER_URL.into();
        }
        Ok(cfg)
    }

    /// Two 20-char lines shown on the customer pole display when idle.
    /// When both configured lines are blank, defaults to the shop name + "Vítejte!".
    pub fn pole_idle_lines(&self) -> (String, String) {
        let clean = |s: &str| -> String {
            s.chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect::<String>()
                .trim()
                .chars()
                .take(20)
                .collect()
        };
        let l1 = clean(&self.hardware.pole_idle_line1);
        let l2 = clean(&self.hardware.pole_idle_line2);
        if l1.is_empty() && l2.is_empty() {
            let shop = clean(&self.shop.name);
            if shop.is_empty() {
                ("Vítejte!".into(), String::new())
            } else {
                (shop, "Vítejte!".into())
            }
        } else {
            (l1, l2)
        }
    }

    /// Resolve a possibly-relative configured path against `base_dir`
    /// (absolute paths pass through unchanged).
    pub fn resolve_path(&self, p: &str) -> PathBuf {
        let pb = PathBuf::from(p);
        if pb.is_absolute() {
            pb
        } else {
            self.base_dir.join(pb)
        }
    }

    /// Environment variables override file values — use these for secrets on
    /// real appliances instead of editing config.toml (keep it chmod 600).
    pub fn apply_env_overrides(&mut self) {
        let env = |var: &str| std::env::var(var).ok().filter(|s| !s.is_empty());
        if let Some(v) = env("POS_SERVER_MODE") { self.server.mode = v; }
        if let Some(v) = env("POS_EET_CERT_PASSWORD") { self.eet.cert_password = v; }
        if let Some(v) = env("POS_EET_CERT_PATH") { self.eet.cert_path = v; }
        if let Some(v) = env("POS_MAIL_SMTP_PASSWORD") { self.mail.smtp_password = v; }
        if let Some(v) = env("POS_CLOUD_DEVICE_KEY") { self.cloud.device_key = v; }
        if let Some(v) = env("POS_CLOUD_WORKER_URL") { self.cloud.worker_url = v; }
    }

    /// Fail-fast validation of everything the binary relies on. Called on
    /// every load with overrides; a bad config must crash at boot, never
    /// silently misbehave at checkout.
    pub fn validate(&self) -> Result<(), ConfigError> {
        let v = |e: String| ConfigError::Validate(e);
        if self.config_version > SUPPORTED_CONFIG_VERSION {
            return Err(v(format!(
                "config_version {} is newer than this binary supports ({})",
                self.config_version, SUPPORTED_CONFIG_VERSION
            )));
        }
        loopback_listen_addr(&self.server.bind, self.server.port).map_err(v)?;
        if !self.is_playground() && self.server.mode != "production" {
            return Err(v(format!("server.mode must be \"playground\" or \"production\", got {:?}", self.server.mode)));
        }
        VatRates::from_cfg(&self.vat).map_err(v)?;
        self.hardware.validate().map_err(v)?;
        if self.ops.auto_z_report_hour > 23 {
            return Err(v(format!(
                "ops.auto_z_report_hour must be in 0..=23, got {}",
                self.ops.auto_z_report_hour
            )));
        }
        if self.shop.name.trim().is_empty() {
            return Err(v("Název provozovny nesmí být prázdný".into()));
        }
        validate_shop_identity(&self.shop.ico, &self.shop.dic).map_err(v)?;
        if !self.cloud.worker_url.trim().is_empty() {
            validate_cloud_url(&self.cloud.worker_url).map_err(v)?;
        }
        if !self.eet.eic.is_empty() {
            validate_eic(&self.eet.eic).map_err(v)?;
        }
        if !self.eet.evidencni_jednotka.is_empty() {
            validate_evidencni_jednotka(&self.eet.evidencni_jednotka).map_err(v)?;
        }
        if !self.eet.pokladni_zarizeni.is_empty() {
            validate_pokladni_zarizeni(&self.eet.pokladni_zarizeni).map_err(v)?;
        }
        if self.mail.enabled
            && !self.mail.report_period.eq_ignore_ascii_case("monthly")
            && !self.mail.report_period.eq_ignore_ascii_case("quarterly")
        {
            return Err(v(format!(
                "mail.report_period must be \"monthly\" or \"quarterly\", got {:?}",
                self.mail.report_period
            )));
        }
        if !self.is_playground() {
            if self.eet.production_url.is_empty() {
                return Err(v("eet.production_url is empty in production mode".into()));
            }
            // Do NOT abort startup when the production .p12 file or password is
            // missing: boot into a clearly marked degraded state (signer = None,
            // outbox rows -> waiting_for_cert) so /admin and /setup stay
            // reachable for certificate replacement.
        }
        Ok(())
    }

    /// Shop company identity (IČO / DIČ) still set to the test values shipped in config.toml?
    pub fn has_test_shop_identity(&self) -> bool {
        self.shop.ico.trim() == TEST_ICO
            || TEST_EICS.iter().any(|t| self.shop.dic.trim().eq_ignore_ascii_case(t))
    }

    /// Shop or EET identity still set to the test values shipped in config.toml?
    pub fn has_test_identity(&self) -> bool {
        self.has_test_shop_identity()
            || TEST_EICS.iter().any(|t| self.eet.eic.trim().eq_ignore_ascii_case(t))
    }

    /// Shop name or address is empty or still set to the playground template values?
    pub fn has_test_shop_name_or_address(&self) -> bool {
        let name = self.shop.name.trim();
        let addr = self.shop.address.trim();
        let name_upper = name.to_ascii_uppercase();
        name.is_empty()
            || addr.is_empty()
            || name_upper.contains("TEST PROVOZOVNA")
            || name_upper.contains("PLAYGROUND")
            || addr.eq_ignore_ascii_case("Testovaci 1, 100 00 Praha")
    }

    pub fn is_playground(&self) -> bool {
        self.server.mode.eq_ignore_ascii_case("playground")
    }

    pub fn db_path(&self) -> PathBuf {
        let name = if self.is_playground() {
            &self.paths.db_playground
        } else {
            &self.paths.db_production
        };
        self.resolve_path(&self.paths.data_dir).join(name)
    }

    pub fn eet_endpoint(&self) -> &str {
        if self.is_playground() {
            &self.eet.playground_url
        } else {
            &self.eet.production_url
        }
    }

    pub fn has_smtp_credentials(&self) -> bool {
        !self.mail.smtp_user.trim().is_empty() && !self.mail.smtp_password.is_empty()
    }

    pub fn has_cloud_credentials(&self) -> bool {
        self.cloud.enabled
            && !self.cloud.worker_url.trim().is_empty()
            && !self.cloud.device_key.trim().is_empty()
    }

    pub fn can_send_mail(&self) -> bool {
        self.has_smtp_credentials() || self.has_cloud_credentials()
    }

    /// Playground never mails the accountant; test recipient only.
    pub fn mail_recipient(&self) -> Option<&str> {
        if self.is_playground() {
            if self.mail.test_recipient_email.is_empty() {
                None
            } else {
                Some(&self.mail.test_recipient_email)
            }
        } else if self.mail.accountant_email.is_empty() {
            None
        } else {
            Some(&self.mail.accountant_email)
        }
    }

    /// Operational alert recipient (e.g. certificate expiry) — independent of
    /// `accountant_email`. Uses `owner_email` when set; otherwise falls back to
    /// `test_recipient_email` in playground or the shop's own `smtp_user` mailbox
    /// in production so alerts reach the owner even if accountant mail is unset.
    pub fn owner_alert_recipient(&self) -> Option<&str> {
        if !self.mail.owner_email.trim().is_empty() {
            return Some(self.mail.owner_email.trim());
        }
        if self.is_playground() {
            if !self.mail.test_recipient_email.trim().is_empty() {
                return Some(self.mail.test_recipient_email.trim());
            }
        }
        if self.mail.smtp_user.contains('@') {
            return Some(self.mail.smtp_user.trim());
        }
        None
    }

    /// Load config.toml AND apply runtime overrides saved via /admin
    /// (settings_overrides.json next to the data dir — users never edit TOML).
    pub fn load_with_overrides() -> Result<Config, ConfigError> {
        let mut cfg = Self::load()?;
        cfg.apply_overrides_file();
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn overrides_path(&self) -> PathBuf {
        self.resolve_path(&self.paths.data_dir).join("settings_overrides.json")
    }

    pub fn apply_overrides_file(&mut self) {
        let path = self.overrides_path();
        match read_saved_settings(&path) {
            SavedSettings::Missing => {}
            SavedSettings::Good(v) => apply_override_json(self, &v),
            SavedSettings::FromBackup(v) => {
                apply_override_json(self, &v);
                self.settings_problem = Some(format!(
                    "soubor nastavení {} byl poškozený — použita záložní kopie",
                    path.display()
                ));
            }
            SavedSettings::Damaged => {
                self.settings_lost = true;
                self.settings_problem = Some(format!(
                    "soubor nastavení {} i jeho záložní kopie jsou poškozené — prodej je zastaven",
                    path.display()
                ));
            }
        }
    }

    /// Value of a `server.*` boolean as SAVED on disk. It can differ from RAM,
    /// because mode/mock_hardware only take effect after a restart.
    pub fn saved_server_flag(&self, key: &str) -> Option<bool> {
        match read_saved_settings(&self.overrides_path()) {
            SavedSettings::Good(v) | SavedSettings::FromBackup(v) => {
                v.get("server").and_then(|s| s.get(key)).and_then(serde_json::Value::as_bool)
            }
            _ => None,
        }
    }

    /// Merge a JSON patch into this config and persist it to the overrides file.
    ///
    /// The FULL merged result is validated BEFORE anything is written (C-2):
    /// one invalid field can never brick the next boot. The write is atomic
    /// (tmp file + rename). `server.mode` / `server.mock_hardware` are
    /// persisted but NOT applied to RAM — the open DB/endpoint belong to the
    /// old mode until restart, so live state can never split-brain (C-2).
    pub fn save_overrides(&mut self, patch: &serde_json::Value) -> Result<(), ConfigError> {
        let p = self.overrides_path();
        let _lock = acquire_settings_lock(&p)?;
        let mut cur: serde_json::Value = match read_saved_settings(&p) {
            SavedSettings::Good(v) | SavedSettings::FromBackup(v) => v,
            SavedSettings::Missing => serde_json::json!({}),
            SavedSettings::Damaged => {
                // P2-14: never silently wipe damaged settings and reopen in test mode.
                return Err(ConfigError::Validate(
                    "Soubor nastavení i jeho záložní kopie jsou poškozené — nejprve obnovte nastavení ze zálohy na stránce /recovery."
                        .into(),
                ));
            }
        };
        let mut patch = patch.clone();
        strip_empty_secrets(&mut patch);
        merge_json(&mut cur, &patch);
        // Validate the merged candidate BEFORE touching disk.
        let mut candidate = self.clone();
        apply_override_json(&mut candidate, &cur);
        candidate.validate()?;
        // Power-cut safe write: flush to disk BEFORE the rename, then keep an
        // identical second copy that boot falls back to.
        let text = serde_json::to_string_pretty(&cur).unwrap_or_default();
        write_file_durably(&p, text.as_bytes())?;
        write_file_durably(&settings_backup_path(&p), text.as_bytes())?;
        // Apply to RAM, but preserve mode/hardware: those only take effect
        // after restart (the open DB and EET endpoint must not split-brain).
        let prev_mode = self.server.mode.clone();
        let prev_mock = self.server.mock_hardware;
        // VAT too: goods move to the new rate only at the next start.
        let prev_vat = self.vat.clone();
        apply_override_json(self, &cur);
        self.vat = prev_vat;
        self.server.mode = prev_mode;
        self.server.mock_hardware = prev_mock;
        Ok(())
    }

    /// Mode somebody already chose (or the app chose once), even if not yet active.
    pub fn saved_mode(&self) -> Option<String> {
        match read_saved_settings(&self.overrides_path()) {
            SavedSettings::Good(v) | SavedSettings::FromBackup(v) => {
                v.get("server")?.get("mode")?.as_str().map(str::to_string)
            }
            _ => None,
        }
    }

    pub fn backup_dir(&self) -> PathBuf {
        self.resolve_path(&self.paths.data_dir).join(&self.paths.backup_dir)
    }

    pub fn log_dir(&self) -> PathBuf {
        self.resolve_path(&self.paths.data_dir).join(&self.paths.log_dir)
    }
}

enum SavedSettings {
    Missing,
    Good(serde_json::Value),
    FromBackup(serde_json::Value),
    Damaged,
}

fn settings_backup_path(p: &std::path::Path) -> PathBuf {
    p.with_extension("json.bak")
}

fn read_saved_settings(p: &std::path::Path) -> SavedSettings {
    let parse = |path: &std::path::Path| -> Option<serde_json::Value> {
        let text = std::fs::read_to_string(path).ok()?;
        serde_json::from_str::<serde_json::Value>(text.trim_start_matches('\u{feff}'))
            .ok()
            .filter(|v| v.is_object())
    };
    let bak = settings_backup_path(p);
    if let Some(v) = parse(p) {
        return SavedSettings::Good(v);
    }
    if let Some(v) = parse(&bak) {
        return SavedSettings::FromBackup(v);
    }
    if p.exists() || bak.exists() {
        SavedSettings::Damaged
    } else {
        SavedSettings::Missing
    }
}

/// Write `<file>.tmp`, flush it to the physical disk, then rename over `path`.
pub(crate) fn write_file_durably(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut tmp_name = path.as_os_str().to_owned();
    tmp_name.push(".tmp");
    let tmp = PathBuf::from(tmp_name);
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

fn merge_json(base: &mut serde_json::Value, patch: &serde_json::Value) {
    if let (Some(b), Some(p)) = (base.as_object_mut(), patch.as_object()) {
        for (k, v) in p {
            if v.is_object() && b.get(k).map(|x| x.is_object()).unwrap_or(false) {
                merge_json(&mut b[k], v);
            } else {
                b.insert(k.clone(), v.clone());
            }
        }
    }
}

/// Remove empty-string secrets from a patch BEFORE merging, so a blank admin
/// field never stores "" over a previously saved secret (H-4).
fn strip_empty_secrets(patch: &mut serde_json::Value) {
    for (sect, key) in [
        ("mail", "smtp_password"),
        ("cloud", "device_key"),
        ("eet", "cert_password"),
    ] {
        let empty = patch
            .get(sect)
            .and_then(|s| s.get(key))
            .and_then(|v| v.as_str())
            .map(|s| s.is_empty())
            .unwrap_or(false);
        if empty {
            if let Some(obj) = patch.get_mut(sect).and_then(|s| s.as_object_mut()) {
                obj.remove(key);
            }
        }
    }
}

/// Apply flat dotted keys like "mail.smtp_password" from the overrides JSON
/// {"mail": {"smtp_password": ...}, ...} onto the config struct.
fn apply_override_json(cfg: &mut Config, v: &serde_json::Value) {
    let get = |sect: &str, key: &str| v.get(sect).and_then(|s| s.get(key)).cloned();
    if let Some(x) = get("server", "mode") { if let Some(s) = x.as_str() { cfg.server.mode = s.into(); } }
    if let Some(x) = get("server", "mock_hardware") { if let Some(b) = x.as_bool() { cfg.server.mock_hardware = b; } }
    if let Some(x) = get("server", "printer_enabled") { if let Some(b) = x.as_bool() { cfg.server.printer_enabled = b; } }
    // H-4: mail and cloud NEVER share a lookup loop — a missing/empty mail
    // value must not fall through into the cloud section (or vice versa).
    for (dst, key) in [
        (&mut cfg.mail.smtp_user, "smtp_user"),
        (&mut cfg.mail.accountant_email, "accountant_email"),
        (&mut cfg.mail.test_recipient_email, "test_recipient_email"),
        (&mut cfg.mail.owner_email, "owner_email"),
    ] {
        if let Some(x) = get("mail", key) {
            if let Some(s) = x.as_str() { *dst = s.into(); }
        }
    }
    for (dst, key) in [
        (&mut cfg.cloud.worker_url, "worker_url"),
        (&mut cfg.cloud.device_id, "device_id"),
    ] {
        if let Some(x) = get("cloud", key) {
            if let Some(s) = x.as_str() { *dst = s.into(); }
        }
    }
    if cfg.cloud.worker_url.trim().is_empty() {
        cfg.cloud.worker_url = DEFAULT_WORKER_URL.into();
    }
    // Secret guard (H-4): an empty string never overwrites a saved secret.
    if let Some(x) = get("mail", "smtp_password") {
        if let Some(s) = x.as_str() {
            if !s.is_empty() { cfg.mail.smtp_password = s.into(); }
        }
    }
    for (dst, key) in [
        (&mut cfg.cloud.device_key, "device_key"),
    ] {
        if let Some(x) = get("cloud", key) {
            if let Some(s) = x.as_str() {
                if !s.is_empty() { *dst = s.into(); }
            }
        }
    }
    if let Some(x) = get("mail", "enabled") { if let Some(b) = x.as_bool() { cfg.mail.enabled = b; } }
    if let Some(x) = get("mail", "report_period") { if let Some(s) = x.as_str() { cfg.mail.report_period = s.into(); } }
    if let Some(x) = get("cloud", "enabled") { if let Some(b) = x.as_bool() { cfg.cloud.enabled = b; } }
    if let Some(x) = get("cloud", "push_sales") { if let Some(b) = x.as_bool() { cfg.cloud.push_sales = b; } }
    if let Some(x) = get("cloud", "auto_update") { if let Some(b) = x.as_bool() { cfg.cloud.auto_update = b; } }
    if let Some(x) = get("cloud", "health_interval_secs") { if let Some(n) = x.as_u64() { cfg.cloud.health_interval_secs = n; } }
    if let Some(x) = get("ops", "auto_z_report_enabled") { if let Some(b) = x.as_bool() { cfg.ops.auto_z_report_enabled = b; } }
    if let Some(x) = get("ops", "auto_z_report_hour") { if let Some(n) = x.as_u64() { if n <= 23 { cfg.ops.auto_z_report_hour = n as u8; } } }
    if let Some(x) = get("ops", "auto_daily_summary_email") { if let Some(b) = x.as_bool() { cfg.ops.auto_daily_summary_email = b; } }
    if let Some(x) = get("ops", "auto_monthly_z_report_enabled") { if let Some(b) = x.as_bool() { cfg.ops.auto_monthly_z_report_enabled = b; } }
    if let Some(x) = get("vat", "basic_rate") { if let Some(n) = x.as_u64() { if n <= 99 { cfg.vat.basic_rate = n as u8; } } }
    if let Some(x) = get("vat", "reduced_rate") { if let Some(n) = x.as_u64() { if n <= 99 { cfg.vat.reduced_rate = n as u8; } } }
    if let Some(x) = get("ui", "button_label_prefix") { if let Some(s) = x.as_str() { cfg.ui.button_label_prefix = s.into(); } }
    for (dst, key) in [
        (&mut cfg.shop.name, "name"),
        (&mut cfg.shop.address, "address"),
        (&mut cfg.shop.ico, "ico"),
        (&mut cfg.shop.dic, "dic"),
        (&mut cfg.shop.provozovatel, "provozovatel"),
        (&mut cfg.shop.provozovna_cislo, "provozovna_cislo"),
        (&mut cfg.shop.sidlo, "sidlo"),
        (&mut cfg.shop.zapis_rejstrik, "zapis_rejstrik"),
        (&mut cfg.shop.bank_account, "bank_account"),
        (&mut cfg.shop.receipt_footer, "receipt_footer"),
    ] {
        if let Some(x) = get("shop", key) {
            if let Some(s) = x.as_str() { *dst = s.into(); }
        }
    }
    // C-9: EET identity lives in the overrides file too (not only SQLite), so
    // the signer/worker and /admin never read different values.
    for (dst, key) in [
        (&mut cfg.eet.eic, "eic"),
        (&mut cfg.eet.evidencni_jednotka, "evidencni_jednotka"),
        (&mut cfg.eet.pokladni_zarizeni, "pokladni_zarizeni"),
        (&mut cfg.eet.cert_path, "cert_path"),
        (&mut cfg.eet.prev_cert_path, "prev_cert_path"),
        (&mut cfg.eet.prev_eic, "prev_eic"),
    ] {
        if let Some(x) = get("eet", key) {
            if let Some(s) = x.as_str() { *dst = s.into(); }
        }
    }
    if let Some(x) = get("eet", "cert_password") {
        if let Some(s) = x.as_str() {
            if !s.is_empty() { cfg.eet.cert_password = s.into(); }
        }
    }
    if let Some(x) = get("eet", "prev_cert_password") {
        if let Some(s) = x.as_str() {
            if !s.is_empty() { cfg.eet.prev_cert_password = s.into(); }
        }
    }
    // Hardware configuration (printer, cash drawer, customer pole display, laser scanner).
    let apply_opt_u16 = |dst: &mut Option<u16>, key: &str| {
        if let Some(x) = get("hardware", key) {
            if x.is_null() {
                *dst = None;
            } else if let Some(n) = x.as_u64() {
                if n <= u16::MAX as u64 { *dst = Some(n as u16); }
            }
        }
    };
    let apply_opt_str = |dst: &mut Option<String>, key: &str| {
        if let Some(x) = get("hardware", key) {
            if x.is_null() {
                *dst = None;
            } else if let Some(s) = x.as_str() {
                *dst = if s.trim().is_empty() { None } else { Some(s.trim().to_string()) };
            }
        }
    };
    if let Some(x) = get("hardware", "printer_transport") { if let Some(s) = x.as_str() { cfg.hardware.printer_transport = s.into(); } }
    if let Some(x) = get("hardware", "printer_port") { if let Some(s) = x.as_str() { cfg.hardware.printer_port = s.into(); } }
    if let Some(x) = get("hardware", "printer_baud") { if let Some(n) = x.as_u64() { if n <= u32::MAX as u64 { cfg.hardware.printer_baud = n as u32; } } }
    if let Some(x) = get("hardware", "printer_cols") { if let Some(n) = x.as_u64() { if n <= 64 { cfg.hardware.printer_cols = n as usize; } } }
    if let Some(x) = get("hardware", "codepage") { if let Some(s) = x.as_str() { cfg.hardware.codepage = s.into(); } }
    apply_opt_u16(&mut cfg.hardware.printer_usb_vid, "printer_usb_vid");
    apply_opt_u16(&mut cfg.hardware.printer_usb_pid, "printer_usb_pid");
    apply_opt_str(&mut cfg.hardware.printer_usb_serial, "printer_usb_serial");
    apply_opt_str(&mut cfg.hardware.printer_usb_location, "printer_usb_location");

    if let Some(x) = get("hardware", "drawer_mode") { if let Some(s) = x.as_str() { cfg.hardware.drawer_mode = s.into(); } }
    if let Some(x) = get("hardware", "drawer_pin") { if let Some(n) = x.as_u64() { if n <= u8::MAX as u64 { cfg.hardware.drawer_pin = n as u8; } } }
    if let Some(x) = get("hardware", "drawer_port") { if let Some(s) = x.as_str() { cfg.hardware.drawer_port = s.into(); } }
    if let Some(x) = get("hardware", "drawer_baud") { if let Some(n) = x.as_u64() { if n <= u32::MAX as u64 { cfg.hardware.drawer_baud = n as u32; } } }
    apply_opt_u16(&mut cfg.hardware.drawer_usb_vid, "drawer_usb_vid");
    apply_opt_u16(&mut cfg.hardware.drawer_usb_pid, "drawer_usb_pid");
    apply_opt_str(&mut cfg.hardware.drawer_usb_serial, "drawer_usb_serial");
    apply_opt_str(&mut cfg.hardware.drawer_usb_location, "drawer_usb_location");

    if let Some(x) = get("hardware", "pole_transport") { if let Some(s) = x.as_str() { cfg.hardware.pole_transport = s.into(); } }
    if let Some(x) = get("hardware", "pole_port") { if let Some(s) = x.as_str() { cfg.hardware.pole_port = s.into(); } }
    if let Some(x) = get("hardware", "pole_baud") { if let Some(n) = x.as_u64() { if n <= u32::MAX as u64 { cfg.hardware.pole_baud = n as u32; } } }
    if let Some(x) = get("hardware", "pole_protocol") { if let Some(s) = x.as_str() { cfg.hardware.pole_protocol = s.into(); } }
    if let Some(x) = get("hardware", "pole_codepage") { if let Some(s) = x.as_str() { cfg.hardware.pole_codepage = s.into(); } }
    if let Some(x) = get("hardware", "pole_idle_line1") { if let Some(s) = x.as_str() { cfg.hardware.pole_idle_line1 = s.into(); } }
    if let Some(x) = get("hardware", "pole_idle_line2") { if let Some(s) = x.as_str() { cfg.hardware.pole_idle_line2 = s.into(); } }
    apply_opt_u16(&mut cfg.hardware.pole_usb_vid, "pole_usb_vid");
    apply_opt_u16(&mut cfg.hardware.pole_usb_pid, "pole_usb_pid");
    apply_opt_str(&mut cfg.hardware.pole_usb_serial, "pole_usb_serial");
    apply_opt_str(&mut cfg.hardware.pole_usb_location, "pole_usb_location");

    if let Some(x) = get("hardware", "scanner_mode") { if let Some(s) = x.as_str() { cfg.hardware.scanner_mode = s.into(); } }
    if let Some(x) = get("hardware", "scanner_port") { if let Some(s) = x.as_str() { cfg.hardware.scanner_port = s.into(); } }
    if let Some(x) = get("hardware", "scanner_baud") { if let Some(n) = x.as_u64() { if n <= u32::MAX as u64 { cfg.hardware.scanner_baud = n as u32; } } }
    apply_opt_u16(&mut cfg.hardware.scanner_usb_vid, "scanner_usb_vid");
    apply_opt_u16(&mut cfg.hardware.scanner_usb_pid, "scanner_usb_pid");
    apply_opt_str(&mut cfg.hardware.scanner_usb_serial, "scanner_usb_serial");
    apply_opt_str(&mut cfg.hardware.scanner_usb_location, "scanner_usb_location");
}

/// `host:port` the register may listen on. There is no admin login, so the
/// register only accepts local connections: loopback IPs or `localhost`, which is
/// bound as 127.0.0.1 so the listener never depends on name resolution.
pub fn loopback_listen_addr(bind: &str, port: u16) -> Result<String, String> {
    let host = bind.trim();
    let bare = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host);
    if bare.eq_ignore_ascii_case("localhost") {
        return Ok(format!("127.0.0.1:{port}"));
    }
    match bare.parse::<std::net::IpAddr>() {
        Ok(ip) if ip.is_loopback() && ip.is_ipv4() => Ok(format!("{ip}:{port}")),
        Ok(ip) if ip.is_loopback() => Ok(format!("[{ip}]:{port}")),
        _ => Err(format!(
            "server.bind musí být 127.0.0.1, ::1 nebo localhost (jen tento počítač), zadáno {host:?}"
        )),
    }
}

/// Validate EIČ format: "CZ" + 8..=10 ASCII digits.
pub fn validate_eic(eic: &str) -> Result<(), String> {
    let d = match eic.strip_prefix("CZ") {
        Some(d) => d,
        None => return Err("EIČ musí začínat CZ".into()),
    };
    let ok = (8..=10).contains(&d.len()) && d.chars().all(|c| c.is_ascii_digit());
    if !ok {
        return Err("EIČ musí být ve formátu CZ + 8 až 10 číslic".into());
    }
    Ok(())
}

/// Validate EET `id_jednotky` (IdEvidJednotkyType): `[1-9][0-9]{0,8}` (1..=999999999).
pub fn validate_evidencni_jednotka(v: &str) -> Result<(), String> {
    let s = v.trim();
    let ok = (1..=9).contains(&s.len())
        && s.as_bytes().first().is_some_and(|b| (b'1'..=b'9').contains(b))
        && s.bytes().all(|b| b.is_ascii_digit());
    if !ok {
        return Err(
            "Evidenční jednotka musí být celé číslo od 1 do 999999999 bez úvodních nul".into(),
        );
    }
    Ok(())
}

/// Validate EET `id_pokl` (string20): `[0-9a-zA-Z\.,:;/#\-_ ]{1,20}` (not whitespace-only).
pub fn validate_pokladni_zarizeni(v: &str) -> Result<(), String> {
    let s = v.trim();
    let allowed = |c: char| {
        c.is_ascii_alphanumeric()
            || matches!(c, '.' | ',' | ':' | ';' | '/' | '#' | '-' | '_' | ' ')
    };
    if s.is_empty() || s.len() > 20 || !s.chars().all(allowed) {
        return Err(
            "Označení pokladního zařízení musí mít 1 až 20 znaků (písmena bez diakritiky, číslice a .,:;/#-_ )"
                .into(),
        );
    }
    Ok(())
}

/// Validate Czech IČO (8 digits + modulo-11 check digit) and optional DIČ
/// (empty for non-VAT payers, or CZ + 8..10 digits).
pub fn validate_shop_identity(ico: &str, dic: &str) -> Result<(), String> {
    let ico_ok = ico.len() == 8 && ico.chars().all(|c| c.is_ascii_digit());
    if !ico_ok {
        return Err("IČO musí mít přesně 8 číslic".into());
    }
    let digits: Vec<u32> = ico.bytes().map(|b| (b - b'0') as u32).collect();
    let sum: u32 = digits
        .iter()
        .take(7)
        .enumerate()
        .map(|(i, &d)| d * (8 - i as u32))
        .sum();
    let rem = sum % 11;
    let expected = match rem {
        0 => 1,
        1 => 0,
        _ => 11 - rem,
    };
    if digits.get(7).copied() != Some(expected) {
        return Err("IČO má neplatnou kontrolní číslici — zkontrolujte překlep".into());
    }
    let dic = dic.trim();
    if dic.is_empty() {
        return Ok(());
    }
    let d = match dic.strip_prefix("CZ") {
        Some(d) => d,
        None => return Err("DIČ musí začínat CZ".into()),
    };
    let dic_ok = (8..=10).contains(&d.len()) && d.chars().all(|c| c.is_ascii_digit());
    if !dic_ok {
        return Err("DIČ musí být ve formátu CZ + 8 až 10 číslic".into());
    }
    Ok(())
}

/// Validate cloud worker URL: require `https://` (allow `http://` only for loopback tests).
pub fn validate_cloud_url(url: &str) -> Result<(), String> {
    let u = url.trim();
    if u.starts_with("https://") && u.len() > "https://".len() {
        return Ok(());
    }
    if let Some(rest) = u.strip_prefix("http://") {
        let host = rest.split('/').next().unwrap_or("");
        if host.starts_with("127.0.0.1")
            || host.starts_with("localhost")
            || host.starts_with("[::1]")
        {
            return Ok(());
        }
    }
    Err("Adresa cloudu musí začínat https://".into())
}

#[cfg(test)]
mod tests {
    use super::{validate_eic, validate_shop_identity, Config, ConfigError, OpsCfg};
    use std::path::PathBuf;

    fn dev_cfg() -> Config {
        toml::from_str(include_str!("../config.toml")).expect("embedded config.toml must parse")
    }

    fn temp_data_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pos_cfg_test_{}_{}", std::process::id(), tag));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn eet_unit_and_device_validation_matches_official_schema() {
        use super::{validate_evidencni_jednotka, validate_pokladni_zarizeni};
        assert!(validate_evidencni_jednotka("1").is_ok());
        assert!(validate_evidencni_jednotka("181").is_ok());
        assert!(validate_evidencni_jednotka("999999999").is_ok());
        assert!(validate_evidencni_jednotka("").is_err());
        assert!(validate_evidencni_jednotka("0").is_err());
        assert!(validate_evidencni_jednotka("01").is_err());
        assert!(validate_evidencni_jednotka("1000000000").is_err());
        assert!(validate_evidencni_jednotka("<b>1</b>").is_err());

        assert!(validate_pokladni_zarizeni("POS-01").is_ok());
        assert!(validate_pokladni_zarizeni("A1_.:;/#- 9").is_ok());
        assert!(validate_pokladni_zarizeni("12345678901234567890").is_ok());
        assert!(validate_pokladni_zarizeni("").is_err());
        assert!(validate_pokladni_zarizeni("   ").is_err());
        assert!(validate_pokladni_zarizeni("123456789012345678901").is_err());
        assert!(validate_pokladni_zarizeni("<script>alert(1)</script>").is_err());
    }

    #[test]
    fn ops_section_defaults_when_missing() {
        // A config.toml without [ops] must still parse with the defaults.
        let text = r#"
            [server]
            mode = "playground"
            bind = "127.0.0.1"
            port = 8080
            mock_hardware = true
            [paths]
            data_dir = "."
            db_playground = "p.db"
            db_production = "pr.db"
            backup_dir = "backups"
            log_dir = "logs"
            cert_dir = "certs"
            [shop]
            name = "x"
            address = "x"
            ico = "00000019"
            dic = "CZ00000019"
            default_typical_max_czk = 5000
            [eet]
            playground_url = "u"
            production_url = "u"
            eic = "CZ00000019"
            evidencni_jednotka = "181"
            pokladni_zarizeni = "POS-01"
            cert_path = "c"
            cert_password = "p"
            send_timeout_ms = 2000
            [mail]
            enabled = false
            smtp_host = "h"
            smtp_port = 465
            smtp_user = ""
            smtp_password = ""
            accountant_email = ""
            test_recipient_email = ""
        "#;
        let cfg: Config = toml::from_str(text).unwrap();
        assert_eq!(cfg.ops, OpsCfg::default());
        assert_eq!(cfg.ops.maintenance_window_start, "03:00");
        assert_eq!(cfg.ops.maintenance_window_end, "05:00");
        assert_eq!(cfg.ops.check_interval_secs, 60);
    }

    #[test]
    fn ops_section_parses_explicit_values() {
        let text = r#"
            maintenance_window_start = "23:00"
            maintenance_window_end = "02:00"
            check_interval_secs = 120
        "#;
        let parsed: OpsCfg = toml::from_str(text).unwrap();
        assert_eq!(parsed.maintenance_window_start, "23:00");
        assert_eq!(parsed.maintenance_window_end, "02:00");
        assert_eq!(parsed.check_interval_secs, 120);
    }

    #[test]
    fn embedded_config_toml_has_ops_defaults() {
        let cfg: Config = toml::from_str(include_str!("../config.toml")).unwrap();
        assert_eq!(cfg.ops.maintenance_window_start, "03:00");
        assert_eq!(cfg.ops.maintenance_window_end, "05:00");
        assert_eq!(cfg.ops.check_interval_secs, 60);
    }


    #[test]
    fn valid_identity() {
        assert!(validate_shop_identity("12345679", "CZ12345679").is_ok());
        assert!(validate_shop_identity("00000019", "CZ00000019").is_ok());
        assert!(validate_shop_identity("12345679", "").is_ok()); // non-VAT payer without DIČ
        assert!(validate_shop_identity("12345678", "CZ12345678").is_err()); // bad check digit
    }

    #[test]
    fn invalid_identity() {
        assert!(validate_shop_identity("123", "CZ12345678").is_err());
        assert!(validate_shop_identity("12345678", "12345678").is_err()); // missing CZ
        assert!(validate_shop_identity("12345678", "CZ123").is_err());     // too short
        assert!(validate_shop_identity("1234567a", "CZ12345678").is_err()); // not digits
    }

    #[test]
    fn eic_validation() {
        assert!(validate_eic("CZ00000019").is_ok());
        assert!(validate_eic("CZ8551015704").is_ok()); // 10 digits
        assert!(validate_eic("").is_err());
        assert!(validate_eic("00000019").is_err());     // missing CZ
        assert!(validate_eic("CZ123").is_err());        // too short
        assert!(validate_eic("CZ12345678901").is_err()); // too long
        assert!(validate_eic("CZ1234567a").is_err());   // not digits
    }

    #[test]
    fn hardware_section_defaults_when_missing() {
        // A config.toml without [hardware] must still parse with defaults.
        let cfg = dev_cfg();
        assert_eq!(cfg.hardware.pole_port, "COM4");
        assert_eq!(cfg.hardware.pole_baud, 9600);
        assert_eq!(cfg.hardware.printer_port, "COM3");
        assert_eq!(cfg.hardware.printer_baud, 9600);
        assert_eq!(cfg.hardware.codepage, "cp852");
        // base_dir defaults to "." when deserializing from TOML (unit tests).
        assert_eq!(cfg.base_dir, PathBuf::from("."));
    }

    #[test]
    fn resolve_path_anchors_relative_paths_to_base_dir() {
        let mut cfg = dev_cfg();
        cfg.base_dir = PathBuf::from("/opt/pos");
        cfg.paths.data_dir = "data".into();
        assert_eq!(cfg.resolve_path("certs/x.p12"), PathBuf::from("/opt/pos/certs/x.p12"));
        assert_eq!(cfg.resolve_path("/abs/x.p12"), PathBuf::from("/abs/x.p12"));
        // data_dir / db_path / overrides_path all resolve through base_dir
        assert_eq!(cfg.db_path(), PathBuf::from("/opt/pos/data/pos_playground.db"));
        assert_eq!(
            cfg.overrides_path(),
            PathBuf::from("/opt/pos/data/settings_overrides.json")
        );
        assert_eq!(cfg.backup_dir(), PathBuf::from("/opt/pos/data/backups"));
        assert_eq!(cfg.log_dir(), PathBuf::from("/opt/pos/data/logs"));
    }

    #[test]
    fn damaged_settings_fall_back_to_backup_then_block_selling() {
        let dir = std::env::temp_dir().join(format!("pos_cfg_damaged_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fresh = || {
            let mut c: Config = toml::from_str(include_str!("../config.toml")).unwrap();
            c.base_dir = dir.clone();
            c
        };
        let mut cfg = fresh();
        cfg.save_overrides(&serde_json::json!({"server": {"mode": "production"}})).unwrap();
        let main = cfg.overrides_path();
        let bak = super::settings_backup_path(&main);
        assert!(main.exists() && bak.exists());

        // Main file emptied by a power cut -> the backup copy is used.
        std::fs::write(&main, b"").unwrap();
        let mut c = fresh();
        c.apply_overrides_file();
        assert_eq!(c.server.mode, "production");
        assert!(c.settings_problem.is_some());
        assert!(!c.settings_lost);

        // Saving again repairs the main file and loses nothing.
        c.save_overrides(&serde_json::json!({"shop": {"name": "Nova"}})).unwrap();
        let mut c = fresh();
        c.apply_overrides_file();
        assert_eq!((c.server.mode.as_str(), c.shop.name.as_str()), ("production", "Nova"));
        assert!(c.settings_problem.is_none());

        // Both copies zero-filled -> selling is blocked, no silent test mode.
        std::fs::write(&main, [0u8; 64]).unwrap();
        std::fs::write(&bak, [0u8; 64]).unwrap();
        let mut c = fresh();
        c.apply_overrides_file();
        assert!(c.settings_lost);

        // No files at all = a normal first start.
        std::fs::remove_file(&main).unwrap();
        std::fs::remove_file(&bak).unwrap();
        let mut c = fresh();
        c.apply_overrides_file();
        assert!(!c.settings_lost && c.settings_problem.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_overrides_rejects_invalid_and_writes_nothing() {
        let dir = temp_data_dir("invalid");
        let mut cfg = dev_cfg();
        cfg.paths.data_dir = dir.to_string_lossy().to_string();
        let overrides = cfg.overrides_path();
        let err = cfg
            .save_overrides(&serde_json::json!({"shop": {"ico": "123"}}))
            .unwrap_err();
        assert!(
            matches!(err, ConfigError::Validate(_)),
            "expected ConfigError::Validate, got {err:?}"
        );
        assert!(!overrides.exists(), "invalid patch must not create {overrides:?}");
        // RAM config untouched
        assert_eq!(cfg.shop.ico, "00000019");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_overrides_persists_eet_secrets_and_empty_patch_keeps_them() {
        let dir = temp_data_dir("eetsecrets");
        let mut cfg = dev_cfg();
        cfg.paths.data_dir = dir.to_string_lossy().to_string();
        cfg.eet.eic.clear();
        cfg.eet.cert_password.clear();
        cfg.save_overrides(&serde_json::json!(
            {"eet": {"eic": "CZ12345678", "cert_password": "tajne"}}
        ))
        .unwrap();
        // persisted to disk
        let text = std::fs::read_to_string(cfg.overrides_path()).unwrap();
        assert!(text.contains("tajne"), "secret must be persisted: {text}");
        assert!(text.contains("CZ12345678"));
        // survives reload into a fresh config
        let mut fresh = dev_cfg();
        fresh.paths.data_dir = dir.to_string_lossy().to_string();
        fresh.apply_overrides_file();
        assert_eq!(fresh.eet.eic, "CZ12345678");
        assert_eq!(fresh.eet.cert_password, "tajne");
        // a subsequent patch with cert_password = "" must NOT erase it
        cfg.save_overrides(&serde_json::json!({"eet": {"cert_password": ""}}))
            .unwrap();
        let mut fresh2 = dev_cfg();
        fresh2.paths.data_dir = dir.to_string_lossy().to_string();
        fresh2.apply_overrides_file();
        assert_eq!(
            fresh2.eet.cert_password, "tajne",
            "empty-string patch erased the saved secret"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_overrides_mode_persists_to_disk_but_ram_keeps_prev_mode() {
        let dir = temp_data_dir("mode");
        // production validation requires an existing cert file + password
        let cert = dir.join("cert.p12");
        std::fs::write(&cert, b"dummy").unwrap();
        let mut cfg = dev_cfg();
        cfg.paths.data_dir = dir.to_string_lossy().to_string();
        cfg.eet.cert_path = cert.to_string_lossy().to_string();
        cfg.eet.cert_password = "x".into();
        assert_eq!(cfg.server.mode, "playground");
        assert!(cfg.server.mock_hardware);
        cfg.save_overrides(&serde_json::json!(
            {"server": {"mode": "production", "mock_hardware": false}}
        ))
        .unwrap();
        // persisted to disk…
        let text = std::fs::read_to_string(cfg.overrides_path()).unwrap();
        assert!(text.contains("production"), "mode must be persisted: {text}");
        // …but RAM keeps the previous mode/hardware (no split-brain with the
        // open DB / endpoint before restart)
        assert_eq!(cfg.server.mode, "playground");
        assert!(cfg.server.mock_hardware);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn new_vat_rates_wait_for_restart_and_chosen_mode_is_remembered() {
        let dir = temp_data_dir("vat");
        let mut cfg = dev_cfg();
        cfg.paths.data_dir = dir.to_string_lossy().to_string();
        assert_eq!(cfg.saved_mode(), None);
        cfg.save_overrides(&serde_json::json!({"vat": {"basic_rate": 23, "reduced_rate": 12}}))
            .unwrap();
        assert_eq!(cfg.vat.basic_rate, 21, "selling keeps the old rate until restart");
        cfg.save_overrides(&serde_json::json!({"server": {"mode": "playground"}})).unwrap();
        assert_eq!(cfg.saved_mode().as_deref(), Some("playground"));
        let saved = std::fs::read_to_string(cfg.overrides_path()).unwrap();
        assert!(saved.contains("23"), "new rate must be on disk: {saved}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hardware_overrides_persist_usb_ids_drawer_pole_scanner_and_validate() {
        let dir = temp_data_dir("hw");
        let mut cfg = dev_cfg();
        cfg.paths.data_dir = dir.to_string_lossy().to_string();

        // Invalid enum values are rejected before writing anything.
        assert!(cfg
            .save_overrides(&serde_json::json!({"hardware": {"printer_transport": "carrier_pigeon"}}))
            .is_err());
        assert!(cfg
            .save_overrides(&serde_json::json!({"hardware": {"drawer_pin": 9}}))
            .is_err());
        assert!(cfg
            .save_overrides(&serde_json::json!({"hardware": {"pole_protocol": "bogus"}}))
            .is_err());
        assert!(!cfg.overrides_path().exists());

        // Valid full hardware override persists and reloads cleanly.
        cfg.save_overrides(&serde_json::json!({
            "hardware": {
                "printer_transport": "windows_spooler",
                "printer_port": "EPSON TM-T20III Receipt",
                "printer_cols": 42,
                "codepage": "cp852",
                "drawer_mode": "printer_rj11",
                "drawer_pin": 1,
                "pole_transport": "serial",
                "pole_port": "COM4",
                "pole_protocol": "cd5220",
                "pole_codepage": "ascii",
                "pole_usb_vid": 0x067B,
                "pole_usb_pid": 0x2303,
                "pole_usb_serial": "SN-POLE-1",
                "scanner_mode": "keyboard_wedge"
            }
        }))
        .unwrap();

        let mut fresh = dev_cfg();
        fresh.paths.data_dir = dir.to_string_lossy().to_string();
        fresh.apply_overrides_file();
        assert_eq!(fresh.hardware.printer_transport, "windows_spooler");
        assert_eq!(fresh.hardware.printer_port, "EPSON TM-T20III Receipt");
        assert_eq!(fresh.hardware.printer_cols, 42);
        assert_eq!(fresh.hardware.drawer_pin, 1);
        assert_eq!(fresh.hardware.pole_protocol, "cd5220");
        assert_eq!(fresh.hardware.effective_pole_codepage(), "ascii");
        assert_eq!(fresh.hardware.pole_usb_vid, Some(0x067B));
        assert_eq!(fresh.hardware.pole_usb_pid, Some(0x2303));
        assert_eq!(fresh.hardware.pole_usb_serial.as_deref(), Some("SN-POLE-1"));
        assert_eq!(fresh.hardware.scanner_mode, "keyboard_wedge");

        // Setting USB VID to null clears it cleanly.
        cfg.save_overrides(&serde_json::json!({"hardware": {"pole_usb_vid": null}}))
            .unwrap();
        let mut fresh2 = dev_cfg();
        fresh2.paths.data_dir = dir.to_string_lossy().to_string();
        fresh2.apply_overrides_file();
        assert_eq!(fresh2.hardware.pole_usb_vid, None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn production_mode_allows_boot_without_cert_file_for_degraded_recovery() {
        let mut cfg = dev_cfg();
        cfg.server.mode = "production".into();
        cfg.eet.cert_path = "nonexistent/missing.p12".into();
        cfg.eet.cert_password.clear();
        assert!(
            cfg.validate().is_ok(),
            "missing production cert must allow boot into degraded state so /admin stays reachable"
        );
    }

    #[test]
    fn listen_address_must_be_loopback() {
        use super::loopback_listen_addr;
        assert_eq!(loopback_listen_addr("127.0.0.1", 8080).unwrap(), "127.0.0.1:8080");
        assert_eq!(loopback_listen_addr("[::1]", 8080).unwrap(), "[::1]:8080");
        assert_eq!(loopback_listen_addr("::1", 8080).unwrap(), "[::1]:8080");
        assert_eq!(loopback_listen_addr("localhost", 8080).unwrap(), "127.0.0.1:8080");
        assert_eq!(loopback_listen_addr("127.0.0.1", 0).unwrap(), "127.0.0.1:0");
        for bad in ["0.0.0.0", "192.168.1.5", "10.0.0.7", "[::]", "::", "evil.example", "", "127.0.0.1.evil.example"] {
            assert!(loopback_listen_addr(bad, 8080).is_err(), "{bad:?} must be refused");
        }
    }

    #[test]
    fn validate_refuses_non_loopback_bind_from_config() {
        let mut cfg = dev_cfg();
        assert!(cfg.validate().is_ok());
        cfg.server.bind = "192.168.1.5".into();
        let err = cfg.validate().unwrap_err();
        assert!(matches!(err, ConfigError::Validate(ref m) if m.contains("server.bind")), "{err:?}");
        cfg.server.bind = "0.0.0.0".into();
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn owner_alert_recipient_is_independent_of_accountant_email() {
        let mut cfg = dev_cfg();
        cfg.server.mode = "production".into();
        cfg.mail.accountant_email = "ucetni@example.cz".into();
        cfg.mail.smtp_user = "obchod@seznam.cz".into();
        cfg.mail.owner_email.clear();
        // Falls back to shop's own smtp_user mailbox, never accountant_email.
        assert_eq!(cfg.owner_alert_recipient(), Some("obchod@seznam.cz"));
        cfg.mail.owner_email = "majitel@example.cz".into();
        assert_eq!(cfg.owner_alert_recipient(), Some("majitel@example.cz"));
    }

    #[test]
    fn shop_identity_is_distinguished_from_test_eet_eic() {
        let mut cfg = dev_cfg();
        assert!(cfg.has_test_shop_identity());
        assert!(cfg.has_test_identity());
        cfg.shop.ico = "05819644".into();
        cfg.shop.dic = "CZ05819644".into();
        assert!(!cfg.has_test_shop_identity(), "real company ICO/DIC is complete");
        assert!(cfg.has_test_identity(), "test EET EIC still blocks production");
        cfg.eet.eic = "CZ05819644".into();
        assert!(!cfg.has_test_identity());
    }

    #[test]
    fn concurrent_save_overrides_serializes_and_preserves_both_patches() {
        let dir = std::env::temp_dir().join(format!("pos-cfg-lock-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut base = dev_cfg();
        base.paths.data_dir = dir.display().to_string();

        let mut c1 = base.clone();
        let mut c2 = base.clone();
        let t1 = std::thread::spawn(move || {
            c1.save_overrides(&serde_json::json!({"shop": {"name": "Obchod A"}})).unwrap();
        });
        let t2 = std::thread::spawn(move || {
            c2.save_overrides(&serde_json::json!({"mail": {"owner_email": "owner@example.cz"}})).unwrap();
        });
        t1.join().unwrap();
        t2.join().unwrap();

        let mut loaded = base.clone();
        loaded.apply_overrides_file();
        assert_eq!(loaded.shop.name, "Obchod A", "first writer's patch must not be clobbered");
        assert_eq!(loaded.mail.owner_email, "owner@example.cz", "second writer's patch must not be clobbered");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn enabled_pole_display_needs_a_port_only_when_saving() {
        let mut hw = super::HardwareCfg::default();
        hw.pole_transport = "serial".into();
        hw.pole_port = "  ".into();
        assert!(hw.validate().is_ok(), "boot must still accept a saved empty port");
        assert!(hw.validate_pole_port_for_save().is_err());

        hw.pole_transport = "none".into();
        assert!(hw.validate().is_ok());
        assert!(hw.validate_pole_port_for_save().is_ok());
    }

    #[test]
    fn pole_idle_lines_defaults_and_custom_overrides() {
        let dir = std::env::temp_dir().join(format!("pos-pole-idle-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = dev_cfg();
        cfg.paths.data_dir = dir.display().to_string();
        cfg.shop.name = "Večerka U Mostu".into();

        // Both blank -> shop name + "Vítejte!"
        assert_eq!(
            cfg.pole_idle_lines(),
            ("Večerka U Mostu".into(), "Vítejte!".into())
        );

        // Blank shop name too -> "Vítejte!" on line 1
        cfg.shop.name = "   ".into();
        assert_eq!(cfg.pole_idle_lines(), ("Vítejte!".into(), String::new()));
        cfg.shop.name = "Večerka U Mostu".into();

        // Custom line 1 only -> line 2 stays blank
        cfg.save_overrides(&serde_json::json!({
            "hardware": {
                "pole_idle_line1": "Dobrý den",
                "pole_idle_line2": ""
            }
        }))
        .unwrap();
        let mut loaded = dev_cfg();
        loaded.paths.data_dir = dir.display().to_string();
        loaded.apply_overrides_file();
        assert_eq!(loaded.pole_idle_lines(), ("Dobrý den".into(), String::new()));

        // Both custom lines
        cfg.save_overrides(&serde_json::json!({
            "hardware": {
                "pole_idle_line1": "Potraviny Novák",
                "pole_idle_line2": "Hezký den!"
            }
        }))
        .unwrap();
        let mut loaded2 = dev_cfg();
        loaded2.paths.data_dir = dir.display().to_string();
        loaded2.apply_overrides_file();
        assert_eq!(
            loaded2.pole_idle_lines(),
            ("Potraviny Novák".into(), "Hezký den!".into())
        );

        // Control chars are replaced and Czech text is truncated by char count (never mid-UTF-8).
        loaded2.hardware.pole_idle_line1 = "Příliš\nžluťoučký kůň úpěl".into();
        loaded2.hardware.pole_idle_line2 = "Ďábelské\tódy".into();
        assert_eq!(
            loaded2.pole_idle_lines(),
            ("Příliš žluťoučký kůň".into(), "Ďábelské ódy".into())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
