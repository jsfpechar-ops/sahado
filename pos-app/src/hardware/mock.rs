//! Mock hardware: appends every physical event to logs/hardware_mock.log
//! and keeps the last receipt / pole-display state for the browser preview API.

use super::{HardwareAdapter, HardwareError};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

#[derive(Default)]
pub struct MockState {
    pub last_receipt: String,
    pub pole_line1: String,
    pub pole_line2: String,
    pub drawer_kicks: u64,
}

pub struct MockHardware {
    log_path: PathBuf,
    pub state: Mutex<MockState>,
}

impl MockHardware {
    pub fn new(log_dir: &std::path::Path) -> Result<Self, HardwareError> {
        std::fs::create_dir_all(log_dir)?;
        Ok(MockHardware {
            log_path: log_dir.join("hardware_mock.log"),
            state: Mutex::new(MockState::default()),
        })
    }

    fn append(&self, line: &str) -> Result<(), HardwareError> {
        // L-4: rotate the mock log before it grows without bound.
        if std::fs::metadata(&self.log_path).map(|m| m.len()).unwrap_or(0) > 2 * 1024 * 1024 {
            let bak = self.log_path.with_extension("1.log");
            let _ = std::fs::rename(&self.log_path, &bak);
        }
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log_path)?;
        let ts = time::OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_default();
        writeln!(f, "[{ts}] {line}")?;
        Ok(())
    }

    fn tail(&self, max_lines: usize) -> String {
        std::fs::read_to_string(&self.log_path)
            .unwrap_or_default()
            .lines()
            .rev()
            .take(max_lines)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join("\n")
    }
}

impl HardwareAdapter for MockHardware {
    fn print_receipt(&self, receipt_text: &str) -> Result<(), HardwareError> {
        {
            let mut st = self
                .state
                .lock()
                .map_err(|_| HardwareError::Printer("interní chyba zámku mock tiskárny".into()))?;
            st.last_receipt = receipt_text.to_string();
        }
        let mut buf = String::from("[PRINT_RECEIPT]\n");
        buf.push_str(receipt_text);
        buf.push_str("[/PRINT_RECEIPT]\n");
        self.append(&buf)
    }

    fn print_payment_slip(&self, text: &str, qr_text: &str) -> Result<(), HardwareError> {
        self.append(&format!("[PAYMENT_SLIP]\n{text}[QR: {qr_text}]\n[/PAYMENT_SLIP]\n"))
    }

    fn kick_drawer(&self) -> Result<(), HardwareError> {
        {
            let mut st = self
                .state
                .lock()
                .map_err(|_| HardwareError::Printer("interní chyba zámku mock zásuvky".into()))?;
            st.drawer_kicks += 1;
        }
        self.append("[CASH_DRAWER_KICK]")
    }

    fn pole_display(&self, line1: &str, line2: &str) -> Result<(), HardwareError> {
        {
            let mut st = self
                .state
                .lock()
                .map_err(|_| HardwareError::Printer("interní chyba zámku mock displeje".into()))?;
            st.pole_line1 = line1.to_string();
            st.pole_line2 = line2.to_string();
        }
        self.append(&format!("[POLE_DISPLAY: {line1} | {line2}]"))
    }

    fn preview(&self) -> serde_json::Value {
        let Ok(st) = self.state.lock() else {
            return serde_json::json!({"adapter": "mock", "error": "lock poisoned"});
        };
        serde_json::json!({
            "adapter": "mock",
            "last_receipt": st.last_receipt,
            "pole_display": [st.pole_line1, st.pole_line2],
            "drawer_kicks": st.drawer_kicks,
            "log_tail": self.tail(50),
        })
    }
}
