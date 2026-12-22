//! Plain-text thermal receipt rendering (zjednodušený daňový doklad).

use crate::config::Config;
use crate::db::Sale;
use crate::vat::{cash_rounding_hale, fmt_czk_comma};

/// Render the receipt matching standard 80 mm (48-col) / 58 mm (32-col) Czech
/// retail thermal layout: centered shop header, 2-line item rows with VAT
/// letter (A/B/E), bold/double-size `Celkem:` line (enlarged by `build_receipt_bytes`
/// on thermal printers), 4-column `Přehled DPH` table, cashier & timestamp footer.
/// In playground mode every receipt is watermarked.
pub fn render_receipt(cfg: &Config, sale: &Sale) -> String {
    let mut out = String::new();
    let w = cfg.hardware.printer_cols.clamp(28, 48); // 32 (58mm) or 42/48 (80mm)
    let line = "-".repeat(w);

    if cfg.is_playground() {
        out.push_str(&format!("{}\n", center("*** TESTOVACÍ ÚČTENKA ***", w)));
        out.push_str(&format!("{}\n", center("*** NEPLATNÝ DOKLAD ***", w)));
    }

    // --- Header ---
    for l in wrap_text(&cfg.shop.name, w) {
        out.push_str(&format!("{}\n", center(&l, w)));
    }
    if !cfg.shop.address.trim().is_empty() {
        for l in wrap_text(&format!("Prov.: {}", cfg.shop.address.trim()), w) {
            out.push_str(&format!("{}\n", center(&l, w)));
        }
    }
    out.push_str(&format!(
        "{}\n",
        center(&format!("IČO: {}  DIČ: {}", cfg.shop.ico, cfg.shop.dic), w)
    ));
    out.push_str(&format!("{}\n", center("Váš účet", w)));

    let over_limit = sale.total_hale.abs() > crate::db::FULL_DOCUMENT_LIMIT_HALE;
    let full_document = sale.has_full_buyer();
    let doc_title = if sale.is_storno && over_limit && !full_document {
        format!("STORNO dokladu o prodeji #{}", sale.receipt_no)
    } else if sale.is_storno {
        format!("Opravný daňový doklad (STORNO) #{}", sale.receipt_no)
    } else if full_document {
        format!("Daňový doklad #{}", sale.receipt_no)
    } else if over_limit {
        // Consumer purchase over 10 000 Kč: not a tax document at all.
        format!("Doklad o prodeji #{}", sale.receipt_no)
    } else {
        format!("Zjednodušený daňový doklad #{}", sale.receipt_no)
    };
    for l in wrap_text(&doc_title, w) {
        out.push_str(&format!("{}\n", center(&l, w)));
    }
    if sale.is_storno {
        if let Some(orig) = sale.storno_of {
            out.push_str(&format!("{}\n", center(&format!("K účtence č.: {orig}"), w)));
        }
    }

    // Rates printed on the receipt come from the sale itself, not from today's
    // config, so a reprint after a VAT change still shows the original rates.
    let (basic_rate, reduced_rate) = rates_of_sale(cfg, sale);

    // --- Line items (2-line retail format with VAT letter A/B/E) ---
    let mut total_qty: i64 = 0;
    for it in &sale.items {
        let qty = it.qty.max(1);
        total_qty += qty;
        for l in wrap_text(&it.label, w) {
            out.push_str(&format!("{l}\n"));
        }
        let unit_hale = it.line_hale / qty;
        let vat_letter = if it.vat_rate == 0 {
            "A"
        } else if it.vat_rate == reduced_rate {
            "B"
        } else {
            "E"
        };
        let left = format!("  {}ks  x {} CZK/ks", qty, fmt_czk_comma(unit_hale));
        let right = format!("{} CZK {}", fmt_czk_comma(it.line_hale), vat_letter);
        out.push_str(&format!("{}\n", left_right(&left, &right, w)));
        if full_document {
            // § 29 ZDPH: unit price without VAT.
            let (unit_net, _) = crate::vat::split_vat_inclusive(unit_hale, it.vat_rate);
            out.push_str(&format!(
                "{}\n",
                left_right("  cena/ks bez DPH", &format!("{} CZK", fmt_czk_comma(unit_net)), w)
            ));
        }
    }

    out.push_str(&line);
    out.push('\n');

    // --- Totals ---
    out.push_str(&format!(
        "{}\n",
        left_right("Počet položek:", &total_qty.to_string(), w)
    ));
    out.push_str(&format!(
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
    };
    out.push_str(&format!("{}\n", left_right("Platba:", pay, w)));
    if let Some(name) = &sale.buyer_name {
        for l in wrap_text(&format!("Odběratel: {name}"), w) {
            out.push_str(&format!("{l}\n"));
        }
    }
    if let Some(address) = &sale.buyer_address {
        for l in wrap_text(&format!("Sídlo: {address}"), w) {
            out.push_str(&format!("{l}\n"));
        }
    }
    if let Some(ico) = &sale.buyer_ico {
        out.push_str(&format!("{}\n", left_right("Odběratel IČO:", ico, w)));
    }
    if let Some(dic) = &sale.buyer_dic {
        out.push_str(&format!("{}\n", left_right("Odběratel DIČ:", dic, w)));
    }

    // --- 4-column Přehled DPH table (Sazba | Netto | DPH | Celkem) ---
    out.push_str(&format!("{}\n", center("Přehled DPH", w)));
    out.push_str(&format!("{}\n", vat_table_row("Sazba", "Netto", "DPH", "Celkem", w)));
    if sale.vat.osvobozeno != 0 {
        out.push_str(&format!(
            "{}\n",
            vat_table_row(
                "A 0%",
                &fmt_czk_comma(sale.vat.osvobozeno),
                "0,00",
                &fmt_czk_comma(sale.vat.osvobozeno),
                w
            )
        ));
    }
    if sale.vat.zaklad_reduced != 0 || sale.vat.dph_reduced != 0 {
        let lbl = format!("B {reduced_rate}%");
        out.push_str(&format!(
            "{}\n",
            vat_table_row(
                &lbl,
                &fmt_czk_comma(sale.vat.zaklad_reduced),
                &fmt_czk_comma(sale.vat.dph_reduced),
                &fmt_czk_comma(sale.vat.zaklad_reduced + sale.vat.dph_reduced),
                w
            )
        ));
    }
    if sale.vat.zaklad_basic != 0 || sale.vat.dph_basic != 0 {
        let lbl = format!("E {basic_rate}%");
        out.push_str(&format!(
            "{}\n",
            vat_table_row(
                &lbl,
                &fmt_czk_comma(sale.vat.zaklad_basic),
                &fmt_czk_comma(sale.vat.dph_basic),
                &fmt_czk_comma(sale.vat.zaklad_basic + sale.vat.dph_basic),
                w
            )
        ));
    }
    let netto_sum = sale.vat.osvobozeno + sale.vat.zaklad_reduced + sale.vat.zaklad_basic;
    let dph_sum = sale.vat.dph_reduced + sale.vat.dph_basic;
    out.push_str(&format!(
        "{}\n",
        vat_table_row(
            "Součet",
            &fmt_czk_comma(netto_sum),
            &fmt_czk_comma(dph_sum),
            &fmt_czk_comma(sale.total_hale),
            w
        )
    ));

    out.push_str(&line);
    out.push('\n');

    // --- Footer ---
    let issuer = if !cfg.shop.provozovatel.trim().is_empty() {
        cfg.shop.provozovatel.trim()
    } else {
        cfg.shop.name.trim()
    };
    if !issuer.is_empty() {
        out.push_str(&format!("Vystavil: {issuer}\n"));
    }
    out.push_str(&format!("{}\n", pretty_ts(&sale.ts)));
    match &sale.pok_code {
        Some(pok) => out.push_str(&format!("EET POK: {pok}\n")),
        None => out.push_str("EET: zaúčtováno do 48 h (offline fronta)\n"),
    }
    out.push_str(&format!("{}\n", center("Děkujeme za Váš nákup!", w)));
    out
}

/// Plain-text thermal Daily Closure / Z-Report ("Denní uzávěrka") for a Czech
/// calendar day. Shows exact net cash expected in the cash drawer, net card
/// sales, stornos, VAT breakdown by configured rates, and EET queue state.
pub fn render_z_report(cfg: &Config, report: &crate::db::DailyReport) -> String {
    let mut out = String::new();
    let w = cfg.hardware.printer_cols.clamp(28, 48);
    let line = "-".repeat(w);
    let eq = "=".repeat(w);

    if cfg.is_playground() {
        out.push_str("*** TEST REŽIM (PLAYGROUND) ***\n");
    }
    out.push_str(&format!("{}\n", center("DENNÍ UZÁVĚRKA (Z-REPORT)", w)));
    out.push_str(&format!("{}\n", center(&cfg.shop.name, w)));
    out.push_str(&format!("IČO: {}  DIČ: {}\n", cfg.shop.ico, cfg.shop.dic));
    out.push_str(&format!("Datum: {}\n", report.date));
    out.push_str(&format!("Vytvořeno: {}\n", pretty_ts(&crate::db::now_rfc3339())));
    out.push_str(&eq);
    out.push('\n');

    let range = match (report.first_receipt_no, report.last_receipt_no) {
        (Some(a), Some(b)) => format!("č. {a} – {b}"),
        _ => "žádné účtenky".into(),
    };
    out.push_str(&format!("Doklady: {range}\n"));
    out.push_str(&format!(
        "Prodeje: {}  |  Storna: {}\n",
        report.sale_count, report.storno_count
    ));
    out.push_str(&line);
    out.push('\n');

    out.push_str(&format!(
        "HOTOVOST tržby:  {:>10} Kč\n",
        fmt_czk_comma(report.cash_sales_hale)
    ));
    if report.cash_storno_hale != 0 {
        out.push_str(&format!(
            "HOTOVOST storna: {:>10} Kč\n",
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

    out.push_str(&format!(
        "KARTA tržby:     {:>10} Kč\n",
        fmt_czk_comma(report.card_sales_hale)
    ));
    if report.card_storno_hale != 0 {
        out.push_str(&format!(
            "KARTA storna:    {:>10} Kč\n",
            fmt_czk_comma(report.card_storno_hale)
        ));
    }
    out.push_str(&format!(
        "KARTA čistá:     {:>10} Kč\n",
        fmt_czk_comma(report.card_net_hale)
    ));
    out.push_str(&eq);
    out.push('\n');
    out.push_str(&format!(
        "CELKEM ČISTÁ:    {:>10} Kč\n",
        fmt_czk_comma(report.total_net_hale)
    ));
    out.push_str(&line);
    out.push('\n');

    out.push_str("Rozpis DPH (čistý):\n");
    out.push_str(&format!(
        "  {}% zákl: {}  DPH: {}\n",
        cfg.vat.basic_rate,
        fmt_czk_comma(report.vat.zaklad_basic),
        fmt_czk_comma(report.vat.dph_basic)
    ));
    out.push_str(&format!(
        "  {}% zákl: {}  DPH: {}\n",
        cfg.vat.reduced_rate,
        fmt_czk_comma(report.vat.zaklad_reduced),
        fmt_czk_comma(report.vat.dph_reduced)
    ));
    if report.vat.osvobozeno != 0 {
        out.push_str(&format!(
            "  0% osvobozeno: {}\n",
            fmt_czk_comma(report.vat.osvobozeno)
        ));
    }
    out.push_str(&line);
    out.push('\n');
    out.push_str(&format!(
        "EET odesláno: {}  |  ve frontě: {}\n",
        report.eet_sent_count, report.eet_pending_count
    ));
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
        return s.to_string();
    }
    let pad = (w - len) / 2;
    format!("{}{}", " ".repeat(pad), s)
}

/// Align `left` to the left edge and `right` to the right edge of a `w`-column line.
fn left_right(left: &str, right: &str, w: usize) -> String {
    let l = left.chars().count();
    let r = right.chars().count();
    if l + 1 + r <= w {
        format!("{}{}{}", left, " ".repeat(w - l - r), right)
    } else {
        format!("{left} {right}")
    }
}

/// Word-wrap `text` to lines of at most `w` characters (char-safe for Czech UTF-8).
fn wrap_text(text: &str, w: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut cur = String::new();
    for word in text.split_whitespace() {
        let wlen = word.chars().count();
        let clen = cur.chars().count();
        if cur.is_empty() {
            if wlen <= w {
                cur.push_str(word);
            } else {
                // Hard-split a single overlong token by char boundary.
                let chars: Vec<char> = word.chars().collect();
                for chunk in chars.chunks(w.max(1)) {
                    lines.push(chunk.iter().collect());
                }
            }
        } else if clen + 1 + wlen <= w {
            cur.push(' ');
            cur.push_str(word);
        } else {
            lines.push(std::mem::take(&mut cur));
            if wlen <= w {
                cur.push_str(word);
            } else {
                let chars: Vec<char> = word.chars().collect();
                for chunk in chars.chunks(w.max(1)) {
                    lines.push(chunk.iter().collect());
                }
            }
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

/// Format one row of the 4-column `Přehled DPH` table (`Sazba | Netto | DPH | Celkem`).
fn vat_table_row(col1: &str, col2: &str, col3: &str, col4: &str, w: usize) -> String {
    let pad_left = |s: &str, width: usize| -> String {
        let n = s.chars().count();
        if n >= width {
            s.to_string()
        } else {
            format!("{}{}", s, " ".repeat(width - n))
        }
    };
    let pad_right = |s: &str, width: usize| -> String {
        let n = s.chars().count();
        if n >= width {
            format!(" {s}")
        } else {
            format!("{}{}", " ".repeat(width - n), s)
        }
    };
    // Allocate column widths proportionally to paper width (48 cols: 8 + 12 + 11 + 17 = 48).
    let c1 = 7usize.min(w / 4);
    let rem = w.saturating_sub(c1);
    let c2 = (rem * 30) / 100;
    let c3 = (rem * 28) / 100;
    let c4 = rem.saturating_sub(c2 + c3);
    format!(
        "{}{}{}{}",
        pad_left(col1, c1),
        pad_right(col2, c2),
        pad_right(col3, c3),
        pad_right(col4, c4),
    )
}

/// RFC3339 instant -> "DD.MM.YYYY HH:MM:SS" in Europe/Prague local time
/// (display only; storage keeps the RFC3339 instant).
fn pretty_ts(rfc3339: &str) -> String {
    use time::format_description::well_known::Rfc3339;
    match time::OffsetDateTime::parse(rfc3339, &Rfc3339) {
        Ok(dt) => crate::db::to_prague(dt)
            .format(&time::macros::format_description!(
                "[day].[month].[year] [hour]:[minute]:[second]"
            ))
            .unwrap_or_else(|_| rfc3339.to_string()),
        Err(_) => rfc3339.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{Sale, SaleItemInput};
    use crate::vat::VatSummary;

    fn test_cfg() -> Config {
        toml::from_str(include_str!("../config.toml")).expect("embedded config.toml must parse")
    }

    fn test_sale(total_hale: i64) -> Sale {
        Sale {
            id: 1,
            receipt_no: 1,
            ts: "2026-07-15T10:00:00+02:00".into(),
            payment_method: "cash".into(),
            total_hale,
            vat: VatSummary {
                zaklad_basic: total_hale,
                dph_basic: 0,
                zaklad_reduced: 0,
                dph_reduced: 0,
                osvobozeno: 0,
                celkem: total_hale,
            },
            buyer_ico: None,
            buyer_dic: None,
            buyer_name: None,
            buyer_address: None,
            is_storno: false,
            kh_section: "A.5".into(),
            pok_code: None,
            storno_of: None,
            items: vec![SaleItemInput {
                position: 1,
                label: "Položka 01".into(),
                vat_rate: 21,
                qty: 1,
                line_hale: total_hale,
            }],
        }
    }

    #[test]
    fn center_short_string() {
        assert_eq!(center("abc", 7), "  abc");
    }

    #[test]
    fn center_pads_by_char_count_not_bytes() {
        // "Účtenka" is 7 chars but 8 bytes (Ú is 2 bytes) — pad by chars.
        assert_eq!(center("Účtenka", 11), "  Účtenka");
    }

    #[test]
    fn long_czech_label_wraps_cleanly_without_panic() {
        let cfg = test_cfg();
        let mut sale = test_sale(25_000);
        sale.items[0].label = "VEEV ONE 1000 POD 2KS BLUE RASP. Čerstvé pečivo".into();
        let receipt = render_receipt(&cfg, &sale);
        assert!(receipt.contains("VEEV ONE 1000 POD"), "receipt: {receipt}");
        assert!(receipt.contains("Čerstvé pečivo"), "receipt: {receipt}");
        assert!(!receipt.contains('…'), "receipt must not contain U+2026: {receipt}");
    }

    fn with_buyer(mut sale: Sale) -> Sale {
        sale.buyer_ico = Some("12345678".into());
        sale.buyer_dic = Some("CZ12345678".into());
        sale.buyer_name = Some("Odběratel s.r.o.".into());
        sale.buyer_address = Some("Dlouhá 1, 11000 Praha 1".into());
        sale
    }

    #[test]
    fn over_10000_kc_only_a_full_buyer_makes_a_tax_document() {
        let cfg = test_cfg();
        let consumer = render_receipt(&cfg, &test_sale(1_500_000));
        assert!(consumer.contains("Doklad o prodeji #1"), "receipt: {consumer}");
        assert!(!consumer.to_lowercase().contains("daňový doklad"), "receipt: {consumer}");
        assert!(!consumer.contains("bez DPH"), "receipt: {consumer}");

        let firm = render_receipt(&cfg, &with_buyer(test_sale(1_210_000)));
        assert!(firm.contains("Daňový doklad #1") && !firm.contains("Zjednodušený"), "receipt: {firm}");
        for part in ["Odběratel: Odběratel s.r.o.", "Sídlo: Dlouhá 1", "CZ12345678", "10000,00 CZK"] {
            assert!(firm.contains(part), "missing {part}: {firm}");
        }
    }

    #[test]
    fn storno_of_a_consumer_receipt_over_10000_is_not_a_tax_document() {
        let cfg = test_cfg();
        let mut sale = test_sale(-1_500_000);
        sale.is_storno = true;
        sale.storno_of = Some(1);
        assert!(!render_receipt(&cfg, &sale).to_lowercase().contains("daňový doklad"));
        assert!(render_receipt(&cfg, &with_buyer(sale)).contains("Opravný daňový doklad"));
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
        let receipt = render_receipt(&cfg, &test_sale(25_000));
        assert!(receipt.contains("Zjednodušený daňový doklad #1"), "receipt: {receipt}");
        assert!(receipt.contains("Přehled DPH"), "receipt: {receipt}");
        assert!(receipt.contains("Děkujeme za Váš nákup!"), "receipt: {receipt}");
    }

    #[test]
    fn title_b2b_buyer_is_full_tax_document() {
        let cfg = test_cfg();
        let receipt = render_receipt(&cfg, &with_buyer(test_sale(25_000)));
        assert!(receipt.contains("Daňový doklad #1"), "receipt: {receipt}");
        assert!(!receipt.contains("Zjednodušený"), "receipt: {receipt}");
        // IČO/DIČ without name and address stays a simplified document.
        let mut sale = test_sale(25_000);
        sale.buyer_dic = Some("CZ12345678".into());
        assert!(render_receipt(&cfg, &sale).contains("Zjednodušený daňový doklad #1"));
    }

    #[test]
    fn title_storno_is_corrective_document_with_original_ref() {
        let cfg = test_cfg();
        let mut sale = test_sale(-25_000);
        sale.is_storno = true;
        sale.storno_of = Some(1);
        sale.receipt_no = 2;
        let receipt = render_receipt(&cfg, &sale);
        assert!(receipt.contains("Opravný daňový doklad (STORNO)"), "receipt: {receipt}");
        assert!(receipt.contains("#2"), "receipt: {receipt}");
        assert!(receipt.contains("K účtence č.: 1"), "receipt: {receipt}");
        assert!(!receipt.contains("Zjednodušený"), "receipt: {receipt}");
    }

    #[test]
    fn receipt_80mm_48_cols_renders_full_retail_table_and_totals() {
        let mut cfg = test_cfg();
        cfg.hardware.printer_cols = 48;
        cfg.shop.provozovatel = "Luyen Dao Thi".into();
        let receipt = render_receipt(&cfg, &test_sale(107_700));
        assert!(receipt.contains(&"-".repeat(48)));
        assert!(receipt.contains("Počet položek:"));
        assert!(receipt.contains("Celkem:"));
        assert!(receipt.contains("1077,00 CZK"));
        assert!(receipt.contains("Přehled DPH"));
        assert!(receipt.contains("Vystavil: Luyen Dao Thi"));
        assert!(receipt.contains("Děkujeme za Váš nákup!"));
    }

    #[test]
    fn pretty_ts_renders_prague_local_time() {
        // Winter: CET (+01:00)
        assert_eq!(pretty_ts("2026-01-15T10:00:00Z"), "15.01.2026 11:00:00");
        // Summer: CEST (+02:00)
        assert_eq!(pretty_ts("2026-07-15T10:00:00Z"), "15.07.2026 12:00:00");
        // Unparseable input passes through unchanged.
        assert_eq!(pretty_ts("nonsense"), "nonsense");
    }

    #[test]
    fn z_report_renders_cash_drawer_card_and_vat_totals() {
        let cfg = test_cfg();
        let rep = crate::db::DailyReport {
            date: "2026-12-22".into(),
            sale_count: 10,
            storno_count: 1,
            first_receipt_no: Some(1),
            last_receipt_no: Some(11),
            cash_sales_hale: 150_000,
            cash_storno_hale: -10_000,
            cash_net_hale: 140_000,
            cash_rounding_hale: -33,
            card_sales_hale: 85_000,
            card_storno_hale: 0,
            card_net_hale: 85_000,
            total_net_hale: 225_000,
            vat: VatSummary {
                zaklad_basic: 100_000,
                dph_basic: 21_000,
                zaklad_reduced: 92_857,
                dph_reduced: 11_143,
                osvobozeno: 0,
                celkem: 225_000,
            },
            eet_sent_count: 11,
            eet_pending_count: 0,
        };
        let txt = render_z_report(&cfg, &rep);
        assert!(txt.contains("DENNÍ UZÁVĚRKA (Z-REPORT)"));
        assert!(txt.contains("HOTOVOST V KASE:"));
        assert!(txt.contains("1399,67 Kč"), "drawer = net cash + rounding: {txt}");
        assert!(txt.contains("KARTA čistá:"));
        assert!(txt.contains("850,00 Kč"));
        assert!(txt.contains("CELKEM ČISTÁ:"));
        assert!(txt.contains("2250,00 Kč"));
        assert!(txt.contains("EET odesláno: 11"));
    }
}
