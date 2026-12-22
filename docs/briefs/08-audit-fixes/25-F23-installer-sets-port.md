# 25 · F23 (P2) — Desktop icon does not work after installation

## Problem

The package ships with port 8080, but the icon opens `http://pokladna.local`, which means port 80. Someone has to edit a file by hand, which `docs/UX_REQUIREMENTS.md` forbids.

## Result

The installer sets port 80 by itself. If another program uses port 80, the icons get the right port number instead.

## Know this first

**Not run on Windows.**

## Before you start

- Brief 24 is finished and committed.
- `git status --short` prints nothing.

## Files

- `deploy/README.md`
- `deploy/install.ps1`

## Step 1 — make the 3 edits

Easiest way (check first, then apply):

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F23
```

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F23 --apply
```

If Python is not available, do the edits by hand, exactly as listed under **Edits** at the end of this file. If anything prints `STOP`, stop and report it.

## Step 2 — run the checks

There is no automatic test for this script. On Windows, check that it at least parses. Expected: no output.

```powershell
$e = $null; [void][Management.Automation.Language.Parser]::ParseFile((Resolve-Path deploy\install.ps1), [ref]$null, [ref]$e); $e
```

## Step 3 — try it

**Windows check (required, do not merge without it):**

1. Fresh copy with `port = 8080` → run `install.ps1` → `config.toml` says `port = 80`, Czech comments in it are still readable, both icons open the register.
2. Run `install.ps1` again → nothing breaks and there is no warning about port 80.
3. Put `port = 8080` back, start another web server on port 80, run `install.ps1` → warning, and the icons open `http://pokladna.local:8080`.

## Step 4 — commit

```bash
git add -A
```

```bash
git commit -m "Fix F23: Desktop icon does not work after installation"
```

## Do NOT

- Do not change any other file, and do not "clean up" nearby code.
- Do not edit, skip or delete a failing test. If a test fails, stop and report its full output.

---

## Edits

Each FIND text occurs exactly once in the file. Copy every character, including spaces.

#### Edit 1 — `deploy/README.md`

FIND:

`````text
Na ploše vzniknou zástupci „Pokladna“ a „Pokladna – Admin“, kteří se otevírají
jako samostatné okno bez adresního řádku (Edge/Chrome `--app`).

1. **EN:** Copy this folder to `C:\POS` on the shop PC. In `C:\POS\config.toml`
   set `port = 80` (dev default 8080 is only for the build machine).
2. **EN:** Run `install.ps1` as Administrator. It adds `127.0.0.1 pokladna.local`
   to the hosts file, grants the service write access to `C:\POS`, installs the
   auto-restarting POS service, and creates the desktop shortcuts.
3. **EN:** Double-click **Pokladna** and finish provisioning in
   `http://pokladna.local/setup` (EET cert, SMTP, backup passphrase, shop identity).
4. **EN:** Health check any time at `http://pokladna.local/admin` (green card = all good).
5. **EN:** To remove: run `uninstall.ps1` as Administrator.
6. **CZ:** Zkopírujte tuto složku do `C:\POS` na prodejním PC. V `C:\POS\config.toml`
   nastavte `port = 80` (výchozích 8080 je jen pro vývojový počítač).
7. **CZ:** Spusťte `install.ps1` jako Administrátor — přidá `pokladna.local` do hosts,
   povolí službě zápis do `C:\POS`, nainstaluje službu s automatickým restartem
   a vytvoří zástupce na ploše.
8. **CZ:** Dvakrát klikněte na **Pokladna** a dokončete nastavení na
   `http://pokladna.local/setup` (EET certifikát, SMTP, heslo záloh, údaje provozovny).
`````

REPLACE WITH:

`````text
Na ploše vzniknou zástupci „Pokladna“ a „Pokladna – Admin“, kteří se otevírají
jako samostatné okno bez adresního řádku (Edge/Chrome `--app`).

1. **EN:** Copy this folder to `C:\POS` on the shop PC. No file needs editing.
2. **EN:** Run `install.ps1` as Administrator. It adds `127.0.0.1 pokladna.local`
   to the hosts file, sets port 80, locks `C:\POS` to SYSTEM + admins, installs the
   auto-restarting POS service, and creates the desktop shortcuts.
3. **EN:** Double-click **Pokladna** and finish provisioning in
   `http://pokladna.local/setup` (EET cert, SMTP, backup passphrase, shop identity).
