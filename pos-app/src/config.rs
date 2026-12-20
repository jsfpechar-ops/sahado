use serde::Deserialize;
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
}

fn default_window_start() -> String { "03:00".into() }
fn default_window_end() -> String { "05:00".into() }
fn default_check_interval_secs() -> u64 { 60 }

impl Default for OpsCfg {
    fn default() -> Self {
        OpsCfg {
            maintenance_window_start: default_window_start(),
            maintenance_window_end: default_window_end(),
            check_interval_secs: default_check_interval_secs(),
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
    /// Passphrase for client-side AES-256-GCM backup encryption.
    /// The Worker/R2 never sees this — backups are zero-knowledge.
    pub backup_passphrase: String,
    /// Push daily aggregated sales summary (totals only, no items) for
    /// remote visibility.
    pub push_sales: bool,
    pub health_interval_secs: u64,
    /// Check GitHub Releases for a newer pos.exe and offer/apply it.
    /// The repo itself is hardcoded (crate::updater::GITHUB_REPO) and is
    /// deliberately NOT a config field — see updater.rs for why.
    pub auto_update: bool,
}

impl Default for CloudCfg {
    fn default() -> Self {
        CloudCfg {
            enabled: false,
            worker_url: String::new(),
            device_id: "pos-01".into(),
            device_key: String::new(),
            backup_passphrase: String::new(),
            push_sales: true,
            health_interval_secs: 300,
            auto_update: false,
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

#[derive(Debug, Clone, Deserialize)]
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
                cfg = Some(toml::from_str(&text)?);
                break;
            }
        }
        let mut cfg = cfg.unwrap_or_else(|| toml::from_str(include_str!("../config.toml")).expect("embedded config.toml must parse"));
        cfg.apply_env_overrides();
        Ok(cfg)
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
        if let Some(v) = env("POS_CLOUD_BACKUP_PASSPHRASE") { self.cloud.backup_passphrase = v; }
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
        if !self.is_playground() && self.server.mode != "production" {
            return Err(v(format!("server.mode must be \"playground\" or \"production\", got {:?}", self.server.mode)));
        }
        VatRates::from_cfg(&self.vat).map_err(v)?;
        validate_shop_identity(&self.shop.ico, &self.shop.dic).map_err(v)?;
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
            if self.eet.cert_path.is_empty() || self.eet.cert_password.is_empty() {
                return Err(v(
                    "eet.cert_path / eet.cert_password must be set in production mode (or via POS_EET_CERT_PATH / POS_EET_CERT_PASSWORD)".into(),
                ));
            }
            if !std::path::Path::new(&self.eet.cert_path).exists() {
                return Err(v(format!(
                    "EET certificate not found at {:?} — upload via /admin or fix eet.cert_path",
                    self.eet.cert_path
                )));
            }
        }
        Ok(())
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
        PathBuf::from(&self.paths.data_dir).join(name)
    }

    pub fn eet_endpoint(&self) -> &str {
        if self.is_playground() {
            &self.eet.playground_url
        } else {
            &self.eet.production_url
        }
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

    /// Load config.toml AND apply runtime overrides saved via /admin
    /// (settings_overrides.json next to the data dir — users never edit TOML).
    pub fn load_with_overrides() -> Result<Config, ConfigError> {
        let mut cfg = Self::load()?;
        cfg.apply_overrides_file();
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn overrides_path(&self) -> PathBuf {
        PathBuf::from(&self.paths.data_dir).join("settings_overrides.json")
    }

    pub fn apply_overrides_file(&mut self) {
        if let Ok(text) = std::fs::read_to_string(self.overrides_path()) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
                apply_override_json(self, &v);
            }
        }
    }

    /// Merge a JSON patch into this config and persist it to the overrides file.
    pub fn save_overrides(&mut self, patch: &serde_json::Value) -> Result<(), ConfigError> {
        let p = self.overrides_path();
        let mut cur: serde_json::Value = std::fs::read_to_string(&p)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_else(|| serde_json::json!({}));
        merge_json(&mut cur, patch);
        std::fs::write(&p, serde_json::to_string_pretty(&cur).unwrap())?;
        apply_override_json(self, &cur);
        Ok(())
    }

