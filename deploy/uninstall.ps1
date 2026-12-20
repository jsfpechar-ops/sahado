# POS Windows Service — uninstall (brief 05). Run as Administrator.
# Odinstalace služby POS. Spustit jako Administrátor.
sc.exe stop POS
sc.exe delete POS
Write-Host "POS service stopped and deleted."
