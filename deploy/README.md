# Handoff / Předání — POS appliance

Adresa pro rodiče je jen **pokladna.local** — žádné `127.0.0.1:8080`.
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
9. **CZ:** Stav kdykoli na `http://pokladna.local/admin` (zelená karta = vše v pořádku).
10. **CZ:** Odinstalace: `uninstall.ps1` jako Administrátor.
