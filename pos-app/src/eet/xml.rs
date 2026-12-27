//! EET 2.0 v4 SOAP/XML message construction, exactly per docs/eet2/EETXMLSchema.xsd:
//!
//! <soapenv:Envelope xmlns:soapenv="http://schemas.xmlsoap.org/soap/envelope/" xmlns:v4="http://fs.gov.cz/eet/schema/v4">
//!   <soapenv:Header> … WS-Security (added by signer) … </soapenv:Header>
//!   <soapenv:Body wsu:Id="id-HEX">
//!     <v4:Trzba>
//!       <v4:Hlavicka dat_odesl="…Z" overeni="false" prvni_zaslani="true" uuid_zpravy="…"/>
//!       <v4:Data celk_trzba="188580.00" dat_trzby="…Z" eic_popl="CZ00000019"
//!                id_jednotky="181" id_pokl="POS-01" porad_cis="123"/>
//!     </v4:Trzba>
//!   </soapenv:Body>
//! </soapenv:Envelope>
//!
//! CastkaType: two decimals, dot separator, negatives allowed (storno).

use crate::vat::fmt_czk_dot;

pub const NS_SOAP: &str = "http://schemas.xmlsoap.org/soap/envelope/";
pub const NS_V4: &str = "http://fs.gov.cz/eet/schema/v4";
pub const NS_WSU: &str = "http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-utility-1.0.xsd";
pub const SOAP_ACTION: &str = "http://fs.gov.cz/eet/OdeslaniTrzby";

/// Data needed for one v4 Trzba message.
pub struct ReceiptData {
    pub uuid_zpravy: String,
    /// true for the first send, false for retries (EET 2.0 v4 requires a
    /// fresh uuid_zpravy + prvni_zaslani="false" on every retry).
    pub prvni_zaslani: bool,
    pub dat_odesl: String, // YYYY-MM-DDTHH:MM:SSZ
    pub dat_trzby: String,
    pub eic_popl: String,
    pub id_jednotky: String,
    pub id_pokl: String,
    pub porad_cis: String,
    pub celk_trzba_hale: i64,
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn prvni_zaslani_str(d: &ReceiptData) -> &'static str {
    if d.prvni_zaslani {
        "true"
    } else {
        "false"
    }
}

fn hlavecka_xml(d: &ReceiptData) -> String {
    format!(
        "<v4:Hlavicka dat_odesl=\"{}\" overeni=\"false\" prvni_zaslani=\"{}\" uuid_zpravy=\"{}\"/>",
        esc(&d.dat_odesl),
        prvni_zaslani_str(d),
        esc(&d.uuid_zpravy),
    )
}

fn data_xml(d: &ReceiptData) -> String {
    format!(
        "<v4:Data celk_trzba=\"{}\" dat_trzby=\"{}\" eic_popl=\"{}\" id_jednotky=\"{}\" id_pokl=\"{}\" porad_cis=\"{}\"/>",
        fmt_czk_dot(d.celk_trzba_hale),
        esc(&d.dat_trzby),
        esc(&d.eic_popl),
        esc(&d.id_jednotky),
        esc(&d.id_pokl),
        esc(&d.porad_cis),
    )
}

/// <v4:Trzba>…</v4:Trzba> — attributes emitted in c14n (alphabetical) order.
pub fn trzba_xml(d: &ReceiptData) -> String {
    format!("<v4:Trzba>{}{}</v4:Trzba>", hlavecka_xml(d), data_xml(d))
}

