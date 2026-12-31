//! Real shop hardware adapter:
//!  - ESC/POS receipt printer over Windows Print Spooler RAW (`USB001` / USB printers),
//!    serial (`COMx` with USB VID/PID auto-rebind), or LAN TCP `:9100`,
//!  - RJ11 cash-drawer kick via ESC p pulse (Pin 2 or Pin 5) — ONLY from
//!    `kick_drawer()` (cash sales / manual open), NEVER from `print_receipt()` (C-11a),
//!    plus optional standalone USB-RS232 cash-drawer trigger box (`drawer_mode = "serial"`),
//!  - Multi-protocol 2×20 customer pole display (`epson`, `cd5220`, `aedex`, `plain`)
//!    with `cp852`, `win1250`, or `ascii` (diacritics-free fallback) encoding.
//!
//! Compiles cleanly on all platforms; self-healing on unplug/USB replug; hot-reloadable
//! via `reload_config()` without restarting `pos.exe`.

use super::discovery::{resolve_serial_port_strict, SerialIdentity};
use super::winspool::write_raw_to_printer;
use super::{HardwareAdapter, HardwareError};
use crate::config::HardwareCfg;
use serde::Serialize;
use std::io::Write;
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{Mutex, RwLock};
use std::time::Duration;

// ESC/POS control bytes.
const ESC: u8 = 0x1B;
const FS: u8 = 0x1C;
const GS: u8 = 0x1D;

/// Drawer kick: `ESC p m t1 t2` — `pin == 0` -> Pin 2 (standard), `pin == 1` -> Pin 5.
pub fn drawer_kick_bytes(pin: u8) -> Vec<u8> {
    let m = if pin == 1 { 0x01 } else { 0x00 };
    vec![ESC, b'p', m, 0x32, 0x78]
}

/// Cut paper: `GS V 66 0`
fn cut_bytes() -> Vec<u8> {
    vec![GS, b'V', 66, 0]
}

/// Map one char to its single-byte CP852 (`win1250 == false`) or Windows-1250
/// (`win1250 == true`) encoding. ASCII 0x09 / 0x0A / 0x0D / 0x20..=0x7E stay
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
        ('€', true) => 0x80,
        _ => fold_ascii_char(c),
    }
}

/// Strip Czech/Slovak/Vietnamese/extended-Latin diacritics and typographic punctuation
/// to pure 7-bit ASCII (1 byte per char) — avoids printing '?' for common shop text (P2-19).
fn fold_ascii_char(c: char) -> u8 {
    match c {
        '\t' | '\n' | '\r' => c as u8,
        ' '..='~' => c as u8,
        'Á' | 'À' | 'Â' | 'Ä' | 'Ã' | 'Å' | 'Ă' | 'Ả' | 'Ạ' | 'Ắ' | 'Ằ' | 'Ẳ' | 'Ẵ' | 'Ặ' | 'Ấ' | 'Ầ' | 'Ẩ' | 'Ẫ' | 'Ậ' => b'A',
        'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' | 'ă' | 'ả' | 'ạ' | 'ắ' | 'ằ' | 'ẳ' | 'ẵ' | 'ặ' | 'ấ' | 'ầ' | 'ẩ' | 'ẫ' | 'ậ' => b'a',
        'Č' | 'Ć' | 'Ç' => b'C', 'č' | 'ć' | 'ç' => b'c',
        'Ď' | 'Đ' => b'D', 'ď' | 'đ' => b'd',
        'É' | 'È' | 'Ê' | 'Ë' | 'Ě' | 'Ẻ' | 'Ẽ' | 'Ẹ' | 'Ế' | 'Ề' | 'Ể' | 'Ễ' | 'Ệ' => b'E',
        'é' | 'è' | 'ê' | 'ë' | 'ě' | 'ẻ' | 'ẽ' | 'ẹ' | 'ế' | 'ề' | 'ể' | 'ễ' | 'ệ' => b'e',
        'Í' | 'Ì' | 'Î' | 'Ï' | 'Ỉ' | 'Ĩ' | 'Ị' => b'I',
        'í' | 'ì' | 'î' | 'ï' | 'ỉ' | 'ĩ' | 'ị' => b'i',
        'Ĺ' | 'Ľ' | 'Ł' => b'L', 'ĺ' | 'ľ' | 'ł' => b'l',
        'Ň' | 'Ń' | 'Ñ' => b'N', 'ň' | 'ń' | 'ñ' => b'n',
        'Ó' | 'Ò' | 'Ô' | 'Ö' | 'Õ' | 'Ő' | 'Ơ' | 'Ỏ' | 'Ọ' | 'Ố' | 'Ồ' | 'Ổ' | 'Ỗ' | 'Ộ' | 'Ớ' | 'Ờ' | 'Ở' | 'Ỡ' | 'Ợ' => b'O',
        'ó' | 'ò' | 'ô' | 'ö' | 'õ' | 'ő' | 'ơ' | 'ỏ' | 'ọ' | 'ố' | 'ồ' | 'ổ' | 'ỗ' | 'ộ' | 'ớ' | 'ờ' | 'ở' | 'ỡ' | 'ợ' => b'o',
        'Ř' | 'Ŕ' => b'R', 'ř' | 'ŕ' => b'r',
        'Š' | 'Ś' => b'S', 'š' | 'ś' => b's',
        'Ť' => b'T', 'ť' => b't',
        'Ú' | 'Ù' | 'Û' | 'Ü' | 'Ů' | 'Ű' | 'Ư' | 'Ủ' | 'Ũ' | 'Ụ' | 'Ứ' | 'Ừ' | 'Ử' | 'Ữ' | 'Ự' => b'U',
        'ú' | 'ù' | 'û' | 'ü' | 'ů' | 'ű' | 'ư' | 'ủ' | 'ũ' | 'ụ' | 'ứ' | 'ừ' | 'ử' | 'ữ' | 'ự' => b'u',
        'Ý' | 'Ỳ' | 'Ỷ' | 'Ỹ' | 'Ỵ' => b'Y',
        'ý' | 'ỳ' | 'ỷ' | 'ỹ' | 'ỵ' => b'y',
        'Ž' | 'Ź' | 'Ż' => b'Z', 'ž' | 'ź' | 'ż' => b'z',
        '—' | '–' | '−' => b'-',
        '×' => b'x',
        '€' => b'E',
        '„' | '“' | '”' | '«' | '»' => b'"',
        '‚' | '‘' | '’' => b'\'',
        '…' => b'.',
        '\u{00A0}' => b' ',
        _ => b'?',
    }
}

