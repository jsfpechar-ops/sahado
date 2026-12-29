# POS Windows Scheduled Task — install. Run as Administrator from C:\POS.
# Instalace POS jako naplánované úlohy Windows. Spustit jako Administrátor z C:\POS.
#
# Co skript udělá / What this script does:
#   1. přidá jméno pokladna.local do hosts (127.0.0.1) — žádné "127.0.0.1:8080"
#   2. nastaví port 80 v config.toml (je-li volný)
#   3. zamkne C:\POS jen pro SYSTEM a správce (hesla, databáze, zálohy)
#   4. zaregistruje naplánovanou úlohu POS (start při bootu + automatický
#      restart při pádu) a uklidí případnou starou sc.exe službu
#   5. vytvoří jednoho zástupce na ploše: "Pokladna" s ikonou v Program Files
#      (Edge/Chrome v režimu --app = čisté okno bez adresního řádku; starého
#      zástupce "Pokladna – Admin" odstraní, nastavení je dostupné přímo z pokladny)
#   6. po přihlášení do Windows se okno pokladny otevře samo maximalizované
#      (celou obrazovku lze kdykoli zapnout i vypnout tlačítkem v rohu nebo Esc)
$ErrorActionPreference = "Stop"

$exe      = "C:\POS\pos.exe"
$watchdog = "C:\POS\watchdog.ps1"
$hostname = "pokladna.local"
$url      = "http://$hostname"
$hosts    = "$env:WINDIR\System32\drivers\etc\hosts"

if (-not (Test-Path $exe)) {
    Write-Error "pos.exe nenalezen v $exe — nejprve zkopírujte instalační složku do C:\POS."
    exit 1
}

$srcWatchdog = Join-Path $PSScriptRoot "watchdog.ps1"
if ((Test-Path $srcWatchdog) -and ($srcWatchdog -ne $watchdog)) {
    Copy-Item -LiteralPath $srcWatchdog -Destination $watchdog -Force
}
if (-not (Test-Path $watchdog)) {
    Write-Error "watchdog.ps1 nenalezen v $watchdog — nejprve zkopírujte instalační složku do C:\POS."
    exit 1
}

# 0) Smoke-test binárky a automatický low-spec režim pro PC s <= 6 GB RAM
$verOut = & $exe --version 2>&1
if ($LASTEXITCODE -ne 0) {
    Write-Error "pos.exe --version selhal ($verOut) — instalace přerušena."
    exit 1
}
Write-Host "Binárka OK: $verOut"

