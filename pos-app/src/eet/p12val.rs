//! In-memory validation of uploaded EET .p12 certificates (safe cert swap).

use super::EetError;
use rsa::pkcs8::{DecodePrivateKey, EncodePublicKey};
use x509_parser::prelude::*;

/// DER encoding of the PBES2 encryption-scheme OID 1.2.840.113549.1.5.13
/// (modern OpenSSL 3 / Windows 11 default for .p12 export).
pub const PBES2_OID_DER: &[u8] = &[0x06, 0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x05, 0x0D];

pub struct CertInfo {
    /// CN of the subject — for EET certs this is the EIČ (e.g. CZ00000019).
    pub subject_cn: Option<String>,
    /// notAfter as unix timestamp
    pub not_after_unix: i64,
    pub has_private_key: bool,
}

fn has_pbes2(p12_bytes: &[u8]) -> bool {
    p12_bytes
        .windows(PBES2_OID_DER.len())
        .any(|w| w == PBES2_OID_DER)
}

fn pbes2_guidance_err() -> EetError {
    EetError::Cert("Certifikát .p12 používá moderní šifrování PBES2/AES, které není podporováno. Použijte originální soubor z portálu CA EET nebo jej znovu exportujte v režimu legacy (TripleDES/SHA-1, např. openssl pkcs12 -legacy).".into())
}

/// Map a p12 parse/decrypt failure to an actionable error. p12 = "0.6" cannot
/// parse modern PBES2 (AES-256-CBC + HMAC-SHA-256) files, so detect the OID
/// in the raw bytes and tell the shopkeeper exactly what to do (H-1).
fn map_p12_err(p12_bytes: &[u8], e: impl std::fmt::Display) -> EetError {
    if has_pbes2(p12_bytes) {
        pbes2_guidance_err()
    } else {
        EetError::P12(e.to_string())
    }
}

fn mac_mismatch_err(p12_bytes: &[u8]) -> EetError {
    if has_pbes2(p12_bytes) {
        pbes2_guidance_err()
    } else {
        EetError::Cert("heslo neodpovídá (MAC check selhala)".into())
    }
}

/// Parse a .p12, verify its MAC, and return `(leaf_cert_der, private_key_der)`
/// with the LEAF certificate matched to the private key (M-6) — never a blind
/// `certs.first()`, which can pick the SubCA/RootCA bag instead.
pub fn extract_leaf_and_key(
    p12_bytes: &[u8],
    password: &str,
) -> Result<(Vec<u8>, Vec<u8>), EetError> {
    let pfx = p12::PFX::parse(p12_bytes).map_err(|e| map_p12_err(p12_bytes, e))?;
    if !pfx.verify_mac(password) {
        return Err(mac_mismatch_err(p12_bytes));
    }
    let certs = pfx
        .cert_bags(password)
        .map_err(|e| map_p12_err(p12_bytes, e))?;
    let keys = pfx
        .key_bags(password)
        .map_err(|e| map_p12_err(p12_bytes, e))?;
    if certs.is_empty() {
        return Err(EetError::Cert("v p12 není žádný certifikát".into()));
    }
    if keys.is_empty() {
        return Err(EetError::Cert("v p12 chybí privátní klíč".into()));
    }
    // First valid RSA private key -> derive its SubjectPublicKeyInfo DER.
    let mut matched_key_der: Option<Vec<u8>> = None;
    let mut pub_spki: Option<Vec<u8>> = None;
    for k in &keys {
        if let Ok(rsa_key) = rsa::RsaPrivateKey::from_pkcs8_der(k) {
            let pub_key = rsa::RsaPublicKey::from(&rsa_key);
            if let Ok(doc) = pub_key.to_public_key_der() {
                pub_spki = Some(doc.as_bytes().to_vec());
                matched_key_der = Some(k.clone());
                break;
            }
        }
    }
    let key_der = matched_key_der.or_else(|| keys.first().cloned()).unwrap_or_default();
    // Parse every certificate bag once.
    let parsed: Vec<(&Vec<u8>, X509Certificate)> = certs
        .iter()
        .filter_map(|der| X509Certificate::from_der(der).ok().map(|(_, c)| (der, c)))
        .collect();
    // 1. priority: non-CA cert whose public key matches the private key.
    // 2. priority: first non-CA cert.  3. fallback: certs.first().
    let leaf_der = pub_spki
        .as_deref()
        .and_then(|spki| {
            parsed
                .iter()
                .find(|(_, c)| !c.is_ca() && c.public_key().raw == spki)
                .map(|(der, _)| (*der).clone())
        })
        .or_else(|| {
            parsed
                .iter()
                .find(|(_, c)| !c.is_ca())
                .map(|(der, _)| (*der).clone())
        })
        .or_else(|| certs.first().cloned())
        .ok_or_else(|| EetError::Cert("v p12 není žádný certifikát".into()))?;
    Ok((leaf_der, key_der))
}

/// Parse + validate a .p12: correct password (MAC check), private key present,
/// certificate readable. Returns cert metadata for display / EIČ matching.
pub fn inspect(p12_bytes: &[u8], password: &str) -> Result<CertInfo, EetError> {
    let (cert_der, key_der) = extract_leaf_and_key(p12_bytes, password)?;
    let (_, cert) =
        X509Certificate::from_der(&cert_der).map_err(|e| EetError::Cert(format!("{e:?}")))?;
    let subject_cn = cert
        .subject()
        .iter_common_name()
        .next()
        .and_then(|atv| atv.as_str().ok())
        .map(|s| s.to_string());
    let not_after_unix = cert.validity().not_after.timestamp();
    Ok(CertInfo {
        subject_cn,
        not_after_unix,
        has_private_key: !key_der.is_empty(),
    })
}

