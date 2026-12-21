//! Real shop hardware adapter (Phase B wiring):
//!  - pole display + ESC/POS printer over a serial (USB-RS232) port,
//!  - RJ11 cash-drawer kick via ESC p pulse — ONLY from kick_drawer()
//!    (cash sales), never from print_receipt (C-11a).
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
    /// "cp852" | "win1250" — target printer/display codepage.
    pub codepage: String,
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

/// Cut paper: GS V 66 0
fn cut_bytes() -> Vec<u8> {
    vec![GS, b'V', 66, 0]
}

/// Map one char to its single-byte CP852 (win1250 == false) or Windows-1250
/// (win1250 == true) encoding. ASCII 0x09 / 0x0A / 0x0D / 0x20..=0x7E stay
/// verbatim; '—'/'–' print as '-'; any unmapped char becomes '?'.
fn encode_char(c: char, win1250: bool) -> u8 {
    match c {
        '\t' | '\n' | '\r' => return c as u8,
        ' '..='~' => return c as u8,
        _ => {}
    }
    match (c, win1250) {
        // CP852
        ('Á', false) => 0xB5, ('á', false) => 0xA0, ('Č', false) => 0xAC, ('č', false) => 0x9F,
        ('Ď', false) => 0xD2, ('ď', false) => 0xD4, ('É', false) => 0x90, ('é', false) => 0x82,
        ('Ě', false) => 0xB7, ('ě', false) => 0xD8, ('Í', false) => 0xD6, ('í', false) => 0xA1,
        ('Ň', false) => 0xD5, ('ň', false) => 0xE5, ('Ó', false) => 0xE0, ('ó', false) => 0xA2,
        ('Ř', false) => 0xFC, ('ř', false) => 0xFD, ('Š', false) => 0xE6, ('š', false) => 0xE7,
        ('Ť', false) => 0x9B, ('ť', false) => 0x9C, ('Ú', false) => 0xE9, ('ú', false) => 0xA3,
        ('Ů', false) => 0xDE, ('ů', false) => 0x85, ('Ý', false) => 0xED, ('ý', false) => 0xEC,
        ('Ž', false) => 0xA6, ('ž', false) => 0xA7, ('Ä', false) => 0x8E, ('ä', false) => 0x84,
        ('Ö', false) => 0x99, ('ö', false) => 0x94, ('Ü', false) => 0x9A, ('ü', false) => 0x81,
        ('Ĺ', false) => 0x91, ('ĺ', false) => 0x92, ('Ľ', false) => 0x95, ('ľ', false) => 0x96,
        ('Ô', false) => 0xE2, ('ô', false) => 0x93,
        // Windows-1250
        ('Á', true) => 0xC1, ('á', true) => 0xE1, ('Č', true) => 0xC8, ('č', true) => 0xE8,
        ('Ď', true) => 0xCF, ('ď', true) => 0xEF, ('É', true) => 0xC9, ('é', true) => 0xE9,
        ('Ě', true) => 0xCC, ('ě', true) => 0xEC, ('Í', true) => 0xCD, ('í', true) => 0xED,
        ('Ň', true) => 0xD2, ('ň', true) => 0xF2, ('Ó', true) => 0xD3, ('ó', true) => 0xF3,
        ('Ř', true) => 0xD8, ('ř', true) => 0xF8, ('Š', true) => 0x8A, ('š', true) => 0x9A,
        ('Ť', true) => 0x8D, ('ť', true) => 0x9D, ('Ú', true) => 0xDA, ('ú', true) => 0xFA,
        ('Ů', true) => 0xD9, ('ů', true) => 0xF9, ('Ý', true) => 0xDD, ('ý', true) => 0xFD,
        ('Ž', true) => 0x8E, ('ž', true) => 0x9E, ('Ä', true) => 0xC4, ('ä', true) => 0xE4,
        ('Ö', true) => 0xD6, ('ö', true) => 0xF6, ('Ü', true) => 0xDC, ('ü', true) => 0xFC,
        ('Ĺ', true) => 0xC5, ('ĺ', true) => 0xE5, ('Ľ', true) => 0xBC, ('ľ', true) => 0xBE,
        ('Ô', true) => 0xD4, ('ô', true) => 0xF4,
        ('—', _) | ('–', _) => b'-',
        _ => b'?',
    }
}

/// Encode text into the printer/display single-byte codepage (C-11b).
/// Every char maps to exactly ONE byte, so byte length == char count.
pub fn encode_czech(text: &str, win1250: bool) -> Vec<u8> {
    text.chars().map(|c| encode_char(c, win1250)).collect()
}

