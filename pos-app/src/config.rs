use serde::Deserialize;
use std::path::PathBuf;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("cannot read config: {0}")]
    Io(#[from] std::io::Error),
    #[error("cannot parse config.toml: {0}")]
    Parse(#[from] toml::de::Error),
}

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    pub server: ServerCfg,
    pub paths: PathsCfg,
    pub shop: ShopCfg,
    pub eet: EetCfg,
    pub mail: MailCfg,
    #[serde(default)]
    pub cloud: CloudCfg,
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
    pub auto_update: bool,
    /// GitHub repo hosting releases, e.g. "josefp/pos-releases".
    pub github_repo: String,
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
            github_repo: String::new(),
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
}

impl Config {
    /// Load config.toml from the binary's directory (fallback: CWD).
    pub fn load() -> Result<Config, ConfigError> {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|p| p.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."));
        for candidate in [exe_dir.join("config.toml"), PathBuf::from("config.toml")] {
            if candidate.exists() {
                let text = std::fs::read_to_string(&candidate)?;
                return Ok(toml::from_str(&text)?);
            }
        }
        Ok(toml::from_str(include_str!("../config.toml"))?)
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
        (&mut cfg.cloud.github_repo, "github_repo"),
    ] {
        if let Some(x) = get("mail", key).or_else(|| get("cloud", key)) {
            if let Some(s) = x.as_str() { *dst = s.into(); }
        }
    }
    if let Some(x) = get("mail", "enabled") { if let Some(b) = x.as_bool() { cfg.mail.enabled = b; } }
    if let Some(x) = get("cloud", "enabled") { if let Some(b) = x.as_bool() { cfg.cloud.enabled = b; } }
    if let Some(x) = get("cloud", "push_sales") { if let Some(b) = x.as_bool() { cfg.cloud.push_sales = b; } }
    if let Some(x) = get("cloud", "auto_update") { if let Some(b) = x.as_bool() { cfg.cloud.auto_update = b; } }
    if let Some(x) = get("cloud", "health_interval_secs") { if let Some(n) = x.as_u64() { cfg.cloud.health_interval_secs = n; } }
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
    use super::validate_shop_identity;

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
