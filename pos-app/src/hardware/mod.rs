//! Hardware abstraction: mock adapter for Phase A, real shop adapter for Phase B.

pub mod mock;
pub mod windows_shop;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum HardwareError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("serial: {0}")]
    Serial(String),
    #[error("printer: {0}")]
    Printer(String),
}

/// One physical action on the shop hardware. Implementations must NEVER
/// crash or indefinitely block checkout — on failure they log and return Err,
/// and self-heal (re-open port) on the next call.
pub trait HardwareAdapter: Send + Sync {
    fn print_receipt(&self, receipt_text: &str) -> Result<(), HardwareError>;
    fn kick_drawer(&self) -> Result<(), HardwareError>;
    fn pole_display(&self, line1: &str, line2: &str) -> Result<(), HardwareError>;
    /// Human-inspectable preview for GET /api/dev/hardware-preview (mock returns data).
    fn preview(&self) -> serde_json::Value {
        serde_json::json!({"supported": false})
    }
}
