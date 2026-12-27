//! Czech VAT math for a VAT payer (plátce DPH).
//!
//! All money is stored as **integer haléře (i64)** — 1 Kč = 100 haléřů —
//! so no floating point ever touches the ledger.
//!
//! Prices are entered VAT-inclusive; we compute top-down per §37 ZDPH:
//!   DPH    = round_half_up(celkem * sazba / (100 + sazba))
//!   Zaklad = celkem - DPH          (guarantees Zaklad + DPH == Celkem)
//!
//! The rate VALUES come from config (`[vat]` basic_rate / reduced_rate);
//! this module only assumes rates are in 0..=99, which `VatRates::validate`
//! enforces at config load. A VAT law change is a config edit, not a recompile.

use crate::config::VatRates;

/// Upper bound for any amount (strictly below the EET v4 `CastkaType`
/// maxExclusive of 100 000 000 Kč; also prevents i64 overflow when summing).
pub const MAX_AMOUNT_HALE: i64 = 99_999_999_99; // 99 999 999,99 Kč

/// Compute (zaklad, dph) in haléře for a VAT-inclusive amount at `rate` %.
/// `rate` is any value in 0..=99 (0 = osvobozeno, exempt). Rates outside
/// 1..=99 never panic — `VatSummary::from_lines` rejects them before this
/// is ever called with a real sale.
pub fn split_vat_inclusive(celkem_hale: i64, rate: u8) -> (i64, i64) {
    if rate == 0 || rate > 99 || celkem_hale == 0 {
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

/// Aggregated VAT summary of a whole sale, in haléře. Fields are BUCKETS
/// (basic / reduced / exempt), not rate values — the DB columns keep their
/// historical names (zaklad21_hale …) but hold whatever rate config assigns
/// to that bucket.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct VatSummary {
    pub zaklad_basic: i64,
    pub dph_basic: i64,
    pub zaklad_reduced: i64,
    pub dph_reduced: i64,
    pub osvobozeno: i64,
    pub celkem: i64,
}

impl VatSummary {
    /// Aggregate a list of (line_total_hale, vat_rate) pairs. Every rate must
    /// be one of the configured rates — an unknown rate is a config/code
    /// mismatch and must fail loudly, never silently misstate tax.
    pub fn from_lines(lines: &[(i64, u8)], rates: &VatRates) -> Result<VatSummary, String> {
        let mut splits = Vec::with_capacity(lines.len());
        for &(total, rate) in lines {
            if !rates.is_allowed(rate) {
                return Err(format!(
                    "sazba DPH {rate} % už neplatí (platné sazby: {} %, {} %, {} %) — opravte ji u tlačítka nebo čárového kódu v /admin",
                    rates.basic, rates.reduced, rates.exempt
                ));
            }
            if total.unsigned_abs() > MAX_AMOUNT_HALE as u64 {
                return Err("částka přesahuje povolený limit".into());
            }
            let (zaklad, dph) = split_vat_inclusive(total, rate);
            splits.push((total, zaklad, dph, rate));
        }
        Self::from_line_splits(&splits, rates)
    }

    /// Aggregate pre-allocated `(gross_hale, zaklad_hale, dph_hale, vat_rate)` lines.
    /// Used by cumulative refund allocation so each line's exact VAT delta is preserved
    /// without re-rounding.
    pub fn from_line_splits(
        lines: &[(i64, i64, i64, u8)],
        rates: &VatRates,
    ) -> Result<VatSummary, String> {
        const LIMIT_ERR: &str = "částka přesahuje povolený limit";
        let mut s = VatSummary::default();
        for &(total, zaklad, dph, rate) in lines {
            if !rates.is_allowed(rate) {
                return Err(format!(
                    "sazba DPH {rate} % už neplatí (platné sazby: {} %, {} %, {} %) — opravte ji u tlačítka nebo čárového kódu v /admin",
                    rates.basic, rates.reduced, rates.exempt
                ));
            }
            if total.unsigned_abs() > MAX_AMOUNT_HALE as u64 {
                return Err(LIMIT_ERR.into());
            }
            if zaklad.checked_add(dph) != Some(total) {
                return Err("interní chyba výpočtu DPH".into());
            }
            if rate == rates.basic {
                s.zaklad_basic = s.zaklad_basic.checked_add(zaklad).ok_or_else(|| LIMIT_ERR.to_string())?;
                s.dph_basic = s.dph_basic.checked_add(dph).ok_or_else(|| LIMIT_ERR.to_string())?;
            } else if rate == rates.reduced {
                s.zaklad_reduced = s.zaklad_reduced.checked_add(zaklad).ok_or_else(|| LIMIT_ERR.to_string())?;
                s.dph_reduced = s.dph_reduced.checked_add(dph).ok_or_else(|| LIMIT_ERR.to_string())?;
            } else {
                if dph != 0 {
                    return Err("interní chyba výpočtu DPH".into());
                }
                s.osvobozeno = s.osvobozeno.checked_add(zaklad).ok_or_else(|| LIMIT_ERR.to_string())?;
            }
            s.celkem = s.celkem.checked_add(total).ok_or_else(|| LIMIT_ERR.to_string())?;
            if s.celkem.unsigned_abs() > MAX_AMOUNT_HALE as u64 {
                return Err(LIMIT_ERR.into());
            }
        }
        Ok(s)
    }

    /// Exact opposite of an already booked sale. A storno must return precisely
    /// the VAT that was booked, even if the VAT rates have changed since.
    #[allow(dead_code)]
    pub fn negated(&self) -> VatSummary {
        VatSummary {
            zaklad_basic: self.zaklad_basic.saturating_neg(),
            dph_basic: self.dph_basic.saturating_neg(),
            zaklad_reduced: self.zaklad_reduced.saturating_neg(),
            dph_reduced: self.dph_reduced.saturating_neg(),
            osvobozeno: self.osvobozeno.saturating_neg(),
            celkem: self.celkem.saturating_neg(),
        }
    }

    #[allow(dead_code)]
    pub fn minus(&self, o: &VatSummary) -> VatSummary {
        VatSummary {
            zaklad_basic: self.zaklad_basic.saturating_sub(o.zaklad_basic),
            dph_basic: self.dph_basic.saturating_sub(o.dph_basic),
            zaklad_reduced: self.zaklad_reduced.saturating_sub(o.zaklad_reduced),
            dph_reduced: self.dph_reduced.saturating_sub(o.dph_reduced),
            osvobozeno: self.osvobozeno.saturating_sub(o.osvobozeno),
            celkem: self.celkem.saturating_sub(o.celkem),
        }
    }

    /// Invariant: Zaklad + DPH == Celkem, per bucket and in total.
    pub fn is_consistent(&self) -> bool {
        let sum = i128::from(self.zaklad_basic)
            + i128::from(self.dph_basic)
            + i128::from(self.zaklad_reduced)
            + i128::from(self.dph_reduced)
            + i128::from(self.osvobozeno);
        sum == i128::from(self.celkem)
    }
}

/// Boot-time golden self-check against the CONFIGURED rates: proves the math
/// still holds after any config edit, without hardcoding 21/12 in code.
/// For rate r: (100+r) Kč incl. VAT must split into exactly r Kč DPH.
pub fn self_check(rates: &VatRates) -> Result<(), String> {
    rates.validate()?;
    for r in [rates.basic, rates.reduced] {
        let total = (100 + r as i64) * 100; // (100+r) Kč in haléře
        let (z, d) = split_vat_inclusive(total, r);
        if d != r as i64 * 100 || z + d != total {
            return Err(format!(
                "VAT self-check failed for rate {r}: {total} hale -> zaklad {z}, dph {d}"
            ));
        }
    }
    let (z, d) = split_vat_inclusive(12_345, rates.exempt);
    if (z, d) != (12_345, 0) {
        return Err("VAT self-check failed for exempt rate".into());
    }
    // Round-trip invariant on a mixed basket.
    let s = VatSummary::from_lines(
        &[(125_000, rates.basic), (11_200, rates.reduced), (999, rates.exempt)],
        rates,
    )?;
    if !s.is_consistent() {
        return Err("VAT self-check failed: summary inconsistent".into());
    }
    Ok(())
}

/// Rounding of a CASH payment to whole koruna, in signed haléře (0 for card).
/// 0,50 Kč and more rounds up; a storno rounds exactly opposite to its sale.
/// It is NOT part of the VAT base: `total_hale` in the ledger stays exact.
pub fn cash_rounding_hale(total_hale: i64, payment_method: &str) -> i64 {
    if payment_method != "cash" {
        return 0;
    }
    let total = i128::from(total_hale);
    let rounded = ((total.abs() + 50) / 100) * 100;
    (rounded * total.signum() - total) as i64
}

/// Format haléře as Czech koruna with decimal comma: 125000 -> "1250,00".
pub fn fmt_czk_comma(hale: i64) -> String {
    let sign = if hale < 0 { "-" } else { "" };
    let a = hale.unsigned_abs();
    format!("{sign}{},{:02}", a / 100, a % 100)
}

/// Format haléře as XML decimal (dot separator, 2 places) for EET v4 CastkaType.
pub fn fmt_czk_dot(hale: i64) -> String {
    let sign = if hale < 0 { "-" } else { "" };
    let a = hale.unsigned_abs();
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
    if h > MAX_AMOUNT_HALE {
        return None;
    }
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
        let rates = VatRates::default();
        let s = VatSummary::from_lines(&[(125_000, 21), (11_200, 12), (999, 0)], &rates).unwrap();
        assert!(s.is_consistent());
        assert_eq!(s.celkem, 137_199);
        assert_eq!(s.dph_basic, 21_694);
        assert_eq!(s.dph_reduced, 1_200);
        assert_eq!(s.osvobozeno, 999);
    }

    #[test]
    fn unknown_rate_rejected() {
        let rates = VatRates::default();
        assert!(VatSummary::from_lines(&[(100, 15)], &rates).is_err());
    }

    #[test]
    fn self_check_passes_for_default_and_edited_rates() {
        assert!(self_check(&VatRates::default()).is_ok());
        // Simulated law change: basic 21 -> 22 must still pass the golden math.
        let edited = VatRates { basic: 22, reduced: 12, exempt: 0 };
        assert!(self_check(&edited).is_ok());
        // 22% of 122 Kč incl. -> exactly 22 Kč DPH
        let (z, d) = split_vat_inclusive(12_200, 22);
        assert_eq!((z, d), (10_000, 2_200));
    }

    #[test]
    fn rates_validation() {
        assert!(VatRates { basic: 21, reduced: 12, exempt: 0 }.validate().is_ok());
        assert!(VatRates { basic: 0, reduced: 12, exempt: 0 }.validate().is_err());
        assert!(VatRates { basic: 21, reduced: 21, exempt: 0 }.validate().is_err());
        assert!(VatRates { basic: 100, reduced: 12, exempt: 0 }.validate().is_err());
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

    #[test]
    fn parse_czk_rejects_amounts_over_eet_limit() {
        // 100 000 000 Kč hits the EET v4 CastkaType maxExclusive -> rejected.
        assert_eq!(parse_czk("100000000"), None);
        // 99 999 999,99 Kč is the largest accepted amount.
        assert_eq!(parse_czk("99999999.99"), Some(9_999_999_999));
        assert_eq!(parse_czk("99999999,99"), Some(9_999_999_999));
    }

    #[test]
    fn split_vat_inclusive_never_panics_on_bad_rate() {
        // rate > 99 must not abort the process (release builds use panic=abort).
        assert_eq!(split_vat_inclusive(10_000, 100), (10_000, 0));
        assert_eq!(split_vat_inclusive(10_000, 255), (10_000, 0));
        assert_eq!(split_vat_inclusive(0, 21), (0, 0));
    }

    #[test]
    fn from_lines_rejects_overflow_and_limit_breakers() {
        let rates = VatRates::default();
        // Single line over the limit.
        assert!(VatSummary::from_lines(&[(MAX_AMOUNT_HALE + 1, 21)], &rates).is_err());
        // Sum of two valid lines crossing the limit.
        assert!(VatSummary::from_lines(
            &[(MAX_AMOUNT_HALE, 21), (MAX_AMOUNT_HALE, 21)],
            &rates
        )
        .is_err());
        // i64 overflow attempt is a clean Err, never a panic.
        assert!(VatSummary::from_lines(&[(i64::MAX, 21), (i64::MAX, 21)], &rates).is_err());
        // Negative (storno) lines over the limit are rejected too.
        assert!(VatSummary::from_lines(&[(-(MAX_AMOUNT_HALE + 1), 21)], &rates).is_err());
    }

    #[test]
    fn formatting_and_rounding_never_panic_on_i64_min() {
        assert!(fmt_czk_comma(i64::MIN).starts_with('-'));
        assert!(fmt_czk_dot(i64::MIN).starts_with('-'));
        assert_eq!(cash_rounding_hale(i64::MIN, "card"), 0);
        let _ = cash_rounding_hale(i64::MIN, "cash");
    }
}
