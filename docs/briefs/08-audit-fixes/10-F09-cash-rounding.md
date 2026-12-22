# 10 · F09 (P1) — Cash total cannot be paid exactly (missing rounding to whole koruna)

> **ACCOUNTANT**
>
> The accountant must confirm the rounding **before go-live** (not before coding). Send this question:
>
> > Pokladna při platbě v hotovosti zaokrouhlí celkovou částku na celé koruny. Základ a DPH i částka odeslaná do EET zůstávají nezaokrouhlené, rozdíl je na účtence na řádku „Zaokrouhlení“ a v denní uzávěrce. Je to tak v pořádku, nebo máme do EET posílat zaokrouhlenou částku? Potřebujete součet zaokrouhlení i v měsíčním přehledu?

## Problem

There are no haléř coins, but the register asks for amounts like 15 000,33 Kč in cash.

## Result

Cash payments are rounded to whole koruna on the payment screen, receipt, customer display and daily report. Card payments stay exact.

## Before you start

- Brief 09 is finished and committed.
- `git status --short` prints nothing.

## Files

- `pos-app/src/db.rs`
- `pos-app/src/receipt.rs`
- `pos-app/src/vat.rs`
- `pos-app/src/web/mod.rs`
- `pos-app/src/web/static/admin.html`
- `pos-app/src/web/static/app.js`

## Step 1 — make the 19 edits

Easiest way (check first, then apply):

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F09
```

```bash
python3 docs/briefs/08-audit-fixes/apply_brief.py F09 --apply
```

If Python is not available, do the edits by hand, exactly as listed under **Edits** at the end of this file. If anything prints `STOP`, stop and report it.

## Step 2 — run the checks

```bash
cargo test -p pos
```

Expected: `test result: ok. 146 passed; 0 failed`. (Linux needs the package `libudev-dev`.)

```bash
node --check pos-app/src/web/static/app.js
```

Expected: no output.

## Step 3 — try it

Start the app. It runs in test mode without a certificate, so nothing is sent anywhere. Its database, settings and backups are in `target/debug/`:

```bash
cargo run -p pos
```

Open <http://127.0.0.1:8080> in Chrome or Edge.

1. Sell one item for `35,40` in cash → screen asks for `35,00 Kč`, receipt shows `Zaokrouhlení: -0,40` and `K úhradě: 35,00`.
2. Same item by card → `35,40 Kč`, no rounding line.

## Step 4 — commit

```bash
git add -A
```

```bash
git commit -m "Fix F09: Cash total cannot be paid exactly"
```

## Do NOT

- Do not change any other file, and do not "clean up" nearby code.
- Do not change `total_hale`, the VAT numbers, or the amount sent to EET. Rounding is only calculated for display and for the cash drawer total.
- Do not edit, skip or delete a failing test. If a test fails, stop and report its full output.

---

## Edits

Each FIND text occurs exactly once in the file. Copy every character, including spaces.

#### Edit 1 — `pos-app/src/db.rs`

FIND:

`````text
    pub cash_sales_hale: i64,
    pub cash_storno_hale: i64,
    pub cash_net_hale: i64,
    pub card_sales_hale: i64,
    pub card_storno_hale: i64,
    pub card_net_hale: i64,
`````

REPLACE WITH:

`````text
    pub cash_sales_hale: i64,
    pub cash_storno_hale: i64,
    pub cash_net_hale: i64,
    /// Sum of cash rounding to whole koruna; drawer = cash_net + cash_rounding.
    pub cash_rounding_hale: i64,
    pub card_sales_hale: i64,
    pub card_storno_hale: i64,
    pub card_net_hale: i64,