/// Full ESC/POS print job: ESC @ init + codepage select + encoded text +
/// paper feed + cut. NEVER kicks the drawer here (C-11a) — that is
/// kick_drawer()'s job only (cash sales).
pub fn build_receipt_bytes(receipt_text: &str, codepage: &str) -> Vec<u8> {
    let is_win1250 = codepage.eq_ignore_ascii_case("win1250");
    let mut bytes = vec![ESC, 0x40, ESC, b't', if is_win1250 { 16 } else { 18 }];
    bytes.extend_from_slice(&encode_czech(receipt_text, is_win1250));
    bytes.extend_from_slice(b"\n\n\n\n");
    bytes.extend_from_slice(&cut_bytes());
    bytes
}

impl WindowsShopHardware {
    pub fn new(cfg: &crate::config::HardwareCfg) -> Self {
        WindowsShopHardware {
            pole_port: cfg.pole_port.clone(),
            pole_baud: cfg.pole_baud,
            printer_port: cfg.printer_port.clone(),
            printer_baud: cfg.printer_baud,
            codepage: cfg.codepage.clone(),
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
        let bytes = build_receipt_bytes(receipt_text, &self.codepage);
        Self::write_selfhealing(&self.printer, &self.printer_port, self.printer_baud, &bytes)
    }

    fn kick_drawer(&self) -> Result<(), HardwareError> {
        Self::write_selfhealing(&self.printer, &self.printer_port, self.printer_baud, &drawer_kick_bytes())
    }

    fn pole_display(&self, line1: &str, line2: &str) -> Result<(), HardwareError> {
        let is_win1250 = self.codepage.eq_ignore_ascii_case("win1250");
        // Typical pole display protocol: ESC @ (init) + ESC 0x0C (clear) + line1 + CR + line2.
        // 2x20 displays: truncate by CHARS (never byte-slice UTF-8) and encode
        // to the configured codepage so Czech text never wraps or garbles.
        let l1: String = line1.chars().take(20).collect();
        let l2: String = line2.chars().take(20).collect();
        let mut bytes = vec![ESC, 0x40, ESC, 0x0C];
        bytes.extend_from_slice(&encode_czech(&l1, is_win1250));
        bytes.extend_from_slice(&[0x0D]);
        bytes.extend_from_slice(&encode_czech(&l2, is_win1250));
        Self::write_selfhealing(&self.pole, &self.pole_port, self.pole_baud, &bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_czech_one_byte_per_char() {
        let text = "Účtenka č. 1 — Děkujeme! Kč";
        let encoded = encode_czech(text, false);
        assert_eq!(encoded.len(), text.chars().count());
        // exact CP852 / Win1250 byte spot-checks
        assert_eq!(encode_czech("ÚúČč", false), vec![0xE9, 0xA3, 0xAC, 0x9F]);
        assert_eq!(encode_czech("ÚúČč", true), vec![0xDA, 0xFA, 0xC8, 0xE8]);
        assert_eq!(encode_czech("ĚěŠš", false), vec![0xB7, 0xD8, 0xE6, 0xE7]);
        assert_eq!(encode_czech("ĚěŠš", true), vec![0xCC, 0xEC, 0x8A, 0x9A]);
        // dashes -> '-', unmapped non-ASCII -> '?', ASCII verbatim
        assert_eq!(encode_czech("a—b–c€", false), b"a-b-c?".to_vec());
        assert_eq!(encode_czech("Abc 123\n", false), b"Abc 123\n".to_vec());
    }

    #[test]
    fn receipt_bytes_init_codepage_feed_cut_and_no_drawer_kick() {
        let bytes = build_receipt_bytes("Test Kč", "cp852");
        assert_eq!(&bytes[..5], &[0x1B, 0x40, 0x1B, b't', 18]);
        assert!(bytes.ends_with(&cut_bytes()), "must end with the cut command");
        let kick = drawer_kick_bytes();
        assert!(
            !bytes.windows(kick.len()).any(|w| w == kick.as_slice()),
            "print job must NEVER contain the drawer kick (C-11a)"
        );
        // win1250 selects codepage 16
        let bytes_w = build_receipt_bytes("Test Kč", "win1250");
        assert_eq!(&bytes_w[..5], &[0x1B, 0x40, 0x1B, b't', 16]);
        // 'č' encodes differently per codepage
        assert!(bytes.contains(&0x9F)); // č in CP852
        assert!(bytes_w.contains(&0xE8)); // č in Win1250
    }
}