/// Encode text into the printer/display single-byte codepage (C-11b).
/// Every char maps to exactly ONE byte, so byte length == char count.
pub fn encode_czech(text: &str, win1250: bool) -> Vec<u8> {
    text.chars().map(|c| encode_char(c, win1250)).collect()
}

/// Encode text as diacritics-free 7-bit ASCII (1 byte per char).
pub fn encode_ascii_fold(text: &str) -> Vec<u8> {
    text.chars().map(fold_ascii_char).collect()
}

/// Encode text according to `"cp852"` | `"win1250"` | `"ascii"`.
pub fn encode_for_codepage(text: &str, codepage: &str) -> Vec<u8> {
    if codepage.eq_ignore_ascii_case("ascii") {
        encode_ascii_fold(text)
    } else if codepage.eq_ignore_ascii_case("win1250") {
        encode_czech(text, true)
    } else {
        encode_czech(text, false)
    }
}

/// Refit a `"Celkem:   1077,00 CZK"` line for double-width thermal printing
/// (`GS ! 0x11`), where each glyph is 2× wide so the line fits `cols / 2` chars.
fn format_big_total_line(line: &str, normal_cols: usize) -> String {
    let big_w = (normal_cols / 2).max(16);
    if let Some((lbl, rest)) = line.split_once(':') {
        let left = format!("{lbl}:");
        let right = rest.trim();
        let l = left.chars().count();
        let r = right.chars().count();
        if l + 1 + r <= big_w {
            return format!("{}{}{}", left, " ".repeat(big_w - l - r), right);
        }
        return format!("{left} {right}");
    }
    line.to_string()
}

