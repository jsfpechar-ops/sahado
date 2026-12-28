# POS — local-first Czech retail appliance + free-tier cloud sidecar

Migration of a legacy Windows XAMPP cash register to a **single-binary Rust + SQLite
appliance** (`pos.exe`, fully offline-capable) with a **Cloudflare free-tier sidecar**
for offsite backups, remote health/sales visibility, OTA updates and
one-click rollback.

```
pos-app/            Rust crate — the pos.exe appliance (UI, §37 VAT, SQLite WAL,
                    ESC/POS + drawer + pole display, EET 2.0 SOAP v4, encrypted
                    backup/restore, self-update + rollback)
cloud-helper/       Cloudflare Worker + D1 + R2 + Cron watchdog (free tier)
reference_repos/    EET 2.0 v4 reference implementations (gobl.cz.eet, eet-2-0, eet-client)
docs are inside pos-app/docs/eet2/   Official Finanční správa EET 2.0 specs & CA certs
```

## Hard rules

- **Checkout never touches the cloud.** Sales, VAT, printing, drawer, EET signing
  all run locally in `pos.exe`; cloud traffic happens only in a background task.
- **Backups need no password.** The DB is zipped and sent to the shop's own R2
  bucket, readable only with the shop's device key. Not encrypted by the register.
- **Single portable folder.** On Windows everything lives in `C:\POS\` and all
  paths resolve relative to the exe (safe as a Windows Service).
- **Windows build** from macOS: `cargo xwin build --release --target x86_64-pc-windows-msvc`
  (pure Rust: rustls, bundled SQLite — see `pos-app/WINDOWS_BUILD.md`).

## UX rule (see docs/UX_REQUIREMENTS.md)

The end users are not technical: **everything is either pre-configured by us in
the backend or entered by the user through the /admin UI** — nobody edits
`config.toml` or runs commands on the shop PC. `/admin` contains forms for:

- **Provozovatel** — shop identity (název, adresa, IČO, DIČ, provozovatel,
  číslo provozovny), format-validated; attached to every accountant e-mail
  as `subjekt.txt` + body block (CSV stays machine-clean)
- **Ostrý / zkušební provoz** — real selling starts by itself once company, certificate
  and hardware are real; one button switches practice mode on and back
- **Sazby DPH** — two boxes; goods move to the new rate at restart
- **E-mail účetní** — Seznam address + "heslo pro aplikace" + recipients, with
  "Otestovat odeslání" button
- **Cloud** — worker URL, device id/key; takes effect live
- **EET** — outbox status, settings, safe cert swap, test sale, resend month
- **Cloud operace** — backup now, remote backup list, restore, update, rollback

All of these persist at runtime to `settings_overrides.json` (next to the db).

## How long data lives

- The live database holds **this year and the two before it**, so returns and
  24-month complaints work.
- Older years move into `backups/archive/archive_<mode>_<year>.db.zip` before the
  first sale of a day. The zip is read back and compared before anything is
  removed. Archives are **never deleted** (the law asks for 10 years).
- Accountant exports for an archived month read the zip by themselves. The receipt
  list and Storno only see the live years.
- Backups happen by themselves: every hour while selling, at the first start of
  a day, when the end-of-day report is printed, and on "Zálohovat teď".
- On the PC: one zipped copy per day, the last 14. Internet: one per day, the last
  30, plus every yearly archive (`cloud_archive` status; needs the current Worker).
- Every sale is also copied to the cloud seconds after it is made. Without
  internet the copies wait on the PC, with no time limit. A restore adds them on
  top of the last full backup.
- Once a week the newest internet backup is downloaded and opened the way a real
  restore does, without touching the register (`backup_test` status).
- An empty register is never uploaded, so a replacement PC cannot hide the old
  copies. Sales not yet sent when a PC dies are lost, and their receipt numbers
  would be used again: tell the accountant.

## Browser tests

Run them after every change of the cashier screen: [pos-app/e2e/README.md](pos-app/e2e/README.md).

## Update policy

- `cloud.auto_update` defaults to **true** — `pos.exe` checks GitHub Releases every
  6 hours and downloads + SHA-256-verifies into `pos.exe.new` in the background. It
  installs **when the PC starts in the morning, before the first sale** (also when
  Windows "fast startup" only wakes the program up), or between `03:00–05:00` if the
  PC stays on. Never after the first sale of the day. At most one try a day; the
  watchdog puts the old version back and bans the new one if it does not start, or if it
  crashes 3 times in its first 3 days. The owner gets an e-mail about that, and also
  when an update waits longer than 7 days. The fix needs a higher version number.
- Release flow: bump `pos-app/Cargo.toml` version on `main` → GitHub → **Actions → Release →
  Run workflow** (or push a `vX.Y.Z` tag) → GitHub Actions builds `pos.exe` + `SHA256SUMS` and publishes a GitHub Release
  (pre-releases like `vX.Y.Z-rc1` are ignored by the app so you can test on
  playground first).
- On Windows, `deploy/install.ps1` runs `pos.exe --service` under `deploy/watchdog.ps1`:
  on exit code `42` (OTA update or `/admin` 1-click restart) it restarts in 2 s; if a
  freshly swapped binary crashes within 30 s before binding HTTP, the watchdog
  automatically rolls back `pos.exe.old` → `pos.exe`. Manual 1-click rollback also
  stays available in `/admin`.

## Phase A vs Phase B

- No `POS_Audit_TEMP/` present yet → this repo is the **Phase A pre-audit scaffold**
  (mock hardware, playground EET, placeholder 30-SKU grid).
- Once the shop-PC audit lands (`POS_Audit_TEMP/`), Phase B wires real SKU labels,
  VAT rates, printer/drawer COM ports and the legacy HTML layout.

## Quick start (playground)

```bash
cargo run -p pos          # serves http://127.0.0.1:8080 (cashier) and /admin
cargo test -p pos         # 28 tests: VAT §37 + config-driven rate self-check, EET v4 signing, crypto, updater
```

Cloud sidecar deployment: see `cloud-helper/README.md`. Enable with the `[cloud]`
section in `pos-app/config.toml`.

## Configuration: what lives outside the binary

`pos-app/config.toml` carries everything that changes per deployment, law change
or client — editing it never requires a recompile. Precedence:
**config.toml < `POS_*` env vars < `/admin` overrides file**.

- `[vat]` — VAT rate values (basic/reduced; exempt 0% is implicit). A VAT law
  change is a config edit; the binary runs a golden self-check on the configured
  rates at boot and rejects sales with unlisted rates.
- `[ui]` — display strings (button label prefix). Code references stable keys.
- `[eet]` / `[mail]` / `[cloud]` — endpoints, cert path, SMTP and cloud settings.
  `[mail] report_period = "monthly" | "quarterly"` sets the accountant package
  cadence (match the shop's VAT zdaňové období); periods/days with **no sales
  are never mailed** — the report is skipped and marked handled.
  Secrets should come from env vars (`POS_EET_CERT_PASSWORD`,
  `POS_MAIL_SMTP_PASSWORD`, `POS_CLOUD_DEVICE_KEY`, …) on real appliances;
  keep `config.toml` chmod 600 and never commit real credentials.
- `config_version` — bumped on config shape changes; the binary refuses newer configs.
