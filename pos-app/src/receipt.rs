//! Plain-text thermal receipt rendering (zjednodušený daňový doklad).

use crate::config::Config;
use crate::db::Sale;
use crate::vat::fmt_czk_comma;

/// Which of the three legal document types a sale is printed as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocKind {
    /// Up to 10 000 Kč incl. VAT, no buyer details needed (§ 30a ZDPH).
    Simplified,
    /// Over 10 000 Kč without a buyer: consumer receipt, NOT a tax document.
    SaleReceipt,
    /// Buyer identified by name and address (§ 29 ZDPH).
    Full,
}

/// A refund always has the type of the receipt it corrects.
pub fn doc_kind(sale: &Sale) -> DocKind {
    if sale.has_full_buyer() {
        DocKind::Full
    } else if sale.orig_total_hale.unwrap_or(sale.total_hale).abs() > crate::db::FULL_DOCUMENT_LIMIT_HALE {
        DocKind::SaleReceipt
    } else {
        DocKind::Simplified
    }
}

/// Render the receipt for 80 mm (42/48-col) and 58 mm (32-col) paper. Contents
/// follow the accountant's templates for the three document types; the
/// `K ÚHRADĚ:` line is enlarged by `build_receipt_bytes` on thermal printers.
/// In playground mode every receipt is watermarked.
pub fn render_receipt(cfg: &Config, sale: &Sale) -> String {
    render_receipt_inner(cfg, sale, false)
}

/// Render a manual reprint clearly marked as a copy (P3).
pub fn render_receipt_copy(cfg: &Config, sale: &Sale) -> String {
    render_receipt_inner(cfg, sale, true)
}