/// Full ESC/POS print job: ESC @ init + FS . (cancel Chinese/GBK double-byte
/// mode, required on Xprinter XP-80C so CP852/Win1250 Czech bytes aren't paired
/// as Kanji/GBK glyphs) + codepage select + encoded text (with bold double-size
/// `Celkem:` emphasis) + paper feed + cut.
/// NEVER kicks the drawer here (C-11a) — that is `kick_drawer()`'s job only.
pub fn build_receipt_bytes(receipt_text: &str, codepage: &str) -> Vec<u8> {
    let mut bytes = vec![ESC, 0x40, FS, b'.'];
    if codepage.eq_ignore_ascii_case("win1250") {
        bytes.extend_from_slice(&[ESC, b't', 16]);
    } else if !codepage.eq_ignore_ascii_case("ascii") {
        bytes.extend_from_slice(&[ESC, b't', 18]); // PC852 (Epson & Xprinter)
    }
    // Infer normal paper width from the longest dashed separator line (default 48).
    let normal_cols = receipt_text
        .lines()
        .filter(|l| l.len() >= 24 && l.bytes().all(|b| b == b'-' || b == b'='))
        .map(|l| l.len())
        .max()
        .unwrap_or(48);

    for line in receipt_text.split('\n') {
        let trimmed = line.trim_start();
        let is_total = ["Celkem:", "CELKEM:", "K ÚHRADĚ:", "VRÁCENO:"].iter().any(|p| trimmed.starts_with(p));
        if is_total {
            let big = format_big_total_line(trimmed, normal_cols);
            // Double width halves the line: long amounts get double height only.
            let (big, size) = if big.chars().count() <= normal_cols / 2 {
                (big, 0x11)
            } else {
                (trimmed.to_string(), 0x01)
            };
            bytes.extend_from_slice(&[GS, b'!', size, ESC, b'E', 1]);
            bytes.extend_from_slice(&encode_for_codepage(&big, codepage));
            bytes.push(b'\n');
            bytes.extend_from_slice(&[GS, b'!', 0x00, ESC, b'E', 0]);
        } else {
            bytes.extend_from_slice(&encode_for_codepage(line, codepage));
            bytes.push(b'\n');
        }
    }
    bytes.extend_from_slice(b"\n\n\n");
    bytes.extend_from_slice(&cut_bytes());
    bytes
}

/// Format a 20-char fixed-width pole-display line (truncating or right-padding
/// with spaces by char count so stale characters from longer prior prices are
/// always overwritten).
fn pad_20(s: &str) -> String {
    let mut out: String = s.chars().take(20).collect();
    let count = out.chars().count();
    if count < 20 {
        for _ in 0..(20 - count) {
            out.push(' ');
        }
    }
    out
}

/// Build wire bytes for a 2×20 customer pole display in the selected protocol:
/// - `"epson"`  — Epson DM-D / Virtuos / Birch / Posiflex / Bixolon ESC/POS
/// - `"cd5220"` — Partner Tech / Firich / CD5220 (`ESC Q A ... CR`, `ESC Q B ... CR`)
/// - `"aedex"`  — Aedex (`!#1...CR`, `!#2...CR`)
/// - `"plain"`  — Simple 0x0C clear + 20 chars + CRLF + 20 chars
pub fn build_pole_bytes(line1: &str, line2: &str, protocol: &str, codepage: &str) -> Vec<u8> {
    let l1 = encode_for_codepage(&pad_20(line1), codepage);
    let l2 = encode_for_codepage(&pad_20(line2), codepage);
    let mut bytes = Vec::with_capacity(64);
    match protocol.to_ascii_lowercase().as_str() {
        "cd5220" => {
            bytes.extend_from_slice(&[ESC, 0x40, 0x0C]);
            bytes.extend_from_slice(&[ESC, b'Q', b'A']);
            bytes.extend_from_slice(&l1);
            bytes.push(0x0D);
            bytes.extend_from_slice(&[ESC, b'Q', b'B']);
            bytes.extend_from_slice(&l2);
            bytes.push(0x0D);
        }
        "aedex" => {
            bytes.extend_from_slice(b"!#1");
            bytes.extend_from_slice(&l1);
            bytes.push(0x0D);
            bytes.extend_from_slice(b"!#2");
            bytes.extend_from_slice(&l2);
            bytes.push(0x0D);
        }
        "plain" => {
            bytes.push(0x0C);
            bytes.extend_from_slice(&l1);
            bytes.extend_from_slice(&[0x0D, 0x0A]);
            bytes.extend_from_slice(&l2);
        }
        _ => {
            // Default: Epson ESC/POS customer display (DM-D110 / Virtuos / Posiflex / Bixolon).
            // Standard Epson clear screen is 0x0C (form feed), NOT ESC 0x0C.
            bytes.extend_from_slice(&[ESC, 0x40, 0x0C]);
            if codepage.eq_ignore_ascii_case("win1250") {
                bytes.extend_from_slice(&[ESC, b't', 16]);
            } else if !codepage.eq_ignore_ascii_case("ascii") {
                bytes.extend_from_slice(&[ESC, b't', 18]);
            }
            bytes.extend_from_slice(&l1);
            bytes.extend_from_slice(&[0x0D, 0x0A]);
            bytes.extend_from_slice(&l2);
        }
    }
    bytes
}

