# POS Windows Scheduled Task — uninstall. Run as Administrator.
# Odinstalace naplánované úlohy POS (a případné staré sc.exe služby).
# Spustit jako Administrátor.
$ErrorActionPreference = "Continue"
$hostname = "pokladna.local"

Stop-ScheduledTask -TaskName "POS" -ErrorAction SilentlyContinue
Unregister-ScheduledTask -TaskName "POS" -Confirm:$false -ErrorAction SilentlyContinue
Stop-Process -Name "pos" -Force -ErrorAction SilentlyContinue
sc.exe stop POS 2>$null | Out-Null
sc.exe delete POS 2>$null | Out-Null

# odeber hosts záznam / remove hosts entry
$hosts = "$env:WINDIR\System32\drivers\etc\hosts"
(Get-Content $hosts) | Where-Object { $_ -notmatch [regex]::Escape($hostname) } | Set-Content $hosts
Write-Host "Hosts záznam $hostname odebrán."

# odeber zástupce na ploše / remove desktop shortcuts
$desktop = [Environment]::GetFolderPath("CommonDesktopDirectory")
foreach ($n in @("Pokladna.lnk", "Pokladna – Admin.lnk", "Pokladna.url", "Pokladna – Admin.url")) {
    $p = Join-Path $desktop $n
    if (Test-Path $p) { Remove-Item $p -Force; Write-Host "Odstraněno: $p" }
}
Write-Host "Odinstalováno."
