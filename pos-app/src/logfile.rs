//! Size-capped rotating log file writer (brief 05, service mode).
//!
//! Hand-rolled on purpose: NO tracing-appender crate (pure-Rust / no-new-
//! crates rule). `RotatingWriter` implements `std::io::Write` and is handed to
//! `tracing_subscriber::fmt().with_writer(...)` as a `MakeWriter` closure.
//!
//! Rotation: when pos.log would exceed `max_bytes`, pos.log -> pos.1.log,
//! pos.1.log -> pos.2.log, ... deleting anything beyond `keep` files, then
//! pos.log is reopened fresh.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Default rotation cap: 2 MB per file.
pub const DEFAULT_MAX_BYTES: u64 = 2 * 1024 * 1024;
/// Default number of rotated files kept (pos.log + pos.1.log .. pos.5.log).
pub const DEFAULT_KEEP: u32 = 5;

/// Max bytes override via env (used by the acceptance run with a tiny cap).
pub fn default_max_bytes() -> u64 {
    std::env::var("POS_LOG_MAX_BYTES")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|&n| n > 0)
        .unwrap_or(DEFAULT_MAX_BYTES)
}

/// Keep-count override via env.
pub fn default_keep() -> u32 {
    std::env::var("POS_LOG_KEEP")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|&n| n > 0)
        .unwrap_or(DEFAULT_KEEP)
}

struct WriterState {
    path: PathBuf,
    /// None only transiently inside rotate(), while pos.log is renamed.
    file: Option<File>,
    max_bytes: u64,
    keep: u32,
    written: u64,
}

impl WriterState {
    /// Shift pos.1.log -> pos.2.log ... (deleting beyond keep), then
    /// pos.log -> pos.1.log, and reopen a fresh pos.log. The pos.log handle
    /// is closed first because Windows refuses to rename an open file.
    fn rotate(&mut self) -> io::Result<()> {
        self.file = None; // close handle on pos.log
        let oldest = rotated_path(&self.path, self.keep);
        let _ = std::fs::remove_file(&oldest);
        for i in (1..self.keep).rev() {
            let from = rotated_path(&self.path, i);
            let to = rotated_path(&self.path, i + 1);
            if from.exists() {
                let _ = std::fs::rename(&from, &to);
            }
        }
        if self.path.exists() {
            std::fs::rename(&self.path, rotated_path(&self.path, 1))?;
        }
        self.file = Some(OpenOptions::new().create(true).append(true).open(&self.path)?);
        self.written = 0;
        Ok(())
    }
}

fn rotated_path(base: &Path, n: u32) -> PathBuf {
    base.with_extension(format!("{}.log", n))
}

/// Cloneable writer: each clone shares the same underlying rotating file.
#[derive(Clone)]
pub struct RotatingWriter {
    state: Arc<Mutex<WriterState>>,
}

impl RotatingWriter {
    pub fn new(path: PathBuf, max_bytes: u64, keep: u32) -> io::Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let written = file.metadata().map(|m| m.len()).unwrap_or(0);
        Ok(RotatingWriter {
            state: Arc::new(Mutex::new(WriterState { path, file: Some(file), max_bytes, keep, written })),
        })
    }
}