/// Plain-text Czech printer test slip used by `/api/admin/hardware/test-printer`.
pub fn build_test_receipt(shop_name: &str, cols: usize, codepage: &str) -> String {
    let w = cols.clamp(28, 48);
    let sep = "-".repeat(w);
    let ruler: String = (1..=w)
        .map(|i| char::from_digit((i % 10) as u32, 10).unwrap_or('0'))
        .collect();
    format!(
        "*** TEST TISKÁRNY ***\n\
         {shop_name}\n\
         {sep}\n\
         Šířka: {w} znaků | Kódování: {codepage}\n\
         {ruler}\n\
         Příliš žluťoučký kůň úpěl ďábelské ódy.\n\
         ÁČĎÉĚÍŇÓŘŠŤÚŮÝŽ CZK\n\
         {sep}\n\
         Celkem:                       1077,00 CZK\n\
         {sep}\n\
         Pokud je text čitelný,\n\
         tiskárna je připravena!\n"
    )
}

/// Send raw bytes over TCP to a LAN ESC/POS printer (default port 9100).
/// Bounded 2 s connect/write timeout so a powered-off printer never stalls checkout.
fn write_tcp_raw(addr_str: &str, bytes: &[u8]) -> Result<(), HardwareError> {
    let trimmed = addr_str.trim();
    if trimmed.is_empty() {
        return Err(HardwareError::Tcp("IP adresa síťové tiskárny není zadána".into()));
    }
    let with_port = if trimmed.contains(':') {
        trimmed.to_string()
    } else {
        format!("{trimmed}:9100")
    };
    let sock = with_port
        .to_socket_addrs()
        .map_err(|e| HardwareError::Tcp(format!("{with_port}: {e}")))?
        .next()
        .ok_or_else(|| HardwareError::Tcp(format!("neplatná adresa: {with_port}")))?;
    let mut stream = TcpStream::connect_timeout(&sock, Duration::from_secs(2))
        .map_err(|e| HardwareError::Tcp(format!("nelze se připojit k {with_port}: {e}")))?;
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    stream
        .write_all(bytes)
        .map_err(|e| HardwareError::Tcp(format!("zápis na {with_port} selhal: {e}")))?;
    let _ = stream.flush();
    Ok(())
}

/// Stateless one-shot write to a serial port (used by hardware test / probe endpoints).
fn write_serial_oneshot(
    id: SerialIdentity<'_>,
    baud: u32,
    bytes: &[u8],
) -> Result<String, HardwareError> {
    let resolved = resolve_serial_port_strict(id).map_err(HardwareError::Serial)?;
    let mut handle = serialport::new(&resolved, baud.max(1200))
        .timeout(Duration::from_millis(500))
        .open()
        .map_err(|e| HardwareError::Serial(format!("{resolved}: {e}")))?;
    handle
        .write_all(bytes)
        .map_err(|e| HardwareError::Serial(format!("{resolved}: {e}")))?;
    let _ = handle.flush();
    Ok(resolved)
}

/// Dispatch raw bytes to whichever receipt printer transport is configured.
pub fn send_printer_raw(cfg: &HardwareCfg, doc_name: &str, bytes: &[u8]) -> Result<(), HardwareError> {
    match cfg.printer_transport.as_str() {
        "none" => Ok(()),
        "windows_spooler" => write_raw_to_printer(&cfg.printer_port, doc_name, bytes).map(|_| ()),
        "tcp" => write_tcp_raw(&cfg.printer_port, bytes),
        _ => {
            write_serial_oneshot(
                SerialIdentity {
                    configured_port: &cfg.printer_port,
                    vid: cfg.printer_usb_vid,
                    pid: cfg.printer_usb_pid,
                    serial: cfg.printer_usb_serial.as_deref(),
                    location: cfg.printer_usb_location.as_deref(),
                },
                cfg.printer_baud,
                bytes,
            )?;
            Ok(())
        }
    }
}

/// Test-print a Czech slip directly against a candidate `HardwareCfg` (works
/// even while `mock_hardware = true` so `/setup` and `/admin` can verify real hardware).
pub fn test_printer(cfg: &HardwareCfg, shop_name: &str) -> Result<(), HardwareError> {
    if cfg.printer_transport == "none" {
        return Err(HardwareError::Printer("tiskárna je nastavena jako 'Bez tiskárny'".into()));
    }
    let text = build_test_receipt(shop_name, cfg.printer_cols, &cfg.codepage);
    let bytes = build_receipt_bytes(&text, &cfg.codepage);
    send_printer_raw(cfg, "POS Test Tiskarny", &bytes)
}

