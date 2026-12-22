# Audit prodejního PC — sběr faktů (spustit na prodejním PC)
# Audit collector — run on the shop PC (PowerShell, no admin strictly needed
# for most checks; run as Administrator for the complete picture).
#
# Výstup: POS_Audit_TEMP.md na ploše. Nic se neinstaluje ani nemění.
$ErrorActionPreference = "Continue"
$out = Join-Path ([Environment]::GetFolderPath("Desktop")) "POS_Audit_TEMP.md"
$lines = New-Object System.Collections.Generic.List[string]

function Add-Line([string]$s) { $lines.Add($s) }

Add-Line "# POS Audit — automaticky sebraná data"
Add-Line ""
Add-Line ("Datum: {0}" -f (Get-Date -Format "yyyy-MM-dd HH:mm"))
Add-Line ""
Add-Line "## A. Počítač"
Add-Line ""

$os = Get-CimInstance Win32_OperatingSystem
Add-Line ("- Windows: {0} (build {1})" -f $os.Caption, $os.BuildNumber)
Add-Line ("- Architektura: {0}" -f $os.OSArchitecture)
$cpu = Get-CimInstance Win32_Processor | Select-Object -First 1
Add-Line ("- CPU: {0}" -f $cpu.Name.Trim())
Add-Line ("- RAM: {0:N1} GB" -f ($os.TotalVisibleMemorySize / 1MB))

$disk = Get-CimInstance Win32_LogicalDisk -Filter "DeviceID='C:'"
if ($disk) {
    Add-Line ("- Volné místo na C: {0:N1} GB z {1:N1} GB" -f ($disk.FreeSpace / 1GB), ($disk.Size / 1GB))
}

$edge = "${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe"
if (-not (Test-Path $edge)) { $edge = "$env:ProgramFiles\Microsoft\Edge\Application\msedge.exe" }
if (Test-Path $edge) {
    $v = (Get-Item $edge).VersionInfo.ProductVersion
    Add-Line ("- Edge: ano (verze {0})" -f $v)
} else {
    Add-Line "- Edge: NE"
}
$chrome = "$env:ProgramFiles\Google\Chrome\Application\chrome.exe"
$chromeTxt = if (Test-Path $chrome) { "ano" } else { "ne" }
Add-Line ("- Chrome: {0}" -f $chromeTxt)

# admin?
$isAdmin = ([Security.Principal.WindowsPrincipal] [Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
Add-Line ("- Spuštěno jako Administrátor: {0}" -f $isAdmin)

# port 80
$port80 = Get-NetTCPConnection -LocalPort 80 -State Listen -ErrorAction SilentlyContinue
Add-Line ("- Port 80 obsazen: {0}" -f ($(if ($port80) { "ANO" } else { "ne" })))

# starý systém
foreach ($p in @("C:\xampp", "C:\Program Files\Apache", "C:\wamp64")) {
    if (Test-Path $p) { Add-Line ("- Nalezen starý systém: {0}" -f $p) }
}

Add-Line ""
Add-Line "## B. Hardware pokladny"
Add-Line ""
$ports = Get-CimInstance Win32_SerialPort -ErrorAction SilentlyContinue
if ($ports) {
    Add-Line "Sériové porty:"
    foreach ($p in $ports) { Add-Line ("- {0} — {1}" -f $p.DeviceID, $p.Description) }
} else {
    Add-Line "Sériové porty: žádné nenalezeny"
}
Add-Line ""
$printers = Get-CimInstance Win32_Printer -ErrorAction SilentlyContinue
if ($printers) {
    Add-Line "Tiskárny:"
    foreach ($pr in $printers) { Add-Line ("- {0} (port {1}, výchozí={2})" -f $pr.Name, $pr.PortName, $pr.Default) }
} else {
    Add-Line "Tiskárny: žádné nenalezeny"
}

Add-Line ""
Add-Line "## Dále doplňte ručně (viz docs/audit/POS_AUDIT_TEMPLATE.md)"
Add-Line "- Provozovatel, IČO/DIČ, EIČ, EET certifikát"
Add-Line "- Skutečný seznam SKU s cenami a sazbami DPH"
Add-Line "- Vzor staré účtenky a e-mail účetní"

$lines | Out-File -FilePath $out -Encoding utf8
Write-Host "Audit zapsán do: $out"
Write-Host "Zkopírujte ho do repa jako POS_Audit_TEMP/audit.md a doplňte ruční části."