/// Full validation for swapping the active cert: password ok, key present,
/// not expired, and CN matches the configured EIČ.
pub fn validate_for_swap(
    p12_bytes: &[u8],
    password: &str,
    expected_eic: &str,
    now_unix: i64,
) -> Result<CertInfo, EetError> {
    let info = inspect(p12_bytes, password)?;
    if !info.has_private_key {
        return Err(EetError::Cert("v p12 chybí privátní klíč".into()));
    }
    if info.not_after_unix <= now_unix {
        return Err(EetError::Cert("certifikát je expirovaný".into()));
    }
    match &info.subject_cn {
        Some(cn) if cn.eq_ignore_ascii_case(expected_eic) => Ok(info),
        other => Err(EetError::Cert(format!(
            "CN certifikátu ({other:?}) neodpovídá EIČ {expected_eic}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playground_cert_inspects_and_matches_eic() {
        let p12 = std::fs::read("docs/eet2/CA_EET-Playground-CZ00000019.p12").unwrap();
        let info = inspect(&p12, "aaaa1111").unwrap();
        assert!(info.has_private_key);
        assert_eq!(info.subject_cn.as_deref(), Some("CZ00000019"));
        assert!(info.not_after_unix > 1_800_000_000); // well in the future
    }

    #[test]
    fn wrong_password_rejected() {
        let p12 = std::fs::read("docs/eet2/CA_EET-Playground-CZ00000019.p12").unwrap();
        assert!(inspect(&p12, "spatneheslo").is_err());
    }

    #[test]
    fn swap_validation_enforces_eic() {
        let p12 = std::fs::read("docs/eet2/CA_EET-Playground-CZ00000019.p12").unwrap();
        let now = 1_800_000_000i64;
        assert!(validate_for_swap(&p12, "aaaa1111", "CZ00000019", now).is_ok());
        assert!(validate_for_swap(&p12, "aaaa1111", "CZ12345678", now).is_err());
    }

    #[test]
    fn leaf_cert_is_matched_to_private_key_not_ca() {
        // The playground .p12 contains 3 bags: leaf + SubCA + RootCA.
        let p12 = std::fs::read("docs/eet2/CA_EET-Playground-CZ00000019.p12").unwrap();
        let (leaf_der, key_der) = extract_leaf_and_key(&p12, "aaaa1111").unwrap();
        let (_, leaf) = X509Certificate::from_der(&leaf_der).unwrap();
        assert!(!leaf.is_ca(), "matched cert must be the leaf, not a CA");
        assert_eq!(
            leaf.subject()
                .iter_common_name()
                .next()
                .and_then(|a| a.as_str().ok()),
            Some("CZ00000019")
        );
        // the matched key is a valid RSA private key and corresponds to the leaf
        let rsa_key = rsa::RsaPrivateKey::from_pkcs8_der(&key_der).unwrap();
        let pub_der = rsa::RsaPublicKey::from(&rsa_key).to_public_key_der().unwrap();
        assert_eq!(leaf.public_key().raw, pub_der.as_bytes());
    }

    #[test]
    fn pbes2_p12_yields_actionable_czech_guidance() {
        // Synthetic garbage that still contains the PBES2 OID DER — parsing
        // fails and the OID detection must produce the explicit Czech message.
        let mut bytes = vec![0x30, 0x82, 0x01, 0x00, 0x02, 0x01, 0x03];
        bytes.extend_from_slice(PBES2_OID_DER);
        bytes.extend_from_slice(&[0x05, 0x00, 0x00, 0x00]);
        match extract_leaf_and_key(&bytes, "x") {
            Err(EetError::Cert(msg)) => {
                assert!(msg.contains("PBES2"), "expected PBES2 guidance, got: {msg}");
                assert!(msg.contains("legacy"), "expected legacy export hint, got: {msg}");
                assert!(msg.contains("openssl pkcs12 -legacy"), "got: {msg}");
            }
            other => panic!("expected EetError::Cert with PBES2 guidance, got {other:?}"),
        }
        // …and without the OID the same garbage is a plain P12 error.
        let plain = vec![0x30, 0x82, 0x01, 0x00, 0x02, 0x01, 0x03];
        match extract_leaf_and_key(&plain, "x") {
            Err(EetError::P12(_)) => {}
            other => panic!("expected EetError::P12, got {other:?}"),
        }
        // Modern PBES2 .p12 files pass PFX::parse and fail SHA-1 verify_mac;
        // mac_mismatch_err must surface the PBES2 guidance instead of wrong-password.
        match mac_mismatch_err(&bytes) {
            EetError::Cert(msg) => assert!(msg.contains("PBES2"), "got: {msg}"),
            other => panic!("expected EetError::Cert with PBES2 guidance, got {other:?}"),
        }
        match mac_mismatch_err(&plain) {
            EetError::Cert(msg) => assert!(msg.contains("MAC check"), "got: {msg}"),
            other => panic!("expected wrong-password EetError::Cert, got {other:?}"),
        }
    }
}
