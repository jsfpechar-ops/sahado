//! Real shop hardware adapter (Phase B wiring):
//!  - pole display + ESC/POS printer over a serial (USB-RS232) port,
//!  - RJ11 cash-drawer kick via ESC p pulse on cash sales.
//!
//! Compiles on all platforms (serialport is cross-platform); only selected
//! when mock_hardware = false. Self-healing: if the USB-Serial dongle is
//! unplugged, the next call re-opens the port; checkout never blocks on it.

use super::{HardwareAdapter, HardwareError};
use std::io::Write;
use std::sync::Mutex;
use std::time::Duration;

pub struct WindowsShopHardware {
    pub pole_port: String,     // e.g. "COM4"
    pub pole_baud: u32,        // e.g. 9600
    pub printer_port: String,  // e.g. "COM3" (or "USB001")
    pub printer_baud: u32,
    pub drawer_on_cash_only: bool,
    pole: Mutex<Option<Box<dyn serialport::SerialPort>>>,
    printer: Mutex<Option<Box<dyn serialport::SerialPort>>>,
}

// ESC/POS helpers (Czech text encoded by caller in CP852/Windows-1250).
const ESC: u8 = 0x1B;
const GS: u8 = 0x1D;
/// Drawer kick: ESC p m t1 t2  (pulse on pin 2)
fn drawer_kick_bytes() -> Vec<u8> {
    vec![ESC, b'p', 0x00, 0x32, 0x78]
}
/// Initialize + cut paper: GS V 66 0
fn cut_bytes() -> Vec<u8> {
    vec![GS, b'V', 66, 0]
}

impl WindowsShopHardware {
    pub fn new(pole_port: &str, pole_baud: u32, printer_port: &str, printer_baud: u32) -> Self {
        WindowsShopHardware {
            pole_port: pole_port.to_string(),
            pole_baud,
            printer_port: printer_port.to_string(),
            printer_baud,
            drawer_on_cash_only: true,
            pole: Mutex::new(None),
            printer: Mutex::new(None),
        }
    }

    fn open(port: &str, baud: u32) -> Result<Box<dyn serialport::SerialPort>, HardwareError> {
        serialport::new(port, baud)
            .timeout(Duration::from_millis(500))
            .open()
            .map_err(|e| HardwareError::Serial(format!("{port}: {e}")))
    }

    /// Write bytes; on failure drop the handle so the NEXT call re-opens (self-healing).
    fn write_selfhealing(
        slot: &Mutex<Option<Box<dyn serialport::SerialPort>>>,
        port: &str,
        baud: u32,
        bytes: &[u8],
    ) -> Result<(), HardwareError> {
        let mut guard = slot.lock().unwrap();
        if guard.is_none() {
            *guard = Some(Self::open(port, baud)?);
        }
        let res = guard.as_mut().unwrap().write_all(bytes);
        if let Err(e) = res {
            tracing::warn!("hardware write failed on {port}, reopening next time: {e}");
            *guard = None; // self-heal on next update
            return Err(HardwareError::Serial(format!("{port}: {e}")));
        }
        let _ = guard.as_mut().unwrap().flush();
        Ok(())
    }
}

impl HardwareAdapter for WindowsShopHardware {
    fn print_receipt(&self, receipt_text: &str) -> Result<(), HardwareError> {
        // Phase B: encode in CP852/Windows-1250 before sending.
        let mut bytes = receipt_text.as_bytes().to_vec();
        bytes.extend_from_slice(&drawer_kick_bytes());
        bytes.extend_from_slice(&cut_bytes());
        Self::write_selfhealing(&self.printer, &self.printer_port, self.printer_baud, &bytes)
    }

    fn kick_drawer(&self) -> Result<(), HardwareError> {
        Self::write_selfhealing(&self.printer, &self.printer_port, self.printer_baud, &drawer_kick_bytes())
    }

    fn pole_display(&self, line1: &str, line2: &str) -> Result<(), HardwareError> {
        // Typical pole display protocol: ESC 0x0C (clear) + line1 + CR + line2
        let mut bytes = vec![ESC, 0x40, ESC, 0x0C];
        bytes.extend_from_slice(line1.as_bytes());
        bytes.extend_from_slice(&[0x0D]);
        bytes.extend_from_slice(line2.as_bytes());
        Self::write_selfhealing(&self.pole, &self.pole_port, self.pole_baud, &bytes)
    }
}
