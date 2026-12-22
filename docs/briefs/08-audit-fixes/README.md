# 08 — Fixes from the critical audit

One brief per finding, in the order they must be done. F26 is not in the audit report;
it was found while the briefs were being written. Every edit was first made in
a copy of the repository at commit `6211403`, and the briefs were generated from it.

> **Status 2026-12-22: applied on this branch**, except 17 (F17), which waits for a
> Windows PC with the real printer. 15 (F15) was replaced by a fuller solution after
> the accountant answered: buyer name and address with ARES lookup, and "Doklad o
> prodeji" for consumers over 10 000 Kč. **Do not apply brief 15.** The accountant also
> corrected 10 (F09): EET gets the rounded cash amount, as the official EET document
> says. The notes about EET inside brief 10 are out of date.

## Give the executor this prompt

> Work in the repository root. Do exactly one brief from
> `docs/briefs/08-audit-fixes/`: number **NN**. Read the whole brief first, then
> follow its steps in order. Do not improvise and do not change anything the brief
> does not mention. If a script prints STOP, a FIND text is missing, or a test
> fails, stop and report the exact output. When finished, report the test result
> line and list any "Windows check" you could not do.

Start a new session for each brief.

## Rules

1. **Strict order.** Later briefs contain text added by earlier ones. Only 15 (F15)
   and 17 (F17) can be skipped.
2. **One brief = one commit.**
3. **A Windows check that was not done is not "passed".** Write it down as open.
4. The general rules in [../README.md](../README.md) apply too, except its rule 6:
   `auto_update` is already `true` in the repository. Leave it as it is.

## Briefs

| # | Finding | Severity | What it fixes | Edits | Also needs |
|---|---|---|---|---|---|
| 01 | F01 | P0 | [Register crashes forever after a long internet outage](01-F01-eet-retry-overflow.md) | 2 |  |
| 02 | F02 | P0 | [Scanned item without a price is sold with the wrong VAT](02-F02-barcode-wrong-vat.md) | 5 |  |
| 03 | F03 + F04 | P1 | [Scanning during payment confirms the sale; scanning after a sale loses the item](03-F03-F04-scanner-on-payment-and-done-screen.md) | 6 |  |
| 04 | F10 | P2 | [Item removed by the cashier returns by itself](04-F10-removed-item-comes-back.md) | 4 |  |
| 05 | F06 | P1 | [Damaged settings file silently switches the shop to test mode](05-F06-damaged-settings-file.md) | 13 |  |
| 06 | F07 | P1 | [Power cut during an upgrade makes the register unable to start](06-F07-atomic-migrations.md) | 9 |  |
| 07 | F25 | P3 | [Receipt lists get slower every year](07-F25-database-indexes.md) | 4 |  |
| 08 | F08 | P1 | [Damaged database or config shows only a blank browser](08-F08-emergency-page.md) | 8 | Windows PC |
| 09 | F05 | P1 | [Real mode can be switched on with test data and a simulated printer](09-F05-go-live-guard.md) | 19 |  |
| 10 | F09 | P1 | [Cash total cannot be paid exactly (missing rounding to whole koruna)](10-F09-cash-rounding.md) | 19 | accountant |
| 11 | F11 | P2 | [After a VAT rate change old receipts cannot be cancelled](11-F11-vat-rate-change.md) | 12 |  |
| 12 | F12 | P2 | [Storno: wrong receipt is easy to cancel, drawer stays closed](12-F12-storno-two-steps.md) | 6 |  |
| 13 | F13 | P2 | [Typo in the certificate password stops EET](13-F13-certificate-password-check.md) | 1 |  |
| 14 | F14 | P2 | [Every sale waits 2 seconds while EET is down](14-F14-no-wait-when-eet-is-down.md) | 6 |  |
| 15 | F15 | P2 | [Sale over 10 000 Kč without a buyer is titled "Daňový doklad"](15-F15-receipt-title-over-10000.md) | 2 | accountant |
| 16 | F16 | P2 | [A broken update is installed again every night](16-F16-quarantine-file-bom.md) | 5 | Windows PC |
| 17 | F17 | P2 | ["Printed" is reported when the printer is off or out of paper](17-F17-printer-really-printing.md) | 5 | Windows PC |
| 18 | F18 | P2 | [Shops that switch the PC off at night never get updates, and nobody knows](18-F18-update-needs-night-on.md) | 6 |  |
| 19 | F19 | P2 | [Backups and updates fail on a slow internet line](19-F19-slow-line-transfers.md) | 4 |  |
| 20 | F24 | P3 | [A malicious web page could talk to the register](20-F24-host-header-check.md) | 3 |  |
| 21 | F20 | P2 | [Cloud alerts are written down but nobody is told](21-F20-cloud-alerts-to-phone.md) | 6 | owner deploys Worker |
| 22 | F21 | P2 | [One shop's cloud key opens every shop](22-F21-one-cloud-key-per-shop.md) | 10 | owner deploys Worker |
| 23 | F26 | P1 | [Installer probably does not run in the PowerShell built into Windows](23-F26-script-encoding.md) | 5 | Windows PC |
| 24 | F22 | P2 | [Any Windows user can replace the program or read the passwords](24-F22-lock-install-folder.md) | 2 | Windows PC |
| 25 | F23 | P2 | [Desktop icon does not work after installation](25-F23-installer-sets-port.md) | 3 | Windows PC |

## When is it done?

- `cargo test -p pos` → `152 passed; 0 failed` (F15 skipped: the same; F17 skipped: one less).
- `cd cloud-helper && npm test` → 4 passed.
- Every "Windows check" was done on a test PC with the real printer, drawer and scanner.
- The accountant answered the questions in 10 (F09) and 15 (F15).
- **Not covered by any brief:** pull the power plug during a sale, during a settings
  save and during an update, then check that the register starts and no sale is lost.
