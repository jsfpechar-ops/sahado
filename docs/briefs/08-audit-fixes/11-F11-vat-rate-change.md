# 11 · F11 (P2) — After a VAT rate change old receipts cannot be cancelled

## Problem

A storno recalculates VAT with today's rates and refuses the old rate. Buttons and barcodes with the old rate stop selling too, with an English error message.

## Result

A full storno copies the VAT booked on the original receipt. At start, buttons and barcodes move from the old rate to the new one. Reprints show the original rates.

## Before you start

- Brief 10 is finished and committed.
- `git status --short` prints nothing.

## Files

- `pos-app/src/db.rs`
- `pos-app/src/main.rs`
- `pos-app/src/receipt.rs`
- `pos-app/src/vat.rs`

## Step 1 — make the 12 edits

Easiest way (check first, then apply):

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F11
```

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F11 --apply
```

If Python is not available, do the edits by hand, exactly as listed under **Edits** at the end of this file. If anything prints `STOP`, stop and report it.

## Step 2 — run the checks

```bash
cargo test -p pos
```

Expected: `test result: ok. 148 passed; 0 failed`. (Linux needs the package `libudev-dev`.)

## Step 3 — commit

```bash
git add -A
```

```bash
git commit -m "Fix F11: After a VAT rate change old receipts cannot be cancelled"
```

## Do NOT

- Do not change any other file, and do not "clean up" nearby code.
- Do not edit, skip or delete a failing test. If a test fails, stop and report its full output.

---

## Edits

Each FIND text occurs exactly once in the file. Copy every character, including spaces.

#### Edit 1 — `pos-app/src/db.rs`

FIND:

`````text
    Ok(())
}

/// Seed the 30-button grid with placeholder SKUs if the table is empty.
/// Rates and the label prefix come from config ([vat] / [ui]) — placeholder
/// layout: positions 1-20 basic rate, 21-25 reduced, 26-30 exempt (0%).
`````

REPLACE WITH:

`````text
    Ok(())
}

/// After a VAT law change (config.toml [vat] edited), move buttons and barcodes
/// from the OLD basic/reduced rate to the NEW one. Booked sales are not touched.
/// Returns true when something was changed.
pub fn apply_vat_rate_change(conn: &Connection, rates: &VatRates) -> DbResult<bool> {
    let read = |key: &str| -> DbResult<Option<i64>> {
        Ok(get_meta(conn, key)?.and_then(|s| s.parse().ok()))
    };
    let (new_basic, new_reduced) = (rates.basic as i64, rates.reduced as i64);
    let old = (read("vat_basic_rate")?, read("vat_reduced_rate")?);
    let changed = match old {
        (Some(b), Some(r)) => (b, r) != (new_basic, new_reduced),
        _ => false,
    };
    let tx = conn.unchecked_transaction()?;
    if let (true, (Some(old_basic), Some(old_reduced))) = (changed, old) {
        for table in ["buttons", "barcodes"] {
            // One CASE statement, so swapped values can never be mapped twice.
            tx.execute(
                &format!(
                    "UPDATE {table} SET vat_rate = CASE vat_rate WHEN ?1 THEN ?2 WHEN ?3 THEN ?4 ELSE vat_rate END"
                ),
                params![old_basic, new_basic, old_reduced, new_reduced],
            )?;
        }
    }
    set_meta(&tx, "vat_basic_rate", &new_basic.to_string())?;
    set_meta(&tx, "vat_reduced_rate", &new_reduced.to_string())?;
    tx.commit()?;
    Ok(changed)
}

/// Seed the 30-button grid with placeholder SKUs if the table is empty.
/// Rates and the label prefix come from config ([vat] / [ui]) — placeholder
/// layout: positions 1-20 basic rate, 21-25 reduced, 26-30 exempt (0%).
`````

#### Edit 2 — `pos-app/src/db.rs`

FIND:

`````text
    let receipt_no = max_existing.max(floor) + 1;
    let ts = now_rfc3339();

    let lines: Vec<(i64, u8)> = input.items.iter().map(|i| (i.line_hale, i.vat_rate)).collect();
    let vat = VatSummary::from_lines(&lines, rates).map_err(DbError::Invalid)?;
    if !vat.is_consistent() {
        return Err(DbError::Invalid("interní chyba výpočtu DPH".into()));
    }
`````

REPLACE WITH:

`````text
    let receipt_no = max_existing.max(floor) + 1;
    let ts = now_rfc3339();

    // A full storno mirrors the VAT booked on the original receipt, so it stays
    // exact (and possible) even after the VAT rates in config have changed.
    let items_total: i64 = input.items.iter().map(|i| i.line_hale).sum();
    let mirrored = match (input.is_storno, input.storno_of) {
        (true, Some(orig_no)) => get_sale(&tx, orig_no)?
            .filter(|orig| orig.total_hale == -items_total)
            .map(|orig| orig.vat.negated()),
        _ => None,
    };
    let vat = match mirrored {
        Some(v) => v,
        None => {
            let lines: Vec<(i64, u8)> =
                input.items.iter().map(|i| (i.line_hale, i.vat_rate)).collect();
            VatSummary::from_lines(&lines, rates).map_err(DbError::Invalid)?
        }
    };
    if !vat.is_consistent() {
        return Err(DbError::Invalid("interní chyba výpočtu DPH".into()));
    }
`````

