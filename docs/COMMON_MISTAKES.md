# Common mistakes and their regression checks

These are the recurring mistakes in this register, each with the check that fails when it comes back.
If a check fails, fix the code, not the check.

## 1. Async checkout: totals drift when an answer arrives late

**Mistake:** a scan or QR answer lands after the Pay screen is open. The displayed total,
the tendered amount and the booked sale then disagree.

**Check:** delay the answer and verify that the displayed, tendered and booked totals agree.

- `pos-app/e2e/selling.test.cjs`: "a barcode answer that arrives after Pay opens changes neither the cart nor the sale"
- `pos-app/e2e/selling.test.cjs`: "a sale whose cart changed behind the Pay screen is not booked at the old amount"
- `pos-app/e2e/selling.test.cjs`: "QR confirm stays off until the code picture has loaded"

## 2. Linked fees: the fee drifts away from its product

**Mistake:** a deposit or recycling fee is left behind, doubled, or charged without its product.
This happens on quantity change, delete, undo, rescan, or a catalog CSV from another shop.
The item count and the amount charged then tell different stories.

**Check:** run these cases together and check both `#item-count` and the amount charged.

- `pos-app/e2e/selling.test.cjs`: "2 scans + deposit + 1 more = 3 products and 3 deposits (84 Kč), and +/- keeps each deposit in step" (quantity, rescan, total)
- `pos-app/e2e/selling.test.cjs`: "a deposit leaves the cart only with its product, and Undo brings both back" (delete, undo)
- `pos-app/e2e/selling.test.cjs`: "a deposit pair that no longer matches blocks Pay, and a sale when it breaks behind the Pay screen"
- `pos-app/src/db.rs`: `barcode_csv_addon_name_links_the_same_add_on_on_another_register` (a CSV from another shop links by name, not by id)
- `pos-app/src/db.rs`: `barcode_csv_unknown_addon_name_skips_row_and_keeps_link` and `barcode_csv_ambiguous_addon_name_skips_row_and_keeps_link`
- `pos-app/src/web/mod.rs`: `sale_refuses_unpaired_or_undercharged_addons_before_booking` and `checkout_retry_with_other_addon_conflicts_on_same_checkout_id`

## 3. Migrations and rollback: the upgrade works, the rollback does not

**Mistake:** a migration passes on an empty test database but breaks on real data from the last
release. Or, after a rollback, the previous `pos.exe` can no longer read the upgraded database.

**Check:** upgrade real data from the previous version, book a sale, then open that database
with the previous executable.

- `pos-app/src/upgrade_tests.rs`: `upgrade_db_from_v0_4_2_schema_v20` and the other `upgrade_db_from_*` tests seed an old schema and check the full upgrade.
- `pos-app/src/upgrade_tests.rs`: `rollback_to_v0_5_2_keeps_legacy_fees_and_receipts_readable` books a sale after the upgrade and reads it back with the v0.5.2 queries.
- `deploy/watchdog.ps1`: a failing new version is rolled back to `pos.exe.old` and quarantined. Before a schema release, start the previous `pos.exe` against a copy of the upgraded database by hand. The unit test mirrors its queries, but only the real binary proves boot.

## 4. Release verification: the shipped binary is not the tested one

**Mistake:** the tag, `Cargo.toml`, the tested binary and the shipped binary differ. Or a
prerelease tag deploys the live cloud Worker.

**Check:**

- **Commit:** the release builds the commit named by `github.sha`, and a tag must be reachable from `main` (`.github/workflows/release.yml`, "Decide the version tag").
- **Version:** `pos-app/Cargo.toml` and the `pos` entry in the root `Cargo.lock` carry the same version. A full release tag must match it exactly (`release.yml`, "Verify Cargo.toml version matches release tag").
- **Binary:** run the browser E2E against `dist/pos.exe` with `POS_BIN` set, the file that ships. A `target/debug` build proves nothing about it (`release.yml`, "Browser E2E on the exact release binary").
- **Cloud:** the Worker deploy runs only when `is_prerelease == 'false'`. A `-rc` or `-beta` tag must never reach it. Check that gate before tagging.
