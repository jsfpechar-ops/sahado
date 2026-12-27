//! Windows Print Spooler RAW backend (`winspool.drv` FFI — zero external crates).
//!
//! Lets `pos.exe` enumerate installed USB/network Windows printers and send raw
//! ESC/POS bytes (receipts + RJ11 cash-drawer kicks) straight to `USB001` /
//! Windows thermal printers via `OpenPrinterW` + `WritePrinter` with datatype
//! `"RAW"`. Compiles cleanly on non-Windows hosts as a safe stub.

use super::HardwareError;
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WindowsPrinterInfo {
    pub name: String,
    pub port_name: String,
    pub driver_name: String,
    pub is_default: bool,
    pub is_offline: bool,
    pub likely_pos: bool,
}

/// Heuristic: highlight thermal / receipt printers at the top of the UI dropdown
/// (skipping virtual PDF/OneNote/Fax printers when sorting).
#[allow(dead_code)]
pub fn is_likely_pos_printer(name: &str, port_name: &str, driver_name: &str) -> bool {
    let hay = format!("{name} {port_name} {driver_name}").to_ascii_lowercase();
    let virtual_noise = ["pdf", "xps", "onenote", "fax", "microsoft print"];
    if virtual_noise.iter().any(|k| hay.contains(k)) {
        return false;
    }
    let pos_hints = [
        "epson", "tm-", "bixolon", "srp-", "xprinter", "xp-", "star ", "tsp",
        "posiflex", "virtuos", "birch", "rongta", "citizen", "ct-s", "custom",
        "sewoo", "gprinter", "pos-", "pos ", "receipt", "thermal", "80mm",
        "58mm", "usb00", "pokladn", "uctenk",
    ];
    pos_hints.iter().any(|k| hay.contains(k))
}

#[cfg(windows)]
mod imp {
    use super::{is_likely_pos_printer, HardwareError, WindowsPrinterInfo};
    use std::ffi::{c_void, OsStr, OsString};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    const PRINTER_ENUM_LOCAL: u32 = 0x0000_0002;
    const PRINTER_ENUM_CONNECTIONS: u32 = 0x0000_0004;
    const PRINTER_ATTRIBUTE_WORK_OFFLINE: u32 = 0x0000_0400;

    #[repr(C)]
    struct PrinterInfo2W {
        p_server_name: *mut u16,
        p_printer_name: *mut u16,
        p_share_name: *mut u16,
        p_port_name: *mut u16,
        p_driver_name: *mut u16,
        p_comment: *mut u16,
        p_location: *mut u16,
        p_dev_mode: *mut c_void,
        p_sep_file: *mut u16,
        p_print_processor: *mut u16,
        p_datatype: *mut u16,
        p_parameters: *mut u16,
        p_security_descriptor: *mut c_void,
        attributes: u32,
        priority: u32,
        default_priority: u32,
        start_time: u32,
        until_time: u32,
        status: u32,
        c_jobs: u32,
        average_ppm: u32,
    }

    #[repr(C)]
    struct DocInfo1W {
        p_doc_name: *mut u16,
        p_output_file: *mut u16,
        p_datatype: *mut u16,
    }

    #[link(name = "winspool")]
    extern "system" {
        fn EnumPrintersW(
            flags: u32,
            name: *const u16,
            level: u32,
            p_printer_enum: *mut u8,
            cb_buf: u32,
            pcb_needed: *mut u32,
            pc_returned: *mut u32,
        ) -> i32;
        fn GetDefaultPrinterW(psz_buffer: *mut u16, pcch_buffer: *mut u32) -> i32;
        fn OpenPrinterW(
            p_printer_name: *const u16,
            ph_printer: *mut *mut c_void,
            p_default: *const c_void,
        ) -> i32;
        fn ClosePrinter(h_printer: *mut c_void) -> i32;
        fn StartDocPrinterW(
            h_printer: *mut c_void,
            level: u32,
            p_doc_info: *const DocInfo1W,
        ) -> u32;
        fn EndDocPrinter(h_printer: *mut c_void) -> i32;
        fn StartPagePrinter(h_printer: *mut c_void) -> i32;
        fn EndPagePrinter(h_printer: *mut c_void) -> i32;
        fn WritePrinter(
            h_printer: *mut c_void,
            p_buf: *const c_void,
            cb_buf: u32,
            pc_written: *mut u32,
        ) -> i32;
    }

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    unsafe fn from_wide_ptr(ptr: *const u16) -> String {
        if ptr.is_null() {
            return String::new();
        }
        let mut len = 0usize;
        while *ptr.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(ptr, len);
        OsString::from_wide(slice).to_string_lossy().into_owned()
    }