impl Write for RotatingWriter {
    fn write(&mut self, mut buf: &[u8]) -> io::Result<usize> {
        let total = buf.len();
        if total == 0 {
            return Ok(0);
        }
        let mut st = self
            .state
            .lock()
            .map_err(|_| io::Error::other("log writer lock poisoned"))?;
        if st.max_bytes == 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "max_bytes must be positive"));
        }
        while !buf.is_empty() {
            let room = st.max_bytes.saturating_sub(st.written);
            if room == 0 {
                st.rotate()?;
                continue;
            }
            let line_len = buf
                .iter()
                .position(|b| *b == b'\n')
                .map(|i| i + 1)
                .unwrap_or(buf.len());
            if line_len as u64 <= st.max_bytes {
                if line_len as u64 > room {
                    st.rotate()?;
                    continue;
                }
                let (head, rest) = buf.split_at(line_len);
                st.file
                    .as_mut()
                    .ok_or_else(|| io::Error::other("log file handle unavailable"))?
                    .write_all(head)?;
                st.written += line_len as u64;
                buf = rest;
                continue;
            }
            if st.written > 0 {
                st.rotate()?;
                continue;
            }
            let mut take = room.min(buf.len() as u64) as usize;
            if take < buf.len() {
                while take > 0 && buf.get(take).is_some_and(|b| (b & 0xC0) == 0x80) {
                    take -= 1;
                }
                if take == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "max_bytes is too small for a UTF-8 character",
                    ));
                }
            }
            let (head, rest) = buf.split_at(take);
            st.file
                .as_mut()
                .ok_or_else(|| io::Error::other("log file handle unavailable"))?
                .write_all(head)?;
            st.written += take as u64;
            buf = rest;
        }
        Ok(total)
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut st = self
            .state
            .lock()
            .map_err(|_| io::Error::other("log writer lock poisoned"))?;
        if let Some(f) = st.file.as_mut() {
            f.flush()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pos_logfile_test_{}_{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn rotation_keeps_size_cap_and_shifts_files() {
        let dir = temp_dir("rotate");
        let log = dir.join("pos.log");
        let mut w = RotatingWriter::new(log.clone(), 100, 3).unwrap();

        // write 250 bytes -> must rotate at least twice
        let chunk = vec![b'x'; 250];
        w.write_all(&chunk).unwrap();
        w.flush().unwrap();

        let main_size = std::fs::metadata(&log).unwrap().len();
        assert!(main_size <= 100, "pos.log must be <= max_bytes, got {main_size}");
        assert!(dir.join("pos.1.log").exists(), "pos.1.log must exist after rotation");

        // write 250 more -> pos.2.log appears
        w.write_all(&chunk).unwrap();
        w.write_all(&chunk).unwrap();
        w.flush().unwrap();
        assert!(dir.join("pos.2.log").exists(), "pos.2.log must exist after second rotation");

        // write enough to exceed keep=3: only pos.log, pos.1.log, pos.2.log, pos.3.log remain
        for _ in 0..10 {
            w.write_all(&chunk).unwrap();
        }
        w.flush().unwrap();
        assert!(dir.join("pos.3.log").exists());
        assert!(!dir.join("pos.4.log").exists(), "files beyond keep must be deleted");
        let main_size = std::fs::metadata(&log).unwrap().len();
        assert!(main_size <= 100);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn czech_utf8_rotation_preserves_lines_and_characters() {
        let dir = temp_dir("czech_utf8");
        let log = dir.join("pos.log");
        let mut w = RotatingWriter::new(log, 60, 10).unwrap();
        for i in 1..=10 {
            let line = format!("Účtenka č. {i} — úspěch\n");
            w.write_all(line.as_bytes()).unwrap();
        }
        w.flush().unwrap();

        let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        files.sort();
        assert!(files.len() > 1, "Czech writes must exercise rotation");
        let mut line_count = 0;
        for path in files {
            let content = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("{} is not valid UTF-8: {e}", path.display()));
            assert!(content.ends_with('\n'), "{} ends mid-line", path.display());
            assert!(std::fs::metadata(&path).unwrap().len() <= 60);
            for line in content.split_inclusive('\n') {
                assert!(line.ends_with('\n'));
                let text = line.strip_suffix('\n').unwrap();
                assert!(text.starts_with("Účtenka č. "), "split line: {text:?}");
                assert!(text.ends_with(" — úspěch"), "split line: {text:?}");
                line_count += 1;
            }
        }
        assert_eq!(line_count, 10);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_rotation_below_cap() {
        let dir = temp_dir("norotate");
        let log = dir.join("pos.log");
        let mut w = RotatingWriter::new(log.clone(), 1000, 5).unwrap();
        w.write_all(b"hello").unwrap();
        w.flush().unwrap();
        assert_eq!(std::fs::metadata(&log).unwrap().len(), 5);
        assert!(!dir.join("pos.1.log").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
