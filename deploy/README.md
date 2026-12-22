# Handoff / Předání — POS appliance

Adresa pro rodiče je jen **pokladna.local** — žádné `127.0.0.1:8080`.
Na ploše vzniknou zástupci „Pokladna“ a „Pokladna – Admin“, kteří se otevírají
jako samostatné okno bez adresního řádku (Edge/Chrome `--app`).

1. **EN:** Copy this folder to `C:\POS` on the shop PC. No file needs editing.
2. **EN:** Run `install.ps1` as Administrator. It adds `127.0.0.1 pokladna.local`
   to the hosts file, sets port 80, locks `C:\POS` to SYSTEM + admins, installs the
   auto-restarting POS service, and creates the desktop shortcuts.
3. **EN:** Double-click **Pokladna** and finish provisioning in
   `http://pokladna.local/setup` (EET cert, SMTP, backup passphrase, shop identity).
   In the morning the shop only turns the PC on: the register window opens by itself.
   (A PC installed earlier needs `install.ps1` run once more for this.)
4. **EN:** Health check any time at `http://pokladna.local/admin` (green card = all good).
5. **EN:** To remove: run `uninstall.ps1` as Administrator.
6. **CZ:** Zkopírujte tuto složku do `C:\POS` na prodejním PC. Žádný soubor se neupravuje.
7. **CZ:** Spusťte `install.ps1` jako Administrátor — přidá `pokladna.local` do hosts,
   nastaví port 80, zamkne `C:\POS` pro správce, nainstaluje službu s automatickým restartem
   a vytvoří zástupce na ploše.
8. **CZ:** Dvakrát klikněte na **Pokladna** a dokončete nastavení na
   `http://pokladna.local/setup` (EET certifikát, SMTP, heslo záloh, údaje provozovny).
   Ráno stačí zapnout počítač, okno pokladny se otevře samo.
   (Na dříve nainstalovaném PC je kvůli tomu potřeba jednou znovu spustit `install.ps1`.)
9. **CZ:** Stav kdykoli na `http://pokladna.local/admin` (zelená karta = vše v pořádku).
10. **CZ:** Odinstalace: `uninstall.ps1` jako Administrátor.