/// Test-kick the cash drawer directly against a candidate `HardwareCfg`.
pub fn test_drawer(cfg: &HardwareCfg) -> Result<(), HardwareError> {
    let kick = drawer_kick_bytes(cfg.drawer_pin);
    match cfg.drawer_mode.as_str() {
        "none" => Err(HardwareError::Printer("pokladní zásuvka je vypnutá ('Bez zásuvky')".into())),
        "serial" => {
            write_serial_oneshot(
                SerialIdentity {
                    configured_port: &cfg.drawer_port,
                    vid: cfg.drawer_usb_vid,
                    pid: cfg.drawer_usb_pid,
                    serial: cfg.drawer_usb_serial.as_deref(),
                    location: cfg.drawer_usb_location.as_deref(),
                },
                cfg.drawer_baud,
                &kick,
            )?;
            Ok(())
        }
        _ => {
            if cfg.printer_transport == "none" {
                return Err(HardwareError::Printer(
                    "zásuvka je nastavena přes tiskárnu (RJ11), ale tiskárna není vybrána".into(),
                ));
            }
            send_printer_raw(cfg, "POS Pokladni Zasuvka", &kick)
        }
    }
}

/// Send a test message to a candidate customer pole display.
pub fn test_pole(cfg: &HardwareCfg, line1: &str, line2: &str) -> Result<String, HardwareError> {
    if cfg.pole_transport == "none" {
        return Err(HardwareError::Serial("zákaznický displej je vypnutý ('Bez displeje')".into()));
    }
    let bytes = build_pole_bytes(line1, line2, &cfg.pole_protocol, cfg.effective_pole_codepage());
    write_serial_oneshot(
        SerialIdentity {
            configured_port: &cfg.pole_port,
            vid: cfg.pole_usb_vid,
            pid: cfg.pole_usb_pid,
            serial: cfg.pole_usb_serial.as_deref(),
            location: cfg.pole_usb_location.as_deref(),
        },
        cfg.pole_baud,
        &bytes,
    )
}

#[derive(Debug, Clone, Serialize)]
pub struct PoleProbeResult {
    pub port_name: String,
    pub ok: bool,
    pub message: String,
}

/// Send a short visible test banner (`"POS TEST <COMx>"`) to every candidate
/// serial port so a non-technical user can immediately see which COM port
/// lights up their physical price screen.
pub fn probe_pole_ports(
    ports: &[String],
    protocol: &str,
    baud: u32,
    codepage: &str,
) -> Vec<PoleProbeResult> {
    ports
        .iter()
        .map(|port| {
            let l1 = format!("POS TEST {port}");
            let l2 = "Vidite tento text?";
            let bytes = build_pole_bytes(&l1, l2, protocol, codepage);
            match write_serial_oneshot(
                SerialIdentity {
                    configured_port: port,
                    vid: None,
                    pid: None,
                    serial: None,
                    location: None,
                },
                baud,
                &bytes,
            ) {
                Ok(p) => PoleProbeResult {
                    port_name: p,
                    ok: true,
                    message: format!("Odesláno na {port} ({protocol} @ {baud})"),
                },
                Err(e) => PoleProbeResult {
                    port_name: port.clone(),
                    ok: false,
                    message: e.to_string(),
                },
            }
        })
        .collect()
}

struct CachedPort {
    resolved_name: String,
    handle: Box<dyn serialport::SerialPort>,
}

pub struct WindowsShopHardware {
    cfg: RwLock<HardwareCfg>,
    pole: Mutex<Option<CachedPort>>,
    printer: Mutex<Option<CachedPort>>,
    drawer: Mutex<Option<CachedPort>>,
}

impl WindowsShopHardware {
    pub fn new(cfg: &HardwareCfg) -> Self {
        WindowsShopHardware {
            cfg: RwLock::new(cfg.clone()),
            pole: Mutex::new(None),
            printer: Mutex::new(None),
            drawer: Mutex::new(None),
        }
    }

    fn open_serial(id: SerialIdentity<'_>, baud: u32) -> Result<CachedPort, HardwareError> {
        let resolved = resolve_serial_port_strict(id).map_err(HardwareError::Serial)?;
        if !resolved.eq_ignore_ascii_case(id.configured_port) {
            tracing::info!("USB auto-rebind: {} -> {resolved}", id.configured_port);
        }
        let handle = serialport::new(&resolved, baud.max(1200))
            .timeout(Duration::from_millis(500))
            .open()
            .map_err(|e| HardwareError::Serial(format!("{resolved}: {e}")))?;
        Ok(CachedPort {
            resolved_name: resolved,
            handle,
        })
    }

