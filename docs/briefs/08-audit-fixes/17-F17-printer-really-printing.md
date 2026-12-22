# 17 · F17 (P2) — "Printed" is reported when the printer is off or out of paper

## Problem

Windows accepts a job even for a dead printer. The register says OK, no receipt comes out, and hours later old receipts print and the drawer may pop open.

## Result

Before printing, ask Windows for the printer status. If it is off, out of paper, open, paused or 3+ jobs are waiting, report an error and do not queue the job.

## Know this first

- The decision logic is covered by a test. The part that calls Windows was **only type-checked, never compiled or run on Windows**.
- Some cheap printer drivers always report "OK". For those this brief changes nothing.

## Before you start

- Brief 16 is finished and committed.
- `git status --short` prints nothing.

## Files

- `pos-app/src/hardware/winspool.rs`

## Step 1 — make the 5 edits

Easiest way (check first, then apply):

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F17
```

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F17 --apply
```

If Python is not available, do the edits by hand, exactly as listed under **Edits** at the end of this file. If anything prints `STOP`, stop and report it.

## Step 2 — run the checks

```bash
cargo test -p pos
```

Expected: `test result: ok. 150 passed; 0 failed`. (Linux needs the package `libudev-dev`.)

## Step 3 — try it

**Windows check (required, do not merge without it):**

```powershell
cargo test -p pos winspool
```

```powershell
cargo build -p pos --release
```

Then with the real USB receipt printer: (1) normal sale prints; (2) two quick sales both print; (3) open the lid or remove the paper → the sale shows "Vytisknout účtenku"; (4) switch the printer off, sell, switch it on → no old receipt comes out, and the "Vytisknout účtenku" button works.

If (1) or (2) fails, revert this brief and report the exact message.

## Step 4 — commit

```bash
git add -A
```

```bash
git commit -m "Fix F17: Printed is reported when the printer is off or out of paper"
```

## Do NOT

- Do not change any other file, and do not "clean up" nearby code.
- Do not edit, skip or delete a failing test. If a test fails, stop and report its full output.

---

## Edits

Each FIND text occurs exactly once in the file. Copy every character, including spaces.

#### Edit 1 — `pos-app/src/hardware/winspool.rs`

FIND:

`````text
    pos_hints.iter().any(|k| hay.contains(k))
}

#[cfg(windows)]
mod imp {
    use super::{is_likely_pos_printer, HardwareError, WindowsPrinterInfo};
`````

REPLACE WITH:

`````text
    pos_hints.iter().any(|k| hay.contains(k))
}

/// Jobs already waiting in the Windows queue that mean "nothing is printing".
#[allow(dead_code)]
const MAX_WAITING_JOBS: u32 = 3;

/// Decide from Windows' own printer status whether a new job would only pile up
/// in the queue. Bits are PRINTER_STATUS_* / PRINTER_ATTRIBUTE_* from winspool.h.
#[allow(dead_code)]
pub fn printer_problem(status: u32, attributes: u32, waiting_jobs: u32) -> Option<String> {
    const CHECKS: [(u32, &str); 7] = [
        (0x0000_0010, "došel papír"),
        (0x0000_0008, "zasekl se papír"),
        (0x0040_0000, "je otevřený kryt"),
        (0x0000_0080, "tiskárna je vypnutá nebo odpojená"),
        (0x0000_1000, "tiskárna není dostupná"),
        (0x0000_0001, "tisk je pozastavený"),
        (0x0000_0002, "tiskárna hlásí chybu"),
    ];
    if let Some((_, msg)) = CHECKS.iter().find(|(bit, _)| status & bit != 0) {
        return Some((*msg).to_string());
    }
    if attributes & 0x0000_0400 != 0 {
        return Some("tiskárna je vypnutá nebo odpojená".into());
    }
    if waiting_jobs >= MAX_WAITING_JOBS {
        return Some(format!("tiskárna netiskne — ve frontě čeká {waiting_jobs} úloh"));
    }
    None
}

#[cfg(windows)]
mod imp {
    use super::{is_likely_pos_printer, HardwareError, WindowsPrinterInfo};
`````

#### Edit 2 — `pos-app/src/hardware/winspool.rs`

FIND:

`````text
            pc_returned: *mut u32,
        ) -> i32;
        fn GetDefaultPrinterW(psz_buffer: *mut u16, pcch_buffer: *mut u32) -> i32;
        fn OpenPrinterW(
            p_printer_name: *const u16,
            ph_printer: *mut *mut c_void,
`````

REPLACE WITH:

`````text
            pc_returned: *mut u32,
        ) -> i32;
        fn GetDefaultPrinterW(psz_buffer: *mut u16, pcch_buffer: *mut u32) -> i32;
        fn GetPrinterW(
            h_printer: *mut c_void,
            level: u32,
            p_printer: *mut u8,
            cb_buf: u32,
            pcb_needed: *mut u32,
        ) -> i32;
        fn OpenPrinterW(
            p_printer_name: *const u16,
            ph_printer: *mut *mut c_void,
`````

#### Edit 3 — `pos-app/src/hardware/winspool.rs`

FIND:

`````text
        out
    }

    struct PrinterGuard(*mut c_void);
    impl Drop for PrinterGuard {
        fn drop(&mut self) {
`````

REPLACE WITH:

`````text
        out
    }

    /// Windows' current view of an opened printer; None when it cannot be read
    /// (then we print anyway, as before).
    fn read_printer_problem(handle: *mut c_void) -> Option<String> {
        let mut needed: u32 = 0;
        unsafe { GetPrinterW(handle, 2, std::ptr::null_mut(), 0, &mut needed) };
        if needed == 0 {
            return None;
        }
        let words = (needed as usize + std::mem::size_of::<usize>() - 1) / std::mem::size_of::<usize>();
        let mut buf = vec![0usize; words];
        let ok = unsafe {
            GetPrinterW(
                handle,
                2,
                buf.as_mut_ptr() as *mut u8,
                (buf.len() * std::mem::size_of::<usize>()) as u32,
                &mut needed,
            )
        };
        if ok == 0 {
            return None;
        }
        let info = unsafe { &*(buf.as_ptr() as *const PrinterInfo2W) };
        super::printer_problem(info.status, info.attributes, info.c_jobs)
    }

    struct PrinterGuard(*mut c_void);
    impl Drop for PrinterGuard {
        fn drop(&mut self) {
`````

#### Edit 4 — `pos-app/src/hardware/winspool.rs`

FIND:

`````text
        }
        let _guard = PrinterGuard(handle);

        let mut wide_doc = to_wide(doc_name);
        let mut wide_raw = to_wide("RAW");
        let doc = DocInfo1W {
`````

REPLACE WITH:

`````text
        }
        let _guard = PrinterGuard(handle);

        // A job queued on a dead printer would report success now and come out
        // (or pop the drawer) hours later. Refuse it and tell the cashier.
        if let Some(problem) = read_printer_problem(handle) {
            return Err(HardwareError::Spooler(format!("'{printer_name}': {problem}")));
        }

        let mut wide_doc = to_wide(doc_name);
        let mut wide_raw = to_wide("RAW");
        let doc = DocInfo1W {
`````

#### Edit 5 — `pos-app/src/hardware/winspool.rs`

FIND:

`````text
mod tests {
    use super::*;

    #[test]
    fn likely_pos_printer_identifies_thermal_and_ignores_pdf() {
        assert!(is_likely_pos_printer("EPSON TM-T20III Receipt", "USB001", "EPSON Advanced Printer Driver"));
`````

REPLACE WITH:

`````text
mod tests {
    use super::*;

    #[test]
    fn printer_problem_detects_dead_printer_but_allows_normal_queue() {
        assert_eq!(printer_problem(0, 0, 0), None);
        assert_eq!(printer_problem(0x400, 0, 2), None); // PRINTING, two quick receipts
        assert!(printer_problem(0x10, 0, 0).unwrap().contains("papír"));
        assert!(printer_problem(0x80, 0, 0).unwrap().contains("vypnutá"));
        assert!(printer_problem(0, 0x400, 0).unwrap().contains("vypnutá"));
        assert!(printer_problem(0, 0, 3).unwrap().contains("ve frontě"));
    }

    #[test]
    fn likely_pos_printer_identifies_thermal_and_ignores_pdf() {
        assert!(is_likely_pos_printer("EPSON TM-T20III Receipt", "USB001", "EPSON Advanced Printer Driver"));
`````