fn render_receipt_inner(cfg: &Config, sale: &Sale, is_copy: bool) -> String {
    let w = cfg.hardware.printer_cols.clamp(28, 48);
    let kind = doc_kind(sale);
    let mut lines: Vec<String> = Vec::new();
    let centered = |lines: &mut Vec<String>, text: &str| {
        if !text.trim().is_empty() {
            lines.extend(wrap_text(text, w).iter().map(|l| center(l, w)));
        }
    };
    let wrapped = |lines: &mut Vec<String>, text: &str| lines.extend(wrap_text(text, w));
    // Label left, value right; when both do not fit, the value gets its own line.
    let pair = |lines: &mut Vec<String>, left: &str, right: &str| {
        if left.chars().count() + 1 + right.chars().count() <= w {
            lines.push(left_right(left, right, w));
        } else {
            lines.push(left.to_string());
            lines.push(left_right("", right, w));
        }
    };
    let kc = |hale: i64| format!("{} Kč", fmt_czk_comma(hale));
    let (dash, eq) = ("-".repeat(w), "=".repeat(w));

    if cfg.is_playground() {
        centered(&mut lines, "*** TESTOVACÍ ÚČTENKA ***");
        centered(&mut lines, "*** NEPLATNÝ DOKLAD ***");
    }

    // --- Seller (§ 29/1a,b ZDPH, § 435 OZ) ---
    // P2-5: use the seller snapshot stored with the sale when available so historical
    // reprints keep the company identity from when the receipt was issued.
    let snap_shop: Option<crate::config::ShopCfg> = sale
        .seller_json
        .as_deref()
        .and_then(|j| serde_json::from_str(j).ok());
    let shop = snap_shop.as_ref().unwrap_or(&cfg.shop);
    let is_vat_payer = !shop.dic.trim().is_empty();
    centered(&mut lines, &shop.name);
    let seat = if shop.sidlo.trim().is_empty() { &shop.address } else { &shop.sidlo };
    centered(&mut lines, seat);
    if shop.dic.trim().is_empty() {
        centered(&mut lines, &format!("IČO: {}  Neplátce DPH", shop.ico));
    } else {
        centered(&mut lines, &format!("IČO: {}  DIČ: {}", shop.ico, shop.dic));
    }
    centered(&mut lines, &shop.zapis_rejstrik);
    let branch = [shop.provozovna_cislo.trim(), if shop.sidlo.trim().is_empty() { "" } else { shop.address.trim() }]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" - ");
    if !branch.is_empty() {
        centered(&mut lines, &format!("Provozovna: {branch}"));
    }

    // --- Title and number ---
    let is_unlinked_return = sale.is_storno && sale.storno_of.is_none();
    lines.push(eq.clone());
    centered(&mut lines, if is_unlinked_return {
        "POTVRZENÍ O VRÁCENÍ ZBOŽÍ"
    } else if !is_vat_payer {
        if sale.is_storno { "STORNO DOKLADU O PRODEJI" } else { "DOKLAD O PRODEJI" }
    } else {
        match (sale.is_storno, kind) {
            (false, DocKind::Simplified) => "ZJEDNODUŠENÝ DAŇOVÝ DOKLAD",
            (false, DocKind::SaleReceipt) => "DOKLAD O PRODEJI",
            (false, DocKind::Full) => "DAŇOVÝ DOKLAD",
            (true, DocKind::Simplified) => "STORNO - OPRAVNÝ DAŇOVÝ DOKLAD",
            (true, DocKind::SaleReceipt) => "STORNO DOKLADU O PRODEJI",
            (true, DocKind::Full) => "OPRAVNÝ DAŇOVÝ DOKLAD",
        }
    });
    if is_vat_payer && !is_unlinked_return && kind == DocKind::SaleReceipt {
        centered(&mut lines, "(Neslouží jako daňový doklad)");
    }
    centered(&mut lines, &format!("Číslo: {}", sale.receipt_no));
    if is_copy {
        centered(&mut lines, "*** KOPIE ***");
    }
    if let Some(orig) = sale.storno_of.filter(|_| sale.is_storno) {
        centered(&mut lines, &format!("K dokladu č.: {orig}"));
        let reason = sale.storno_reason.as_deref().unwrap_or(crate::db::STORNO_REASONS[0]);
        centered(&mut lines, &format!("Důvod: {reason}"));
    } else if is_unlinked_return {
        let reason = sale.storno_reason.as_deref().unwrap_or(crate::db::STORNO_REASONS[0]);
        centered(&mut lines, &format!("Důvod: {reason}"));
    }
    lines.push(eq.clone());

    // --- Buyer (§ 29/1c,d ZDPH). Without name and address only IČO/DIČ, if typed. ---
    if kind == DocKind::Full {
        lines.push("ODBĚRATEL:".into());
        wrapped(&mut lines, sale.buyer_name.as_deref().unwrap_or(""));
        wrapped(&mut lines, sale.buyer_address.as_deref().unwrap_or(""));
    }
    let ids = [("IČO", &sale.buyer_ico), ("DIČ", &sale.buyer_dic)]
        .iter()
        .filter_map(|(l, v)| v.as_deref().map(|v| format!("{l}: {v}")))
        .collect::<Vec<_>>()
        .join("  ");
    if !ids.is_empty() {
        let prefix = if kind == DocKind::Full { "" } else { "Odběratel " };
        wrapped(&mut lines, &format!("{prefix}{ids}"));
        lines.push(dash.clone());
    } else if kind == DocKind::Full {
        lines.push(dash.clone());
    }

    // --- Dates (at the counter issue date = taxable supply date) ---
    let ts = pretty_ts(&sale.ts);
    let day = ts.split(' ').next().unwrap_or(&ts).to_string();
    match (is_unlinked_return, sale.is_storno, kind) {
        (true, _, _) => pair(&mut lines, "Datum vrácení:", &ts),
        (false, true, _) => pair(&mut lines, "Datum opravy:", &ts),
        (false, false, DocKind::SaleReceipt) => pair(&mut lines, "Datum prodeje:", &ts),
        (false, false, DocKind::Simplified) => {
            pair(&mut lines, "Vystaveno:", &ts);
            pair(&mut lines, "DUZP:", &day);
        }
        (false, false, DocKind::Full) => {
            pair(&mut lines, "Datum vystavení:", &ts);
            pair(&mut lines, "Datum uskut. plnění:", &day);
        }
    }
    lines.push(dash.clone());

    // --- Items ---
    let mut total_discount: i64 = 0;
    for it in &sale.items {
        let qty = it.qty.max(1);
        let disc = if sale.is_storno { 0 } else { it.discount_hale.max(0) };
        total_discount = total_discount.saturating_add(disc);
        let orig_line_hale = it.line_hale.saturating_add(disc);
        let orig_unit_hale = orig_line_hale / qty;
        let disc_caption = if it.discount_label.trim().is_empty() {
            "  Sleva".to_string()
        } else {
            format!("  Sleva ({})", it.discount_label.trim())
        };
        let display_label = if it.is_addon {
            format!("+ {}", it.label)
        } else {
            it.label.clone()
        };
        wrapped(&mut lines, &display_label);
        let qty_text = format!("  {qty} ks x {}", fmt_czk_comma(orig_unit_hale));
        let item_mode = if is_vat_payer { kind } else { DocKind::SaleReceipt };
        match item_mode {
            DocKind::Simplified => {
                pair(&mut lines, &format!("  {qty} ks  {} %", it.vat_rate), &kc(orig_line_hale));
                if disc > 0 {
                    pair(&mut lines, &disc_caption, &kc(-disc));
                }
            }
            DocKind::SaleReceipt => {
                pair(&mut lines, &qty_text, &kc(orig_line_hale));
                if disc > 0 {
                    pair(&mut lines, &disc_caption, &kc(-disc));
                }
            }
            DocKind::Full => {
                // Unit price without VAT and discount without VAT (§ 29/1i ZDPH).
                let (orig_net, _) = crate::vat::split_vat_inclusive(orig_line_hale, it.vat_rate);
                let (unit_net, _) = crate::vat::split_vat_inclusive(orig_unit_hale, it.vat_rate);
                let (net, _) = crate::vat::split_vat_inclusive(it.line_hale, it.vat_rate);
                let disc_net = orig_net - net;
                lines.push(format!("  {qty} ks x {} bez DPH", kc(unit_net)));
                if disc > 0 {
                    let full_disc_caption = if it.discount_label.trim().is_empty() {
                        "  sleva bez DPH".to_string()
                    } else {
                        format!("  sleva ({}) bez DPH", it.discount_label.trim())
                    };
                    pair(&mut lines, &full_disc_caption, &kc(-disc_net));
                }
                pair(&mut lines, &format!("  základ {} %", it.vat_rate), &kc(net));
                pair(&mut lines, "  celkem s DPH", &kc(it.line_hale));
            }
        }
        if it.recycling_fee_hale != 0 {
            let rp_note = if is_vat_payer {
                format!("(Cena včetně recykl. příspěvku {} s DPH)", kc(it.recycling_fee_hale))
            } else {
                format!("(Cena včetně recykl. příspěvku {})", kc(it.recycling_fee_hale))
            };
            if rp_note.chars().count() + 1 <= w {
                lines.push(format!(" {rp_note}"));
            } else {
                wrapped(&mut lines, &rp_note);
            }
        }
    }
    lines.push(dash.clone());

    // --- Totals ---
    let rounding = sale.rounding_hale();
    if total_discount > 0 {
        pair(
            &mut lines,
            if is_vat_payer && kind == DocKind::Full { "Celkem sleva s DPH:" } else { "Celkem sleva:" },
            &kc(-total_discount),
        );
    }
    pair(&mut lines, if is_vat_payer && kind == DocKind::Full { "Celkem s DPH:" } else { "Celkem za položky:" }, &kc(sale.total_hale));
    if rounding != 0 {
        pair(&mut lines, "Zaokrouhlení (hotovost):", &kc(rounding));
    }
    lines.push(eq.clone());
    pair(&mut lines, if sale.is_storno { "VRÁCENO:" } else { "K ÚHRADĚ:" }, &kc(sale.received_hale()));
    lines.push(eq.clone());
    pair(&mut lines, "Způsob úhrady:", match sale.payment_method.as_str() {
        "card" => "Kartou",
        "qr" if sale.is_storno => "Převodem na účet",
        "qr" => "QR platba",
        _ => "Hotově",
    });
    if let Some(vs) = sale.qr_vs.filter(|_| !sale.is_storno) {
        pair(&mut lines, "Variabilní symbol:", &vs.to_string());
    }
    if let Some(account) = &sale.refund_account {
        wrapped(&mut lines, &format!("Účet: {account}"));
    }
    if let Some(given) = sale.cash_given_hale.filter(|g| *g > sale.received_hale() && !sale.is_storno) {
        pair(&mut lines, "Přijato:", &kc(given));
        pair(&mut lines, "Vráceno:", &kc(given - sale.received_hale()));
    }

    // --- VAT recapitulation: never on a non-VAT payer's receipt (§ 108 ZDPH) and
    //     not on a consumer receipt (> 10 000 Kč without buyer). Rates come from the sale. ---
    if is_vat_payer && kind != DocKind::SaleReceipt {
        let current = crate::config::VatRates { basic: cfg.vat.basic_rate, reduced: cfg.vat.reduced_rate, exempt: 0 };
        let used = sale.rates_used(&current);
        let (basic_rate, reduced_rate) = (used.basic, used.reduced);
        lines.push(String::new());
        lines.push("REKAPITULACE DPH:".into());
        lines.push(vat_table_row("Sazba", "Základ", "DPH", "Celkem", w));
        let v = &sale.vat;
        for (label, base, vat) in [
            (format!("{basic_rate} %"), v.zaklad_basic, v.dph_basic),
            (format!("{reduced_rate} %"), v.zaklad_reduced, v.dph_reduced),
            ("0 %".to_string(), v.osvobozeno, 0),
        ] {
            if base != 0 || vat != 0 {
                lines.push(vat_table_row(
                    &label,
                    &fmt_czk_comma(base),
                    &fmt_czk_comma(vat),
                    &fmt_czk_comma(base + vat),
                    w,
                ));
            }
        }
        // Never a 0 % VAT row: rounding is outside VAT, not an exempt supply.
        if rounding != 0 {
            pair(&mut lines, "Zaokrouhlení (mimo DPH)", &fmt_czk_comma(rounding));
        }
    }

    // Proof that a larger cash refund was really paid out.
    if sale.is_storno && sale.payment_method == "cash" && kind != DocKind::Simplified {
        lines.push(String::new());
        lines.push("Hotovost převzal(a):".into());
        lines.push(String::new());
        lines.push("_".repeat(w.min(32)));
    }

    // --- Footer: voluntary EET data for matching with DIS+ ---
    lines.push(dash);
    if !shop.provozovatel.trim().is_empty() {
        wrapped(&mut lines, &format!("Vystavil: {}", shop.provozovatel.trim()));
    }
    wrapped(&mut lines, &format!("EET 2.0 poř. č. tržby: {}", sale.receipt_no));
    wrapped(&mut lines, &format!("Pokladna: {}", cfg.eet.pokladni_zarizeni));
    wrapped(&mut lines, &format!("Evidovaná částka: {}", kc(sale.received_hale())));
    wrapped(&mut lines, &format!("POK: {}", sale.pok_code.as_deref().unwrap_or("bude doplněn po odeslání")));
    if !sale.is_storno {
        centered(&mut lines, "Děkujeme za Váš nákup!");
    }
    if !shop.receipt_footer.trim().is_empty() {
        lines.push(String::new());
        for raw in shop.receipt_footer.trim().lines() {
            if raw.trim().is_empty() {
                lines.push(String::new());
            } else {
                centered(&mut lines, raw.trim());
            }
        }
    }

    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// Text above the printed QR payment code. It must never pass for a receipt.
