# 18 · F18 (P2) — Shops that switch the PC off at night never get updates, and nobody knows

## Problem

Updates install only between 03:00 and 05:00. The documentation promises "or on first boot", which is not true. The rule itself is deliberate and protected by a test.

## Result

Correct the documentation. After 7 days of waiting, show a warning in `/admin` and e-mail the owner: "nechte dnes počítač zapnutý přes noc".

## Before you start

- Brief 17 is finished and committed.
- `git status --short` prints nothing.

## Files

- `README.md`
- `docs/AGENTIC_OPS.md`
- `pos-app/config.toml`
- `pos-app/src/ops.rs`
- `pos-app/src/updater.rs`
- `pos-app/src/web/static/admin.html`

## Step 1 — make the 6 edits

Easiest way (check first, then apply):

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F18
```

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F18 --apply
```

If Python is not available, do the edits by hand, exactly as listed under **Edits** at the end of this file. If anything prints `STOP`, stop and report it.

## Step 2 — run the checks

```bash
cargo test -p pos
```

Expected: `test result: ok. 150 passed; 0 failed`. (Linux needs the package `libudev-dev`.)

## Step 3 — commit

```bash
git add -A
```

```bash
git commit -m "Fix F18: Shops that switch the PC off at night never get updates, and nobody knows"
```

## Do NOT

- Do not change any other file, and do not "clean up" nearby code.
- Do not change `should_apply_auto_update()` or its test. Updates during the day are forbidden.
- Do not edit, skip or delete a failing test. If a test fails, stop and report its full output.

---

## Edits

Each FIND text occurs exactly once in the file. Copy every character, including spaces.

#### Edit 1 — `README.md`

FIND:

`````text
- `cloud.auto_update` defaults to **true** — `pos.exe` checks GitHub Releases every
  6 hours, downloads and SHA-256-verifies into `pos.exe.new` in the background, and
  only swaps + restarts inside the overnight maintenance window (`03:00–05:00`, or
  on first boot with 0 sales today). It never swaps mid-day during service.
- Release flow: bump `pos-app/Cargo.toml` version → push a `vX.Y.Z` tag → GitHub
  Actions builds `pos.exe` + `SHA256SUMS` and publishes a GitHub Release
  (pre-releases like `vX.Y.Z-rc1` are ignored by the app so you can test on
`````

REPLACE WITH:

`````text
- `cloud.auto_update` defaults to **true** — `pos.exe` checks GitHub Releases every
  6 hours, downloads and SHA-256-verifies into `pos.exe.new` in the background, and
  only swaps + restarts inside the overnight maintenance window (`03:00–05:00`).
  It never swaps during opening hours, so **the PC must stay on overnight** at
  least once after a release; the owner gets an e-mail after 7 days of waiting.
- Release flow: bump `pos-app/Cargo.toml` version → push a `vX.Y.Z` tag → GitHub
  Actions builds `pos.exe` + `SHA256SUMS` and publishes a GitHub Release
  (pre-releases like `vX.Y.Z-rc1` are ignored by the app so you can test on
`````

#### Edit 2 — `docs/AGENTIC_OPS.md`

FIND:

`````text
   restarts the process if it dies. SQLite WAL recovery is already automatic.
   Install script: one `.ps1` run as admin, part of the handoff folder.
4. **Maintenance-window updates**: ops loop checks for releases, downloads and
   verifies them in the background, applies only between 03:00–05:00 local (or
   on next manual restart). `/admin` shows "update ready, applies tonight".
   Mid-day behavior unchanged: never swap the binary while trading.
5. **Remote visibility for the operator (you)**: cloud sidecar dashboard —
   health pings, last backup, EET outbox depth, update status. The shop PC
`````

REPLACE WITH:

`````text
   restarts the process if it dies. SQLite WAL recovery is already automatic.
   Install script: one `.ps1` run as admin, part of the handoff folder.
4. **Maintenance-window updates**: ops loop checks for releases, downloads and
   verifies them in the background, applies only between 03:00–05:00 local
   (never on a restart during the day). `/admin` shows "update ready, applies tonight".
   Mid-day behavior unchanged: never swap the binary while trading.
5. **Remote visibility for the operator (you)**: cloud sidecar dashboard —
   health pings, last backup, EET outbox depth, update status. The shop PC
`````