`````

#### Edit 2 — `pos-app/src/db.rs`

FIND:

`````text
            COALESCE(SUM(osvobozeno0_hale), 0),
            COALESCE(SUM(total_hale), 0),
            COALESCE(SUM(CASE WHEN pok_code IS NOT NULL AND pok_code != '' THEN 1 ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN pok_code IS NULL OR pok_code = '' THEN 1 ELSE 0 END), 0)
           FROM sales
           WHERE substr(ts, 1, 10) = ?1"#,
        params![ymd],
`````

REPLACE WITH:

`````text
            COALESCE(SUM(osvobozeno0_hale), 0),
            COALESCE(SUM(total_hale), 0),
            COALESCE(SUM(CASE WHEN pok_code IS NOT NULL AND pok_code != '' THEN 1 ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN pok_code IS NULL OR pok_code = '' THEN 1 ELSE 0 END), 0),
            COALESCE(SUM(CASE WHEN payment_method = 'cash'
                THEN (CASE WHEN total_hale < 0 THEN -1 ELSE 1 END) * ((ABS(total_hale) + 50) / 100) * 100 - total_hale
                ELSE 0 END), 0)
           FROM sales
           WHERE substr(ts, 1, 10) = ?1"#,
        params![ymd],
`````

#### Edit 3 — `pos-app/src/db.rs`

FIND:

`````text
                cash_sales_hale: cash_sales,
                cash_storno_hale: cash_storno,
                cash_net_hale: cash_sales + cash_storno,
                card_sales_hale: card_sales,
                card_storno_hale: card_storno,
                card_net_hale: card_sales + card_storno,
`````

REPLACE WITH:

`````text
                cash_sales_hale: cash_sales,
                cash_storno_hale: cash_storno,
                cash_net_hale: cash_sales + cash_storno,
                cash_rounding_hale: r.get(16)?,
                card_sales_hale: card_sales,
                card_storno_hale: card_storno,
                card_net_hale: card_sales + card_storno,
`````

#### Edit 4 — `pos-app/src/db.rs`

FIND:

`````text
        assert_eq!(kh_section(1_000_000, &dic), "A.5");
    }

    #[test]
    fn failed_migration_step_leaves_no_trace() {
        let conn = Connection::open_in_memory().unwrap();
`````

REPLACE WITH:

`````text
        assert_eq!(kh_section(1_000_000, &dic), "A.5");
    }

    #[test]
    fn daily_report_sql_rounding_matches_rust_rounding() {
        let mut conn = test_conn();
        let rates = VatRates::default();
        let mut expected = 0;
        for (i, hale) in [12_345, 4_950, 4_949, 100, 1].into_iter().enumerate() {
            commit_sale(&mut conn, &sale_input(hale), &rates).unwrap();
            expected += crate::vat::cash_rounding_hale(hale, "cash");
            if i == 0 {
                let mut st = sale_input(-hale);
                st.is_storno = true;
                st.storno_of = Some(1);
                commit_sale(&mut conn, &st, &rates).unwrap();
                expected += crate::vat::cash_rounding_hale(-hale, "cash");
            }
        }
        let rep = daily_report(&conn, &prague_today_ymd()).unwrap();
        assert_eq!(rep.cash_rounding_hale, expected);
        assert_eq!((rep.cash_net_hale + rep.cash_rounding_hale) % 100, 0);
    }

    #[test]
    fn failed_migration_step_leaves_no_trace() {
        let conn = Connection::open_in_memory().unwrap();
`````

#### Edit 5 — `pos-app/src/receipt.rs`

FIND:

`````text
use crate::config::Config;
use crate::db::Sale;
use crate::vat::fmt_czk_comma;

/// Render the receipt matching standard 80 mm (48-col) / 58 mm (32-col) Czech
/// retail thermal layout: centered shop header, 2-line item rows with VAT
`````

REPLACE WITH:

`````text
use crate::config::Config;
use crate::db::Sale;
use crate::vat::{cash_rounding_hale, fmt_czk_comma};

/// Render the receipt matching standard 80 mm (48-col) / 58 mm (32-col) Czech
/// retail thermal layout: centered shop header, 2-line item rows with VAT
`````

#### Edit 6 — `pos-app/src/receipt.rs`

FIND:

`````text
        "{}\n",
        left_right("Celkem:", &format!("{} CZK", fmt_czk_comma(sale.total_hale)), w)
    ));
    let pay = match sale.payment_method.as_str() {
        "card" => "Karta",
        _ => "Hotově",
`````

REPLACE WITH:

`````text
        "{}\n",
        left_right("Celkem:", &format!("{} CZK", fmt_czk_comma(sale.total_hale)), w)
    ));
    let rounding = cash_rounding_hale(sale.total_hale, &sale.payment_method);
    if rounding != 0 {
        out.push_str(&format!(
            "{}\n",
            left_right("Zaokrouhlení:", &format!("{} CZK", fmt_czk_comma(rounding)), w)
        ));
        out.push_str(&format!(
            "{}\n",
            left_right("K úhradě:", &format!("{} CZK", fmt_czk_comma(sale.total_hale + rounding)), w)
        ));
    }
    let pay = match sale.payment_method.as_str() {
        "card" => "Karta",
        _ => "Hotově",
`````

#### Edit 7 — `pos-app/src/receipt.rs`

FIND:

`````text
            fmt_czk_comma(report.cash_storno_hale)
        ));
    }
    out.push_str(&format!(
        "HOTOVOST V KASE: {:>10} Kč\n",
        fmt_czk_comma(report.cash_net_hale)
    ));
    out.push_str(&line);
    out.push('\n');
