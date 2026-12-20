# POS Windows Service — install (brief 05). Run as Administrator from C:\POS.
# Instalace POS jako služby Windows. Spustit jako Administrátor z C:\POS.
$exe = "C:\POS\pos.exe"
if (-not (Test-Path $exe)) {
    Write-Error "pos.exe not found at $exe — copy the handoff folder to C:\POS first."
    exit 1
}
sc.exe create POS binPath= "\"$exe\" --service" start= auto obj= "NT AUTHORITY\LocalService"
sc.exe failure POS actions= "restart/60000/restart/60000/restart/60000" reset= 86400
sc.exe start POS
sc.exe query POS
Write-Host "POS service installed and started. Open http://127.0.0.1:8080"