    pub fn backup_dir(&self) -> PathBuf {
        PathBuf::from(&self.paths.data_dir).join(&self.paths.backup_dir)
    }

    pub fn log_dir(&self) -> PathBuf {
        PathBuf::from(&self.paths.data_dir).join(&self.paths.log_dir)
    }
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

/// Apply flat dotted keys like "mail.smtp_password" from the overrides JSON
/// {"mail": {"smtp_password": ...}, ...} onto the config struct.
fn apply_override_json(cfg: &mut Config, v: &serde_json::Value) {
    let get = |sect: &str, key: &str| v.get(sect).and_then(|s| s.get(key)).cloned();
    if let Some(x) = get("server", "mode") { if let Some(s) = x.as_str() { cfg.server.mode = s.into(); } }
    if let Some(x) = get("server", "mock_hardware") { if let Some(b) = x.as_bool() { cfg.server.mock_hardware = b; } }
    if let Some(x) = get("server", "printer_enabled") { if let Some(b) = x.as_bool() { cfg.server.printer_enabled = b; } }
    for (dst, key) in [
        (&mut cfg.mail.smtp_user, "smtp_user"),
        (&mut cfg.mail.smtp_password, "smtp_password"),
        (&mut cfg.mail.accountant_email, "accountant_email"),
        (&mut cfg.mail.test_recipient_email, "test_recipient_email"),
        (&mut cfg.cloud.worker_url, "worker_url"),
        (&mut cfg.cloud.device_id, "device_id"),
        (&mut cfg.cloud.device_key, "device_key"),
        (&mut cfg.cloud.backup_passphrase, "backup_passphrase"),
    ] {
        if let Some(x) = get("mail", key).or_else(|| get("cloud", key)) {
            if let Some(s) = x.as_str() { *dst = s.into(); }
        }
    }
    if let Some(x) = get("mail", "enabled") { if let Some(b) = x.as_bool() { cfg.mail.enabled = b; } }
    if let Some(x) = get("mail", "report_period") { if let Some(s) = x.as_str() { cfg.mail.report_period = s.into(); } }
    if let Some(x) = get("cloud", "enabled") { if let Some(b) = x.as_bool() { cfg.cloud.enabled = b; } }
    if let Some(x) = get("cloud", "push_sales") { if let Some(b) = x.as_bool() { cfg.cloud.push_sales = b; } }
    if let Some(x) = get("cloud", "auto_update") { if let Some(b) = x.as_bool() { cfg.cloud.auto_update = b; } }
    if let Some(x) = get("cloud", "health_interval_secs") { if let Some(n) = x.as_u64() { cfg.cloud.health_interval_secs = n; } }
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
    ] {
        if let Some(x) = get("shop", key) {
            if let Some(s) = x.as_str() { *dst = s.into(); }
        }
    }
}

/// Validate IČO (8 digits) and DIČ (CZ + 8..10 digits) formats.
pub fn validate_shop_identity(ico: &str, dic: &str) -> Result<(), String> {
    let ico_ok = ico.len() == 8 && ico.chars().all(|c| c.is_ascii_digit());
    if !ico_ok {
        return Err("IČO musí mít přesně 8 číslic".into());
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

#[cfg(test)]
mod tests {
    use super::{validate_shop_identity, Config, OpsCfg};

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
        assert!(validate_shop_identity("12345678", "CZ12345678").is_ok());
        assert!(validate_shop_identity("00000019", "CZ00000019").is_ok());
    }

    #[test]
    fn invalid_identity() {
        assert!(validate_shop_identity("123", "CZ12345678").is_err());
        assert!(validate_shop_identity("12345678", "12345678").is_err()); // missing CZ
        assert!(validate_shop_identity("12345678", "CZ123").is_err());     // too short
        assert!(validate_shop_identity("1234567a", "CZ12345678").is_err()); // not digits
    }
}