`````

REPLACE WITH:

`````text
            fmt_czk_comma(report.cash_storno_hale)
        ));
    }
    if report.cash_rounding_hale != 0 {
        out.push_str(&format!(
            "Zaokrouhlení:    {:>10} Kč\n",
            fmt_czk_comma(report.cash_rounding_hale)
        ));
    }
    out.push_str(&format!(
        "HOTOVOST V KASE: {:>10} Kč\n",
        fmt_czk_comma(report.cash_net_hale + report.cash_rounding_hale)
    ));
    out.push_str(&line);
    out.push('\n');
`````

#### Edit 8 — `pos-app/src/receipt.rs`

FIND:

`````text
        assert!(!receipt.contains("Zjednodušený"), "receipt: {receipt}");
    }

    #[test]
    fn title_small_consumer_sale_is_simplified() {
        let cfg = test_cfg();
`````

REPLACE WITH:

`````text
        assert!(!receipt.contains("Zjednodušený"), "receipt: {receipt}");
    }

    #[test]
    fn cash_receipt_shows_rounding_and_card_receipt_does_not() {
        let cfg = test_cfg();
        let mut sale = test_sale(12_345);
        let cash = render_receipt(&cfg, &sale);
        assert!(cash.contains("123,45 CZK"), "receipt: {cash}");
        assert!(cash.contains("Zaokrouhlení:"), "receipt: {cash}");
        assert!(cash.contains("-0,45 CZK") && cash.contains("123,00 CZK"), "receipt: {cash}");
        sale.payment_method = "card".into();
        assert!(!render_receipt(&cfg, &sale).contains("Zaokrouhlení:"));
    }

    #[test]
    fn title_small_consumer_sale_is_simplified() {
        let cfg = test_cfg();
`````

#### Edit 9 — `pos-app/src/receipt.rs`

FIND:

`````text
            cash_sales_hale: 150_000,
            cash_storno_hale: -10_000,
            cash_net_hale: 140_000,
            card_sales_hale: 85_000,
            card_storno_hale: 0,
            card_net_hale: 85_000,
`````

REPLACE WITH:

`````text
            cash_sales_hale: 150_000,
            cash_storno_hale: -10_000,
            cash_net_hale: 140_000,
            cash_rounding_hale: -33,
            card_sales_hale: 85_000,
            card_storno_hale: 0,
            card_net_hale: 85_000,
`````

#### Edit 10 — `pos-app/src/receipt.rs`

FIND:

`````text
        let txt = render_z_report(&cfg, &rep);
        assert!(txt.contains("DENNÍ UZÁVĚRKA (Z-REPORT)"));
        assert!(txt.contains("HOTOVOST V KASE:"));
        assert!(txt.contains("1400,00 Kč"));
        assert!(txt.contains("KARTA čistá:"));
        assert!(txt.contains("850,00 Kč"));
        assert!(txt.contains("CELKEM ČISTÁ:"));
`````

REPLACE WITH:

`````text
        let txt = render_z_report(&cfg, &rep);
        assert!(txt.contains("DENNÍ UZÁVĚRKA (Z-REPORT)"));
        assert!(txt.contains("HOTOVOST V KASE:"));
        assert!(txt.contains("1399,67 Kč"), "drawer = net cash + rounding: {txt}");
        assert!(txt.contains("KARTA čistá:"));
        assert!(txt.contains("850,00 Kč"));
        assert!(txt.contains("CELKEM ČISTÁ:"));
`````

#### Edit 11 — `pos-app/src/vat.rs`

FIND:

`````text
    Ok(())
}

