# Handoff / Předání — POS appliance

1. **EN:** Copy this folder to `C:\POS` on the shop PC, then run `install.ps1` as Administrator — the POS service starts at boot and restarts on crash.
2. **EN:** Open http://127.0.0.1:8080 and finish provisioning in `/admin` (EET cert, SMTP, backup passphrase, shop identity).
3. **EN:** To remove the service later, run `uninstall.ps1` as Administrator.
4. **CZ:** Zkopírujte tuto složku do `C:\POS` na prodejním PC a spusťte `install.ps1` jako Administrátor — služba POS se spustí při startu a při pádu se sama restartuje.
5. **CZ:** Otevřete http://127.0.0.1:8080 a dokončete nastavení v `/admin` (EET certifikát, SMTP, heslo záloh, údaje provozovny). K odinstalaci služby použijte `uninstall.ps1` jako Administrátor.
