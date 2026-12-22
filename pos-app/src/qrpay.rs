//! "QR Platba": the Czech bank standard (SPAYD 1.0). The customer scans the code
//! in a banking app and the transfer is filled in. Works offline: the code is
//! drawn here, no service is called. Nobody confirms the payment to us, so the
//! cashier must look into the bank.

/// Accepts what people know from their bank ("19-2000145399/0800") or a Czech
/// IBAN, and returns the IBAN. Check digits catch a mistyped number: a wrong
/// account would send the shop's money to a stranger.
pub fn czech_iban(typed: &str) -> Result<String, String> {
    let bad = |why: &str| Err(format!("Číslo účtu nesouhlasí: {why}. Opište ho znovu, například 19-2000145399/0800."));
    let s: String = typed.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_uppercase();
    if s.starts_with("CZ") {
        if s.len() != 24 || !s[2..].bytes().all(|b| b.is_ascii_digit()) {
            return bad("IBAN musí mít CZ a 22 číslic");
        }
        let account = &s[8..];
        if iban_for(&s[4..8], account) != s || !weights_ok(&account[..6]) || !weights_ok(&account[6..]) {
            return bad("některá číslice je špatně");
        }
        return Ok(s);
    }
    let Some((account, bank)) = s.split_once('/') else { return bad("chybí lomítko a kód banky") };
    let (prefix, number) = account.split_once('-').unwrap_or(("0", account));
    let digits = |t: &str, max: usize| !t.is_empty() && t.len() <= max && t.bytes().all(|b| b.is_ascii_digit());
    if bank.len() != 4 || !digits(bank, 4) {
        return bad("kód banky za lomítkem musí mít 4 číslice");
    }
    if !digits(prefix, 6) || !digits(number, 10) || number.bytes().all(|b| b == b'0') {
        return bad("číslo účtu má mít nejvýš 10 číslic");
    }
    if !weights_ok(prefix) || !weights_ok(number) {
        return bad("některá číslice je špatně");
    }
    Ok(iban_for(bank, &format!("{prefix:0>6}{number:0>10}")))
}

/// Czech account numbers: weighted digit sum divisible by 11 (ČNB decree).
fn weights_ok(digits: &str) -> bool {
    const WEIGHTS: [u32; 10] = [1, 2, 4, 8, 5, 10, 9, 7, 3, 6]; // from the right
    digits.bytes().rev().zip(WEIGHTS).map(|(d, w)| u32::from(d - b'0') * w).sum::<u32>() % 11 == 0
}

fn iban_for(bank: &str, account16: &str) -> String {
    // "CZ" = 12 35, then "00" in place of the check digits (ISO 13616).
    let rest = format!("{bank}{account16}123500").bytes().fold(0u32, |r, d| (r * 10 + u32::from(d - b'0')) % 97);
    format!("CZ{:02}{bank}{account16}", 98 - rest)
}

fn payment_text(iban: &str, amount_hale: i64, shop: &str) -> String {
    // '*' separates fields in SPAYD; plain ASCII is readable by every bank app.
    let message: String = shop
        .chars()
        .map(|c| match c {
            'á' => 'a', 'č' => 'c', 'ď' => 'd', 'é' | 'ě' => 'e', 'í' => 'i', 'ň' => 'n', 'ó' => 'o',
            'ř' => 'r', 'š' => 's', 'ť' => 't', 'ú' | 'ů' => 'u', 'ý' => 'y', 'ž' => 'z',
            'Á' => 'A', 'Č' => 'C', 'Ď' => 'D', 'É' | 'Ě' => 'E', 'Í' => 'I', 'Ň' => 'N', 'Ó' => 'O',
            'Ř' => 'R', 'Š' => 'S', 'Ť' => 'T', 'Ú' | 'Ů' => 'U', 'Ý' => 'Y', 'Ž' => 'Z',
            c if c.is_ascii_alphanumeric() || " .,-".contains(c) => c,
            _ => ' ',
        })
        .take(40)
        .collect();
    let message = message.trim();
    let mut text = format!("SPD*1.0*ACC:{iban}*AM:{}.{:02}*CC:CZK", amount_hale / 100, amount_hale % 100);
    if !message.is_empty() {
        text.push_str(&format!("*MSG:{message}"));
    }
    text
}

/// The payment code as an SVG picture.
pub fn payment_svg(iban: &str, amount_hale: i64, shop: &str) -> Result<String, String> {
    use qrcodegen::{QrCode, QrCodeEcc};
    let code = QrCode::encode_text(&payment_text(iban, amount_hale, shop), QrCodeEcc::Medium)
        .map_err(|_| "QR kód se nepodařilo vytvořit.".to_string())?;
    let n = code.size();
    let mut path = String::new();
    for y in 0..n {
        for x in 0..n {
            if code.get_module(x, y) {
                path.push_str(&format!("M{} {}h1v1h-1z", x + 4, y + 4));
            }
        }
    }
    let side = n + 8; // white margin of 4 modules, required by the standard
    Ok(format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {side} {side}" shape-rendering="crispEdges"><path fill="#fff" d="M0 0h{side}v{side}H0z"/><path d="{path}"/></svg>"##
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_number_becomes_iban_and_typos_are_caught() {
        // Example from the official IBAN registry.
        let iban = "CZ6508000000192000145399";
        assert_eq!(czech_iban("19-2000145399/0800").unwrap(), iban);
        assert_eq!(czech_iban(" cz65 0800 0000 1920 0014 5399 ").unwrap(), iban);
        for typo in ["19-2000145398/0800", "19-2000145399", "19-2000145399/080", "2000145399/08a0", "CZ6608000000192000145399", "0/0800", "", "a-1/0800", "19-20001453991/0800", "čž/0800"] {
            assert!(czech_iban(typo).is_err(), "{typo}");
        }
    }

    #[test]
    fn payment_text_follows_the_bank_standard() {
        assert_eq!(
            payment_text("CZ6508000000192000145399", 53_390, "Obchod *Růže* & syn"),
            "SPD*1.0*ACC:CZ6508000000192000145399*AM:533.90*CC:CZK*MSG:Obchod  Ruze    syn"
        );
        assert!(payment_svg("CZ6508000000192000145399", 5, "").unwrap().starts_with("<svg"));
    }
}