#### Edit 3 — `pos-app/config.toml`

FIND:

`````text
health_interval_secs = 300
auto_update = true               # OTA self-update from GitHub Releases
                                 # (repo is hardcoded in src/updater.rs as GITHUB_REPO)
                                 # Stages in the background; swaps only inside the [ops]
                                 # maintenance window (03:00–05:00) or on first boot with
                                 # 0 sales today, with watchdog restart + auto-rollback.

[ops]
# Maintenance window (local time, HH:MM, end exclusive, overnight wrap allowed):
`````

REPLACE WITH:

`````text
health_interval_secs = 300
auto_update = true               # OTA self-update from GitHub Releases
                                 # (repo is hardcoded in src/updater.rs as GITHUB_REPO)
                                 # Stages in the background; swaps ONLY inside the [ops]
                                 # maintenance window (03:00–05:00), so the PC must stay
                                 # on overnight. Watchdog restart + auto-rollback.

[ops]
# Maintenance window (local time, HH:MM, end exclusive, overnight wrap allowed):
`````

#### Edit 4 — `pos-app/src/ops.rs`

FIND:

`````text
            }
        }

        // 3. apply the staged, verified update ONLY inside the scheduled
        //    maintenance window when the register is idle (never during opening hours).
        if auto_update && crate::updater::has_staged() {
`````

REPLACE WITH:

`````text
            }
        }

        // 2b. The PC is probably switched off every night: ask for one night on.
        if auto_update {
            if let Some(days) = crate::updater::staged_waiting_days().filter(|d| *d >= 7) {
                let msg = format!(
                    "aktualizace čeká už {days} dní — nechte dnes počítač zapnutý přes noc"
                );
                set_status(&state, "update_staged", "warn", None, &msg);
                let dedup_key = format!("update_waiting_{}", &today[..7]);
                crate::mailer::send_owner_alert_once(
                    &state,
                    &dedup_key,
                    "Pokladna: nechte dnes počítač zapnutý přes noc",
                    &format!("Stav: {msg}.\n\nAktualizace se nainstaluje sama mezi 3. a 5. hodinou ráno."),
                )
                .await;
            }
        }

        // 3. apply the staged, verified update ONLY inside the scheduled
        //    maintenance window when the register is idle (never during opening hours).
        if auto_update && crate::updater::has_staged() {
`````

#### Edit 5 — `pos-app/src/updater.rs`

FIND:

`````text
    staged_path().exists()
}

/// Download the asset of `release`, verify its sha256, write it to
/// `<exe>.new` and write the pending-update marker — WITHOUT swapping.
/// Returns the release tag.
`````

REPLACE WITH:

`````text
    staged_path().exists()
}

/// Whole days the downloaded update has been waiting for a night with the PC on.
pub fn staged_waiting_days() -> Option<u64> {
    let modified = std::fs::metadata(staged_path()).ok()?.modified().ok()?;
    let age = std::time::SystemTime::now().duration_since(modified).ok()?;
    Some(age.as_secs() / 86_400)
}

/// Download the asset of `release`, verify its sha256, write it to
/// `<exe>.new` and write the pending-update marker — WITHOUT swapping.
/// Returns the release tag.
`````

#### Edit 6 — `pos-app/src/web/static/admin.html`

FIND:

`````text
  last_health: "Poslední health ping",
  last_sales_push: "Poslední souhrn tržeb",
  last_update_check: "Poslední kontrola aktualizace",
  last_mail: "Poslední e-mail účetní",
  mail_queue: "Fronta účetních e-mailů",
};
`````

REPLACE WITH:

`````text
  last_health: "Poslední health ping",
  last_sales_push: "Poslední souhrn tržeb",
  last_update_check: "Poslední kontrola aktualizace",
  update_staged: "Připravená aktualizace",
  last_mail: "Poslední e-mail účetní",
  mail_queue: "Fronta účetních e-mailů",
};
`````