    /// Write bytes to a cached serial port; on failure drop the handle and
    /// immediately try one verified USB-rebind retry (handles USB cable replug cleanly).
    fn write_serial_selfhealing(
        slot: &Mutex<Option<CachedPort>>,
        id: SerialIdentity<'_>,
        baud: u32,
        bytes: &[u8],
    ) -> Result<(), HardwareError> {
        let mut guard = slot
            .lock()
            .map_err(|_| HardwareError::Serial("interní chyba zámku sériového portu".into()))?;
        if guard.is_none() {
            *guard = Some(Self::open_serial(id, baud)?);
        }
        let Some(cached) = guard.as_mut() else {
            return Err(HardwareError::Serial("sériový port není otevřen".into()));
        };
        if let Err(e) = cached.handle.write_all(bytes) {
            let old_name = cached.resolved_name.clone();
            tracing::warn!("hardware write failed on {old_name}, attempting verified reopen/rebind: {e}");
            *guard = None;
            // Immediate single retry with verified USB rebind so a replugged cable works on the first sale.
            let mut reopened = Self::open_serial(id, baud)?;
            reopened
                .handle
                .write_all(bytes)
                .map_err(|e2| HardwareError::Serial(format!("{}: {e2}", reopened.resolved_name)))?;
            let _ = reopened.handle.flush();
            *guard = Some(reopened);
            return Ok(());
        }
        let _ = cached.handle.flush();
        Ok(())
    }

    fn write_printer_bytes(&self, cfg: &HardwareCfg, doc_name: &str, bytes: &[u8]) -> Result<Option<u32>, HardwareError> {
        match cfg.printer_transport.as_str() {
            "none" => Ok(None),
            "windows_spooler" => write_raw_to_printer(&cfg.printer_port, doc_name, bytes),
            "tcp" => write_tcp_raw(&cfg.printer_port, bytes).map(|()| None),
            _ => Self::write_serial_selfhealing(
                &self.printer,
                SerialIdentity {
                    configured_port: &cfg.printer_port,
                    vid: cfg.printer_usb_vid,
                    pid: cfg.printer_usb_pid,
                    serial: cfg.printer_usb_serial.as_deref(),
                    location: cfg.printer_usb_location.as_deref(),
                },
                cfg.printer_baud,
                bytes,
            )
            .map(|()| None),
        }
    }
}

impl HardwareAdapter for WindowsShopHardware {
    fn pole_busy(&self) -> Option<String> {
        let cfg = self.cfg.read().ok()?.clone();
        if cfg.pole_transport == "none" {
            return None;
        }
        // Already open by us, or a write of ours holds the lock: nothing else can be holding it.
        let Ok(guard) = self.pole.try_lock() else {
            return None;
        };
        if guard.is_some() {
            return None;
        }
        let id = SerialIdentity {
            configured_port: &cfg.pole_port,
            vid: cfg.pole_usb_vid,
            pid: cfg.pole_usb_pid,
            serial: cfg.pole_usb_serial.as_deref(),
            location: cfg.pole_usb_location.as_deref(),
        };
        // Opened and closed again, so the test in Settings can still use it.
        Self::open_serial(id, cfg.pole_baud).err().map(|e| e.to_string())
    }

    fn print_receipt(&self, receipt_text: &str) -> Result<(), HardwareError> {
        self.print_receipt_with_job_id(receipt_text).map(|_| ())
    }

    fn print_receipt_with_job_id(&self, receipt_text: &str) -> Result<Option<u32>, HardwareError> {
        let cfg = self
            .cfg
            .read()
            .map_err(|_| HardwareError::Printer("interní chyba zámku konfigurace tiskárny".into()))?
            .clone();
        if cfg.printer_transport == "none" {
            return Ok(None);
        }
        let bytes = build_receipt_bytes(receipt_text, &cfg.codepage);
        self.write_printer_bytes(&cfg, "POS Uctenka", &bytes)
    }

    fn print_payment_slip(&self, text: &str, qr_text: &str) -> Result<(), HardwareError> {
        let cfg = self
            .cfg
            .read()
            .map_err(|_| HardwareError::Printer("interní chyba zámku konfigurace tiskárny".into()))?
            .clone();
        let picture = crate::qrpay::escpos_qr(qr_text)
            .filter(|_| cfg.printer_transport != "none")
            .ok_or_else(|| HardwareError::Printer("payment code cannot be printed".into()))?;
        // The receipt bytes end with feed + cut; the picture goes just before them.
        let mut bytes = build_receipt_bytes(text, &cfg.codepage);
        let tail = cut_bytes().len() + 3;
        let end = bytes.len().saturating_sub(tail);
        bytes.splice(end..end, picture);
        self.write_printer_bytes(&cfg, "POS QR platba", &bytes).map(|_| ())
    }

