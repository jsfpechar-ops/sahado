//! Czech VAT math for a VAT payer (plátce DPH).
//!
//! All money is stored as **integer haléře (i64)** — 1 Kč = 100 haléřů —
//! so no floating point ever touches the ledger.
//!
//! Prices are entered VAT-inclusive; we compute top-down per §37 ZDPH:
//!   DPH    = round_half_up(celkem * sazba / (100 + sazba))
//!   Zaklad = celkem - DPH          (guarantees Zaklad + DPH == Celkem)

/// Compute (zaklad, dph) in haléře for a VAT-inclusive amount at `rate` %.
/// `rate` must be one of 21, 12, 0.
pub fn split_vat_inclusive(celkem_hale: i64, rate: u8) -> (i64, i64) {
    assert!(matches!(rate, 0 | 12 | 21), "unsupported VAT rate {rate}");
    if rate == 0 || celkem_hale == 0 {
        return (celkem_hale, 0);
    }
    let num = celkem_hale as i128 * rate as i128;
    let den = (100 + rate) as i128;
    // round half away from zero
    let dph = if celkem_hale >= 0 {
        ((num * 2 + den) / (2 * den)) as i64
    } else {
        -(((-num) * 2 + den) / (2 * den)) as i64
    };
    let zaklad = celkem_hale - dph;
    (zaklad, dph)
}

/// Aggregated VAT summary of a whole sale, in haléře.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VatSummary {
    pub zaklad21: i64,
    pub dph21: i64,
    pub zaklad12: i64,
    pub dph12: i64,
    pub osvobozeno0: i64,
    pub celkem: i64,
}

impl VatSummary {
    /// Aggregate a list of (line_total_hale, vat_rate) pairs.
    pub fn from_lines(lines: &[(i64, u8)]) -> VatSummary {
        let mut s = VatSummary::default();
        for &(total, rate) in lines {
            let (zaklad, dph) = split_vat_inclusive(total, rate);
            match rate {
                21 => {
                    s.zaklad21 += zaklad;
                    s.dph21 += dph;
                }
                12 => {
                    s.zaklad12 += zaklad;
                    s.dph12 += dph;
                }
                _ => s.osvobozeno0 += zaklad,
            }
            s.celkem += total;
        }
        s
    }

    /// Invariant: Zaklad + DPH == Celkem, per rate and in total.
    pub fn is_consistent(&self) -> bool {
        self.zaklad21 + self.dph21 + self.zaklad12 + self.dph12 + self.osvobozeno0
            == self.celkem
    }
}

/// Format haléře as Czech koruna with decimal comma: 125000 -> "1250,00".
pub fn fmt_czk_comma(hale: i64) -> String {
    let sign = if hale < 0 { "-" } else { "" };
    let a = hale.abs();
    format!("{sign}{},{:02}", a / 100, a % 100)
}

/// Format haléře as XML decimal (dot separator, 2 places) for EET v4 CastkaType.
pub fn fmt_czk_dot(hale: i64) -> String {
    let sign = if hale < 0 { "-" } else { "" };
    let a = hale.abs();
    format!("{sign}{}.{:02}", a / 100, a % 100)
}

/// Parse a user-entered Kč amount (accepts comma or dot) into haléře.
pub fn parse_czk(input: &str) -> Option<i64> {
    let s = input.trim().replace(',', ".");
    let (int_part, frac_part) = match s.split_once('.') {
        Some((i, f)) => (i.to_string(), f.to_string()),
        None => (s, String::new()),
    };
    if int_part.is_empty() || !int_part.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let mut frac = frac_part;
    if frac.len() > 2 {
        return None;
    }
    while frac.len() < 2 {
        frac.push('0');
    }
    if !frac.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let h: i64 = format!("{int_part}{frac}").parse().ok()?;
    Some(h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vat_21_basic() {
        // 1250.00 Kč incl. 21% -> DPH 216.94, zaklad 1033.06
        let (z, d) = split_vat_inclusive(125_000, 21);
        assert_eq!(d, 21_694);
        assert_eq!(z, 103_306);
        assert_eq!(z + d, 125_000);
    }

    #[test]
    fn vat_12_basic() {
        // 112.00 incl 12% -> DPH 12.00, zaklad 100.00
        let (z, d) = split_vat_inclusive(11_200, 12);
        assert_eq!(d, 1_200);
        assert_eq!(z, 10_000);
    }

    #[test]
    fn vat_0_is_exempt() {
        let (z, d) = split_vat_inclusive(5_555, 0);
        assert_eq!((z, d), (5_555, 0));
    }

    #[test]
    fn rounding_half_up() {
        // 0.05 haléř edge: celkem = 121 hale (1.21 Kč) at 21% -> dph = round(121*21/121)=21
        let (z, d) = split_vat_inclusive(121, 21);
        assert_eq!(d, 21);
        assert_eq!(z, 100);
    }

    #[test]
    fn storno_negative_amounts() {
        let (z, d) = split_vat_inclusive(-125_000, 21);
        assert_eq!(d, -21_694);
        assert_eq!(z, -103_306);
        assert_eq!(z + d, -125_000);
    }

    #[test]
    fn summary_consistency_mixed_rates() {
        let s = VatSummary::from_lines(&[(125_000, 21), (11_200, 12), (999, 0)]);
        assert!(s.is_consistent());
        assert_eq!(s.celkem, 137_199);
        assert_eq!(s.dph21, 21_694);
        assert_eq!(s.dph12, 1_200);
        assert_eq!(s.osvobozeno0, 999);
    }

    #[test]
    fn fmt_comma_and_dot() {
        assert_eq!(fmt_czk_comma(125_000), "1250,00");
        assert_eq!(fmt_czk_comma(-50), "-0,50");
        assert_eq!(fmt_czk_dot(125_000), "1250.00");
        assert_eq!(fmt_czk_dot(-50), "-0.50");
    }

    #[test]
    fn parse_amounts() {
        assert_eq!(parse_czk("1250"), Some(125_000));
        assert_eq!(parse_czk("1250,5"), Some(125_050));
        assert_eq!(parse_czk("0.05"), Some(5));
        assert_eq!(parse_czk("abc"), None);
        assert_eq!(parse_czk("1.234"), None);
    }
}
