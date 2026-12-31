# UX / setup requirements — the users are NOT technical

Decision (from the owner, 2026-12-20): the end users (parents) are very bad at
technology. **Everything must be either fully configured in the backend by us, or
entered by the user through the app's own UI.** Nobody should ever have to edit
`config.toml`, run commands, or touch files on the shop PC.

## Rules

1. **Email (Seznam.cz) 100% user-entered in the UI.** SMTP host/port are fixed
   presets (smtp.seznam.cz:465); the user only types their `@seznam.cz` address,
   the "Heslo pro aplikace" (app password, not the login password — the UI must
   say so in Czech), and the accountant's email. Stored via `/api/admin/settings`
   into the app, never typed into a config file. Add a "send test email" button.
2. **Cloud sidecar**: we (the developer) deploy the Worker, D1, R2 and set the
   `DEVICE_KEY` secret. The user only pastes into `/admin` (or `/setup`): worker
   URL, device id and device key. Backups are automatic ZIP restore points sent
   over HTTPS with that shop key; there is **no recovery password** and no
   encryption setting in the UI. A replacement PC needs only the same three
   values. UI must display cloud status in plain Czech ("Záloha: OK / Chyba …").
3. **EET production cert**: user uploads the `.p12` + password via `/admin`
   (already implemented — validation + `.p12.bak` rollback). No file copying.
4. **Hardware / COM ports**: set by us in the backend (Phase B audit) or via
   dropdowns in `/admin`, never by editing files.
5. **Updates & rollback**: one button each on `/admin` ("Stáhnout aktualizaci",
   "Rollback"), with plain-language result messages. No GitHub interaction by the user.
6. **Restore**: for the technician, `/admin` → Zálohy → "Pro technika": find the
   latest backup, preview it, then confirm; it overwrites the live DB, so an
   explicit confirm is required. No passphrase is asked for.
7. **Language**: Vietnamese is the default screen language, Czech is one tap away,
   and receipts are always Czech. The source text in the code stays Czech; `i18n-vi.js`
   holds the Vietnamese. No jargon, no English
   error dumps — map EET/SMTP/HTTP errors to short Czech explanations.
8. **Safe defaults**: with `cloud.enabled=false` and `mail.enabled=false` the
   POS must work fully offline — the defaults stay that way until the user (via
   UI) opts in.

## Consequence for implementation

- Every `[cloud]` / `[mail]` / `[eet]` value in `config.toml` must be editable
  at runtime through `/api/admin/settings`-style endpoints and persisted
  (config file or DB), so a restart keeps user-entered values.
- Phase B must extend `/admin` with: mail settings form + test send, cloud
  settings form, backup/restore panel (done), update/rollback panel (done).
