//! Hardware auto-discovery, Czech retail POS presets, and USB identity rebinding.
//!
//! When a shopkeeper plugs in a USB receipt printer, pole display, cash drawer
//! dongle, or laser scanner, `scan_hardware()` enumerates everything Windows
//! sees (installed USB/LAN printers + serial/VCP ports with USB VID/PID), tags
//! known POS vendors, and lets `resolve_serial_port()` automatically survive
//! Windows COM-port renumbering if a USB cable is moved to another slot.

use super::winspool::{list_windows_printers, WindowsPrinterInfo};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PrinterPreset {
    pub id: &'static str,
    pub label: &'static str,
    pub transport_hint: &'static str,
    pub cols: usize,
    pub codepage: &'static str,
    pub drawer_pin: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PolePreset {
    pub id: &'static str,
    pub label: &'static str,
    pub protocol: &'static str,
    pub baud: u32,
    pub codepage: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DetectedSerialPort {
    pub port_name: String,
    pub is_usb: bool,
    pub usb_vid: Option<u16>,
    pub usb_pid: Option<u16>,
    pub serial_number: Option<String>,
    pub manufacturer: Option<String>,
    pub product: Option<String>,
    pub chip_hint: String,
    /// "printer" | "pole" | "scanner" | "drawer" | "unknown"
    pub suggested_role: String,
    pub suggested_preset_id: Option<String>,
    pub display_label: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct HardwarePresets {
    pub printers: Vec<PrinterPreset>,
    pub poles: Vec<PolePreset>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HardwareScanResult {
    pub platform: &'static str,
    pub windows_printers: Vec<WindowsPrinterInfo>,
    pub serial_ports: Vec<DetectedSerialPort>,
    pub presets: HardwarePresets,
}

pub fn printer_presets() -> Vec<PrinterPreset> {
    vec![
        PrinterPreset {
            id: "epson_tm_80",
            label: "Epson TM-T20 / TM-T88 (80 mm)",
            transport_hint: "windows_spooler",
            cols: 42,
            codepage: "cp852",
            drawer_pin: 0,
        },
        PrinterPreset {
            id: "xprinter_80",
            label: "Xprinter XP-80 / XP-Q200 / Virtuos (80 mm)",
            transport_hint: "windows_spooler",
            cols: 42,
            codepage: "cp852",
            drawer_pin: 0,
        },
        PrinterPreset {
            id: "xprinter_58",
            label: "Xprinter XP-58 / 58 mm termotiskárna",
            transport_hint: "windows_spooler",
            cols: 32,
            codepage: "cp852",
            drawer_pin: 0,
        },
        PrinterPreset {
            id: "bixolon_srp_80",
            label: "Bixolon SRP-330 / SRP-350 (80 mm)",
            transport_hint: "windows_spooler",
            cols: 42,
            codepage: "cp852",
            drawer_pin: 0,
        },
        PrinterPreset {
            id: "star_tsp_80",
            label: "Star TSP100 / TSP143 (80 mm)",
            transport_hint: "windows_spooler",
            cols: 42,
            codepage: "cp852",
            drawer_pin: 0,
        },
        PrinterPreset {
            id: "posiflex_pp_80",
            label: "Posiflex PP-6900 / AURA (80 mm)",
            transport_hint: "windows_spooler",
            cols: 42,
            codepage: "cp852",
            drawer_pin: 0,
        },
    ]
}

pub fn pole_presets() -> Vec<PolePreset> {
    vec![
        PolePreset {
            id: "virtuos_vfd",
            label: "Virtuos / Birch / FV-2030 (Epson režim)",
            protocol: "epson",
            baud: 9600,
            codepage: "cp852",
        },
        PolePreset {
            id: "epson_dmd",
            label: "Epson DM-D110 / DM-D210 (ESC/POS)",
            protocol: "epson",
            baud: 9600,
            codepage: "cp852",
        },
        PolePreset {
            id: "posiflex_pd",
            label: "Posiflex PD-2800 / PD-3000 (ESC/POS)",
            protocol: "epson",
            baud: 9600,
            codepage: "cp852",
        },
        PolePreset {
            id: "bixolon_bcd",
            label: "Bixolon BCD-1100 / BCD-2000 (ESC/POS)",
            protocol: "epson",
            baud: 9600,
            codepage: "cp852",
        },
        PolePreset {
            id: "cd5220",
            label: "Partner Tech / Firich / CD5220",
            protocol: "cd5220",
            baud: 9600,
            codepage: "cp852",
        },
        PolePreset {
            id: "aedex",
            label: "Aedex / starší sériový displej",
            protocol: "aedex",
            baud: 9600,
            codepage: "ascii",
        },
        PolePreset {
            id: "generic_ascii",
            label: "Obecný 2×20 displej (bez diakritiky — vždy čitelné)",
            protocol: "epson",
            baud: 9600,
            codepage: "ascii",
        },
    ]
}

pub fn presets() -> HardwarePresets {
    HardwarePresets {
        printers: printer_presets(),
        poles: pole_presets(),
    }
}

/// Classify a USB serial device by VID/PID and descriptive strings so the wizard
/// can suggest the right role & preset automatically.
pub fn classify_usb_device(
    vid: u16,
    _pid: u16,
    manufacturer: Option<&str>,
    product: Option<&str>,
) -> (&'static str, &'static str, Option<&'static str>) {
    let text = format!(
        "{} {}",
        manufacturer.unwrap_or_default(),
        product.unwrap_or_default()
    )
    .to_ascii_lowercase();

    // Known barcode scanner vendors (when switched to USB-VCP serial mode)
    match vid {
        0x0C2E => return ("Honeywell / Metrologic", "scanner", None),
        0x05E0 => return ("Zebra / Symbol", "scanner", None),
        0x05F9 => return ("Datalogic / PSC", "scanner", None),
        0x1EAB => return ("Newland", "scanner", None),
        0x2DD6 => return ("Sunlux", "scanner", None),
        _ => {}
    }
    if text.contains("scanner") || text.contains("barcode") || text.contains("honeywell")
        || text.contains("datalogic") || text.contains("symbol")
    {
        return ("Čtečka čárových kódů", "scanner", None);
    }

    // Known POS printer / pole display vendors
    match vid {
        0x04B8 => {
            if text.contains("dm-d") || text.contains("display") || text.contains("pole") {
                return ("Epson", "pole", Some("epson_dmd"));
            }
            return ("Epson", "printer", Some("epson_tm_80"));
        }
        0x1504 => {
            if text.contains("bcd") || text.contains("display") {
                return ("Bixolon", "pole", Some("bixolon_bcd"));
            }
            return ("Bixolon", "printer", Some("bixolon_srp_80"));
        }
        0x0D3A => {
            if text.contains("pd") || text.contains("display") || text.contains("pole") {
                return ("Posiflex", "pole", Some("posiflex_pd"));
            }
            return ("Posiflex", "printer", Some("posiflex_pp_80"));
        }
        0x0519 => return ("Star Micronics", "printer", Some("star_tsp_80")),
        0x0483 | 0x0FE6 | 0x1FC9 if text.contains("printer") || text.contains("pos") => {
            return ("POS termotiskárna", "printer", Some("xprinter_80"));
        }
        // Generic USB-to-Serial bridge chips (very common in Czech VFD pole displays & drawers)
        0x067B => {
            if text.contains("drawer") || text.contains("bt-100") {
                return ("Prolific PL2303", "drawer", None);
            }
            return ("Prolific PL2303 (USB-COM)", "pole", Some("virtuos_vfd"));
        }
        0x0403 => {
            if text.contains("drawer") || text.contains("bt-100") {
                return ("FTDI (USB-COM)", "drawer", None);
            }
            return ("FTDI (USB-COM)", "pole", Some("virtuos_vfd"));
        }
        0x10C4 => return ("Silicon Labs CP210x (USB-COM)", "pole", Some("virtuos_vfd")),
        0x1A86 => return ("WCH CH340 (USB-COM)", "pole", Some("virtuos_vfd")),
        _ => {}
    }

    if text.contains("display") || text.contains("vfd") || text.contains("pole") || text.contains("virtuos") {
        return ("Zákaznický displej", "pole", Some("virtuos_vfd"));
    }
    if text.contains("drawer") || text.contains("cash") {
        return ("Pokladní zásuvka", "drawer", None);
    }
    if text.contains("printer") || text.contains("tm-") || text.contains("xp-") {
        return ("POS tiskárna", "printer", Some("xprinter_80"));
    }
    ("USB sériové zařízení", "unknown", None)
}

/// Enumerate all connected serial / USB-VCP ports right now.
pub fn list_serial_ports() -> Vec<DetectedSerialPort> {
    let Ok(ports) = serialport::available_ports() else {
        return Vec::new();
    };
    let mut out: Vec<DetectedSerialPort> = ports
        .into_iter()
        .map(|p| match p.port_type {
            serialport::SerialPortType::UsbPort(u) => {
                let (chip_hint, role, preset) = classify_usb_device(
                    u.vid,
                    u.pid,
                    u.manufacturer.as_deref(),
                    u.product.as_deref(),
                );
                let prod = u
                    .product
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(chip_hint);
                let display_label = format!(
                    "{} — {} (USB {:04X}:{:04X})",
                    p.port_name, prod, u.vid, u.pid
                );
                DetectedSerialPort {
                    port_name: p.port_name,
                    is_usb: true,
                    usb_vid: Some(u.vid),
                    usb_pid: Some(u.pid),
                    serial_number: u.serial_number.filter(|s| !s.trim().is_empty()),
                    manufacturer: u.manufacturer.filter(|s| !s.trim().is_empty()),
                    product: u.product.filter(|s| !s.trim().is_empty()),
                    chip_hint: chip_hint.into(),
                    suggested_role: role.into(),
                    suggested_preset_id: preset.map(|s| s.into()),
                    display_label,
                }
            }
            serialport::SerialPortType::PciPort => DetectedSerialPort {
                display_label: format!("{} — vestavěný sériový port (RS-232)", p.port_name),
                port_name: p.port_name,
                is_usb: false,
                usb_vid: None,
                usb_pid: None,
                serial_number: None,
                manufacturer: None,
                product: None,
                chip_hint: "RS-232".into(),
                suggested_role: "unknown".into(),
                suggested_preset_id: None,
            },
            serialport::SerialPortType::BluetoothPort => DetectedSerialPort {
                display_label: format!("{} — Bluetooth sériový port", p.port_name),
                port_name: p.port_name,
                is_usb: false,
                usb_vid: None,
                usb_pid: None,
                serial_number: None,
                manufacturer: None,
                product: None,
                chip_hint: "Bluetooth".into(),
                suggested_role: "unknown".into(),
                suggested_preset_id: None,
            },
            serialport::SerialPortType::Unknown => DetectedSerialPort {
                display_label: format!("{} — sériový port", p.port_name),
                port_name: p.port_name,
                is_usb: false,
                usb_vid: None,
                usb_pid: None,
                serial_number: None,
                manufacturer: None,
                product: None,
                chip_hint: "Sériový port".into(),
                suggested_role: "unknown".into(),
                suggested_preset_id: None,
            },
        })
        .collect();
    // USB devices first, then alphabetical by port name.
    out.sort_by(|a, b| b.is_usb.cmp(&a.is_usb).then(a.port_name.cmp(&b.port_name)));
    out
}

/// Full live OS hardware scan for `/api/admin/hardware/scan`.
pub fn scan_hardware() -> HardwareScanResult {
    HardwareScanResult {
        platform: std::env::consts::OS,
        windows_printers: list_windows_printers(),
        serial_ports: list_serial_ports(),
        presets: presets(),
    }
}

/// Resolve the active COM port name for a saved serial device, automatically
/// re-binding if Windows renumbered COMx after a USB cable was moved to another
/// port on the PC.
///
/// Precedence:
/// 1. Exact USB `(vid, pid, serial_number)` match (survives port moves even when
///    two identical USB-serial chips are plugged in).
/// 2. Configured `port_name` if it is currently present AND does not contradict
///    the saved `(vid, pid)`.
/// 3. Unambiguous single USB `(vid, pid)` match among available ports.
/// 4. Fallback to the configured `port_name` unchanged.
pub fn resolve_serial_port_from(
    configured_port: &str,
    vid: Option<u16>,
    pid: Option<u16>,
    serial: Option<&str>,
    available: &[DetectedSerialPort],
) -> String {
    let want_serial = serial.map(str::trim).filter(|s| !s.is_empty());

    // 1. Exact VID + PID + USB serial number match
    if let (Some(v), Some(p), Some(sn)) = (vid, pid, want_serial) {
        if let Some(found) = available.iter().find(|d| {
            d.usb_vid == Some(v)
                && d.usb_pid == Some(p)
                && d.serial_number.as_deref() == Some(sn)
        }) {
            return found.port_name.clone();
        }
    }

    // 2. Configured port is still present and matches VID/PID (when known)
    if let Some(exact) = available
        .iter()
        .find(|d| d.port_name.eq_ignore_ascii_case(configured_port))
    {
        let vid_pid_ok = match (vid, pid) {
            (Some(v), Some(p)) => exact.usb_vid == Some(v) && exact.usb_pid == Some(p),
            _ => true,
        };
        if vid_pid_ok {
            return exact.port_name.clone();
        }
    }

    // 3. Unambiguous single VID + PID match (e.g. USB cable moved COM4 -> COM6)
    if let (Some(v), Some(p)) = (vid, pid) {
        let matches: Vec<&DetectedSerialPort> = available
            .iter()
            .filter(|d| d.usb_vid == Some(v) && d.usb_pid == Some(p))
            .collect();
        if matches.len() == 1 {
            return matches[0].port_name.clone();
        }
    }

    configured_port.to_string()
}

/// Live wrapper over `resolve_serial_port_from` querying the OS port list.
pub fn resolve_serial_port(
    configured_port: &str,
    vid: Option<u16>,
    pid: Option<u16>,
    serial: Option<&str>,
) -> String {
    if vid.is_none() && pid.is_none() {
        return configured_port.to_string();
    }
    let available = list_serial_ports();
    resolve_serial_port_from(configured_port, vid, pid, serial, &available)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_usb(port: &str, vid: u16, pid: u16, sn: Option<&str>) -> DetectedSerialPort {
        DetectedSerialPort {
            port_name: port.into(),
            is_usb: true,
            usb_vid: Some(vid),
            usb_pid: Some(pid),
            serial_number: sn.map(Into::into),
            manufacturer: None,
            product: None,
            chip_hint: "USB".into(),
            suggested_role: "pole".into(),
            suggested_preset_id: None,
            display_label: port.into(),
        }
    }

    #[test]
    fn rebinds_when_usb_cable_moves_to_new_com_port() {
        let ports = vec![fake_usb("COM6", 0x067B, 0x2303, None)];
        let resolved = resolve_serial_port_from("COM4", Some(0x067B), Some(0x2303), None, &ports);
        assert_eq!(resolved, "COM6");
    }

    #[test]
    fn rebinds_by_serial_number_when_two_identical_chips_exist() {
        let ports = vec![
            fake_usb("COM5", 0x0403, 0x6001, Some("FT-POLE-1")),
            fake_usb("COM7", 0x0403, 0x6001, Some("FT-DRAWER-2")),
        ];
        assert_eq!(
            resolve_serial_port_from("COM4", Some(0x0403), Some(0x6001), Some("FT-POLE-1"), &ports),
            "COM5"
        );
        assert_eq!(
            resolve_serial_port_from("COM3", Some(0x0403), Some(0x6001), Some("FT-DRAWER-2"), &ports),
            "COM7"
        );
    }

    #[test]
    fn keeps_configured_port_when_present_and_vid_pid_matches() {
        let ports = vec![
            fake_usb("COM4", 0x0403, 0x6001, None),
            fake_usb("COM8", 0x0403, 0x6001, None),
        ];
        assert_eq!(
            resolve_serial_port_from("COM4", Some(0x0403), Some(0x6001), None, &ports),
            "COM4"
        );
    }

    #[test]
    fn classifier_recognizes_common_pos_vendors() {
        assert_eq!(classify_usb_device(0x04B8, 0x0202, Some("EPSON"), Some("TM-T20")).1, "printer");
        assert_eq!(classify_usb_device(0x04B8, 0x0202, Some("EPSON"), Some("DM-D110 Display")).1, "pole");
        assert_eq!(classify_usb_device(0x0C2E, 0x0901, Some("Honeywell"), Some("Voyager")).1, "scanner");
        assert_eq!(classify_usb_device(0x067B, 0x2303, Some("Prolific"), Some("USB-Serial")).1, "pole");
    }
}
