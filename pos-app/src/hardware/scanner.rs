//! Barcode scanner hub: receives scans from optional serial (COM / USB-VCP)
//! laser scanners in a background thread and serves them to the browser via
//! `/api/scanner/poll`.
//!
//! Note: 99% of USB laser scanners operate in USB-HID Keyboard Wedge mode and
//! are captured directly in `app.js` / `admin.html` without touching this
//! serial reader. This hub seamlessly covers the remaining RS-232 / USB-VCP
//! laser scanners (Honeywell/Zebra/Datalogic/Virtuos in serial mode).

use crate::config::HardwareCfg;
use crate::hardware::discovery::{resolve_serial_port_strict, SerialIdentity};
use serde::Serialize;
use std::collections::VecDeque;
use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast;

const RECENT_CAP: usize = 32;

#[derive(Debug, Clone, Serialize)]
pub struct ScannedEvent {
    pub seq: u64,
    pub code: String,
    pub source: String,
    pub ts: String,
}

pub struct ScannerHub {
    tx: broadcast::Sender<ScannedEvent>,
    recent: Mutex<VecDeque<ScannedEvent>>,
    next_seq: AtomicU64,
    worker_stop: Mutex<Option<Arc<AtomicBool>>>,
}

impl ScannerHub {
    pub fn new() -> Arc<Self> {
        let (tx, _) = broadcast::channel(64);
        Arc::new(ScannerHub {
            tx,
            recent: Mutex::new(VecDeque::with_capacity(RECENT_CAP)),
            next_seq: AtomicU64::new(1),
            worker_stop: Mutex::new(None),
        })
    }

    /// Record a scanned barcode and wake any waiting long-poll clients.
    pub fn publish(&self, raw_code: &str, source: &str) -> Option<ScannedEvent> {
        let code = sanitize_barcode(raw_code)?;
        let seq = self.next_seq.fetch_add(1, Ordering::SeqCst);
        let ev = ScannedEvent {
            seq,
            code,
            source: source.to_string(),
            ts: crate::db::now_rfc3339(),
        };
        {
            if let Ok(mut q) = self.recent.lock() {
                if q.len() >= RECENT_CAP {
                    q.pop_front();
                }
                q.push_back(ev.clone());
            }
        }
        let _ = self.tx.send(ev.clone());
        Some(ev)
    }

    pub fn last_seq(&self) -> u64 {
        self.next_seq.load(Ordering::SeqCst).saturating_sub(1)
    }

    /// Return events strictly newer than `after_seq`, waiting up to `wait_ms`
    /// if none are queued yet.
    pub async fn poll_since(&self, after_seq: u64, wait_ms: u64) -> (Vec<ScannedEvent>, u64) {
        // Subscribe BEFORE checking the buffer so no scan is lost in between.
        let mut rx = self.tx.subscribe();
        let immediate = self.events_after(after_seq);
        if !immediate.is_empty() || wait_ms == 0 {
            let last = immediate.last().map(|e| e.seq).unwrap_or_else(|| self.last_seq());
            return (immediate, last);
        }

        let wait = Duration::from_millis(wait_ms.min(25_000));
        let _ = tokio::time::timeout(wait, rx.recv()).await;
        let out = self.events_after(after_seq);
        let last = out.last().map(|e| e.seq).unwrap_or_else(|| self.last_seq());
        (out, last)
    }

    fn events_after(&self, after_seq: u64) -> Vec<ScannedEvent> {
        let Ok(q) = self.recent.lock() else {
            return Vec::new();
        };
        q.iter().filter(|e| e.seq > after_seq).cloned().collect()
    }