/// Same payload in canonical XML form: self-closing tags expanded to open+close
/// pairs (required by C14N before hashing).
pub fn trzba_canonical_xml(d: &ReceiptData) -> String {
    format!(
        "<v4:Trzba><v4:Hlavicka dat_odesl=\"{}\" overeni=\"false\" prvni_zaslani=\"{}\" uuid_zpravy=\"{}\"></v4:Hlavicka><v4:Data celk_trzba=\"{}\" dat_trzby=\"{}\" eic_popl=\"{}\" id_jednotky=\"{}\" id_pokl=\"{}\" porad_cis=\"{}\"></v4:Data></v4:Trzba>",
        esc(&d.dat_odesl),
        prvni_zaslani_str(d),
        esc(&d.uuid_zpravy),
        fmt_czk_dot(d.celk_trzba_hale),
        esc(&d.dat_trzby),
        esc(&d.eic_popl),
        esc(&d.id_jednotky),
        esc(&d.id_pokl),
        esc(&d.porad_cis),
    )
}

/// Wire form of the SOAP Body (as sent on the wire).
pub fn body_wire_xml(d: &ReceiptData, body_id_hex: &str) -> String {
    format!(
        "<soapenv:Body wsu:Id=\"id-{body_id_hex}\" xmlns:wsu=\"{NS_WSU}\">{}</soapenv:Body>",
        trzba_xml(d)
    )
}

/// Exclusive C14N form of the Body used for the ds:Reference digest
/// (InclusiveNamespaces PrefixList="v4"): soapenv/wsu are visibly utilized,
/// v4 is rendered inclusively at the apex; namespace decls sorted by prefix.
pub fn body_canonical_xml(d: &ReceiptData, body_id_hex: &str) -> String {
    format!(
        "<soapenv:Body xmlns:soapenv=\"{NS_SOAP}\" xmlns:v4=\"{NS_V4}\" xmlns:wsu=\"{NS_WSU}\" wsu:Id=\"id-{body_id_hex}\">{}</soapenv:Body>",
        trzba_canonical_xml(d)
    )
}

const NS_DS: &str = "http://www.w3.org/2000/09/xmldsig#";
const NS_EC: &str = "http://www.w3.org/2001/10/xml-exc-c14n#";

/// Exclusive C14N (exc-c14n, InclusiveNamespaces PrefixList="soapenv v4") byte
/// form of <ds:SignedInfo> — exactly the bytes that get RSA-SHA256 signed.
///
/// Verified byte-for-byte against the official sample
/// docs/eet2/CZ00000019.eet.v4.req.xml: the apex renders only the visibly
/// utilized `ds` prefix plus the inclusive `soapenv`/`v4` prefixes (sorted);
/// `ec` is NOT hoisted to the apex — it is rendered at its point of use on each
/// <ec:InclusiveNamespaces>, ahead of the PrefixList attribute (namespace
/// declarations sort before regular attributes in C14N); self-closing tags are
/// expanded to open+close pairs.
pub fn signed_info_canonical_xml(digest_b64: &str, body_id_hex: &str) -> String {
    format!(
        "<ds:SignedInfo xmlns:ds=\"{NS_DS}\" xmlns:soapenv=\"{NS_SOAP}\" xmlns:v4=\"{NS_V4}\">\
         <ds:CanonicalizationMethod Algorithm=\"http://www.w3.org/2001/10/xml-exc-c14n#\">\
         <ec:InclusiveNamespaces xmlns:ec=\"{NS_EC}\" PrefixList=\"soapenv v4\"></ec:InclusiveNamespaces></ds:CanonicalizationMethod>\
         <ds:SignatureMethod Algorithm=\"http://www.w3.org/2001/04/xmldsig-more#rsa-sha256\"></ds:SignatureMethod>\
         <ds:Reference URI=\"#id-{body_id_hex}\">\
         <ds:Transforms><ds:Transform Algorithm=\"http://www.w3.org/2001/10/xml-exc-c14n#\">\
         <ec:InclusiveNamespaces xmlns:ec=\"{NS_EC}\" PrefixList=\"v4\"></ec:InclusiveNamespaces></ds:Transform>\
         </ds:Transforms>\
         <ds:DigestMethod Algorithm=\"http://www.w3.org/2001/04/xmlenc#sha256\"></ds:DigestMethod>\
         <ds:DigestValue>{digest_b64}</ds:DigestValue></ds:Reference></ds:SignedInfo>"
    )
}