pub fn render_payment_slip(cfg: &Config, amount_hale: i64, symbol: Option<i64>) -> String {
    let w = cfg.hardware.printer_cols.clamp(28, 48);
    let line = "-".repeat(w);
    let mut out = String::new();
    for row in ["PLATBA QR KÓDEM", "Toto není účtenka"] {
        out.push_str(&format!("{}\n", center(row, w)));
    }
    out.push_str(&format!("{line}\nCELKEM: {} Kč\n{line}\n", fmt_czk_comma(amount_hale)));
    if let Some(symbol) = symbol {
        out.push_str(&format!("{}\n", center(&format!("Variabilní symbol: {symbol}"), w)));
    }
    out.push_str(&format!("{}\n", center("Naskenujte v bance v telefonu", w)));
    out
}

/// Plain-text thermal Daily Closure / Z-Report ("Denní uzávěrka") for a Czech
/// calendar day. Shows exact net cash expected in the cash drawer, net card
/// sales, stornos, VAT breakdown by configured rates, and EET queue state.
pub fn render_z_report(cfg: &Config, report: &crate::db::DailyReport) -> String {
    render_period_report(cfg, report, "DENNÍ UZÁVĚRKA (Z-REPORT)", "Datum", "HOTOVOST V KASE:")
}

/// Plain-text thermal Monthly Summary ("Měsíční uzávěrka") for one calendar
/// month (`YYYY-MM`). Prints one concise summary slip with monthly totals,
/// payment breakdown, VAT breakdown, and EET counts for the accountant.
pub fn render_monthly_report(cfg: &Config, report: &crate::db::DailyReport) -> String {
    render_period_report(cfg, report, "MĚSÍČNÍ UZÁVĚRKA", "Období", "HOTOVOST CELKEM:")
}