/// Format haléře as Czech koruna with decimal comma: 125000 -> "1250,00".
pub fn fmt_czk_comma(hale: i64) -> String {
    let sign = if hale < 0 { "-" } else { "" };
`````

REPLACE WITH:

`````text
    Ok(())
}

/// Rounding of a CASH payment to whole koruna, in signed haléře (0 for card).
/// 0,50 Kč and more rounds up; a storno rounds exactly opposite to its sale.
/// It is NOT part of the VAT base: `total_hale` in the ledger stays exact.
pub fn cash_rounding_hale(total_hale: i64, payment_method: &str) -> i64 {
    if payment_method != "cash" {
        return 0;
    }
    let rounded = (total_hale.abs() + 50) / 100 * 100;
    rounded * total_hale.signum() - total_hale
}

/// Format haléře as Czech koruna with decimal comma: 125000 -> "1250,00".
pub fn fmt_czk_comma(hale: i64) -> String {
    let sign = if hale < 0 { "-" } else { "" };
`````

#### Edit 12 — `pos-app/src/vat.rs`

FIND:

`````text
        assert_eq!((z, d), (5_555, 0));
    }

    #[test]
    fn rounding_half_up() {
        // 0.05 haléř edge: celkem = 121 hale (1.21 Kč) at 21% -> dph = round(121*21/121)=21
`````

REPLACE WITH:

`````text
        assert_eq!((z, d), (5_555, 0));
    }

    #[test]
    fn cash_rounds_to_whole_koruna_and_storno_mirrors_it() {
        assert_eq!(cash_rounding_hale(1_500_033, "cash"), -33);
        assert_eq!(cash_rounding_hale(4_950, "cash"), 50);
        assert_eq!(cash_rounding_hale(4_949, "cash"), -49);
        assert_eq!(cash_rounding_hale(5_000, "cash"), 0);
        assert_eq!(cash_rounding_hale(4_950, "card"), 0);
        for t in [1, 49, 50, 51, 99, 100, 4_950, 1_500_033] {
            assert_eq!(cash_rounding_hale(-t, "cash"), -cash_rounding_hale(t, "cash"));
            assert_eq!((t + cash_rounding_hale(t, "cash")) % 100, 0);
        }
    }

    #[test]
    fn rounding_half_up() {
        // 0.05 haléř edge: celkem = 121 hale (1.21 Kč) at 21% -> dph = round(121*21/121)=21
`````

#### Edit 13 — `pos-app/src/web/mod.rs`

FIND:

`````text
            crate::ops::set_status(&s, "hw_drawer", "ok", None, "zásuvka OK");
        }
    }
    if let Err(e) = s.hardware.pole_display(
        &format!("Účtenka {}", sale.receipt_no),
        &format!("{} Kč", crate::vat::fmt_czk_comma(sale.total_hale)),
    ) {
        crate::ops::record(&s, "warn", crate::ops::Code::HwPrintFail.as_str(), "hardware", &format!("displej zákazníka účtenky {}: {e}", sale.receipt_no));
        crate::ops::set_status(&s, "hw_pole", "warn", Some(crate::ops::Code::HwPrintFail.as_str()), &format!("displej selhal: {e}"));
`````

REPLACE WITH:

`````text
            crate::ops::set_status(&s, "hw_drawer", "ok", None, "zásuvka OK");
        }
    }
    let payable = sale.total_hale + crate::vat::cash_rounding_hale(sale.total_hale, &sale.payment_method);
    if let Err(e) = s.hardware.pole_display(
        &format!("Účtenka {}", sale.receipt_no),
        &format!("{} Kč", crate::vat::fmt_czk_comma(payable)),
    ) {
        crate::ops::record(&s, "warn", crate::ops::Code::HwPrintFail.as_str(), "hardware", &format!("displej zákazníka účtenky {}: {e}", sale.receipt_no));
        crate::ops::set_status(&s, "hw_pole", "warn", Some(crate::ops::Code::HwPrintFail.as_str()), &format!("displej selhal: {e}"));
`````

#### Edit 14 — `pos-app/src/web/mod.rs`

FIND:

`````text
    }
    match s.hardware.pole_display(
        &format!("Storno {}", sale.receipt_no),
        &format!("{} Kč", crate::vat::fmt_czk_comma(sale.total_hale)),
    ) {
        Ok(()) => crate::ops::set_status(&s, "hw_pole", "ok", None, "displej OK"),
        Err(e) => {
`````

REPLACE WITH:

`````text
    }
    match s.hardware.pole_display(
        &format!("Storno {}", sale.receipt_no),
        &format!(
            "{} Kč",
            crate::vat::fmt_czk_comma(
                sale.total_hale + crate::vat::cash_rounding_hale(sale.total_hale, &sale.payment_method)
            )
        ),
    ) {
        Ok(()) => crate::ops::set_status(&s, "hw_pole", "ok", None, "displej OK"),
        Err(e) => {
`````

#### Edit 15 — `pos-app/src/web/static/admin.html`

FIND:

`````text
  $("z-preview").textContent = d.text || "";

  const kpis = [
    ["Hotovost v kase (čistá)", fmtCzkSigned(rep.cash_net_hale)],
    ["Karta (čistá)", fmtCzkSigned(rep.card_net_hale)],
    ["Celkem tržby", fmtCzkSigned(rep.total_net_hale)],
    ["Doklady", `${rep.sale_count} prodejů · ${rep.storno_count} storn`],
`````

REPLACE WITH:

`````text
  $("z-preview").textContent = d.text || "";

  const kpis = [
    ["Hotovost v kase (čistá)", fmtCzkSigned(rep.cash_net_hale + (rep.cash_rounding_hale || 0))],
    ["Karta (čistá)", fmtCzkSigned(rep.card_net_hale)],
    ["Celkem tržby", fmtCzkSigned(rep.total_net_hale)],
    ["Doklady", `${rep.sale_count} prodejů · ${rep.storno_count} storn`],
`````

#### Edit 16 — `pos-app/src/web/static/app.js`

FIND:

`````text
  return state.cart.reduce((s, it) => s + Math.round(parseFloat(it.price_czk.replace(",", ".")) * 100), 0);
}

function fmtItemCount(n) {
  if (n === 1) return "1 položka";
  if (n >= 2 && n <= 4) return `${n} položky`;
`````

REPLACE WITH:

`````text
  return state.cart.reduce((s, it) => s + Math.round(parseFloat(it.price_czk.replace(",", ".")) * 100), 0);
}

// Amount the customer really pays: cash is rounded to whole koruna, card is
// exact. Must match cash_rounding_hale() in src/vat.rs.
function payableHale(method) {
  const total = cartTotalHale();
  return method === "cash" ? Math.round(total / 100) * 100 : total;
}

function fmtItemCount(n) {
  if (n === 1) return "1 položka";
  if (n >= 2 && n <= 4) return `${n} položky`;
`````

#### Edit 17 — `pos-app/src/web/static/app.js`

FIND:

`````text
  addLine("Počet položek:", String(state.cart.length), false);
  addLine("Celkem:", fmtCzk(total), true);
  if (p && p.method === "cash") {
    addLine("Přijato:", fmtCzk(p.received), false);
    if (p.received > total) addLine("Vrátit:", fmtCzk(p.received - total), false);
  }
  addLine("Platba:", p && p.method === "card" ? "Karta" : "Hotově", false);
`````

REPLACE WITH:

`````text
  addLine("Počet položek:", String(state.cart.length), false);
  addLine("Celkem:", fmtCzk(total), true);
  if (p && p.method === "cash") {
    const payable = payableHale("cash");
    if (payable !== total) {
      addLine("Zaokrouhlení:", fmtCzk(payable - total), false);
      addLine("K úhradě:", fmtCzk(payable), true);
    }
    addLine("Přijato:", fmtCzk(p.received), false);
    if (p.received > payable) addLine("Vrátit:", fmtCzk(p.received - payable), false);
  }
  addLine("Platba:", p && p.method === "card" ? "Karta" : "Hotově", false);
`````

#### Edit 18 — `pos-app/src/web/static/app.js`

FIND:

`````text
function openPayModal(method) {
  if (!state.cart.length) return;
  const total = cartTotalHale();
  // Default received = exact total so cashier can tap Confirm immediately for exact cash,
  // or tap any coin/banknote (first tap starts counting from 0).
  state.pendingPay = { method: method || "cash", received: total, tapped: false };
  $("pay-total").textContent = fmtCzk(total);
  $("pay-modal").classList.remove("hidden");
  updatePayModal();
}

function updatePayModal() {
  const total = cartTotalHale();
  const p = state.pendingPay;
  if (!p) return;
  $("cash-pad").classList.toggle("hidden", p.method !== "cash");
  $("pm-cash").classList.toggle("selected", p.method === "cash");
  $("pm-card").classList.toggle("selected", p.method === "card");
`````

REPLACE WITH:

`````text
function openPayModal(method) {
  if (!state.cart.length) return;
  const total = payableHale(method || "cash");
  // Default received = exact total so cashier can tap Confirm immediately for exact cash,
  // or tap any coin/banknote (first tap starts counting from 0).
  state.pendingPay = { method: method || "cash", received: total, tapped: false };
  $("pay-modal").classList.remove("hidden");
  updatePayModal();
}

function updatePayModal() {
  const p = state.pendingPay;
  if (!p) return;
  const total = payableHale(p.method);
  // Until the cashier taps a coin or note, "received" follows the exact amount.
  if (!p.tapped) p.received = total;
  $("pay-total").textContent = fmtCzk(total);
  $("cash-pad").classList.toggle("hidden", p.method !== "cash");
  $("pm-cash").classList.toggle("selected", p.method === "cash");
  $("pm-card").classList.toggle("selected", p.method === "card");
`````

#### Edit 19 — `pos-app/src/web/static/app.js`

FIND:

`````text
};
$("btn-exact").onclick = () => {
  if (!state.pendingPay) return;
  state.pendingPay.received = cartTotalHale();
  state.pendingPay.tapped = false;
  updatePayModal();
};
`````

REPLACE WITH:

`````text
};
$("btn-exact").onclick = () => {
  if (!state.pendingPay) return;
  state.pendingPay.received = payableHale(state.pendingPay.method);
  state.pendingPay.tapped = false;
  updatePayModal();
};
`````