$ramBytes = (Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory
if ($ramBytes -and $ramBytes -le 6GB) {
    [Environment]::SetEnvironmentVariable("POS_LOWSPEC", "1", "Machine")
    Write-Host ("Nízká RAM ({0:N1} GB) — zapnut úsporný režim POS_LOWSPEC=1" -f ($ramBytes / 1GB))
}

# 1) Přátelské jméno místo 127.0.0.1 (idempotentní)
if (-not (Select-String -Path $hosts -Pattern ([regex]::Escape($hostname)) -Quiet)) {
    Add-Content -Path $hosts -Value "127.0.0.1 $hostname"
    Write-Host "Hosts: přidáno 127.0.0.1 $hostname"
} else {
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
# Port for the emergency page when config.toml is damaged (pos.exe rewrites it on every healthy start).
if (Test-Path $cfg) { [IO.File]::WriteAllText("C:\POS\last_listen_port", "$port", (New-Object System.Text.UTF8Encoding($false))) }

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

# Výjimka Windows Defender pro C:\POS — nepodepsané pos.exe po OTA aktualizaci
# by jinak mohl Defender zablokovat; složka je výše zamčená jen pro SYSTEM a správce.
if (Get-Command Add-MpPreference -ErrorAction SilentlyContinue) {
    try {
        Add-MpPreference -ExclusionPath "C:\POS" -ErrorAction Stop
        Write-Host "Windows Defender: přidána výjimka pro C:\POS"
    } catch {
        Write-Warning "Windows Defender: výjimku pro C:\POS se nepodařilo přidat ($($_.Exception.Message))."
    }
}

# 4) Naplánovaná úloha POS přes watchdog.ps1 (skutečný autorestart po pádu
#    i po OTA aktualizaci s kódem 42 + automatický rollback při pádu nové verze).
#    Task Scheduler RestartCount restartuje jen selhání startu, ne exit(42).
#    Nejprve uklidíme případnou starou sc.exe službu i starou úlohu.
if (Get-Service -Name "POS" -ErrorAction SilentlyContinue) {
    sc.exe stop POS 2>$null | Out-Null
    sc.exe delete POS 2>$null | Out-Null
}
Stop-ScheduledTask -TaskName "POS" -ErrorAction SilentlyContinue
Unregister-ScheduledTask -TaskName "POS" -Confirm:$false -ErrorAction SilentlyContinue
Stop-Process -Name "pos" -Force -ErrorAction SilentlyContinue

$action    = New-ScheduledTaskAction -Execute "powershell.exe" -Argument "-NoProfile -NonInteractive -WindowStyle Hidden -ExecutionPolicy Bypass -File `"$watchdog`"" -WorkingDirectory "C:\POS"
$trigger   = New-ScheduledTaskTrigger -AtStartup
$principal = New-ScheduledTaskPrincipal -UserId "NT AUTHORITY\SYSTEM" -LogonType ServiceAccount -RunLevel Highest
$settings  = New-ScheduledTaskSettingsSet `
    -AllowStartIfOnBatteries `
    -DontStopIfGoingOnBatteries `
    -ExecutionTimeLimit (New-TimeSpan -Seconds 0) `
    -RestartCount 999 `
    -RestartInterval (New-TimeSpan -Minutes 1) `
    -MultipleInstances IgnoreNew
Register-ScheduledTask -TaskName "POS" -Action $action -Trigger $trigger -Principal $principal -Settings $settings -Description "POS místní pokladna (watchdog)" | Out-Null
Start-ScheduledTask -TaskName "POS"
Get-ScheduledTask -TaskName "POS" | Select-Object TaskName, State

# Složka v Program Files je čitelná i pro běžného uživatele "Pokladna" (do C:\POS nevidí),
# takže ikona zástupce i spouštěcí skript musí ležet tady, jinak Windows ukáže prázdnou bílou ikonu.
$openDir = Join-Path $env:ProgramFiles "Pokladna"
New-Item -ItemType Directory -Path $openDir -Force | Out-Null

$publicIcon = Join-Path $openDir "pokladna.ico"
$srcIcon = Join-Path $PSScriptRoot "pokladna.ico"
if (-not (Test-Path $srcIcon)) { $srcIcon = Join-Path (Split-Path $exe) "pokladna.ico" }
if (Test-Path $srcIcon) {
    Copy-Item -LiteralPath $srcIcon -Destination $publicIcon -Force
}

# 5) Jediný zástupce na ploše — "Pokladna" (žádné URL ani matoucí druhý zástupce pro Admin)
$desktop = [Environment]::GetFolderPath("CommonDesktopDirectory")
foreach ($old in @("Pokladna – Admin.lnk", "Pokladna – Admin.url", "Pokladna - Admin.lnk", "Pokladna - Admin.url", "Pokladna.lnk", "Pokladna.url")) {
    $oldPath = Join-Path $desktop $old
    if (Test-Path $oldPath) { Remove-Item -LiteralPath $oldPath -Force -ErrorAction SilentlyContinue }
}

function New-AppShortcut([string]$Name, [string]$Link, [string]$Browser) {
    $path = Join-Path $desktop "$Name.lnk"
    $ws = New-Object -ComObject WScript.Shell
    $sc = $ws.CreateShortcut($path)
    $sc.TargetPath = $Browser
    $sc.Arguments = "--app=$Link --start-maximized --user-data-dir=`"%LOCALAPPDATA%\PokladnaEdge`""
    $sc.IconLocation = if (Test-Path $publicIcon) { "$publicIcon,0" } else { "$Browser,0" }
    $sc.Description = "POS — místní pokladna"
    $sc.Save()
    Write-Host "Zástupce vytvořen: $path"
}

$edge = "${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe"
if (-not (Test-Path $edge)) { $edge = "$env:ProgramFiles\Microsoft\Edge\Application\msedge.exe" }
$chrome = "$env:ProgramFiles\Google\Chrome\Application\chrome.exe"
$browser = $null
if (Test-Path $edge) { $browser = $edge }
elseif (Test-Path $chrome) { $browser = $chrome }

if ($browser) {
    New-AppShortcut -Name "Pokladna" -Link "$url/" -Browser $browser
} else {
    $urlFile = Join-Path $desktop "Pokladna.url"
    $urlLines = @("[InternetShortcut]", "URL=$url/")
    if (Test-Path $publicIcon) {
        $urlLines += "IconFile=$publicIcon"
        $urlLines += "IconIndex=0"
    }
    [IO.File]::WriteAllLines($urlFile, $urlLines, (New-Object System.Text.UTF8Encoding($false)))
    Write-Host "Edge/Chrome nenalezen — vytvořen .url zástupce (výchozí prohlížeč)."
}

# 6) Okno pokladny se po zapnutí počítače otevře samo. Pokladna startuje na pozadí
#    o chvíli déle než Windows, proto se na ni nejdřív počká. Skript leží v Program
#    Files: běžný uživatel ho smí spustit, ale ne změnit (do C:\POS nevidí).
$openScript = Join-Path $openDir "otevrit-pokladnu.ps1"
$openCode = @'
param([string]$Url, [int]$Port, [string]$Browser)
# Wait up to 2 minutes for the register; then open it anyway (it may show help).
$end = (Get-Date).AddSeconds(120)
while ((Get-Date) -lt $end) {
    try {
        $r = Invoke-WebRequest -Uri "http://127.0.0.1:$Port/api/ready" -UseBasicParsing -TimeoutSec 3
        if ($r.StatusCode -eq 200) { break }
    } catch {}
    Start-Sleep -Seconds 1
}
if ($Browser) {
    $edgeProfile = Join-Path $env:LOCALAPPDATA "PokladnaEdge"
    Start-Process -FilePath $Browser -ArgumentList "--app=$Url/", "--start-maximized", "--user-data-dir=$edgeProfile"
} else {
    Start-Process "$Url/"
}
'@
[IO.File]::WriteAllText($openScript, $openCode, (New-Object System.Text.UTF8Encoding($true)))

$startup = [Environment]::GetFolderPath("CommonStartup")
$ws = New-Object -ComObject WScript.Shell
$sc = $ws.CreateShortcut((Join-Path $startup "Pokladna.lnk"))
$sc.TargetPath = "$env:WINDIR\System32\WindowsPowerShell\v1.0\powershell.exe"
$sc.Arguments = "-NoProfile -WindowStyle Hidden -ExecutionPolicy Bypass -File `"$openScript`" -Url $url -Port $port -Browser `"$browser`""
$sc.WindowStyle = 7
$sc.IconLocation = if (Test-Path $publicIcon) { "$publicIcon,0" } elseif ($browser) { "$browser,0" } else { "$env:WINDIR\System32\SHELL32.dll,14" }
$sc.Description = "POS — otevřít pokladnu po zapnutí počítače"
$sc.Save()
Write-Host "Pokladna se po zapnutí počítače otevře sama na celou obrazovku (F11 ji ukončí)."

Write-Host ""
Write-Host "Hotovo. Otevřete: $url  (nebo klikněte na ploše na 'Pokladna')"
