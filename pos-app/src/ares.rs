//! Company lookup in ARES, the public register of the Czech Ministry of Finance.
//! Called only when the cashier presses "Načíst z ARES". Selling never waits for
//! it: without internet the buyer's name and address are typed by hand.

use serde::Serialize;
use serde_json::Value;

const ARES_URL: &str = "https://ares.gov.cz/ekonomicke-subjekty-v-be/rest/ekonomicke-subjekty";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Company {
    pub ico: String,
    pub name: String,
    pub address: String,
    /// Only for active VAT payers; a VAT group member has the group's DIČ.
    pub dic: Option<String>,
    /// The company no longer exists according to ARES.
    pub ended: bool,
}

/// Digits only, left-padded to 8 ("6947" -> "00006947").
pub fn normalize_ico(raw: &str) -> Option<String> {
    let digits: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    if digits.is_empty() || digits.len() > 8 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(format!("{digits:0>8}"))
}

fn parse_company(v: &Value) -> Option<Company> {
    let text = |x: Option<&Value>| x?.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let valid_dic = |x: Option<&Value>| text(x).filter(|d| crate::config::validate_eic(d).is_ok());
    let reg = v.get("seznamRegistraci");
    let vat_active = reg.and_then(|r| r.get("stavZdrojeDph")).and_then(Value::as_str) == Some("AKTIVNI")
        || reg.and_then(|r| r.get("stavZdrojeSkDph")).and_then(Value::as_str) == Some("AKTIVNI");
    Some(Company {
        ico: text(v.get("ico"))?,
        name: text(v.get("obchodniJmeno"))?,
        address: text(v.get("sidlo").and_then(|s| s.get("textovaAdresa")))?,
        dic: if vat_active { valid_dic(v.get("dicSkDph")).or_else(|| valid_dic(v.get("dic"))) } else { None },
        ended: v.get("datumZaniku").is_some_and(Value::is_string),
    })
}

/// `POS_ARES_URL` points the lookup at a loopback mock for deterministic tests. Any other
/// host is ignored, so the register cannot be redirected to a server off the machine.
fn ares_base() -> String {
    let configured = std::env::var("POS_ARES_URL")
        .ok()
        .map(|u| u.trim().trim_end_matches('/').to_string())
        .filter(|u| !u.is_empty());
    match configured {
        Some(url) if is_loopback_url(&url) => url,
        Some(_) => {
            tracing::warn!("POS_ARES_URL ignored: only a loopback address is accepted");
            ARES_URL.to_string()
        }
        None => ARES_URL.to_string(),
    }
}

pub(crate) fn is_loopback_url(raw: &str) -> bool {
    reqwest::Url::parse(raw).is_ok_and(|u| {
        matches!(u.scheme(), "http" | "https")
            && matches!(u.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
    })
}

/// Ok(None) = ARES answered that no such company exists.
pub async fn lookup(client: &reqwest::Client, ico: &str) -> Result<Option<Company>, String> {
    let resp = client
        .get(format!("{}/{ico}", ares_base()))
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !resp.status().is_success() {
        return Err(format!("ARES {}", resp.status()));
    }
    let v: Value = resp.json().await.map_err(|e| e.to_string())?;
    parse_company(&v).map(Some).ok_or_else(|| "ARES: neúplná odpověď".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ico_is_normalized() {
        assert_eq!(normalize_ico("6947").as_deref(), Some("00006947"));
        assert_eq!(normalize_ico("270 82 440").as_deref(), Some("27082440"));
        for bad in ["", "123456789", "2708244A", "../x"] {
            assert_eq!(normalize_ico(bad), None, "{bad}");
        }
    }

    #[test]
    fn ares_override_is_limited_to_loopback() {
        assert!(is_loopback_url("http://127.0.0.1:8123/ekonomicke-subjekty"));
        assert!(is_loopback_url("http://localhost:9/x"));
        assert!(is_loopback_url("http://[::1]:9/x"));
        for bad in [
            "http://ares.gov.cz/x",
            "http://127.0.0.1@ares.gov.cz/x",
            "http://127.0.0.1:80@ares.gov.cz/x",
            "ftp://127.0.0.1/x",
            "not a url",
        ] {
            assert!(!is_loopback_url(bad), "{bad}");
        }
    }

    #[test]
    fn company_is_read_from_ares_answer() {
        let mut v = json!({
            "ico": "27082440", "obchodniJmeno": "Alza.cz a.s.", "dic": "CZ27082440",
            "sidlo": {"textovaAdresa": "Jankovcova 1522/53, Holešovice, 17000 Praha 7"},
            "seznamRegistraci": {"stavZdrojeDph": "AKTIVNI", "stavZdrojeSkDph": "NEEXISTUJICI"}
        });
        let c = parse_company(&v).unwrap();
        assert_eq!((c.name.as_str(), c.dic.as_deref(), c.ended), ("Alza.cz a.s.", Some("CZ27082440"), false));
        // Not (or no longer) a VAT payer -> no DIČ on the document.
        v["seznamRegistraci"]["stavZdrojeDph"] = json!("HISTORICKY");
        v["datumZaniku"] = json!("2025-01-01");
        let c = parse_company(&v).unwrap();
        assert_eq!((c.dic, c.ended), (None, true));
        v["sidlo"] = json!({});
        assert!(parse_company(&v).is_none(), "an answer without address is unusable");
    }
}