#### Edit 3 — `pos-app/src/db.rs`

FIND:

`````text
        assert_eq!(kh_section(1_000_000, &dic), "A.5");
    }

    #[test]
    fn daily_report_sql_rounding_matches_rust_rounding() {
        let mut conn = test_conn();
`````

REPLACE WITH:

`````text
        assert_eq!(kh_section(1_000_000, &dic), "A.5");
    }

    #[test]
    fn vat_rate_change_keeps_old_stornos_exact_and_moves_buttons() {
        let mut conn = test_conn();
        let old = VatRates::default(); // 21 / 12
        seed_buttons(&conn, &old, "Položka", 5000).unwrap();
        assert!(!apply_vat_rate_change(&conn, &old).unwrap()); // first start: only remembers
        let mut sale = sale_input(4_990);
        sale.items[0].vat_rate = 12;
        let s1 = commit_sale(&mut conn, &sale, &old).unwrap();

        let new = VatRates { basic: 21, reduced: 15, exempt: 0 };
        assert!(apply_vat_rate_change(&conn, &new).unwrap());
        assert!(!apply_vat_rate_change(&conn, &new).unwrap()); // second start: nothing to do
        let on_old: i64 = conn
            .query_row("SELECT COUNT(*) FROM buttons WHERE vat_rate = 12", [], |r| r.get(0))
            .unwrap();
        assert_eq!(on_old, 0);

        // The old sale can still be cancelled, with exactly the booked VAT.
        let mut st = sale.clone();
        st.items[0].line_hale = -4_990;
        st.is_storno = true;
        st.storno_of = Some(s1.receipt_no);
        let s2 = commit_sale(&mut conn, &st, &new).unwrap();
        assert_eq!(s2.vat, s1.vat.negated());
    }

    #[test]
    fn daily_report_sql_rounding_matches_rust_rounding() {
        let mut conn = test_conn();
`````

#### Edit 4 — `pos-app/src/main.rs`

FIND:

`````text
    let opened = db::open(&db_path).and_then(|conn| {
        db::migrate(&conn)?;
        db::seed_buttons(&conn, &rates, &config.ui.button_label_prefix, config.shop.default_typical_max_czk)?;
        Ok(conn)
    });
    let conn = match opened {
`````

REPLACE WITH:

`````text
    let opened = db::open(&db_path).and_then(|conn| {
        db::migrate(&conn)?;
        db::seed_buttons(&conn, &rates, &config.ui.button_label_prefix, config.shop.default_typical_max_czk)?;
        if db::apply_vat_rate_change(&conn, &rates)? {
            tracing::warn!("VAT rates changed: buttons and barcodes moved to {} % / {} %", rates.basic, rates.reduced);
        }
        Ok(conn)
    });
    let conn = match opened {
`````

#### Edit 5 — `pos-app/src/receipt.rs`

FIND:

`````text
        }
    }

    // --- Line items (2-line retail format with VAT letter A/B/E) ---
    let mut total_qty: i64 = 0;
    for it in &sale.items {
`````

REPLACE WITH:

`````text
        }
    }

    // Rates printed on the receipt come from the sale itself, not from today's
    // config, so a reprint after a VAT change still shows the original rates.
    let (basic_rate, reduced_rate) = rates_of_sale(cfg, sale);

    // --- Line items (2-line retail format with VAT letter A/B/E) ---
    let mut total_qty: i64 = 0;
    for it in &sale.items {
`````

#### Edit 6 — `pos-app/src/receipt.rs`

FIND:

`````text
        let unit_hale = it.line_hale / qty;
        let vat_letter = if it.vat_rate == 0 {
            "A"
        } else if it.vat_rate == cfg.vat.reduced_rate {
            "B"
        } else {
            "E"
`````

REPLACE WITH:

`````text
        let unit_hale = it.line_hale / qty;
        let vat_letter = if it.vat_rate == 0 {
            "A"
        } else if it.vat_rate == reduced_rate {
            "B"
        } else {
            "E"
`````

#### Edit 7 — `pos-app/src/receipt.rs`

FIND:

`````text
        ));
    }
    if sale.vat.zaklad_reduced != 0 || sale.vat.dph_reduced != 0 {
        let lbl = format!("B {}%", cfg.vat.reduced_rate);
        out.push_str(&format!(
            "{}\n",
            vat_table_row(
`````

REPLACE WITH:

`````text
        ));
    }
    if sale.vat.zaklad_reduced != 0 || sale.vat.dph_reduced != 0 {
        let lbl = format!("B {reduced_rate}%");
        out.push_str(&format!(
            "{}\n",
            vat_table_row(
`````

