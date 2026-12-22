# 16 · F16 (P2) — A broken update is installed again every night

## Problem

The watchdog writes the list of bad versions with Windows PowerShell 5.1, which adds an invisible mark at the start of the file. The app cannot read such a file, thinks the list is empty, and installs the bad version again.

## Result

The app ignores the mark, and the watchdog stops writing it.

## Know this first

The Rust half is covered by a test. The `watchdog.ps1` line was **not run on Windows**.

## Before you start

- Brief 15 is finished and committed.
- `git status --short` prints nothing.

## Files

- `deploy/watchdog.ps1`
- `pos-app/src/updater.rs`

## Step 1 — make the 5 edits

Easiest way (check first, then apply):

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F16
```

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F16 --apply
```

If Python is not available, do the edits by hand, exactly as listed under **Edits** at the end of this file. If anything prints `STOP`, stop and report it.

## Step 2 — run the checks

```bash
cargo test -p pos
```

Expected: `test result: ok. 149 passed; 0 failed`. (Linux needs the package `libudev-dev`.)

## Step 3 — try it

**Windows check (required before release):** in *Windows PowerShell* (not PowerShell 7) run the lines below. The first number must be `123` (the character `{`), not `239`.

```powershell
$t = "$env:TEMP\q.json"; [IO.File]::WriteAllText($t, '{"a":1}', (New-Object System.Text.UTF8Encoding($false))); [IO.File]::ReadAllBytes($t)[0]
```

## Step 4 — commit

```bash
git add -A
```

```bash
git commit -m "Fix F16: A broken update is installed again every night"
```

## Do NOT

- Do not change any other file, and do not "clean up" nearby code.
- Do not edit, skip or delete a failing test. If a test fails, stop and report its full output.

---

## Edits

Each FIND text occurs exactly once in the file. Copy every character, including spaces.

#### Edit 1 — `deploy/watchdog.ps1`

FIND:

`````text
            updated_at       = (Get-Date).ToString("yyyy-MM-ddTHH:mm:ssK")
        } | ConvertTo-Json -Depth 4
        $tmp = "$quarantine.tmp"
        Set-Content -LiteralPath $tmp -Value $payload -Encoding UTF8
        Move-Item -LiteralPath $tmp -Destination $quarantine -Force
        Write-WatchdogLog "quarantined failed update version $tag ($reason)"
    } catch {
`````

REPLACE WITH:

`````text
            updated_at       = (Get-Date).ToString("yyyy-MM-ddTHH:mm:ssK")
        } | ConvertTo-Json -Depth 4
        $tmp = "$quarantine.tmp"
        # UTF-8 WITHOUT byte-order mark (Set-Content -Encoding UTF8 would add one).
        [IO.File]::WriteAllText($tmp, $payload, (New-Object System.Text.UTF8Encoding($false)))
        Move-Item -LiteralPath $tmp -Destination $quarantine -Force
        Write-WatchdogLog "quarantined failed update version $tag ($reason)"
    } catch {
`````

#### Edit 2 — `pos-app/src/updater.rs`

FIND:

`````text
    exe_dir().join(QUARANTINE)
}

fn normalize_version_tag(tag: &str) -> String {
    tag.trim().trim_start_matches(['v', 'V']).to_ascii_lowercase()
}
`````

REPLACE WITH:

`````text
    exe_dir().join(QUARANTINE)
}

/// watchdog.ps1 runs in Windows PowerShell 5.1, whose UTF-8 files start with an
/// invisible byte-order mark that serde_json rejects.
fn parse_json_file_text(text: &str) -> Result<Value, serde_json::Error> {
    serde_json::from_str(text.trim_start_matches('\u{feff}'))
}

fn normalize_version_tag(tag: &str) -> String {
    tag.trim().trim_start_matches(['v', 'V']).to_ascii_lowercase()
}
`````

#### Edit 3 — `pos-app/src/updater.rs`

FIND:

`````text
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(v) = serde_json::from_str::<Value>(&text) else {
        return false;
    };
    let wanted = normalize_version_tag(tag);
`````

REPLACE WITH:

`````text
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    let Ok(v) = parse_json_file_text(&text) else {
        return false;
    };
    let wanted = normalize_version_tag(tag);
`````

#### Edit 4 — `pos-app/src/updater.rs`

FIND:

`````text
    }
    let mut tags: Vec<String> = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| {
            v["quarantined_tags"].as_array().map(|a| {
                a.iter()
`````

REPLACE WITH:

`````text
    }
    let mut tags: Vec<String> = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| parse_json_file_text(&t).ok())
        .and_then(|v| {
            v["quarantined_tags"].as_array().map(|a| {
                a.iter()
`````

#### Edit 5 — `pos-app/src/updater.rs`

FIND:

`````text
        assert!(is_quarantined_at(&qpath, "0.3.1"));
        assert!(!is_quarantined_at(&qpath, "v0.3.2"));

        let _ = std::fs::remove_dir_all(&dir);
    }
`````

REPLACE WITH:

`````text
        assert!(is_quarantined_at(&qpath, "0.3.1"));
        assert!(!is_quarantined_at(&qpath, "v0.3.2"));

        // Same file as written by Windows PowerShell 5.1 (with byte-order mark).
        std::fs::write(&qpath, "\u{feff}{\"quarantined_tags\":[\"v0.4.0\"]}").unwrap();
        assert!(is_quarantined_at(&qpath, "v0.4.0"));
        quarantine_tag_at(&qpath, "v0.4.1", "x").unwrap();
        assert!(is_quarantined_at(&qpath, "v0.4.0"), "older entry must be kept");

        let _ = std::fs::remove_dir_all(&dir);
    }
`````
