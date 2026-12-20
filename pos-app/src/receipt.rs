//! Plain-text thermal receipt rendering (zjednodušený daňový doklad).

use crate::config::Config;
use crate::db::Sale;
use crate::vat::fmt_czk_comma;

/// Render the receipt exactly as it goes to the printer (or mock log).
/// In playground mode every receipt is watermarked.
pub fn render_receipt(cfg: &Config, sale: &Sale) -> String {
    let mut out = String::new();
    let w = 32; // ~32-col thermal width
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
        out.push_str("STORNO ÚČTENKY\n");
    } else {
        out.push_str("Zjednodušený daňový doklad\n");
    }
    out.push_str(&format!("Účtenka č.: {}\n", sale.receipt_no));
    out.push_str(&format!("Datum: {}\n", pretty_ts(&sale.ts)));
    out.push_str(&line.clone());
    out.push('\n');
    for it in &sale.items {
        let name = if it.label.len() > 20 {
            format!("{}…", &it.label[..20])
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

fn center(s: &str, w: usize) -> String {
    if s.len() >= w {
        return s.to_string();
    }
    let pad = (w - s.len()) / 2;
    format!("{}{}", " ".repeat(pad), s)
}

/// RFC3339 UTC -> "DD.MM.YYYY HH:MM:SS" (display only; storage stays UTC).
fn pretty_ts(rfc3339: &str) -> String {
    use time::format_description::well_known::Rfc3339;
    match time::OffsetDateTime::parse(rfc3339, &Rfc3339) {
        Ok(dt) => dt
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

    #[test]
    fn center_short_string() {
        assert_eq!(center("abc", 7), "  abc");
    }
}