4. **EN:** Health check any time at `http://pokladna.local/admin` (green card = all good).
5. **EN:** To remove: run `uninstall.ps1` as Administrator.
6. **CZ:** Zkopírujte tuto složku do `C:\POS` na prodejním PC. Žádný soubor se neupravuje.
7. **CZ:** Spusťte `install.ps1` jako Administrátor — přidá `pokladna.local` do hosts,
   nastaví port 80, zamkne `C:\POS` pro správce, nainstaluje službu s automatickým restartem
   a vytvoří zástupce na ploše.
8. **CZ:** Dvakrát klikněte na **Pokladna** a dokončete nastavení na
   `http://pokladna.local/setup` (EET certifikát, SMTP, heslo záloh, údaje provozovny).
`````

#### Edit 2 — `deploy/install.ps1`

FIND:

`````text
#
# Co skript udělá / What this script does:
#   1. přidá jméno pokladna.local do hosts (127.0.0.1) — žádné "127.0.0.1:8080"
#   2. zkontroluje port 80 v config.toml
#   3. zamkne C:\POS jen pro SYSTEM a správce (hesla, databáze, zálohy)
#   4. zaregistruje naplánovanou úlohu POS (start při bootu + automatický
#      restart při pádu) a uklidí případnou starou sc.exe službu
`````

REPLACE WITH:

`````text
#
# Co skript udělá / What this script does:
#   1. přidá jméno pokladna.local do hosts (127.0.0.1) — žádné "127.0.0.1:8080"
#   2. nastaví port 80 v config.toml (je-li volný)
#   3. zamkne C:\POS jen pro SYSTEM a správce (hesla, databáze, zálohy)
#   4. zaregistruje naplánovanou úlohu POS (start při bootu + automatický
#      restart při pádu) a uklidí případnou starou sc.exe službu
`````

#### Edit 3 — `deploy/install.ps1`

FIND:

`````text
    Write-Host "Hosts: $hostname už existuje"
}

# 2) Kontrola portu — pro http://pokladna.local musí být v config.toml port = 80
$cfg = "C:\POS\config.toml"
if (Test-Path $cfg) {
    $m = Select-String -Path $cfg -Pattern '^\s*port\s*=\s*(\d+)' | Select-Object -First 1
    if ($m -and [int]$m.Matches[0].Groups[1].Value -ne 80) {
        Write-Warning ("config.toml používá port {0} — adresa bude {1}:{0}. Pro {1} nastavte port = 80." -f $m.Matches[0].Groups[1].Value, $url)
    } elseif (Get-NetTCPConnection -LocalPort 80 -State Listen -ErrorAction SilentlyContinue) {
        Write-Warning "Port 80 už poslouchá jiná aplikace (IIS?) — POS se nespustí. Uvolněte port 80."
    }
}

# 3) Úloha běží jako SYSTEM, proto do C:\POS nesmí zapisovat běžný uživatel
#    (jinak by mohl podstrčit vlastní pos.exe / watchdog.ps1) ani číst hesla
`````

REPLACE WITH:

`````text
    Write-Host "Hosts: $hostname už existuje"
}

# 2) Port: zástupci otevírají http://pokladna.local bez čísla portu, takže musí
#    být 80. Vývojářskou hodnotu 8080 přepíšeme sami — nikdo nic neupravuje ručně.
$cfg  = "C:\POS\config.toml"
$port = 8080
if (Test-Path $cfg) {
    $text = [IO.File]::ReadAllText($cfg)
    if ($text -match '(?m)^[ \t]*port[ \t]*=[ \t]*(\d+)') { $port = [int]$Matches[1] }
    $busy80 = $false
    $listener = Get-NetTCPConnection -LocalPort 80 -State Listen -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($listener) {
        $owner = Get-Process -Id $listener.OwningProcess -ErrorAction SilentlyContinue
        # Naše vlastní běžící pokladna nevadí, skript ji níže restartuje.
        $busy80 = ($null -eq $owner) -or ($owner.ProcessName -ne "pos")
    }
    if ($port -eq 8080 -and -not $busy80) {
        $rx = New-Object System.Text.RegularExpressions.Regex('(?m)^([ \t]*port[ \t]*=[ \t]*)8080')
        $text = $rx.Replace($text, '${1}80', 1)
        [IO.File]::WriteAllText($cfg, $text, (New-Object System.Text.UTF8Encoding($false)))
        $port = 80
        Write-Host "config.toml: port nastaven na 80"
    } elseif ($busy80) {
        Write-Warning "Port 80 používá jiný program — zástupci použijí port $port."
    }
}
if ($port -ne 80) { $url = "http://${hostname}:$port" }

# 3) Úloha běží jako SYSTEM, proto do C:\POS nesmí zapisovat běžný uživatel
#    (jinak by mohl podstrčit vlastní pos.exe / watchdog.ps1) ani číst hesla
`````