fn render_period_report(
    cfg: &Config,
    report: &crate::db::DailyReport,
    title: &str,
    period_label: &str,
    cash_total_label: &str,
) -> String {
    let mut out = String::new();
    let w = cfg.hardware.printer_cols.clamp(28, 48);
    let line = "-".repeat(w);
    let eq = "=".repeat(w);

    if cfg.is_playground() {
        out.push_str("*** TEST REŽIM (PLAYGROUND) ***\n");
    }
    out.push_str(&format!("{}\n", center(title, w)));
    out.push_str(&format!("{}\n", center(&cfg.shop.name, w)));
    if cfg.shop.dic.trim().is_empty() {
        out.push_str(&format!("IČO: {}  Neplátce DPH\n", cfg.shop.ico));
    } else {
        out.push_str(&format!("IČO: {}  DIČ: {}\n", cfg.shop.ico, cfg.shop.dic));
    }
    out.push_str(&format!("{period_label}: {}\n", report.date));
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
    if report.unlinked_return_count > 0 {
        out.push_str(&format!(
            "  bez účtenky: {} ({} Kč)\n",
            report.unlinked_return_count,
            fmt_czk_comma(report.unlinked_return_hale)
        ));
    }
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
        "{cash_total_label:<16} {:>10} Kč\n",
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
    if report.qr_net_hale != 0 {
        out.push_str(&format!("QR PLATBY:       {:>10} Kč\n", fmt_czk_comma(report.qr_net_hale)));
    }
    out.push_str(&eq);
    out.push('\n');
    out.push_str(&format!(
        "CELKEM ČISTÁ:    {:>10} Kč\n",
        fmt_czk_comma(report.total_net_hale)
    ));
    out.push_str(&line);
    out.push('\n');

    if !cfg.shop.dic.trim().is_empty() {
        out.push_str("Rozpis DPH (čistý):\n");
        if !report.vat_by_rate.is_empty() {
            for b in &report.vat_by_rate {
                out.push_str(&format!(
                    "  {}% zákl: {}  DPH: {}\n",
                    b.rate,
                    fmt_czk_comma(b.zaklad_hale),
                    fmt_czk_comma(b.dph_hale)
                ));
            }
        } else {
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
        }
        if report.vat.osvobozeno != 0 {
            out.push_str(&format!(
                "  0% osvobozeno: {}\n",
                fmt_czk_comma(report.vat.osvobozeno)
            ));
        }
        out.push_str(&line);
        out.push('\n');
    }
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

/// Format one row of the 4-column VAT table (`Sazba | Základ | DPH | Celkem`).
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
    let row = format!(
        "{}{}{}{}",
        pad_left(col1, c1),
        pad_right(col2, c2),
        pad_right(col3, c3),
        pad_right(col4, c4),
    );
    if row.chars().count() <= w {
        return row;
    }
    // Large amounts on 58 mm paper: one value per line instead of a broken table.
    [
        col1.to_string(),
        left_right("  základ", col2, w),
        left_right("  DPH", col3, w),
        left_right("  celkem", col4, w),
    ]
    .join("\n")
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
            orig_total_hale: None,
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
            storno_reason: None,
            refund_account: None,
            cash_given_hale: None,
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
                recycling_fee_hale: 0,
                orig_item_id: None,
                ..Default::default()
            }],
            stored_received_hale: None,
            rate_pair: crate::db::RatePair { basic: Some(21), reduced: None },
            qr_vs: None,
            seller_json: None,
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

    fn storno(mut sale: Sale) -> Sale {
        sale.is_storno = true;
        sale.storno_of = Some(1);
        sale.receipt_no = 2;
        sale.storno_reason = Some("Reklamace".into());
        sale
    }

    fn check(text: &str, yes: &[&str], no: &[&str]) {
        for s in yes {
            assert!(text.contains(s), "missing {s:?} in:\n{text}");
        }
        for s in no {
            assert!(!text.contains(s), "unexpected {s:?} in:\n{text}");
        }
    }

    #[test]
    fn simplified_document_has_everything_from_the_accountants_template_1() {
        let mut cfg = test_cfg();
        cfg.shop.sidlo = "Václavské náměstí 1, 110 00 Praha 1".into();
        cfg.shop.zapis_rejstrik = "Zapsána v OR u MS v Praze, odd. C, vl. 12345".into();
        cfg.shop.provozovna_cislo = "01".into();
        cfg.hardware.printer_cols = 48;
        let mut sale = test_sale(3_540);
        sale.cash_given_hale = Some(5_000);
        let txt = render_receipt(&cfg, &sale);
        check(&txt, &[
            "Václavské náměstí 1", "odd. C, vl. 12345", "Provozovna: 01 - Testovaci 1",
            "ZJEDNODUŠENÝ DAŇOVÝ DOKLAD", "Číslo: 1", "DUZP:", "1 ks  21 %", "REKAPITULACE DPH:",
            "Zaokrouhlení (mimo DPH)", "Zaokrouhlení (hotovost):", "-0,40 Kč", "K ÚHRADĚ:", "35,00 Kč", "Přijato:", "50,00 Kč",
            "Vráceno:", "15,00 Kč", "poř. č. tržby: 1", "Evidovaná částka: 35,00 Kč",
        ], &["ODBĚRATEL", "Neslouží", "FIK", "BKP"]);
    }

    #[test]
    fn empty_shop_fields_leave_no_blank_line_in_the_header() {
        let txt = render_receipt(&test_cfg(), &test_sale(3_540));
        assert!(!txt.split("====").next().unwrap().contains("\n\n"), "{txt}");
    }

    #[test]
    fn consumer_receipt_over_10000_is_clearly_not_a_tax_document() {
        let txt = render_receipt(&test_cfg(), &test_sale(1_278_940));
        check(&txt, &["DOKLAD O PRODEJI", "(Neslouží jako daňový doklad)", "12789,40 Kč", "12789,00 Kč"],
            &["REKAPITULACE", "21 %", "bez DPH", "ZJEDNODUŠENÝ"]);
    }

    #[test]
    fn limit_is_tested_before_cash_rounding() {
        // 10 000,01 in cash is paid as 10 000,00 but already is over the limit.
        check(&render_receipt(&test_cfg(), &test_sale(1_000_001)), &["DOKLAD O PRODEJI", "10000,00 Kč"], &["ZJEDNODUŠENÝ"]);
        check(&render_receipt(&test_cfg(), &test_sale(1_000_000)), &["ZJEDNODUŠENÝ"], &[]);
    }

    #[test]
    fn full_document_has_buyer_unit_price_without_vat_and_recapitulation() {
        let txt = render_receipt(&test_cfg(), &with_buyer(test_sale(1_210_000)));
        check(&txt, &[
            "DAŇOVÝ DOKLAD", "ODBĚRATEL:", "Odběratel s.r.o.", "Dlouhá 1, 11000 Praha 1", "CZ12345678",
            "Datum uskut. plnění:", "1 ks x 10000,00 Kč bez DPH", "REKAPITULACE DPH:",
        ], &["ZJEDNODUŠENÝ", "Neslouží"]);
        // The same document may be requested under the limit as well.
        check(&render_receipt(&test_cfg(), &with_buyer(test_sale(25_000))), &["ODBĚRATEL:"], &["ZJEDNODUŠENÝ"]);
        // IČO/DIČ alone is not enough for a full document.
        let mut sale = test_sale(25_000);
        sale.buyer_dic = Some("CZ12345678".into());
        check(&render_receipt(&test_cfg(), &sale), &["ZJEDNODUŠENÝ DAŇOVÝ DOKLAD", "DIČ: CZ12345678"], &["ODBĚRATEL:"]);
    }

    #[test]
    fn storno_titles_follow_the_original_document_type() {
        let cfg = test_cfg();
        let simple = render_receipt(&cfg, &storno(test_sale(-3_540)));
        check(&simple, &["STORNO - OPRAVNÝ DAŇOVÝ DOKLAD", "K dokladu č.: 1", "Důvod: Reklamace", "VRÁCENO:", "-35,00 Kč"],
            &["Děkujeme", "převzal"]);
        let consumer = render_receipt(&cfg, &storno(test_sale(-1_500_000)));
        check(&consumer, &["STORNO DOKLADU O PRODEJI", "Neslouží", "Hotovost převzal(a):"], &["OPRAVNÝ", "REKAPITULACE"]);
        let full = render_receipt(&cfg, &storno(with_buyer(test_sale(-1_500_000))));
        check(&full, &["OPRAVNÝ DAŇOVÝ DOKLAD", "ODBĚRATEL:", "Datum opravy:", "REKAPITULACE DPH:"], &["STORNO", "Neslouží"]);
    }

    #[test]
    fn small_refund_of_a_large_consumer_receipt_is_not_a_tax_document() {
        let mut sale = storno(test_sale(-10_000));
        sale.orig_total_hale = Some(1_249_040);
        check(&render_receipt(&test_cfg(), &sale), &["STORNO DOKLADU O PRODEJI"], &["OPRAVNÝ"]);
    }

    #[test]
    fn cash_receipt_prints_the_rounded_amount_that_was_paid() {
        let mut sale = test_sale(10_049);
        sale.stored_received_hale = Some(10_000);
        let txt = render_receipt(&test_cfg(), &sale);
        check(&txt, &["Zaokrouhlení (hotovost):", "-0,49 Kč", "K ÚHRADĚ:", "100,00 Kč", "Evidovaná částka: 100,00 Kč"], &[]);
    }

    #[test]
    fn partial_cash_refund_prints_the_cash_really_returned() {
        let mut sale = storno(test_sale(-5_050));
        sale.stored_received_hale = Some(-5_100);
        let txt = render_receipt(&test_cfg(), &sale);
        check(&txt, &["VRÁCENO:", "-51,00 Kč", "Zaokrouhlení (hotovost):", "-0,50 Kč"], &[]);
    }

    #[test]
    fn card_receipt_has_no_rounding() {
        let mut sale = test_sale(12_345);
        sale.payment_method = "card".into();
        check(&render_receipt(&test_cfg(), &sale), &["123,45 Kč", "Kartou"], &["Zaokr"]);
    }

    #[test]
    fn reprint_after_vat_change_shows_original_rates() {
        let mut cfg = test_cfg();
        cfg.vat.reduced_rate = 15; // today's rate
        let mut sale = test_sale(11_200);
        sale.items[0].vat_rate = 12; // rate at the time of sale
        sale.vat = VatSummary { zaklad_reduced: 10_000, dph_reduced: 1_200, celkem: 11_200, ..Default::default() };
        check(&render_receipt(&cfg, &sale), &["12 %"], &["15 %"]);
    }

    #[test]
    fn no_line_is_wider_than_the_paper() {
        for cols in [32, 42, 48] {
            let mut cfg = test_cfg();
            cfg.hardware.printer_cols = cols;
            cfg.shop.zapis_rejstrik = "Zapsána v OR u MS v Praze, odd. C, vl. 12345".into();
            for sale in [
                test_sale(3_540), test_sale(12_345_678), with_buyer(test_sale(12_345_678)),
                storno(test_sale(-12_345_678)), storno(with_buyer(test_sale(-12_345_678))),
            ] {
                for l in render_receipt(&cfg, &sale).lines() {
                    assert!(l.chars().count() <= cols, "{cols} cols: {l:?}");
                }
            }
        }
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
            unlinked_return_count: 0,
            unlinked_return_hale: 0,
            first_receipt_no: Some(1),
            last_receipt_no: Some(11),
            cash_sales_hale: 150_000,
            cash_storno_hale: -10_000,
            cash_net_hale: 140_000,
            cash_rounding_hale: -33,
            card_sales_hale: 85_000,
            card_storno_hale: 0,
            card_net_hale: 85_000,
            qr_net_hale: 0,
            total_net_hale: 225_000,
            vat: VatSummary {
                zaklad_basic: 100_000,
                dph_basic: 21_000,
                zaklad_reduced: 92_857,
                dph_reduced: 11_143,
                osvobozeno: 0,
                celkem: 225_000,
            },
            vat_by_rate: Vec::new(),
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

    #[test]
    fn custom_receipt_footer_renders_wrapped_lines_at_bottom() {
        let mut cfg = test_cfg();
        cfg.shop.receipt_footer = "Otevírací doba: Po - Ne 09:00 - 20:00\n\nCeny e-cigarety, elektrozařízení a příslušenství zahrnují příslušný recyklační příspěvek dle zákona č. 542/2020 Sb.".into();
        let txt = render_receipt(&cfg, &test_sale(15_800));
        assert!(txt.contains("Děkujeme za Váš nákup!"), "{txt}");
        assert!(txt.contains("Otevírací doba:"), "{txt}");
        assert!(txt.contains("542/2020 Sb."), "{txt}");
        for line in txt.lines() {
            assert!(line.chars().count() <= cfg.hardware.printer_cols, "line too wide: {line:?}");
        }
    }

    #[test]
    fn per_item_recycling_fee_renders_under_electronics_and_totals() {
        let cfg = test_cfg();
        let mut sale = test_sale(54_800);
        sale.items = vec![
            SaleItemInput {
                position: 1,
                label: "Žárovka 60w".into(),
                vat_rate: 21,
                qty: 2,
                line_hale: 3_400,
                recycling_fee_hale: 400,
                orig_item_id: None,
                ..Default::default()
            },
            SaleItemInput {
                position: 2,
                label: "Tričko".into(),
                vat_rate: 21,
                qty: 1,
                line_hale: 15_000,
                recycling_fee_hale: 0,
                orig_item_id: None,
                ..Default::default()
            },
        ];
        let mut cfg80 = test_cfg();
        cfg80.hardware.printer_cols = 48;
        let txt80 = render_receipt(&cfg80, &sale);
        assert!(
            txt80.contains(" (Cena včetně recykl. příspěvku 4,00 Kč s DPH)"),
            "{txt80}"
        );
        // Non-electronics item has no RP line.
        assert_eq!(txt80.matches("recykl. příspěvku").count(), 1, "{txt80}");
        for line in txt80.lines() {
            assert!(line.chars().count() <= cfg80.hardware.printer_cols, "line too wide: {line:?}");
        }

        // 58 mm paper wraps cleanly within 32 columns.
        let txt32 = render_receipt(&cfg, &sale);
        assert!(txt32.contains("(Cena včetně recykl. příspěvku"), "{txt32}");
        assert!(txt32.contains("4,00 Kč s DPH)"), "{txt32}");
        for line in txt32.lines() {
            assert!(line.chars().count() <= cfg.hardware.printer_cols, "line too wide: {line:?}");
        }

        // Sale without any electronics prints no RP lines at all.
        let plain = render_receipt(&cfg80, &test_sale(10_000));
        assert!(!plain.contains("recykl. příspěvku"), "{plain}");
    }

    #[test]
    fn chained_addon_lines_are_highlighted_with_plus_prefix_on_receipt() {
        let mut cfg = test_cfg();
        cfg.hardware.printer_cols = 42;
        let mut sale = test_sale(2_800);
        sale.items = vec![
            SaleItemInput {
                position: 1,
                label: "Pivo 0,5l".into(),
                vat_rate: 12,
                qty: 1,
                line_hale: 2_500,
                ..Default::default()
            },
            SaleItemInput {
                position: 0,
                label: "Záloha láhev".into(),
                vat_rate: 0,
                qty: 1,
                line_hale: 300,
                is_addon: true,
                ..Default::default()
            },
        ];
        let txt = render_receipt(&cfg, &sale);
        assert!(txt.contains("Pivo 0,5l\n"), "{txt}");
        assert!(txt.contains("+ Záloha láhev\n"), "{txt}");
        for line in txt.lines() {
            assert!(line.chars().count() <= cfg.hardware.printer_cols, "line too wide: {line:?}");
        }
    }

    #[test]
    fn monthly_report_renders_month_summary_header_and_totals() {
        let cfg = test_cfg();
        let rep = crate::db::DailyReport {
            date: "2026-12".into(),
            sale_count: 120,
            storno_count: 2,
            unlinked_return_count: 0,
            unlinked_return_hale: 0,
            first_receipt_no: Some(1),
            last_receipt_no: Some(122),
            cash_sales_hale: 8_000_000,
            cash_storno_hale: -100_000,
            cash_net_hale: 7_900_000,
            cash_rounding_hale: 0,
            card_sales_hale: 4_500_000,
            card_storno_hale: 0,
            card_net_hale: 4_500_000,
            qr_net_hale: 0,
            total_net_hale: 12_400_000,
            vat: VatSummary {
                zaklad_basic: 10_247_934,
                dph_basic: 2_152_066,
                zaklad_reduced: 0,
                dph_reduced: 0,
                osvobozeno: 0,
                celkem: 12_400_000,
            },
            vat_by_rate: Vec::new(),
            eet_sent_count: 122,
            eet_pending_count: 0,
        };
        let txt = render_monthly_report(&cfg, &rep);
        assert!(txt.contains("MĚSÍČNÍ UZÁVĚRKA"), "{txt}");
        assert!(txt.contains("Období: 2026-12"), "{txt}");
        assert!(txt.contains("HOTOVOST CELKEM:"), "{txt}");
        assert!(txt.contains("CELKEM ČISTÁ:"), "{txt}");
        assert!(txt.contains("124000,00 Kč"), "{txt}");
    }

    #[test]
    fn discounted_item_renders_clean_lines_on_simplified_and_full_tax_documents() {
        let cfg = test_cfg();
        let (z, d) = crate::vat::split_vat_inclusive(16_000, 21);
        let mut sale = test_sale(16_000);
        sale.vat = VatSummary {
            zaklad_basic: z,
            dph_basic: d,
            zaklad_reduced: 0,
            dph_reduced: 0,
            osvobozeno: 0,
            celkem: 16_000,
        };
        sale.items = vec![SaleItemInput {
            position: 2,
            label: "Hrnek".into(),
            vat_rate: 21,
            qty: 1,
            line_hale: 16_000,
            recycling_fee_hale: 0,
            discount_hale: 4_000,
            discount_label: "20 %".into(),
            orig_item_id: None,
            ..Default::default()
        }];

        // Simplified tax document (§ 30a ZDPH)
        let simplified = render_receipt(&cfg, &sale);
        assert!(simplified.contains("Hrnek"), "{simplified}");
        assert!(simplified.contains("200,00 Kč"), "{simplified}");
        assert!(simplified.contains("Sleva (20 %)"), "{simplified}");
        assert!(simplified.contains("-40,00 Kč"), "{simplified}");
        assert!(simplified.contains("Celkem sleva:"), "{simplified}");
        assert!(simplified.contains("160,00 Kč"), "{simplified}");
        assert!(simplified.contains("132,23"), "VAT base must be post-discount: {simplified}");
        assert!(simplified.contains("27,77"), "VAT amount must be post-discount: {simplified}");

        // Full tax document (§ 29/1i ZDPH): unit net - discount net = základ (165,29 - 33,06 = 132,23).
        sale.buyer_name = Some("Firma s.r.o.".into());
        sale.buyer_address = Some("Hlavní 1, Praha".into());
        let full = render_receipt(&cfg, &sale);
        assert!(full.contains("DAŇOVÝ DOKLAD"), "{full}");
        assert!(full.contains("165,29 Kč bez DPH"), "unit net price before discount: {full}");
        assert!(full.contains("sleva (20 %) bez DPH"), "{full}");
        assert!(full.contains("-33,06 Kč"), "discount without VAT must reconcile with net base: {full}");
        assert!(full.contains("základ 21 %"), "{full}");
        assert!(full.contains("132,23 Kč"), "{full}");
        assert!(full.contains("Celkem sleva s DPH:"), "{full}");
        assert!(full.contains("-40,00 Kč"), "{full}");
        assert!(full.contains("160,00 Kč"), "{full}");
    }

    #[test]
    fn reprint_uses_stored_seller_snapshot_and_marks_kopie() {
        let mut cfg = test_cfg();
        let mut sale = test_sale(10_000);
        let mut old_shop = cfg.shop.clone();
        old_shop.name = "Starý Obchod s.r.o.".into();
        old_shop.ico = "11111111".into();
        sale.seller_json = Some(serde_json::to_string(&old_shop).unwrap());

        cfg.shop.name = "Nový Obchod a.s.".into();
        cfg.shop.ico = "22222222".into();

        let orig = render_receipt(&cfg, &sale);
        assert!(orig.contains("Starý Obchod s.r.o."), "{orig}");
        assert!(orig.contains("11111111"), "{orig}");
        assert!(!orig.contains("Nový Obchod"), "{orig}");
        assert!(!orig.contains("KOPIE"), "{orig}");

        let copy = render_receipt_copy(&cfg, &sale);
        assert!(copy.contains("*** KOPIE ***"), "{copy}");
        assert!(copy.contains("Starý Obchod s.r.o."), "{copy}");
    }

    #[test]
    fn z_report_renders_historical_vat_rates_not_todays_config() {
        let mut cfg = test_cfg();
        cfg.vat.basic_rate = 23;
        let rep = crate::db::DailyReport {
            date: "2026-01-15".into(),
            sale_count: 1,
            storno_count: 0,
            unlinked_return_count: 0,
            unlinked_return_hale: 0,
            first_receipt_no: Some(1),
            last_receipt_no: Some(1),
            cash_sales_hale: 12_100,
            cash_storno_hale: 0,
            cash_net_hale: 12_100,
            cash_rounding_hale: 0,
            card_sales_hale: 0,
            card_storno_hale: 0,
            card_net_hale: 0,
            qr_net_hale: 0,
            total_net_hale: 12_100,
            vat: VatSummary {
                zaklad_basic: 10_000,
                dph_basic: 2_100,
                zaklad_reduced: 0,
                dph_reduced: 0,
                osvobozeno: 0,
                celkem: 12_100,
            },
            vat_by_rate: vec![crate::db::VatRateBucket {
                rate: 21,
                zaklad_hale: 10_000,
                dph_hale: 2_100,
            }],
            eet_sent_count: 1,
            eet_pending_count: 0,
        };
        let txt = render_z_report(&cfg, &rep);
        assert!(txt.contains("21% zákl:"), "{txt}");
        assert!(!txt.contains("23% zákl:"), "{txt}");
    }

    #[test]
    fn receipt_shows_neplatce_dph_when_dic_empty() {
        let mut cfg = test_cfg();
        cfg.shop.dic.clear();
        let sale = test_sale(10_000);
        let txt = render_receipt(&cfg, &sale);
        assert!(txt.contains("Neplátce DPH"), "{txt}");
        assert!(txt.contains("DOKLAD O PRODEJI"), "{txt}");
        assert!(!txt.contains("DIČ:"), "{txt}");
        assert!(!txt.contains("DAŇOVÝ DOKLAD"), "{txt}");
        assert!(!txt.contains("REKAPITULACE DPH"), "{txt}");
        assert!(!txt.contains("21 %"), "{txt}");
    }

    #[test]
    fn unlinked_return_prints_potvrzeni_never_opravny_danovy_doklad() {
        let cfg = test_cfg();
        let mut sale = test_sale(-10_000);
        sale.is_storno = true;
        sale.storno_of = None;
        sale.storno_reason = Some("Vrácení zboží".into());
        let txt = render_receipt(&cfg, &sale);
        assert!(txt.contains("POTVRZENÍ O VRÁCENÍ ZBOŽÍ"), "{txt}");
        assert!(!txt.contains("OPRAVNÝ DAŇOVÝ DOKLAD"), "{txt}");
        assert!(!txt.contains("K dokladu č."), "{txt}");
        assert!(txt.contains("Datum vrácení:"), "{txt}");
        assert!(txt.contains("Důvod: Vrácení zboží"), "{txt}");
        assert!(txt.contains("VRÁCENO:"), "{txt}");
        assert!(txt.contains("-100,00 Kč"), "{txt}");
        assert!(txt.contains("REKAPITULACE DPH:"), "{txt}");
        for w in [32usize, 42, 48] {
            let mut c = cfg.clone();
            c.hardware.printer_cols = w;
            let rendered = render_receipt(&c, &sale);
            for line in rendered.lines() {
                assert!(line.chars().count() <= w, "width {w}: line too wide: {line:?}");
            }
        }
        // Non-VAT payer also gets POTVRZENÍ O VRÁCENÍ ZBOŽÍ without VAT recap.
        let mut non_vat = cfg.clone();
        non_vat.shop.dic.clear();
        let nv_txt = render_receipt(&non_vat, &sale);
        assert!(nv_txt.contains("POTVRZENÍ O VRÁCENÍ ZBOŽÍ"), "{nv_txt}");
        assert!(!nv_txt.contains("REKAPITULACE DPH"), "{nv_txt}");
    }

    #[test]
    fn z_report_shows_unlinked_return_breakout_within_32_cols() {
        let mut cfg = test_cfg();
        cfg.hardware.printer_cols = 32;
        let rep = crate::db::DailyReport {
            date: "2027-01-15".into(),
            sale_count: 5,
            storno_count: 2,
            unlinked_return_count: 1,
            unlinked_return_hale: -10_000,
            first_receipt_no: Some(1),
            last_receipt_no: Some(7),
            cash_sales_hale: 50_000,
            cash_storno_hale: -20_000,
            cash_net_hale: 30_000,
            cash_rounding_hale: 0,
            card_sales_hale: 0,
            card_storno_hale: 0,
            card_net_hale: 0,
            qr_net_hale: 0,
            total_net_hale: 30_000,
            vat: Default::default(),
            vat_by_rate: Vec::new(),
            eet_sent_count: 7,
            eet_pending_count: 0,
        };
        let txt = render_z_report(&cfg, &rep);
        assert!(txt.contains("bez účtenky: 1 (-100,00 Kč)"), "{txt}");
        for line in txt.lines() {
            assert!(line.chars().count() <= 32, "line too wide for 32 cols: {line:?}");
        }
    }
}
