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
    /// Physical USB socket path (Windows PnP LocationPaths / Linux sysfs USB devpath)
    /// used to distinguish identical USB-serial adapters that lack unique serial numbers.
    pub usb_location: Option<String>,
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

/// Query physical USB location strings for COM ports on Windows via SetupAPI
/// (`SPDRP_LOCATION_PATHS` / `SPDRP_LOCATION_INFORMATION`), keyed by uppercase
/// port name (e.g. `"COM4"` -> `"PCIROOT(0)#PCI(1D00)#USBROOT(0)#USB(1)#USB(2)"`).
#[cfg(windows)]
fn usb_location_map() -> std::collections::HashMap<String, String> {
    use std::collections::HashMap;
    use std::ffi::{c_void, OsString};
    use std::os::windows::ffi::OsStringExt;

    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[repr(C)]
    struct SpDevinfoData {
        cb_size: u32,
        class_guid: Guid,
        dev_inst: u32,
        reserved: usize,
    }

    const DIGCF_PRESENT: u32 = 0x0000_0002;
    const DICS_FLAG_GLOBAL: u32 = 0x0000_0001;
    const DIREG_DEV: u32 = 0x0000_0001;
    const KEY_READ: u32 = 0x0002_0019;
    const SPDRP_LOCATION_INFORMATION: u32 = 0x0000_000D;
    const SPDRP_LOCATION_PATHS: u32 = 0x0000_0023;
    const INVALID_HANDLE: isize = -1;

    // GUID_DEVCLASS_PORTS = {4D36E978-E325-11CE-BFC1-08002BE10318}
    const GUID_PORTS: Guid = Guid {
        data1: 0x4D36_E978,
        data2: 0xE325,
        data3: 0x11CE,
        data4: [0xBF, 0xC1, 0x08, 0x00, 0x2B, 0xE1, 0x03, 0x18],
    };

    #[link(name = "setupapi")]
    extern "system" {
        fn SetupDiGetClassDevsW(
            class_guid: *const Guid,
            enumerator: *const u16,
            hwnd_parent: *mut c_void,
            flags: u32,
        ) -> *mut c_void;
        fn SetupDiEnumDeviceInfo(
            dev_info_set: *mut c_void,
            member_index: u32,
            dev_info_data: *mut SpDevinfoData,
        ) -> i32;
        fn SetupDiOpenDevRegKey(
            dev_info_set: *mut c_void,
            dev_info_data: *mut SpDevinfoData,
            scope: u32,
            hw_profile: u32,
            key_type: u32,
            sam_desired: u32,
        ) -> *mut c_void;
        fn SetupDiGetDeviceRegistryPropertyW(
            dev_info_set: *mut c_void,
            dev_info_data: *mut SpDevinfoData,
            property: u32,
            property_reg_data_type: *mut u32,
            property_buffer: *mut u8,
            property_buffer_size: u32,
            required_size: *mut u32,
        ) -> i32;
        fn SetupDiDestroyDeviceInfoList(dev_info_set: *mut c_void) -> i32;
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn RegQueryValueExW(
            hkey: *mut c_void,
            value_name: *const u16,
            reserved: *mut u32,
            reg_type: *mut u32,
            data: *mut u8,
            data_len: *mut u32,
        ) -> i32;
        fn RegCloseKey(hkey: *mut c_void) -> i32;
    }

    fn decode_first_wide_str(bytes: &[u8]) -> Option<String> {
        let wide: Vec<u16> = bytes
            .chunks_exact(2)
            .filter_map(|c| {
                let [lo, hi] = c else { return None };
                Some(u16::from_le_bytes([*lo, *hi]))
            })
            .take_while(|&u| u != 0)
            .collect();
        let s = OsString::from_wide(&wide).to_string_lossy().trim().to_string();
        (!s.is_empty()).then_some(s)
    }

    let mut out = HashMap::new();
    let set = unsafe { SetupDiGetClassDevsW(&GUID_PORTS, std::ptr::null(), std::ptr::null_mut(), DIGCF_PRESENT) };
    if set.is_null() || set as isize == INVALID_HANDLE {
        return out;
    }

    let port_name_key: Vec<u16> = "PortName\0".encode_utf16().collect();
    let mut index = 0u32;
    loop {
        let mut info = SpDevinfoData {
            cb_size: std::mem::size_of::<SpDevinfoData>() as u32,
            class_guid: Guid { data1: 0, data2: 0, data3: 0, data4: [0; 8] },
            dev_inst: 0,
            reserved: 0,
        };
        let ok = unsafe { SetupDiEnumDeviceInfo(set, index, &mut info) };
        if ok == 0 {
            break;
        }
        index += 1;

        let hkey = unsafe {
            SetupDiOpenDevRegKey(set, &mut info, DICS_FLAG_GLOBAL, 0, DIREG_DEV, KEY_READ)
        };
        if hkey.is_null() || hkey as isize == INVALID_HANDLE {
            continue;
        }
        let mut pbuf = vec![0u8; 128];
        let mut plen = pbuf.len() as u32;
        let mut ptype = 0u32;
        let rc = unsafe {
            RegQueryValueExW(
                hkey,
                port_name_key.as_ptr(),
                std::ptr::null_mut(),
                &mut ptype,
                pbuf.as_mut_ptr(),
                &mut plen,
            )
        };
        unsafe { RegCloseKey(hkey) };
        if rc != 0 || plen < 2 {
            continue;
        }
        let plen_bounded = (plen as usize).min(pbuf.len());
        let Some(port_name) = pbuf.get(..plen_bounded).and_then(decode_first_wide_str) else {
            continue;
        };

        let mut loc = None;
        for prop in [SPDRP_LOCATION_PATHS, SPDRP_LOCATION_INFORMATION] {
            let mut lbuf = vec![0u8; 1024];
            let mut req = 0u32;
            let mut ltype = 0u32;
            let got = unsafe {
                SetupDiGetDeviceRegistryPropertyW(
                    set,
                    &mut info,
                    prop,
                    &mut ltype,
                    lbuf.as_mut_ptr(),
                    lbuf.len() as u32,
                    &mut req,
                )
            };
            if got != 0 && req >= 2 {
                let n = (req as usize).min(lbuf.len());
                if let Some(s) = lbuf.get(..n).and_then(decode_first_wide_str) {
                    loc = Some(s);
                    break;
                }
            }
        }
        if let Some(l) = loc {
            out.insert(port_name.to_ascii_uppercase(), l);
        }
    }

    unsafe { SetupDiDestroyDeviceInfoList(set) };
    out
}

