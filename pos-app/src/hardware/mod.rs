//! Hardware abstraction: mock adapter for Phase A, real shop adapter for Phase B,
//! plus OS hardware discovery, Windows Print Spooler RAW backend, and serial
//! barcode scanner hub.

pub mod discovery;
pub mod mock;
pub mod scanner;
pub mod windows_shop;
pub mod winspool;
pub mod worker;

use crate::config::HardwareCfg;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum HardwareError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("serial: {0}")]
    Serial(String),
    #[error("printer: {0}")]
    Printer(String),
    #[error("spooler: {0}")]
    Spooler(String),
    #[error("tcp: {0}")]
    Tcp(String),
}

/// One physical action on the shop hardware. Implementations must NEVER
/// crash or indefinitely block checkout — on failure they log and return Err,
/// and self-heal (re-open port / re-bind USB COM) on the next call.
pub trait HardwareAdapter: Send + Sync {
    fn print_receipt(&self, receipt_text: &str) -> Result<(), HardwareError>;
    /// Print a receipt and return the OS print spooler job ID when available.
    fn print_receipt_with_job_id(&self, receipt_text: &str) -> Result<Option<u32>, HardwareError> {
        self.print_receipt(receipt_text).map(|()| None)
    }
    /// Slip with a bank payment code, printed BEFORE payment. Not a receipt.
    fn print_payment_slip(&self, text: &str, qr_text: &str) -> Result<(), HardwareError>;
    fn kick_drawer(&self) -> Result<(), HardwareError>;
    fn pole_display(&self, line1: &str, line2: &str) -> Result<(), HardwareError>;
    /// Hot-reload hardware configuration without restarting pos.exe.
    fn reload_config(&self, _cfg: &HardwareCfg) {}
    /// Why the customer display cannot be opened, if it cannot.
    fn pole_busy(&self) -> Option<String> {
        None
    }
    /// Human-inspectable preview for GET /api/dev/hardware-preview (mock returns data).
    fn preview(&self) -> serde_json::Value {
        serde_json::json!({"supported": false})
    }
}