/// Full unsigned envelope (header filled in by the signer).
pub fn envelope_shell(body_xml: &str) -> String {
    format!(
        "<soapenv:Envelope xmlns:soapenv=\"{NS_SOAP}\" xmlns:v4=\"{NS_V4}\">\
         <soapenv:Header>{{HEADER}}</soapenv:Header>\
         {body_xml}\
         </soapenv:Envelope>"
    )
}

/// Extract POK (39-char) from a v4 Odpoved Potvrzeni.
pub fn extract_pok(response_xml: &str) -> Option<String> {
    let idx = response_xml.find("pok=\"")? + 5;
    let rest = &response_xml[idx..];
    let end = rest.find('"')?;
    let pok = &rest[..end];
    if pok.len() == 39 {
        Some(pok.to_string())
    } else {
        None
    }
}

/// Extract server-side error (kod, text) from a v4 Odpoved Chyba.
/// Accepts any namespace prefix (`<v4:Chyba`, `<eet:Chyba`, `<Chyba`) and
/// falls back to SOAP Fault text (`<faultstring>` / `:Text>`) as code -999.
pub fn extract_error(response_xml: &str) -> Option<(i64, String)> {
    if let Some(found) = find_chyba(response_xml) {
        return Some(found);
    }
    // SOAP Fault fallback (H-11)
    for marker in ["<faultstring>", ":faultstring>", ":Text>"] {
        if let Some(i) = response_xml.find(marker) {
            let start = response_xml[i..].find('>')? + i + 1;
            let end = response_xml[start..].find("</")? + start;
            let text = response_xml[start..end].trim().to_string();
            if !text.is_empty() {
                return Some((-999, text));
            }
        }
    }
    None
}

/// Locate the opening tag of a `Chyba` element (any namespace prefix) and
/// parse its `kod` attribute + inner text.
fn find_chyba(xml: &str) -> Option<(i64, String)> {
    let mut from = 0usize;
    while let Some(rel) = xml.get(from..).and_then(|s| s.find("Chyba")) {
        let i = from + rel;
        let before_ok = i > 0 && matches!(xml.as_bytes().get(i - 1), Some(b'<' | b':'));
        let after = xml.get(i + "Chyba".len()..).unwrap_or("");
        let after_ok = after.starts_with(' ') || after.starts_with('>') || after.starts_with('/');
        // Must be inside a tag OPENING (not text content, not a closing tag):
        // no '>' between the last '<' and "Chyba", and not "</…".
        let tag_open = xml
            .get(..i)
            .and_then(|head| head.rfind('<'))
            .map(|lt| {
                !xml.get(lt..i).is_some_and(|s| s.contains('>'))
                    && !xml.get(lt..).is_some_and(|s| s.starts_with("</"))
            })
            .unwrap_or(false);
        if before_ok && after_ok && tag_open {
            let seg = xml.get(i..)?;
            let k = seg.find("kod=\"")? + 5;
            let kend = seg.get(k..)?.find('"')?;
            let kod: i64 = seg.get(k..k + kend)?.parse().ok()?;
            let gt = seg.get(k + kend..)?.find('>')?;
            let text_start = k + kend + gt + 1;
            let text_end = seg
                .get(text_start..)?
                .find("</")
                .map(|e| e + text_start)
                .unwrap_or(seg.len());
            let text = seg[text_start..text_end].trim().to_string();
            return Some((kod, text));
        }
        from = i + "Chyba".len();
    }
    None
}

