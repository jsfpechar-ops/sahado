# POS Windows Service — uninstall. Run as Administrator.
# Odinstalace služby POS. Spustit jako Administrátor.
$ErrorActionPreference = "Continue"
$hostname = "pokladna.local"

sc.exe stop POS
sc.exe delete POS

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
