# 23 · F26 (P1) — Installer probably does not run in the PowerShell built into Windows

## Problem

The scripts are saved as UTF-8 without a byte-order mark. The PowerShell built into Windows (5.1) then reads them in the old Czech encoding, where the long dash `—` turns into a character that ends a text string. The script should fail with a parse error before it does anything. PowerShell 7 is not affected.

## Result

All four scripts start with the mark. A test makes sure it never gets lost again.

## Know this first

- Found from the file bytes, **not run on Windows**.
- The REPLACE text of edits 1 to 4 starts with an **invisible character**, so use the script in step 1. By hand: open each `.ps1` file in VS Code → click `UTF-8` in the bottom bar → "Save with Encoding" → "UTF-8 with BOM". The test tells you if one is missing.

## Before you start

- Brief 22 is finished and committed.
- `git status --short` prints nothing.

## Files

- `deploy/audit.ps1`
- `deploy/install.ps1`
- `deploy/uninstall.ps1`
- `deploy/watchdog.ps1`
- `pos-app/src/updater.rs`

## Step 1 — make the 5 edits

Easiest way (check first, then apply):

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F26
```

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F26 --apply
```

If Python is not available, do the edits by hand, exactly as listed under **Edits** at the end of this file. If anything prints `STOP`, stop and report it.

## Step 2 — run the checks

```bash
cargo test -p pos
```

Expected: `test result: ok. 152 passed; 0 failed`. (Linux needs the package `libudev-dev`.)

## Step 3 — try it

**Windows check (required before release):** in *Windows PowerShell* (blue icon, not PowerShell 7) run in the repository folder. Expected: no output.

```powershell
Get-ChildItem deploy\*.ps1 | ForEach-Object { $e = $null; [void][Management.Automation.Language.Parser]::ParseFile($_.FullName, [ref]$null, [ref]$e); $e }
```

## Step 4 — commit

```bash
git add -A
```

```bash
git commit -m "Fix F26: Installer probably does not run in the PowerShell built into Windows"
```

## Do NOT

- Do not change any other file, and do not "clean up" nearby code.
- Do not edit, skip or delete a failing test. If a test fails, stop and report its full output.

---

## Edits

Each FIND text occurs exactly once in the file. Copy every character, including spaces.

#### Edit 1 — `deploy/audit.ps1`

FIND:

`````text
# Audit prodejního PC — sběr faktů (spustit na prodejním PC)
# Audit collector — run on the shop PC (PowerShell, no admin strictly needed
# for most checks; run as Administrator for the complete picture).
#
`````

REPLACE WITH:

`````text
﻿# Audit prodejního PC — sběr faktů (spustit na prodejním PC)
# Audit collector — run on the shop PC (PowerShell, no admin strictly needed
# for most checks; run as Administrator for the complete picture).
#
`````

#### Edit 2 — `deploy/install.ps1`

FIND:

`````text
# POS Windows Scheduled Task — install. Run as Administrator from C:\POS.
# Instalace POS jako naplánované úlohy Windows. Spustit jako Administrátor z C:\POS.
#
# Co skript udělá / What this script does:
`````

REPLACE WITH:

`````text
﻿# POS Windows Scheduled Task — install. Run as Administrator from C:\POS.
# Instalace POS jako naplánované úlohy Windows. Spustit jako Administrátor z C:\POS.
#
# Co skript udělá / What this script does:
`````

#### Edit 3 — `deploy/uninstall.ps1`

FIND:

`````text
# POS Windows Scheduled Task — uninstall. Run as Administrator.
# Odinstalace naplánované úlohy POS (a případné staré sc.exe služby).
# Spustit jako Administrátor.
$ErrorActionPreference = "Continue"
`````

REPLACE WITH:

`````text
﻿# POS Windows Scheduled Task — uninstall. Run as Administrator.
# Odinstalace naplánované úlohy POS (a případné staré sc.exe služby).
# Spustit jako Administrátor.
$ErrorActionPreference = "Continue"
`````

#### Edit 4 — `deploy/watchdog.ps1`

FIND:

`````text
# POS Windows watchdog — keeps C:\POS\pos.exe running, handles planned
# restarts (exit code 42 from OTA updates or /admin restart), confirms new
# OTA versions only after verifying both /api/ready (SQLite + version) and /
# (cashier UI), and automatically rolls back + quarantines any failing version.
`````

REPLACE WITH:

`````text
﻿# POS Windows watchdog — keeps C:\POS\pos.exe running, handles planned
# restarts (exit code 42 from OTA updates or /admin restart), confirms new
# OTA versions only after verifying both /api/ready (SQLite + version) and /
# (cashier UI), and automatically rolls back + quarantines any failing version.
`````

#### Edit 5 — `pos-app/src/updater.rs`

FIND:

`````text
        assert_eq!(parse_version("nonsense"), None);
    }

    #[test]
    fn sha256_mismatch_refuses() {
        let bytes = b"pos-binary-bytes";
`````

REPLACE WITH:

`````text
        assert_eq!(parse_version("nonsense"), None);
    }

    /// Windows PowerShell 5.1 reads a .ps1 file without a byte-order mark as ANSI.
    /// The dashes in Czech texts then turn into quotes and the script cannot run.
    #[test]
    fn windows_scripts_start_with_utf8_byte_order_mark() {
        let deploy = Path::new(env!("CARGO_MANIFEST_DIR")).join("../deploy");
        for name in ["install.ps1", "uninstall.ps1", "watchdog.ps1", "audit.ps1"] {
            let bytes = std::fs::read(deploy.join(name)).unwrap();
            assert!(
                bytes.starts_with(&[0xEF, 0xBB, 0xBF]),
                "{name} must be saved as UTF-8 WITH byte-order mark"
            );
        }
    }

    #[test]
    fn sha256_mismatch_refuses() {
        let bytes = b"pos-binary-bytes";
`````