    /// Start, restart, or stop the background serial barcode reader thread to
    /// match `cfg.scanner_mode` / `cfg.scanner_port`.
    pub fn reconfigure(self: &Arc<Self>, cfg: &HardwareCfg, enabled: bool) {
        // Stop any running worker first.
        if let Ok(mut slot) = self.worker_stop.lock() {
            if let Some(flag) = slot.take() {
                flag.store(true, Ordering::SeqCst);
            }
        }
        if !enabled || cfg.scanner_mode != "serial" || cfg.scanner_port.trim().is_empty() {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        if let Ok(mut slot) = self.worker_stop.lock() {
            *slot = Some(stop.clone());
        }
        let hub = self.clone();
        let port = cfg.scanner_port.clone();
        let baud = cfg.scanner_baud.max(1200);
        let vid = cfg.scanner_usb_vid;
        let pid = cfg.scanner_usb_pid;
        let serial = cfg.scanner_usb_serial.clone();
        let location = cfg.scanner_usb_location.clone();

        std::thread::Builder::new()
            .name("pos-serial-scanner".into())
            .spawn(move || {
                serial_reader_loop(hub, stop, port, baud, vid, pid, serial, location);
            })
            .ok();
    }
}

/// Trim CR/LF and non-printable control characters from a scanned barcode.
pub fn sanitize_barcode(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    if cleaned.len() < 3 || cleaned.len() > 64 {
        return None;
    }
    Some(cleaned)
}

fn serial_reader_loop(
    hub: Arc<ScannerHub>,
    stop: Arc<AtomicBool>,
    configured_port: String,
    baud: u32,
    vid: Option<u16>,
    pid: Option<u16>,
    usb_serial: Option<String>,
    usb_location: Option<String>,
) {
    tracing::info!("serial barcode scanner worker started for {configured_port} @ {baud}");
    let mut line = String::new();
    let mut buf = [0u8; 128];

    while !stop.load(Ordering::SeqCst) {
        let Ok(port_name) = resolve_serial_port_strict(SerialIdentity {
            configured_port: &configured_port,
            vid,
            pid,
            serial: usb_serial.as_deref(),
            location: usb_location.as_deref(),
        }) else {
            for _ in 0..8 {
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
            continue;
        };
        let Ok(mut port) = serialport::new(&port_name, baud)
            .timeout(Duration::from_millis(250))
            .open()
        else {
            // Back off cleanly when unplugged; check stop flag frequently.
            for _ in 0..8 {
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
            continue;
        };

        tracing::info!("serial barcode scanner connected on {port_name}");
        line.clear();
        while !stop.load(Ordering::SeqCst) {
            match port.read(&mut buf) {
                Ok(n) if n > 0 => {
                    for &b in buf.get(..n).unwrap_or(&[]) {
                        if b == b'\r' || b == b'\n' || b == b'\t' {
                            if !line.is_empty() {
                                let code = std::mem::take(&mut line);
                                hub.publish(&code, &format!("serial:{port_name}"));
                            }
                        } else if (0x20..0x7F).contains(&b) && line.len() < 64 {
                            line.push(b as char);
                        }
                    }
                }
                Ok(_) => {}
                Err(ref e) if e.kind() == std::io::ErrorKind::TimedOut => {
                    // Some scanners don't append CR/LF — flush after a short idle gap.
                    if line.len() >= 6 {
                        let code = std::mem::take(&mut line);
                        hub.publish(&code, &format!("serial:{port_name}"));
                    }
                }
                Err(e) => {
                    tracing::warn!("serial barcode scanner error on {port_name}, will reconnect: {e}");
                    break;
                }
            }
        }
    }
    tracing::info!("serial barcode scanner worker stopped");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_barcode_strips_crlf_and_rejects_noise() {
        assert_eq!(sanitize_barcode("8594001234567\r\n"), Some("8594001234567".into()));
        assert_eq!(sanitize_barcode("  ABC-123  "), Some("ABC-123".into()));
        assert_eq!(sanitize_barcode("12"), None);
        assert_eq!(sanitize_barcode("\r\n"), None);
    }

    #[tokio::test]
    async fn hub_publishes_and_polls_in_order() {
        let hub = ScannerHub::new();
        assert_eq!(hub.last_seq(), 0);
        let e1 = hub.publish("8594001234567\r\n", "serial:COM5").unwrap();
        let e2 = hub.publish("4006381333931", "serial:COM5").unwrap();
        assert_eq!(e1.seq, 1);
        assert_eq!(e2.seq, 2);

        let (events, last) = hub.poll_since(0, 0).await;
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].code, "8594001234567");
        assert_eq!(events[1].code, "4006381333931");
        assert_eq!(last, 2);

        let (events2, last2) = hub.poll_since(1, 0).await;
        assert_eq!(events2.len(), 1);
        assert_eq!(events2[0].code, "4006381333931");
        assert_eq!(last2, 2);
    }
}