#[cfg(target_os = "linux")]
fn usb_location_for_port(port_name: &str) -> Option<String> {
    let dev = port_name.strip_prefix("/dev/").unwrap_or(port_name);
    let sys_dev = std::path::Path::new("/sys/class/tty").join(dev).join("device");
    let canon = std::fs::canonicalize(sys_dev).ok()?;
    let text = canon.to_string_lossy();
    // Extract the physical USB interface segment (e.g. "1-1.2:1.0") from the sysfs path.
    text.split('/')
        .rev()
        .find(|seg| seg.contains(':') && seg.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false))
        .map(|seg| format!("usb:{seg}"))
}

#[cfg(not(any(windows, target_os = "linux")))]
fn usb_location_for_port(_port_name: &str) -> Option<String> {
    None
}

/// Enumerate all connected serial / USB-VCP ports right now.
pub fn list_serial_ports() -> Vec<DetectedSerialPort> {
    let Ok(ports) = serialport::available_ports() else {
        return Vec::new();
    };
    #[cfg(windows)]
    let win_locs = usb_location_map();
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
                let serial_number = u.serial_number.filter(|s| !s.trim().is_empty());
                #[cfg(windows)]
                let usb_location = win_locs.get(&p.port_name.to_ascii_uppercase()).cloned();
                #[cfg(not(windows))]
                let usb_location = usb_location_for_port(&p.port_name);

                let id_note = match (&serial_number, &usb_location) {
                    (Some(sn), _) => format!(" · SN:{sn}"),
                    (None, Some(loc)) => format!(" · USB:{loc}"),
                    (None, None) => String::new(),
                };
                let display_label = format!(
                    "{} — {} (USB {:04X}:{:04X}{})",
                    p.port_name, prod, u.vid, u.pid, id_note
                );
                DetectedSerialPort {
                    port_name: p.port_name,
                    is_usb: true,
                    usb_vid: Some(u.vid),
                    usb_pid: Some(u.pid),
                    serial_number,
                    usb_location,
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
                usb_location: None,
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
                usb_location: None,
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
                usb_location: None,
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

/// Saved hardware identity for strict COM/USB device resolution.
#[derive(Debug, Clone, Copy, Default)]
pub struct SerialIdentity<'a> {
    pub configured_port: &'a str,
    pub vid: Option<u16>,
    pub pid: Option<u16>,
    pub serial: Option<&'a str>,
    pub location: Option<&'a str>,
}

/// Strictly resolve a configured serial device against the live OS port scan.
///
/// Guarantees a missing device NEVER silently falls back to another adapter
/// with the same VID/PID or an unrelated device sitting on the old COM name:
/// 1. When a USB `serial` is saved: MUST match that exact serial (and VID/PID
///    when saved). Automatically follows the device if Windows renumbers COMx.
/// 2. Otherwise, when a physical `location` is saved: MUST match that exact
///    physical USB socket (and VID/PID when saved).
/// 3. Otherwise, when only `(vid, pid)` is saved: accepts `configured_port`
///    only if present with matching `(vid, pid)`, or an unambiguous single
///    `(vid, pid)` match. Refuses if ambiguous or absent.
/// 4. Plain non-USB serial port (no USB identity): accepts `configured_port`
///    only when present in `available`.
pub fn resolve_serial_port_strict_from(
    id: SerialIdentity<'_>,
    available: &[DetectedSerialPort],
) -> Result<String, String> {
    let port = id.configured_port.trim();
    if port.is_empty() {
        return Err("sériový port není nastaven".into());
    }
    let want_serial = id.serial.map(str::trim).filter(|s| !s.is_empty());
    let want_loc = id.location.map(str::trim).filter(|s| !s.is_empty());
    let vid_pid_matches = |d: &DetectedSerialPort| -> bool {
        match (id.vid, id.pid) {
            (Some(v), Some(p)) => d.usb_vid == Some(v) && d.usb_pid == Some(p),
            _ => true,
        }
    };

    // 1. Verified USB serial number: exclusive match, never falls back to another device.
    if let Some(sn) = want_serial {
        if let Some(found) = available.iter().find(|d| {
            vid_pid_matches(d) && d.serial_number.as_deref() == Some(sn)
        }) {
            return Ok(found.port_name.clone());
        }
        return Err(format!(
            "zařízení {port} (SN '{sn}') není připojeno"
        ));
    }

    // 2. Verified physical USB socket location (for adapters without unique serial numbers).
    if let Some(loc) = want_loc {
        if let Some(found) = available.iter().find(|d| {
            vid_pid_matches(d) && d.usb_location.as_deref() == Some(loc)
        }) {
            return Ok(found.port_name.clone());
        }
        return Err(format!(
            "zařízení {port} v USB zásuvce '{loc}' není připojeno"
        ));
    }

    // 3. Legacy USB (VID, PID) without serial/location: require verified VID/PID match.
    if let (Some(v), Some(p)) = (id.vid, id.pid) {
        if let Some(exact) = available
            .iter()
            .find(|d| d.port_name.eq_ignore_ascii_case(port))
        {
            if exact.usb_vid == Some(v) && exact.usb_pid == Some(p) {
                return Ok(exact.port_name.clone());
            }
            return Err(format!(
                "na portu {port} je připojeno jiné zařízení (očekáváno USB {v:04X}:{p:04X})"
            ));
        }
        let matches: Vec<&DetectedSerialPort> = available
            .iter()
            .filter(|d| d.usb_vid == Some(v) && d.usb_pid == Some(p))
            .collect();
        return match matches.as_slice() {
            [only] => Ok(only.port_name.clone()),
            [] => Err(format!("USB zařízení {port} ({v:04X}:{p:04X}) není připojeno")),
            many => Err(format!(
                "nejednoznačný USB port pro {port}: připojeno {} stejných převodníků ({v:04X}:{p:04X}) bez sériového čísla/USB zásuvky",
                many.len()
            )),
        };
    }

    // 4. Plain non-USB serial port: verify it is actually present.
    if let Some(exact) = available
        .iter()
        .find(|d| d.port_name.eq_ignore_ascii_case(port))
    {
        return Ok(exact.port_name.clone());
    }
    Err(format!("sériový port {port} není připojen"))
}

/// Live wrapper over `resolve_serial_port_strict_from` querying the OS port list.
pub fn resolve_serial_port_strict(id: SerialIdentity<'_>) -> Result<String, String> {
    let available = list_serial_ports();
    resolve_serial_port_strict_from(id, &available)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_usb(
        port: &str,
        vid: u16,
        pid: u16,
        sn: Option<&str>,
        loc: Option<&str>,
    ) -> DetectedSerialPort {
        DetectedSerialPort {
            port_name: port.into(),
            is_usb: true,
            usb_vid: Some(vid),
            usb_pid: Some(pid),
            serial_number: sn.map(Into::into),
            usb_location: loc.map(Into::into),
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
        let ports = vec![fake_usb("COM6", 0x067B, 0x2303, None, None)];
        let resolved = resolve_serial_port_strict_from(
            SerialIdentity {
                configured_port: "COM4",
                vid: Some(0x067B),
                pid: Some(0x2303),
                serial: None,
                location: None,
            },
            &ports,
        )
        .unwrap();
        assert_eq!(resolved, "COM6");
    }

    #[test]
    fn rebinds_by_serial_number_when_two_identical_chips_exist() {
        let ports = vec![
            fake_usb("COM5", 0x0403, 0x6001, Some("FT-POLE-1"), None),
            fake_usb("COM7", 0x0403, 0x6001, Some("FT-DRAWER-2"), None),
        ];
        assert_eq!(
            resolve_serial_port_strict_from(
                SerialIdentity {
                    configured_port: "COM4",
                    vid: Some(0x0403),
                    pid: Some(0x6001),
                    serial: Some("FT-POLE-1"),
                    location: None,
                },
                &ports,
            )
            .unwrap(),
            "COM5"
        );
        assert_eq!(
            resolve_serial_port_strict_from(
                SerialIdentity {
                    configured_port: "COM3",
                    vid: Some(0x0403),
                    pid: Some(0x6001),
                    serial: Some("FT-DRAWER-2"),
                    location: None,
                },
                &ports,
            )
            .unwrap(),
            "COM7"
        );
    }

    #[test]
    fn missing_saved_serial_never_falls_back_to_sibling_adapter_or_old_com() {
        // Pole display ("FT-POLE-1") was unplugged; drawer ("FT-DRAWER-2") has the
        // exact same VID/PID and even landed on the pole's old COM4!
        let ports = vec![fake_usb("COM4", 0x0403, 0x6001, Some("FT-DRAWER-2"), None)];
        let err = resolve_serial_port_strict_from(
            SerialIdentity {
                configured_port: "COM4",
                vid: Some(0x0403),
                pid: Some(0x6001),
                serial: Some("FT-POLE-1"),
                location: None,
            },
            &ports,
        )
        .unwrap_err();
        assert!(err.contains("FT-POLE-1"));
    }

    #[test]
    fn rebinds_by_physical_usb_location_when_serial_absent_and_refuses_other_socket() {
        let ports = vec![
            fake_usb("COM8", 0x067B, 0x2303, None, Some("Port_#0001.Hub_#0002")),
            fake_usb("COM9", 0x067B, 0x2303, None, Some("Port_#0002.Hub_#0002")),
        ];
        // Rebinds COM4 -> COM8 because physical USB socket matches.
        let resolved = resolve_serial_port_strict_from(
            SerialIdentity {
                configured_port: "COM4",
                vid: Some(0x067B),
                pid: Some(0x2303),
                serial: None,
                location: Some("Port_#0001.Hub_#0002"),
            },
            &ports,
        )
        .unwrap();
        assert_eq!(resolved, "COM8");

        // Unplugging Port_#0001 must NOT silently fall back to Port_#0002.
        let only_other = vec![fake_usb("COM4", 0x067B, 0x2303, None, Some("Port_#0002.Hub_#0002"))];
        let err = resolve_serial_port_strict_from(
            SerialIdentity {
                configured_port: "COM4",
                vid: Some(0x067B),
                pid: Some(0x2303),
                serial: None,
                location: Some("Port_#0001.Hub_#0002"),
            },
            &only_other,
        )
        .unwrap_err();
        assert!(err.contains("Port_#0001.Hub_#0002"));
    }

    #[test]
    fn legacy_vid_pid_refuses_wrong_device_on_configured_port_and_ambiguity() {
        // Different adapter now occupies COM4 -> must refuse!
        let wrong = vec![fake_usb("COM4", 0x1A86, 0x7523, None, None)];
        assert!(resolve_serial_port_strict_from(
            SerialIdentity {
                configured_port: "COM4",
                vid: Some(0x0403),
                pid: Some(0x6001),
                serial: None,
                location: None,
            },
            &wrong,
        )
        .is_err());

        // Two identical adapters without serial/location and neither on COM4 -> ambiguous!
        let ambig = vec![
            fake_usb("COM6", 0x0403, 0x6001, None, None),
            fake_usb("COM7", 0x0403, 0x6001, None, None),
        ];
        assert!(resolve_serial_port_strict_from(
            SerialIdentity {
                configured_port: "COM4",
                vid: Some(0x0403),
                pid: Some(0x6001),
                serial: None,
                location: None,
            },
            &ambig,
        )
        .is_err());
    }

    #[test]
    fn keeps_configured_port_when_present_and_vid_pid_matches() {
        let ports = vec![
            fake_usb("COM4", 0x0403, 0x6001, None, None),
            fake_usb("COM8", 0x0403, 0x6001, None, None),
        ];
        assert_eq!(
            resolve_serial_port_strict_from(
                SerialIdentity {
                    configured_port: "COM4",
                    vid: Some(0x0403),
                    pid: Some(0x6001),
                    serial: None,
                    location: None,
                },
                &ports,
            )
            .unwrap(),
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
