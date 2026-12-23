//! In-memory validation of uploaded EET .p12 certificates (safe cert swap).

use super::EetError;
use p12_keystore::{error::Error as P12Error, Pkcs12Archive};
use rsa::pkcs8::{DecodePrivateKey, EncodePublicKey};
use x509_parser::prelude::*;

pub struct CertInfo {
    /// CN of the subject — for EET certs this is the EIČ (e.g. CZ00000019).
    pub subject_cn: Option<String>,
    /// notAfter as unix timestamp
    pub not_after_unix: i64,
    pub has_private_key: bool,
}

/// Map a PKCS#12 parse/decrypt failure to a Czech message the shopkeeper can act on.
fn map_p12_err(e: P12Error) -> EetError {
    EetError::Cert(match e {
        P12Error::MacError(_) => "heslo neodpovídá (kontrola MAC selhala)".into(),
        // An unknown cipher often surfaces as a plain decoding error, so one
        // message has to cover both causes.
        other => format!(
            "soubor .p12 nelze přečíst: je poškozený, nebo používá nepodporované šifrování. Použijte originální soubor z portálu CA EET ({other})."
        ),
    })
}

/// Parse a .p12, verify its MAC, and return `(leaf_cert_der, private_key_der)`
/// with the LEAF certificate matched to the private key (M-6) — never a blind
/// `certs.first()`, which can pick the SubCA/RootCA bag instead.
pub fn extract_leaf_and_key(
    p12_bytes: &[u8],
    password: &str,
) -> Result<(Vec<u8>, Vec<u8>), EetError> {
    // Verifies the MAC and decrypts both legacy (RC2/TripleDES) and modern
    // (PBES2/AES, the OpenSSL 3 and Windows 11 default) files. Never panics on
    // bad input, which matters because release builds use panic = "abort".
    let archive = Pkcs12Archive::from_pkcs12(p12_bytes, password).map_err(map_p12_err)?;
    let certs: Vec<Vec<u8>> = archive.certs.iter().map(|c| c.cert.as_der().to_vec()).collect();
    let keys: Vec<Vec<u8>> = archive.keys.iter().map(|k| k.key.as_der().to_vec()).collect();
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

    /// testdata/*.p12 are throwaway self-signed certs (CN=CZ00000019, password
    /// aaaa1111) made with OpenSSL 3:
    ///   modern: `openssl pkcs12 -export` (PBES2/AES-256, SHA-256 MAC)
    ///   legacy: `openssl pkcs12 -export -legacy` (RC2/TripleDES, SHA-1 MAC)
    ///   unsupported: `... -certpbe CAMELLIA-256-CBC -keypbe CAMELLIA-256-CBC`
    const MODERN: &str = "testdata/modern-pbes2.p12";
    const LEGACY: &str = "testdata/legacy.p12";
    const UNSUPPORTED: &str = "testdata/unsupported-camellia.p12";

    #[test]
    fn modern_and_legacy_files_load() {
        for path in [MODERN, LEGACY] {
            let p12 = std::fs::read(path).unwrap();
            let info = validate_for_swap(&p12, "aaaa1111", "CZ00000019", 1_800_000_000)
                .unwrap_or_else(|e| panic!("{path}: {e}"));
            assert!(info.has_private_key);
            crate::eet::signer::Signer::from_p12(&p12, "aaaa1111")
                .unwrap_or_else(|e| panic!("{path}: {e}"));
        }
    }

    fn cert_err(bytes: &[u8], password: &str) -> String {
        match extract_leaf_and_key(bytes, password) {
            Err(EetError::Cert(msg)) => msg,
            other => panic!("expected EetError::Cert, got {other:?}"),
        }
    }

    #[test]
    fn failures_yield_czech_errors() {
        let modern = std::fs::read(MODERN).unwrap();
        assert!(cert_err(&modern, "spatneheslo").contains("heslo neodpovídá"));
        let unsupported = std::fs::read(UNSUPPORTED).unwrap();
        assert!(cert_err(&unsupported, "aaaa1111").contains("nepodporované šifrování"));
        assert!(cert_err(b"not a p12", "x").contains("poškozený"));
        assert!(cert_err(&[], "x").contains("poškozený"));
    }

    #[test]
    fn damaged_files_never_panic() {
        for path in [MODERN, LEGACY] {
            let good = std::fs::read(path).unwrap();
            // Every third offset keeps the debug-build key derivation affordable.
            for i in (0..good.len()).step_by(3) {
                let _ = extract_leaf_and_key(&good[..i], "aaaa1111");
                let mut bad = good.clone();
                bad[i] ^= 0xff;
                let _ = extract_leaf_and_key(&bad, "aaaa1111");
            }
        }
    }
}