    fn kick_drawer(&self) -> Result<(), HardwareError> {
        let cfg = self
            .cfg
            .read()
            .map_err(|_| HardwareError::Printer("interní chyba zámku konfigurace zásuvky".into()))?
            .clone();
        let kick = drawer_kick_bytes(cfg.drawer_pin);
        match cfg.drawer_mode.as_str() {
            "none" => Ok(()),
            "serial" => Self::write_serial_selfhealing(
                &self.drawer,
                SerialIdentity {
                    configured_port: &cfg.drawer_port,
                    vid: cfg.drawer_usb_vid,
                    pid: cfg.drawer_usb_pid,
                    serial: cfg.drawer_usb_serial.as_deref(),
                    location: cfg.drawer_usb_location.as_deref(),
                },
                cfg.drawer_baud,
                &kick,
            ),
            _ => {
                if cfg.printer_transport == "none" {
                    return Ok(());
                }
                self.write_printer_bytes(&cfg, "POS Pokladni Zasuvka", &kick).map(|_| ())
            }
        }
    }

    fn pole_display(&self, line1: &str, line2: &str) -> Result<(), HardwareError> {
        let cfg = self
            .cfg
            .read()
            .map_err(|_| HardwareError::Serial("interní chyba zámku konfigurace displeje".into()))?
            .clone();
        if cfg.pole_transport == "none" || cfg.pole_port.trim().is_empty() {
            return Ok(());
        }
        let bytes = build_pole_bytes(
            line1,
            line2,
            &cfg.pole_protocol,
            cfg.effective_pole_codepage(),
        );
        Self::write_serial_selfhealing(
            &self.pole,
            SerialIdentity {
                configured_port: &cfg.pole_port,
                vid: cfg.pole_usb_vid,
                pid: cfg.pole_usb_pid,
                serial: cfg.pole_usb_serial.as_deref(),
                location: cfg.pole_usb_location.as_deref(),
            },
            cfg.pole_baud,
            &bytes,
        )
    }

    fn reload_config(&self, cfg: &HardwareCfg) {
        if let Ok(mut w) = self.cfg.write() {
            *w = cfg.clone();
        }
        // Drop cached handles so new ports/bauds take effect on the next call.
        if let Ok(mut p) = self.pole.lock() {
            *p = None;
        }
        if let Ok(mut p) = self.printer.lock() {
            *p = None;
        }
        if let Ok(mut d) = self.drawer.lock() {
            *d = None;
        }
        tracing::info!(
            "hardware config reloaded live: printer={}({}), drawer={}({}), pole={}({}/{}), scanner={}",
            cfg.printer_transport,
            cfg.printer_port,
            cfg.drawer_mode,
            cfg.drawer_pin,
            cfg.pole_transport,
            cfg.pole_port,
            cfg.pole_protocol,
            cfg.scanner_mode
        );
    }

    fn preview(&self) -> serde_json::Value {
        let Ok(cfg) = self.cfg.read() else {
            return serde_json::json!({"adapter": "windows_shop", "error": "lock poisoned"});
        };
        serde_json::json!({
            "adapter": "windows_shop",
            "supported": true,
            "printer": {
                "transport": cfg.printer_transport,
                "port": cfg.printer_port,
                "cols": cfg.printer_cols,
                "codepage": cfg.codepage,
            },
            "drawer": {
                "mode": cfg.drawer_mode,
                "pin": cfg.drawer_pin,
                "port": cfg.drawer_port,
            },
            "pole": {
                "transport": cfg.pole_transport,
                "port": cfg.pole_port,
                "protocol": cfg.pole_protocol,
                "codepage": cfg.effective_pole_codepage(),
            },
            "scanner": {
                "mode": cfg.scanner_mode,
                "port": cfg.scanner_port,
            },
        })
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
        // P2-19: dashes -> '-', € -> 'E' (or 0x80 in Win1250), × -> 'x', quotes -> '"',
        // Vietnamese accents stripped to base ASCII, truly unmapped symbols -> '?'.
        assert_eq!(encode_czech("a—b–c€×„“", false), b"a-b-cEx\"\"".to_vec());
        assert_eq!(encode_czech("€", true), vec![0x80]);
        assert_eq!(encode_czech("Phở bò Đắk Lắk", false), b"Pho bo Dak Lak".to_vec());
        assert_eq!(encode_czech("ok😀", false), b"ok?".to_vec());
        assert_eq!(encode_czech("Abc 123\n", false), b"Abc 123\n".to_vec());
    }

    #[test]
    fn encode_ascii_fold_strips_czech_diacritics_cleanly() {
        let folded = encode_ascii_fold("Příliš žluťoučký kůň — 125 Kč");
        assert_eq!(folded, b"Prilis zlutoucky kun - 125 Kc");
        assert!(folded.iter().all(|&b| b < 0x80));
    }

