//! Plain-text thermal receipt rendering (zjednodušený daňový doklad).

use crate::config::Config;
use crate::db::Sale;
use crate::vat::fmt_czk_comma;

/// Render the receipt exactly as it goes to the printer (or mock log).
/// In playground mode every receipt is watermarked.
pub fn render_receipt(cfg: &Config, sale: &Sale) -> String {
    let mut out = String::new();
    let w = cfg.hardware.printer_cols.clamp(28, 48); // 32 (58mm) or 42/48 (80mm)
    let line = "-".repeat(w);

    if cfg.is_playground() {
        out.push_str("*** TESTOVACÍ ÚČTENKA ***\n");
        out.push_str("*** NEPLATNÝ DOKLAD ***\n");
    }
    out.push_str(&format!("{}\n", center(&cfg.shop.name, w)));
    out.push_str(&format!("{}\n", center(&cfg.shop.address, w)));
    out.push_str(&format!("IČO: {}  DIČ: {}\n", cfg.shop.ico, cfg.shop.dic));
    out.push_str(&line.clone());
    out.push('\n');
    if sale.is_storno {
        out.push_str("Opravný daňový doklad (STORNO)\n");
    } else if sale.total_hale.abs() > 1_000_000
        || sale.buyer_ico.is_some()
        || sale.buyer_dic.is_some()
    {
        out.push_str("Daňový doklad\n");
    } else {
        out.push_str("Zjednodušený daňový doklad\n");
    }
    out.push_str(&format!("Účtenka č.: {}\n", sale.receipt_no));
    if sale.is_storno {
        if let Some(orig) = sale.storno_of {
            out.push_str(&format!("K účtence č.: {orig}\n"));
        }
    }
    out.push_str(&format!("Datum: {}\n", pretty_ts(&sale.ts)));
    out.push_str(&line.clone());
    out.push('\n');
    for it in &sale.items {
        let name = if it.label.chars().count() > 20 {
            let truncated: String = it.label.chars().take(17).collect();
            format!("{truncated}...")
        } else {
            it.label.clone()
        };
        out.push_str(&format!("{} x{}\n", name, it.qty));
        out.push_str(&format!(
            "  {}% DPH    {}\n",
            it.vat_rate,
            fmt_czk_comma(it.line_hale)
        ));
    }
    out.push_str(&line.clone());
    out.push('\n');
    out.push_str(&format!(
        "Základ {}%: {}  DPH: {}\n",
        cfg.vat.basic_rate,
        fmt_czk_comma(sale.vat.zaklad_basic),
        fmt_czk_comma(sale.vat.dph_basic)
    ));
    out.push_str(&format!(
        "Základ {}%: {}  DPH: {}\n",
        cfg.vat.reduced_rate,
        fmt_czk_comma(sale.vat.zaklad_reduced),
        fmt_czk_comma(sale.vat.dph_reduced)
    ));
    if sale.vat.osvobozeno != 0 {
        out.push_str(&format!(
            "Osvobozeno 0%: {}\n",
            fmt_czk_comma(sale.vat.osvobozeno)
        ));
    }
    out.push_str(&line.clone());
    out.push('\n');
    out.push_str(&format!(
        "CELKEM: {} Kč\n",
        fmt_czk_comma(sale.total_hale)
    ));
    let pay = match sale.payment_method.as_str() {
        "card" => "KARTA",
        _ => "HOTOVOST",
    };
    out.push_str(&format!("Placeno: {pay}\n"));
    if let Some(ico) = &sale.buyer_ico {
        out.push_str(&format!("Odběratel IČO: {ico}\n"));
    }
    if let Some(dic) = &sale.buyer_dic {
        out.push_str(&format!("Odběratel DIČ: {dic}\n"));
    }
    match &sale.pok_code {
        Some(pok) => out.push_str(&format!("EET POK: {pok}\n")),
        None => out.push_str("EET: zaúčtováno do 48 h (offline fronta)\n"),
    }
    out.push_str(&line);
    out.push('\n');
    out.push_str(&center("Děkujeme za nákup!", w));
    out.push('\n');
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
    out.push_str(&format!(
        "HOTOVOST V KASE: {:>10} Kč\n",
        fmt_czk_comma(report.cash_net_hale)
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

fn center(s: &str, w: usize) -> String {
    let len = s.chars().count();
    if len >= w {
        return s.to_string();
    }
    let pad = (w - len) / 2;
    format!("{}{}", " ".repeat(pad), s)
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
    fn long_czech_label_truncates_without_panic() {
        let cfg = test_cfg();
        let mut sale = test_sale(25_000);
        sale.items[0].label = "Čerstvé pečivo slané velké".into();
        let receipt = render_receipt(&cfg, &sale);
        // 26 chars -> 17 chars + ASCII "..." (never a byte-slice panic, never "…").
        assert!(receipt.contains("Čerstvé pečivo sl..."), "receipt: {receipt}");
        assert!(!receipt.contains('…'), "receipt must not contain U+2026: {receipt}");
    }

    #[test]
    fn title_over_10000_kc_is_full_tax_document() {
        let cfg = test_cfg();
        let receipt = render_receipt(&cfg, &test_sale(1_500_000));
        assert!(receipt.contains("Daňový doklad\n"), "receipt: {receipt}");
        assert!(!receipt.contains("Zjednodušený"), "receipt: {receipt}");
    }

    #[test]
    fn title_small_consumer_sale_is_simplified() {
        let cfg = test_cfg();
        let receipt = render_receipt(&cfg, &test_sale(25_000));
        assert!(receipt.contains("Zjednodušený daňový doklad"), "receipt: {receipt}");
    }

    #[test]
    fn title_b2b_buyer_is_full_tax_document() {
        let cfg = test_cfg();
        let mut sale = test_sale(25_000);
        sale.buyer_dic = Some("CZ12345678".into());
        let receipt = render_receipt(&cfg, &sale);
        assert!(receipt.contains("Daňový doklad\n"), "receipt: {receipt}");
        assert!(!receipt.contains("Zjednodušený"), "receipt: {receipt}");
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
        assert!(receipt.contains("K účtence č.: 1\n"), "receipt: {receipt}");
        assert!(!receipt.contains("Zjednodušený"), "receipt: {receipt}");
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
        assert!(txt.contains("1400,00 Kč"));
        assert!(txt.contains("KARTA čistá:"));
        assert!(txt.contains("850,00 Kč"));
        assert!(txt.contains("CELKEM ČISTÁ:"));
        assert!(txt.contains("2250,00 Kč"));
        assert!(txt.contains("EET odesláno: 11"));
    }
}