    fn default_printer_name() -> Option<String> {
        let mut chars: u32 = 0;
        unsafe {
            GetDefaultPrinterW(std::ptr::null_mut(), &mut chars);
        }
        if chars == 0 {
            return None;
        }
        let mut buf = vec![0u16; chars as usize];
        let ok = unsafe { GetDefaultPrinterW(buf.as_mut_ptr(), &mut chars) };
        if ok == 0 {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(OsString::from_wide(&buf[..end]).to_string_lossy().into_owned())
    }

    pub fn list_windows_printers() -> Vec<WindowsPrinterInfo> {
        let flags = PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS;
        let mut needed: u32 = 0;
        let mut returned: u32 = 0;
        unsafe {
            EnumPrintersW(
                flags,
                std::ptr::null(),
                2,
                std::ptr::null_mut(),
                0,
                &mut needed,
                &mut returned,
            );
        }
        if needed == 0 {
            return Vec::new();
        }
        // Allocate usize-aligned backing storage so casting to PrinterInfo2W is aligned.
        let words = (needed as usize + std::mem::size_of::<usize>() - 1) / std::mem::size_of::<usize>();
        let mut buf = vec![0usize; words];
        let ok = unsafe {
            EnumPrintersW(
                flags,
                std::ptr::null(),
                2,
                buf.as_mut_ptr() as *mut u8,
                (buf.len() * std::mem::size_of::<usize>()) as u32,
                &mut needed,
                &mut returned,
            )
        };
        if ok == 0 || returned == 0 {
            return Vec::new();
        }
        let default_name = default_printer_name();
        let entries = unsafe {
            std::slice::from_raw_parts(buf.as_ptr() as *const PrinterInfo2W, returned as usize)
        };
        let mut out: Vec<WindowsPrinterInfo> = entries
            .iter()
            .filter_map(|e| unsafe {
                let name = from_wide_ptr(e.p_printer_name);
                if name.is_empty() {
                    return None;
                }
                let port_name = from_wide_ptr(e.p_port_name);
                let driver_name = from_wide_ptr(e.p_driver_name);
                let is_default = default_name
                    .as_deref()
                    .map(|d| d.eq_ignore_ascii_case(&name))
                    .unwrap_or(false);
                let is_offline = (e.attributes & PRINTER_ATTRIBUTE_WORK_OFFLINE) != 0;
                let likely_pos = is_likely_pos_printer(&name, &port_name, &driver_name);
                Some(WindowsPrinterInfo {
                    name,
                    port_name,
                    driver_name,
                    is_default,
                    is_offline,
                    likely_pos,
                })
            })
            .collect();
        // Sort online POS thermal printers first, never letting an offline/unplugged
        // default printer outrank an online POS printer.
        out.sort_by(|a, b| {
            a.is_offline
                .cmp(&b.is_offline)
                .then(b.likely_pos.cmp(&a.likely_pos))
                .then(b.is_default.cmp(&a.is_default))
                .then(a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
        });
        out
    }

    struct PrinterGuard(*mut c_void);
    impl Drop for PrinterGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    ClosePrinter(self.0);
                }
            }
        }
    }

    pub fn write_raw_to_printer(
        printer_name: &str,
        doc_name: &str,
        data: &[u8],
    ) -> Result<(), HardwareError> {
        if printer_name.trim().is_empty() {
            return Err(HardwareError::Spooler("název tiskárny není nastaven".into()));
        }
        let wide_name = to_wide(printer_name);
        let mut handle: *mut c_void = std::ptr::null_mut();
        let opened = unsafe { OpenPrinterW(wide_name.as_ptr(), &mut handle, std::ptr::null()) };
        if opened == 0 || handle.is_null() {
            return Err(HardwareError::Spooler(format!(
                "nepodařilo se otevřít tiskárnu '{printer_name}': {}",
                std::io::Error::last_os_error()
            )));
        }
        let _guard = PrinterGuard(handle);

        let mut wide_doc = to_wide(doc_name);
        let mut wide_raw = to_wide("RAW");
        let doc = DocInfo1W {
            p_doc_name: wide_doc.as_mut_ptr(),
            p_output_file: std::ptr::null_mut(),
            p_datatype: wide_raw.as_mut_ptr(),
        };
        let job_id = unsafe { StartDocPrinterW(handle, 1, &doc) };
        if job_id == 0 {
            return Err(HardwareError::Spooler(format!(
                "StartDocPrinter selhal pro '{printer_name}': {}",
                std::io::Error::last_os_error()
            )));
        }
        let page_ok = unsafe { StartPagePrinter(handle) };
        if page_ok == 0 {
            unsafe { EndDocPrinter(handle) };
            return Err(HardwareError::Spooler(format!(
                "StartPagePrinter selhal pro '{printer_name}': {}",
                std::io::Error::last_os_error()
            )));
        }

        let mut written_total = 0usize;
        while written_total < data.len() {
            let chunk = &data[written_total..];
            let mut written: u32 = 0;
            let ok = unsafe {
                WritePrinter(
                    handle,
                    chunk.as_ptr() as *const c_void,
                    chunk.len().min(u32::MAX as usize) as u32,
                    &mut written,
                )
            };
            if ok == 0 || written == 0 {
                let err = std::io::Error::last_os_error();
                unsafe {
                    EndPagePrinter(handle);
                    EndDocPrinter(handle);
                }
                return Err(HardwareError::Spooler(format!(
                    "zápis na tiskárnu '{printer_name}' selhal: {err}"
                )));
            }
            written_total += written as usize;
        }

        unsafe {
            EndPagePrinter(handle);
            EndDocPrinter(handle);
        }
        Ok(())
    }
    /// 1-click helper: binds the first detected Windows USB printer port (`USB001`..)
    /// to Windows' built-in `Generic / Text Only` driver so ESC/POS printers work with
    /// zero vendor driver downloads. Idempotent: reuses an existing USB printer if present.
    pub fn setup_generic_usb_printer() -> Result<String, String> {
        // Reuse an already-installed POS USB printer on USB00x if present.
        for p in list_windows_printers() {
            if p.port_name.to_ascii_uppercase().starts_with("USB")
                && is_likely_pos_printer(&p.name, &p.port_name, &p.driver_name)
            {
                return Ok(p.name);
            }
        }
        let ps = r#"
$ErrorActionPreference = 'Stop'
$port = Get-PrinterPort | Where-Object { $_.Name -match '^USB\d+$' } | Sort-Object Name | Select-Object -First 1
if (-not $port) {
    Write-Output 'ERR:NO_USB_PORT'
    exit 0
}
$driver = 'Generic / Text Only'
if (-not (Get-PrinterDriver -Name $driver -ErrorAction SilentlyContinue)) {
    Add-PrinterDriver -Name $driver
}
$name = 'POS Pokladní tiskárna'
$existing = Get-Printer -Name $name -ErrorAction SilentlyContinue
if ($existing) {
    Set-Printer -Name $name -PortName $port.Name -DriverName $driver
} else {
    Add-Printer -Name $name -DriverName $driver -PortName $port.Name
}
Write-Output ("OK:" + $name + "|" + $port.Name)
"#;
        let out = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", ps])
            .output()
            .map_err(|e| format!("Nepodařilo se spustit nastavení tiskárny: {e}"))?;
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if let Some(rest) = stdout.lines().find_map(|l| l.trim().strip_prefix("OK:")) {
            let name = rest.split('|').next().unwrap_or("POS Pokladní tiskárna");
            return Ok(name.to_string());
        }
        if stdout.contains("ERR:NO_USB_PORT") {
            return Err("Žádná USB tiskárna nebyla nalezena — zapojte ji do USB, zapněte a zkuste znovu.".into());
        }
        Err(format!(
            "Nepodařilo se přidat USB tiskárnu (zkuste spustit pokladnu jako správce): {}",
            if !stderr.is_empty() { stderr } else { stdout }
        ))
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{HardwareError, WindowsPrinterInfo};

    pub fn list_windows_printers() -> Vec<WindowsPrinterInfo> {
        Vec::new()
    }

    pub fn write_raw_to_printer(
        printer_name: &str,
        _doc_name: &str,
        _data: &[u8],
    ) -> Result<(), HardwareError> {
        Err(HardwareError::Spooler(format!(
            "Windows tiskový spooler ('{printer_name}') je dostupný pouze na Windows"
        )))
    }

    pub fn setup_generic_usb_printer() -> Result<String, String> {
        Err("Automatické přidání USB tiskárny funguje jen na Windows.".into())
    }
}

pub use imp::{list_windows_printers, setup_generic_usb_printer, write_raw_to_printer};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn likely_pos_printer_identifies_thermal_and_ignores_pdf() {
        assert!(is_likely_pos_printer("EPSON TM-T20III Receipt", "USB001", "EPSON Advanced Printer Driver"));
        assert!(is_likely_pos_printer("XP-80C", "USB002", "XP-80"));
        assert!(is_likely_pos_printer("BIXOLON SRP-350plusIII", "COM3:", "BIXOLON"));
        assert!(is_likely_pos_printer("Tiskárna", "USB001", "Generic / Text Only"));
        assert!(!is_likely_pos_printer("Microsoft Print to PDF", "PORTPROMPT:", "Microsoft Print To PDF"));
        assert!(!is_likely_pos_printer("Fax", "SHRFAX:", "Microsoft Shared Fax Driver"));
        assert!(!is_likely_pos_printer("OneNote (Desktop)", "nul:", "Send to OneNote"));
    }
}