/// Extract warnings (kod_varov) from a v4 Odpoved.
pub fn extract_warnings(response_xml: &str) -> Vec<i64> {
    let mut out = Vec::new();
    let mut rest = response_xml;
    while let Some(i) = rest.find("kod_varov=\"") {
        let seg = &rest[i + 11..];
        if let Some(e) = seg.find('"') {
            if let Ok(k) = seg[..e].parse::<i64>() {
                out.push(k);
            }
        }
        rest = &rest[i + 11..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> ReceiptData {
        ReceiptData {
            uuid_zpravy: "03965780-6457-4842-bd80-5f9195c0b8c8".into(),
            prvni_zaslani: true,
            dat_odesl: "2026-07-01T09:02:18Z".into(),
            dat_trzby: "2026-07-01T09:02:18Z".into(),
            eic_popl: "CZ00000019".into(),
            id_jednotky: "303".into(),
            id_pokl: "/5604/MA65".into(),
            porad_cis: "00/2224/SO57".into(),
            celk_trzba_hale: 18_858_000,
        }
    }

    #[test]
    fn trzba_matches_schema_shape() {
        let x = trzba_xml(&sample());
        assert!(x.contains("<v4:Trzba>"));
        assert!(x.contains("uuid_zpravy=\"03965780-6457-4842-bd80-5f9195c0b8c8\""));
        assert!(x.contains("celk_trzba=\"188580.00\""));
        assert!(x.contains("eic_popl=\"CZ00000019\""));
        assert!(x.contains("id_jednotky=\"303\""));
        assert!(x.contains("id_pokl=\"/5604/MA65\""));
        assert!(x.contains("porad_cis=\"00/2224/SO57\""));
        assert!(x.contains("prvni_zaslani=\"true\""));
    }

    #[test]
    fn storno_amount_format() {
        let mut d = sample();
        d.celk_trzba_hale = -18_858_050;
        assert!(trzba_xml(&d).contains("celk_trzba=\"-188580.50\""));
    }

    #[test]
    fn pok_extraction() {
        let resp = r#"<v4:Odpoved><v4:Hlavicka uuid_zpravy="x"/><v4:Potvrzeni pok="aaaaaaaa-1111-4222-8333-444455556666-99" test="true"/></v4:Odpoved>"#;
        assert_eq!(
            extract_pok(resp).as_deref(),
            Some("aaaaaaaa-1111-4222-8333-444455556666-99")
        );
    }

    #[test]
    fn error_extraction() {
        let resp = r#"<v4:Odpoved><v4:Chyba kod="5">Chyba komunikace</v4:Chyba></v4:Odpoved>"#;
        assert_eq!(extract_error(resp), Some((5, "Chyba komunikace".into())));
    }

    #[test]
    fn prvni_zaslani_false_on_retries() {
        let mut d = sample();
        d.prvni_zaslani = false;
        let wire = trzba_xml(&d);
        let canonical = trzba_canonical_xml(&d);
        assert!(wire.contains("prvni_zaslani=\"false\""), "wire: {wire}");
        assert!(canonical.contains("prvni_zaslani=\"false\""), "canonical: {canonical}");
        assert!(!wire.contains("prvni_zaslani=\"true\""));
        assert!(!canonical.contains("prvni_zaslani=\"true\""));
        // first send keeps prvni_zaslani="true"
        assert!(trzba_xml(&sample()).contains("prvni_zaslani=\"true\""));
        assert!(trzba_canonical_xml(&sample()).contains("prvni_zaslani=\"true\""));
    }

    #[test]
    fn error_extraction_namespace_and_soap_fault_variants() {
        // arbitrary namespace prefix
        assert_eq!(
            extract_error(r#"<eet:Chyba kod="3">Neplatny podpis</eet:Chyba>"#),
            Some((3, "Neplatny podpis".into()))
        );
        // no prefix at all
        assert_eq!(
            extract_error(r#"<Chyba kod="-1">Docasna</Chyba>"#),
            Some((-1, "Docasna".into()))
        );
        // SOAP Fault -> synthetic code -999
        assert_eq!(
            extract_error(
                r#"<soapenv:Fault><faultstring>Server Error</faultstring></soapenv:Fault>"#
            ),
            Some((-999, "Server Error".into()))
        );
        // no error element at all
        assert_eq!(extract_error(r#"<v4:Odpoved><v4:Potvrzeni pok="x"/></v4:Odpoved>"#), None);
    }
}
