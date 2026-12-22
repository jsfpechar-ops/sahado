# 24 · F22 (P2) — Any Windows user can replace the program or read the passwords

## Problem

The register runs as SYSTEM from `C:\POS`, and the installer never tightens the folder permissions. A normal user may be able to swap `pos.exe` or read the passwords in `settings_overrides.json`.

## Result

The installer gives `C:\POS` to SYSTEM and administrators only. Users may only read `pos.exe`, because the desktop icon comes from it.

## Know this first

**Not run on Windows.** Do the check below on a test PC first, never first in the shop.

## Before you start

- Brief 23 is finished and committed.
- `git status --short` prints nothing.

## Files

- `deploy/install.ps1`

## Step 1 — make the 2 edits

Easiest way (check first, then apply):

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F22
```

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F22 --apply
```

If Python is not available, do the edits by hand, exactly as listed under **Edits** at the end of this file. If anything prints `STOP`, stop and report it.

## Step 2 — run the checks

There is no automatic test for this script. On Windows, check that it at least parses. Expected: no output.

```powershell
$e = $null; [void][Management.Automation.Language.Parser]::ParseFile((Resolve-Path deploy\install.ps1), [ref]$null, [ref]$e); $e
```

## Step 3 — try it

**Windows check (required, do not merge without it):**

1. Run `install.ps1` as administrator on a test PC. No red text.
2. `icacls C:\POS` lists only SYSTEM and Administrators.
3. Log in as a normal user: the desktop icon has its picture and opens the register, a sale works, and `type C:\POS\settings_overrides.json` says access denied.
4. Restart the PC → the register starts by itself.
5. Run `install.ps1` a second time → still works.

## Step 4 — commit

```bash
git add -A
```

```bash
git commit -m "Fix F22: Any Windows user can replace the program or read the passwords"
```

## Do NOT

- Do not change any other file, and do not "clean up" nearby code.
- Do not edit, skip or delete a failing test. If a test fails, stop and report its full output.

---

## Edits

Each FIND text occurs exactly once in the file. Copy every character, including spaces.

#### Edit 1 — `deploy/install.ps1`

FIND:

`````text
# Co skript udělá / What this script does:
#   1. přidá jméno pokladna.local do hosts (127.0.0.1) — žádné "127.0.0.1:8080"
#   2. zkontroluje port 80 v config.toml
#   3. povolí zápis do C:\POS (databáze, zálohy, logy)
#   4. zaregistruje naplánovanou úlohu POS (start při bootu + automatický
#      restart při pádu) a uklidí případnou starou sc.exe službu
#   5. vytvoří zástupce na ploše: "Pokladna" a "Pokladna – Admin"
`````

REPLACE WITH:

`````text
# Co skript udělá / What this script does:
#   1. přidá jméno pokladna.local do hosts (127.0.0.1) — žádné "127.0.0.1:8080"
#   2. zkontroluje port 80 v config.toml
#   3. zamkne C:\POS jen pro SYSTEM a správce (hesla, databáze, zálohy)
#   4. zaregistruje naplánovanou úlohu POS (start při bootu + automatický
#      restart při pádu) a uklidí případnou starou sc.exe službu
#   5. vytvoří zástupce na ploše: "Pokladna" a "Pokladna – Admin"
`````

#### Edit 2 — `deploy/install.ps1`

FIND:

`````text
    }
}

# 3) Úloha běží jako SYSTEM; pojistka pro případ ručního spuštění jiným účtem
icacls "C:\POS" /grant "NT AUTHORITY\LocalService:(OI)(CI)M" | Out-Null

# 4) Naplánovaná úloha POS přes watchdog.ps1 (skutečný autorestart po pádu
#    i po OTA aktualizaci s kódem 42 + automatický rollback při pádu nové verze).
`````

REPLACE WITH:

`````text
    }
}

# 3) Úloha běží jako SYSTEM, proto do C:\POS nesmí zapisovat běžný uživatel
#    (jinak by mohl podstrčit vlastní pos.exe / watchdog.ps1) ani číst hesla
#    v settings_overrides.json. SID místo jmen — fungují i na českých Windows:
#    S-1-5-18 = SYSTEM, S-1-5-32-544 = Administrators, S-1-5-32-545 = Users.
icacls "C:\POS" /setowner "*S-1-5-32-544" /T /C /Q | Out-Null
icacls "C:\POS" /inheritance:r /grant:r "*S-1-5-18:(OI)(CI)F" "*S-1-5-32-544:(OI)(CI)F" | Out-Null
if ($LASTEXITCODE -ne 0) {
    Write-Error "Nepodařilo se nastavit oprávnění C:\POS (icacls kód $LASTEXITCODE)."
    exit 1
}
icacls "C:\POS\*" /reset /T /C /Q | Out-Null
# Ikona zástupce na ploše se čte z pos.exe — ten smí uživatelé jen číst.
icacls $exe /grant "*S-1-5-32-545:RX" | Out-Null

# 4) Naplánovaná úloha POS přes watchdog.ps1 (skutečný autorestart po pádu
#    i po OTA aktualizaci s kódem 42 + automatický rollback při pádu nové verze).
`````