#### Edit 8 — `pos-app/src/receipt.rs`

FIND:

`````text
        ));
    }
    if sale.vat.zaklad_basic != 0 || sale.vat.dph_basic != 0 {
        let lbl = format!("E {}%", cfg.vat.basic_rate);
        out.push_str(&format!(
            "{}\n",
            vat_table_row(
`````

REPLACE WITH:

`````text
        ));
    }
    if sale.vat.zaklad_basic != 0 || sale.vat.dph_basic != 0 {
        let lbl = format!("E {basic_rate}%");
        out.push_str(&format!(
            "{}\n",
            vat_table_row(
`````

#### Edit 9 — `pos-app/src/receipt.rs`

FIND:

`````text
    out
}

fn center(s: &str, w: usize) -> String {
    let len = s.chars().count();
    if len >= w {
`````

REPLACE WITH:

`````text
    out
}

/// (basic, reduced) VAT rate actually used by the sale's items.
fn rates_of_sale(cfg: &Config, sale: &Sale) -> (u8, u8) {
    let mut used: Vec<u8> = sale.items.iter().map(|i| i.vat_rate).filter(|r| *r != 0).collect();
    used.sort_unstable();
    used.dedup();
    let has_basic = sale.vat.zaklad_basic != 0 || sale.vat.dph_basic != 0;
    let has_reduced = sale.vat.zaklad_reduced != 0 || sale.vat.dph_reduced != 0;
    match (used.as_slice(), has_basic, has_reduced) {
        ([low, high], _, _) => (*high, *low),
        ([only], true, false) => (*only, cfg.vat.reduced_rate),
        ([only], false, true) => (cfg.vat.basic_rate, *only),
        _ => (cfg.vat.basic_rate, cfg.vat.reduced_rate),
    }
}

fn center(s: &str, w: usize) -> String {
    let len = s.chars().count();
    if len >= w {
`````

#### Edit 10 — `pos-app/src/receipt.rs`

FIND:

`````text
        assert!(!render_receipt(&cfg, &sale).contains("Zaokrouhlení:"));
    }

    #[test]
    fn title_small_consumer_sale_is_simplified() {
        let cfg = test_cfg();
`````

REPLACE WITH:

`````text
        assert!(!render_receipt(&cfg, &sale).contains("Zaokrouhlení:"));
    }

    #[test]
    fn reprint_after_vat_change_shows_original_rates() {
        let mut cfg = test_cfg();
        cfg.vat.reduced_rate = 15; // today's rate
        let mut sale = test_sale(11_200);
        sale.items[0].vat_rate = 12; // rate at the time of sale
        sale.vat = VatSummary { zaklad_reduced: 10_000, dph_reduced: 1_200, celkem: 11_200, ..Default::default() };
        let txt = render_receipt(&cfg, &sale);
        assert!(txt.contains("B 12%"), "receipt: {txt}");
        assert!(!txt.contains("15%"), "receipt: {txt}");
    }

    #[test]
    fn title_small_consumer_sale_is_simplified() {
        let cfg = test_cfg();
`````

#### Edit 11 — `pos-app/src/vat.rs`

FIND:

`````text
        for &(total, rate) in lines {
            if !rates.is_allowed(rate) {
                return Err(format!(
                    "vat_rate {rate} is not one of the configured rates ({}, {}, {})",
                    rates.basic, rates.reduced, rates.exempt
                ));
            }
`````

REPLACE WITH:

`````text
        for &(total, rate) in lines {
            if !rates.is_allowed(rate) {
                return Err(format!(
                    "sazba DPH {rate} % už neplatí (platné sazby: {} %, {} %, {} %) — opravte ji u tlačítka nebo čárového kódu v /admin",
                    rates.basic, rates.reduced, rates.exempt
                ));
            }
`````

#### Edit 12 — `pos-app/src/vat.rs`

FIND:

`````text
        Ok(s)
    }

    /// Invariant: Zaklad + DPH == Celkem, per bucket and in total.
    pub fn is_consistent(&self) -> bool {
        self.zaklad_basic + self.dph_basic + self.zaklad_reduced + self.dph_reduced + self.osvobozeno
`````

REPLACE WITH:

`````text
        Ok(s)
    }

    /// Exact opposite of an already booked sale. A storno must return precisely
    /// the VAT that was booked, even if the VAT rates have changed since.
    pub fn negated(&self) -> VatSummary {
        VatSummary {
            zaklad_basic: -self.zaklad_basic,
            dph_basic: -self.dph_basic,
            zaklad_reduced: -self.zaklad_reduced,
            dph_reduced: -self.dph_reduced,
            osvobozeno: -self.osvobozeno,
            celkem: -self.celkem,
        }
    }

    /// Invariant: Zaklad + DPH == Celkem, per bucket and in total.
    pub fn is_consistent(&self) -> bool {
        self.zaklad_basic + self.dph_basic + self.zaklad_reduced + self.dph_reduced + self.osvobozeno
`````
