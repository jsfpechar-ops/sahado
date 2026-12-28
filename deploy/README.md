# Handoff / Předání — POS appliance

Adresa pro rodiče je jen **pokladna.local** — žádné `127.0.0.1:8080`.
Na ploše vznikne jediný zástupce „Pokladna“ s ikonou pokladny, který se otevírá
jako samostatné okno bez adresního řádku (Edge/Chrome `--app`); nastavení je dostupné přímo z horní lišty pokladny.

1. **EN:** Copy this folder to `C:\POS` on the shop PC. No file needs editing.
2. **EN:** Run `install.ps1` as Administrator. It adds `127.0.0.1 pokladna.local`
   to the hosts file, sets port 80, locks `C:\POS` to SYSTEM + admins, installs the
   auto-restarting POS service, and creates the **Pokladna** desktop shortcut with its logo icon.
3. **EN:** Double-click **Pokladna** and finish provisioning in
   `http://pokladna.local/setup` (EET cert, SMTP, shop identity).
   In the morning the shop only turns the PC on: the register opens by itself in full screen
   (F11 leaves and enters it).
   (A PC installed earlier needs the `install.ps1` from the newest setup zip run once more
   for this. Run it from any folder except `C:\POS`, and do not copy the zip over `C:\POS`:
   its `config.toml` would replace the shop's settings.)
4. **EN:** Health check any time at `http://pokladna.local/admin` (green card = all good).
5. **EN:** To remove: run `uninstall.ps1` as Administrator.
6. **CZ:** Zkopírujte tuto složku do `C:\POS` na prodejním PC. Žádný soubor se neupravuje.
7. **CZ:** Spusťte `install.ps1` jako Administrátor — přidá `pokladna.local` do hosts,
   nastaví port 80, zamkne `C:\POS` pro správce, nainstaluje službu s automatickým restartem
   a vytvoří na ploše jednoho zástupce **Pokladna** s ikonou.
8. **CZ:** Dvakrát klikněte na **Pokladna** a dokončete nastavení na
   `http://pokladna.local/setup` (EET certifikát, SMTP, údaje provozovny).
   Ráno stačí zapnout počítač, pokladna se otevře sama na celou obrazovku
   (klávesa F11 ji vypne a zapne).
   (Na dříve nainstalovaném PC je kvůli tomu potřeba jednou znovu spustit `install.ps1`
   z nejnovějšího instalačního zipu. Spusťte ho z jiné složky než `C:\POS` a zip do `C:\POS`
   nekopírujte: jeho `config.toml` by přepsal nastavení prodejny.)
9. **CZ:** Stav kdykoli na `http://pokladna.local/admin` (zelená karta = vše v pořádku).
10. **CZ:** Odinstalace: `uninstall.ps1` jako Administrátor.

## Windows setup from the USB stick / Nastavení Windows z USB

Copy `NASTAVIT-WINDOWS.cmd` and `nastavit-windows.ps1` next to `audit.ps1` on the USB
stick. On the shop PC double-click **NASTAVIT-WINDOWS.cmd** and pick:

- **1 – new PC:** creates the account `Pokladna` without a password; it signs in by itself.
- **2 – PC in use:** the account and the way of signing in stay as they are.

It stops sleep, pop-ups and restarts while selling. It sets no PIN or password and does not
touch BitLocker, the BIOS or `C:\POS`. It writes every change with the old value to a text
file on the stick. `NASTAVIT-WINDOWS.cmd -Zkouska` only shows the changes. The register
itself is still installed by `install.ps1`.

### Remote help / Vzdálená pomoc

The script asks whether to set up **Tailscale** (private network) and **RustDesk** (you see
and control the same screen as the shop). It needs the internet and your own private
Tailscale login, not a company one. RustDesk accepts only devices in your Tailscale network.
Its address and password are shown once and never saved to the stick. Afterwards:

1. In the Tailscale console choose **Disable key expiry** for this PC (else it drops off after 180 days).
2. Restart the PC and connect with RustDesk from your own computer before you leave.

Where to look when something breaks:

- **Cloud dashboard** (`cloud-helper/README.md`): health, backups, unsent EET receipts and
  recent errors, also when the PC is off. `DASHBOARD_KEY` turns it on, `ALERT_WEBHOOK_URL`
  sends alerts to your phone.
- **RustDesk**, then `/admin`: live state and "Stáhnout diagnostiku".
- `C:\POS\logs`: `pos.log` (register) and `watchdog.log` (crashes, updates, rollbacks).