    #[test]
    fn receipt_bytes_init_codepage_feed_cut_and_no_drawer_kick() {
        let bytes = build_receipt_bytes("Test Kč", "cp852");
        // ESC @ + FS . (cancel Kanji/GBK mode) + ESC t 18 (PC852)
        assert_eq!(&bytes[..7], &[0x1B, 0x40, 0x1C, b'.', 0x1B, b't', 18]);
        assert!(bytes.ends_with(&cut_bytes()), "must end with the cut command");
        for pin in [0u8, 1u8] {
            let kick = drawer_kick_bytes(pin);
            assert!(
                !bytes.windows(kick.len()).any(|w| w == kick.as_slice()),
                "print job must NEVER contain the drawer kick (C-11a)"
            );
        }
        // win1250 selects codepage 16
        let bytes_w = build_receipt_bytes("Test Kč", "win1250");
        assert_eq!(&bytes_w[..7], &[0x1B, 0x40, 0x1C, b'.', 0x1B, b't', 16]);
        // 'č' encodes differently per codepage
        assert!(bytes.contains(&0x9F)); // č in CP852
        assert!(bytes_w.contains(&0xE8)); // č in Win1250
        // ascii mode folds 'č' -> 'c' without emitting ESC t
        let bytes_a = build_receipt_bytes("Test Kč", "ascii");
        assert_eq!(&bytes_a[..4], &[0x1B, 0x40, 0x1C, b'.']);
        assert!(bytes_a.windows(7).any(|w| w == b"Test Kc"));
        // Celkem: line gets double-size bold emphasis (GS ! 0x11 + ESC E 1) and resets after
        let big = build_receipt_bytes(
            "------------------------------------------------\nCelkem:                             1077,00 CZK\n",
            "ascii",
        );
        assert!(big.windows(6).any(|w| w == [0x1D, b'!', 0x11, 0x1B, b'E', 1]));
        assert!(big.windows(6).any(|w| w == [0x1D, b'!', 0x00, 0x1B, b'E', 0]));
    }

    #[test]
    fn long_total_uses_double_height_so_it_never_wraps() {
        let line = |amount: &str| format!("{}\nK ÚHRADĚ:{amount:>23}\n", "-".repeat(32));
        let short = build_receipt_bytes(&line("5,00 Kč"), "ascii");
        assert!(short.windows(3).any(|w| w == [0x1D, b'!', 0x11]) || short.windows(3).any(|w| w == [0x1D, b'!', 0x01]));
        let long = build_receipt_bytes(&line("123456,00 Kč"), "ascii");
        assert!(long.windows(3).any(|w| w == [0x1D, b'!', 0x01]));
        assert!(!long.windows(3).any(|w| w == [0x1D, b'!', 0x11]));
    }

    #[test]
    fn drawer_kick_selects_pin2_or_pin5() {
        assert_eq!(drawer_kick_bytes(0), vec![0x1B, b'p', 0x00, 0x32, 0x78]);
        assert_eq!(drawer_kick_bytes(1), vec![0x1B, b'p', 0x01, 0x32, 0x78]);
    }

    #[test]
    fn pole_display_protocols_pad_to_20_chars_and_use_correct_framing() {
        // Epson uses ESC @ + 0x0C (not ESC 0x0C) + ESC t 18 + 20B + CRLF + 20B
        let epson = build_pole_bytes("Účtenka 1", "125,00 Kč", "epson", "cp852");
        assert_eq!(&epson[..6], &[0x1B, 0x40, 0x0C, 0x1B, b't', 18]);
        assert_eq!(epson.len(), 6 + 20 + 2 + 20);

        // CD5220 uses ESC Q A <20B> CR ESC Q B <20B> CR
        let cd = build_pole_bytes("Pečivo", "45,00 Kč", "cd5220", "ascii");
        assert!(cd.windows(3).any(|w| w == [0x1B, b'Q', b'A']));
        assert!(cd.windows(3).any(|w| w == [0x1B, b'Q', b'B']));
        assert!(cd.windows(6).any(|w| w == b"Pecivo"));

        // Aedex uses !#1 <20B> CR !#2 <20B> CR
        let aedex = build_pole_bytes("Káva", "55 Kč", "aedex", "ascii");
        assert!(aedex.starts_with(b"!#1"));
        assert!(aedex.windows(3).any(|w| w == b"!#2"));

        // Plain uses 0x0C + 20B + CRLF + 20B
        let plain = build_pole_bytes("A", "B", "plain", "ascii");
        assert_eq!(plain[0], 0x0C);
        assert_eq!(plain.len(), 1 + 20 + 2 + 20);
    }
}
