//! In-memory validation of uploaded EET .p12 certificates (safe cert swap),
//! including cryptographic X.509 chain verification against the published Czech
//! EET 2.0 Certificate Authorities (`docs/eet2/ca_eet-*`).

use super::EetError;
use p12_keystore::{error::Error as P12Error, Pkcs12Archive};
use rsa::pkcs8::{DecodePrivateKey, DecodePublicKey, EncodePublicKey};
use rsa::{Pkcs1v15Sign, RsaPublicKey};
use sha2::{Digest, Sha256, Sha384, Sha512};
use x509_parser::pem::parse_x509_pem;
use x509_parser::prelude::*;

/// Official published EET 2.0 Production Root and SubCA certificates (GFŘ / SSSVD).
const PROD_ROOT_CA_PEM: &[u8] = include_bytes!("../../docs/eet2/ca_eet-root_prod.pem");
const PROD_SUB_CA_PEM: &[u8] = include_bytes!("../../docs/eet2/ca_eet-sub_prod.pem");
/// Official published EET 2.0 Playground Root and SubCA certificates.
const PLAYGROUND_ROOT_CA_PEM: &[u8] = include_bytes!("../../docs/eet2/ca_eet-root_cert-playground.crt");
const PLAYGROUND_SUB_CA_PEM: &[u8] = include_bytes!("../../docs/eet2/ca_eet-sub_cert-playground.crt");

/// OIDs for RSA PKCS#1 v1.5 signature verification (RFC 8017 / RFC 4055).
const OID_RSA_SHA256: &str = "1.2.840.113549.1.1.11";
const OID_RSA_SHA384: &str = "1.2.840.113549.1.1.12";
const OID_RSA_SHA512: &str = "1.2.840.113549.1.1.13";

/// Cryptographic authority classification of an EET signing certificate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CertTrust {
    /// Cryptographically chains to the published Production EET 2.0 Root CA.
    Production,
    /// Cryptographically chains to the published Playground EET 2.0 Root CA.
    Playground,
    /// Does not chain to either published EET 2.0 Root CA (e.g. self-signed or foreign CA).
    Untrusted,
}

impl CertTrust {
    pub fn as_str(self) -> &'static str {
        match self {
            CertTrust::Production => "production",
            CertTrust::Playground => "playground",
            CertTrust::Untrusted => "untrusted",
        }
    }
}

/// Trust anchors used to validate EET signing certificates.
#[derive(Debug, Clone)]
pub struct TrustAnchors {
    pub prod_roots: Vec<Vec<u8>>,
    pub prod_intermediates: Vec<Vec<u8>>,
    pub playground_roots: Vec<Vec<u8>>,
    pub playground_intermediates: Vec<Vec<u8>>,
}

/// Parse one or more PEM-encoded certificates into DER byte vectors.
pub fn parse_pem_certs(pem_bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut rest = pem_bytes;
    while !rest.is_empty() {
        match parse_x509_pem(rest) {
            Ok((next, pem)) => {
                if pem.label == "CERTIFICATE" {
                    out.push(pem.contents);
                }
                if next.len() == rest.len() {
                    break;
                }
                rest = next;
            }
            Err(_) => break,
        }
    }
    out
}

impl TrustAnchors {
    /// The published official EET 2.0 Production and Playground CA anchors embedded
    /// in the binary from `docs/eet2/`.
    pub fn official() -> Self {
        Self {
            prod_roots: parse_pem_certs(PROD_ROOT_CA_PEM),
            prod_intermediates: parse_pem_certs(PROD_SUB_CA_PEM),
            playground_roots: parse_pem_certs(PLAYGROUND_ROOT_CA_PEM),
            playground_intermediates: parse_pem_certs(PLAYGROUND_SUB_CA_PEM),
        }
    }

    /// Official anchors, plus an optional loopback-only test root PEM
    /// (`POS_TEST_EET_PROD_CA_PEM`) when `cfg.eet.production_url` points strictly
    /// to loopback (`127.0.0.1` / `localhost` / `[::1]`). Any non-loopback endpoint
    /// ignores the override so real production traffic only trusts GFŘ's CA.
    pub fn for_config(cfg: &crate::config::Config) -> Self {
        let mut anchors = Self::official();
        let test_ca = std::env::var("POS_TEST_EET_PROD_CA_PEM")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        if let Some(path) = test_ca {
            if crate::ares::is_loopback_url(&cfg.eet.production_url) {
                match std::fs::read(&path) {
                    Ok(bytes) => {
                        let parsed = parse_pem_certs(&bytes);
                        if parsed.is_empty() {
                            tracing::warn!("POS_TEST_EET_PROD_CA_PEM ({path}) contains no PEM certificates");
                        } else {
                            anchors.prod_roots.extend(parsed);
                        }
                    }
                    Err(e) => {
                        tracing::warn!("POS_TEST_EET_PROD_CA_PEM ({path}) unreadable: {e}");
                    }
                }
            } else {
                tracing::warn!(
                    "POS_TEST_EET_PROD_CA_PEM ignored: only accepted when production_url is loopback"
                );
            }
        }
        anchors
    }
}

pub struct CertInfo {
    /// CN of the subject — for EET certs this is the EIČ (e.g. CZ00000019).
    pub subject_cn: Option<String>,
    /// notBefore as unix timestamp
    #[allow(dead_code)]
    pub not_before_unix: i64,
    /// notAfter as unix timestamp
    pub not_after_unix: i64,
    #[allow(dead_code)]
    pub has_private_key: bool,
    pub trust: CertTrust,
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

/// Parse a .p12, verify its MAC, match the RSA private key cryptographically to its
/// certificate's SubjectPublicKeyInfo, and return `(leaf_cert_der, extra_ca_ders, private_key_der)`.
/// Never falls back to an unmatched certificate.
pub fn extract_leaf_chain_and_key(
    p12_bytes: &[u8],
    password: &str,
) -> Result<(Vec<u8>, Vec<Vec<u8>>, Vec<u8>), EetError> {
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
    let parsed: Vec<(usize, &Vec<u8>, X509Certificate)> = certs
        .iter()
        .enumerate()
        .filter_map(|(i, der)| X509Certificate::from_der(der).ok().map(|(_, c)| (i, der, c)))
        .collect();
    if parsed.is_empty() {
        return Err(EetError::Cert("certifikát v p12 je poškozený".into()));
    }

    // Find an RSA private key whose derived public key SPKI matches a certificate in the .p12,
    // preferring a non-CA end-entity certificate.
    let mut valid_rsa_found = false;
    let mut matched: Option<(usize, Vec<u8>, Vec<u8>)> = None;
    for k in &keys {
        let Ok(rsa_key) = rsa::RsaPrivateKey::from_pkcs8_der(k) else {
            continue;
        };
        let pub_key = RsaPublicKey::from(&rsa_key);
        let Ok(doc) = pub_key.to_public_key_der() else {
            continue;
        };
        valid_rsa_found = true;
        let spki = doc.as_bytes();
        if let Some((idx, der, _)) = parsed
            .iter()
            .find(|(_, _, c)| !c.is_ca() && c.public_key().raw == spki)
            .or_else(|| parsed.iter().find(|(_, _, c)| c.public_key().raw == spki))
        {
            matched = Some((*idx, (*der).clone(), k.clone()));
            break;
        }
    }
    if !valid_rsa_found {
        return Err(EetError::Cert("v p12 chybí platný privátní RSA klíč".into()));
    }
    let Some((leaf_idx, leaf_der, key_der)) = matched else {
        return Err(EetError::Cert(
            "privátní klíč v p12 neodpovídá žádnému certifikátu v souboru".into(),
        ));
    };
    let extra_ca_ders = certs
        .into_iter()
        .enumerate()
        .filter_map(|(i, der)| (i != leaf_idx).then_some(der))
        .collect();
    Ok((leaf_der, extra_ca_ders, key_der))
}

/// Parse a .p12, verify its MAC, and return `(leaf_cert_der, private_key_der)`.
#[cfg(test)]
pub fn extract_leaf_and_key(
    p12_bytes: &[u8],
    password: &str,
) -> Result<(Vec<u8>, Vec<u8>), EetError> {
    let (leaf, _extra, key) = extract_leaf_chain_and_key(p12_bytes, password)?;
    Ok((leaf, key))
}

fn verify_rsa_signature(child: &X509Certificate, issuer: &X509Certificate) -> bool {
    let Ok(pub_key) = RsaPublicKey::from_public_key_der(issuer.public_key().raw) else {
        return false;
    };
    let tbs = child.tbs_certificate.as_ref();
    let sig = child.signature_value.as_ref();
    match child.signature_algorithm.algorithm.to_id_string().as_str() {
        OID_RSA_SHA256 => pub_key
            .verify(Pkcs1v15Sign::new::<Sha256>(), &Sha256::digest(tbs), sig)
            .is_ok(),
        OID_RSA_SHA384 => pub_key
            .verify(Pkcs1v15Sign::new::<Sha384>(), &Sha384::digest(tbs), sig)
            .is_ok(),
        OID_RSA_SHA512 => pub_key
            .verify(Pkcs1v15Sign::new::<Sha512>(), &Sha512::digest(tbs), sig)
            .is_ok(),
        _ => false,
    }
}

fn cert_valid_at(cert: &X509Certificate, now_unix: Option<i64>) -> bool {
    let Some(now) = now_unix else {
        return true;
    };
    let nb = cert.validity().not_before.timestamp();
    let na = cert.validity().not_after.timestamp();
    nb <= now && now < na
}

fn leaf_key_usage_ok(leaf: &X509Certificate) -> bool {
    match leaf.key_usage() {
        Ok(Some(ext)) => ext.value.digital_signature(),
        Ok(None) => true,
        Err(_) => false,
    }
}

fn ca_constraints_ok(issuer: &X509Certificate, depth_below: usize) -> bool {
    if !issuer.is_ca() {
        return false;
    }
    if let Ok(Some(bc)) = issuer.basic_constraints() {
        if let Some(max_len) = bc.value.path_len_constraint {
            if depth_below > max_len as usize {
                return false;
            }
        }
    }
    match issuer.key_usage() {
        Ok(Some(ext)) => ext.value.key_cert_sign(),
        Ok(None) => true,
        Err(_) => false,
    }
}

fn aki_matches_ski(child: &X509Certificate, issuer: &X509Certificate) -> bool {
    let child_aki = child.extensions().iter().find_map(|ext| match ext.parsed_extension() {
        ParsedExtension::AuthorityKeyIdentifier(aki) => {
            aki.key_identifier.as_ref().map(|k| k.0)
        }
        _ => None,
    });
    let issuer_ski = issuer.extensions().iter().find_map(|ext| match ext.parsed_extension() {
        ParsedExtension::SubjectKeyIdentifier(ski) => Some(ski.0),
        _ => None,
    });
    match (child_aki, issuer_ski) {
        (Some(aki), Some(ski)) => aki == ski,
        _ => true,
    }
}

fn verify_issued_by(
    child: &X509Certificate,
    issuer: &X509Certificate,
    now_unix: Option<i64>,
    depth_below: usize,
) -> bool {
    if !ca_constraints_ok(issuer, depth_below) {
        return false;
    }
    if !cert_valid_at(issuer, now_unix) {
        return false;
    }
    if child.issuer().as_raw() != issuer.subject().as_raw() {
        return false;
    }
    if !aki_matches_ski(child, issuer) {
        return false;
    }
    verify_rsa_signature(child, issuer)
}

fn walk_to_root(
    current: &X509Certificate,
    intermediates: &[X509Certificate],
    roots: &[X509Certificate],
    used: &mut [bool],
    now_unix: Option<i64>,
    depth: usize,
) -> bool {
    const MAX_DEPTH: usize = 4;
    if depth > MAX_DEPTH {
        return false;
    }
    if roots
        .iter()
        .any(|root| verify_issued_by(current, root, now_unix, depth))
    {
        return true;
    }
    for (idx, inter) in intermediates.iter().enumerate() {
        if used.get(idx).copied().unwrap_or(true) {
            continue;
        }
        if verify_issued_by(current, inter, now_unix, depth) {
            if let Some(slot) = used.get_mut(idx) {
                *slot = true;
            }
            let ok = walk_to_root(inter, intermediates, roots, used, now_unix, depth + 1);
            if let Some(slot) = used.get_mut(idx) {
                *slot = false;
            }
            if ok {
                return true;
            }
        }
    }
    false
}

/// Cryptographically verify that `leaf_der` is a non-CA signing certificate that
/// chains through valid CA intermediates to one of `roots`.
pub fn verify_chain_against(
    leaf_der: &[u8],
    extra_ca_ders: &[Vec<u8>],
    roots_der: &[Vec<u8>],
    known_intermediates_der: &[Vec<u8>],
    now_unix: Option<i64>,
) -> bool {
    let Ok((_, leaf)) = X509Certificate::from_der(leaf_der) else {
        return false;
    };
    if leaf.is_ca() || !leaf_key_usage_ok(&leaf) || !cert_valid_at(&leaf, now_unix) {
        return false;
    }
    let roots: Vec<X509Certificate> = roots_der
        .iter()
        .filter_map(|d| X509Certificate::from_der(d).ok().map(|(_, c)| c))
        .collect();
    if roots.is_empty() {
        return false;
    }
    let intermediates: Vec<X509Certificate> = extra_ca_ders
        .iter()
        .chain(known_intermediates_der.iter())
        .filter_map(|d| X509Certificate::from_der(d).ok().map(|(_, c)| c))
        .collect();
    let mut used = vec![false; intermediates.len()];
    walk_to_root(&leaf, &intermediates, &roots, &mut used, now_unix, 0)
}

/// Classify a leaf certificate against the configured EET Production and Playground
/// CA trust anchors at `now_unix`.
pub fn classify_chain(
    leaf_der: &[u8],
    extra_ca_ders: &[Vec<u8>],
    now_unix: i64,
    anchors: &TrustAnchors,
) -> CertTrust {
    if verify_chain_against(
        leaf_der,
        extra_ca_ders,
        &anchors.prod_roots,
        &anchors.prod_intermediates,
        Some(now_unix),
    ) {
        CertTrust::Production
    } else if verify_chain_against(
        leaf_der,
        extra_ca_ders,
        &anchors.playground_roots,
        &anchors.playground_intermediates,
        Some(now_unix),
    ) {
        CertTrust::Playground
    } else {
        CertTrust::Untrusted
    }
}

/// True when the certificate chains to the official EET Playground Root CA
/// (ignoring validity timestamps so expired Playground certs are still identified
/// as test certificates rather than production ones).
pub fn is_playground_chain_ignoring_time(
    leaf_der: &[u8],
    extra_ca_ders: &[Vec<u8>],
    anchors: &TrustAnchors,
) -> bool {
    verify_chain_against(
        leaf_der,
        extra_ca_ders,
        &anchors.playground_roots,
        &anchors.playground_intermediates,
        None,
    )
}

/// Parse + inspect a .p12: correct password (MAC check), matching RSA private key
/// present, certificate readable. Returns cert metadata including CA trust class.
pub fn inspect_with_anchors(
    p12_bytes: &[u8],
    password: &str,
    now_unix: i64,
    anchors: &TrustAnchors,
) -> Result<CertInfo, EetError> {
    let (cert_der, extra_ca_ders, key_der) = extract_leaf_chain_and_key(p12_bytes, password)?;
    let (_, cert) =
        X509Certificate::from_der(&cert_der).map_err(|e| EetError::Cert(format!("{e:?}")))?;
    let subject_cn = cert
        .subject()
        .iter_common_name()
        .next()
        .and_then(|atv| atv.as_str().ok())
        .map(|s| s.to_string());
    let not_before_unix = cert.validity().not_before.timestamp();
    let not_after_unix = cert.validity().not_after.timestamp();
    let trust = classify_chain(&cert_der, &extra_ca_ders, now_unix, anchors);
    Ok(CertInfo {
        subject_cn,
        not_before_unix,
        not_after_unix,
        has_private_key: !key_der.is_empty(),
        trust,
    })
}

/// Inspect a .p12 against the official EET CA anchors at the current UTC time.
pub fn inspect(p12_bytes: &[u8], password: &str) -> Result<CertInfo, EetError> {
    let now = ::time::OffsetDateTime::now_utc().unix_timestamp();
    inspect_with_anchors(p12_bytes, password, now, &TrustAnchors::official())
}

/// Full local validation for installing/swapping an EET certificate:
/// - valid PKCS#12 + password (MAC check)
/// - RSA private key present and cryptographically matched to a non-CA leaf cert
/// - KeyUsage permits digital signatures
/// - within `[notBefore, notAfter)` validity window at `now_unix`
/// - Subject CN matches configured EIČ
/// - certificate chain cryptographically verifies against the published EET CA
///   (Production CA always accepted; Playground CA accepted only when
///   `!require_production_ca`; self-signed / foreign CAs always rejected).
///
/// Note: passing this check proves local certificate integrity and authority trust,
/// NOT that Finanční správa has accepted a submission (which is only proven when
/// EET returns a POK acknowledgement).
pub fn validate_for_swap_with_anchors(
    p12_bytes: &[u8],
    password: &str,
    expected_eic: &str,
    now_unix: i64,
    require_production_ca: bool,
    anchors: &TrustAnchors,
) -> Result<CertInfo, EetError> {
    let (leaf_der, extra_ca_ders, key_der) = extract_leaf_chain_and_key(p12_bytes, password)?;
    if key_der.is_empty() {
        return Err(EetError::Cert("v p12 chybí privátní klíč".into()));
    }
    let (_, cert) =
        X509Certificate::from_der(&leaf_der).map_err(|e| EetError::Cert(format!("{e:?}")))?;
    if cert.is_ca() {
        return Err(EetError::Cert(
            "soubor .p12 obsahuje certifikát autority (CA), nikoli pokladní certifikát".into(),
        ));
    }
    if !leaf_key_usage_ok(&cert) {
        return Err(EetError::Cert(
            "certifikát nemá oprávnění k digitálnímu podpisu (KeyUsage)".into(),
        ));
    }
    let not_before_unix = cert.validity().not_before.timestamp();
    let not_after_unix = cert.validity().not_after.timestamp();
    if not_before_unix > now_unix {
        return Err(EetError::Cert("certifikát ještě není platný".into()));
    }
    if not_after_unix <= now_unix {
        return Err(EetError::Cert("certifikát je expirovaný".into()));
    }
    let subject_cn = cert
        .subject()
        .iter_common_name()
        .next()
        .and_then(|atv| atv.as_str().ok())
        .map(|s| s.to_string());
    match &subject_cn {
        Some(cn) if cn.eq_ignore_ascii_case(expected_eic) => {}
        other => {
            return Err(EetError::Cert(format!(
                "CN certifikátu ({other:?}) neodpovídá EIČ {expected_eic}"
            )));
        }
    }
    let trust = classify_chain(&leaf_der, &extra_ca_ders, now_unix, anchors);
    match trust {
        CertTrust::Production => Ok(CertInfo {
            subject_cn,
            not_before_unix,
            not_after_unix,
            has_private_key: true,
            trust,
        }),
        CertTrust::Playground => {
            if require_production_ca {
                Err(EetError::Cert(
                    "toto je zkušební (Playground) certifikát — pro ostrý provoz nahrajte ostrý certifikát z portálu CA EET".into(),
                ))
            } else {
                Ok(CertInfo {
                    subject_cn,
                    not_before_unix,
                    not_after_unix,
                    has_private_key: true,
                    trust,
                })
            }
        }
        CertTrust::Untrusted => {
            if is_playground_chain_ignoring_time(&leaf_der, &extra_ca_ders, anchors) {
                return Err(EetError::Cert(
                    "zkušební certifikát nebo jeho autorita není v tomto čase platná".into(),
                ));
            }
            Err(EetError::Cert(
                "certifikát není vydán důvěryhodnou certifikační autoritou CA EET (vlastní ani cizí certifikát nelze použít)".into(),
            ))
        }
    }
}

/// Convenience wrapper validating against the official EET CA anchors (accepting
/// Production CA or Playground CA).
#[cfg(test)]
pub fn validate_for_swap(
    p12_bytes: &[u8],
    password: &str,
    expected_eic: &str,
    now_unix: i64,
) -> Result<CertInfo, EetError> {
    validate_for_swap_with_anchors(
        p12_bytes,
        password,
        expected_eic,
        now_unix,
        false,
        &TrustAnchors::official(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mid-validity timestamp for the shipped 2026–2027 Playground certs (2026-12-30 UTC).
    const NOW_2026_12: i64 = 1_798_588_800;

    #[test]
    fn official_embedded_production_and_playground_ca_chains_verify() {
        let anchors = TrustAnchors::official();
        assert_eq!(anchors.prod_roots.len(), 1);
        assert_eq!(anchors.prod_intermediates.len(), 1);
        assert_eq!(anchors.playground_roots.len(), 1);
        assert_eq!(anchors.playground_intermediates.len(), 1);

        let (_, prod_root) = X509Certificate::from_der(&anchors.prod_roots[0]).unwrap();
        let (_, prod_sub) = X509Certificate::from_der(&anchors.prod_intermediates[0]).unwrap();
        assert!(verify_issued_by(&prod_root, &prod_root, Some(NOW_2026_12), 1));
        assert!(verify_issued_by(&prod_sub, &prod_root, Some(NOW_2026_12), 0));

        let (_, pg_root) = X509Certificate::from_der(&anchors.playground_roots[0]).unwrap();
        let (_, pg_sub) = X509Certificate::from_der(&anchors.playground_intermediates[0]).unwrap();
        assert!(verify_issued_by(&pg_root, &pg_root, Some(NOW_2026_12), 1));
        assert!(verify_issued_by(&pg_sub, &pg_root, Some(NOW_2026_12), 0));
        // Cross-CA verification must fail.
        assert!(!verify_issued_by(&pg_sub, &prod_root, Some(NOW_2026_12), 0));
        assert!(!verify_issued_by(&prod_sub, &pg_root, Some(NOW_2026_12), 0));
    }

    #[test]
    fn playground_cert_inspects_matches_eic_and_is_classified_as_playground() {
        let p12 = std::fs::read("docs/eet2/CA_EET-Playground-CZ00000019.p12").unwrap();
        let info = inspect_with_anchors(&p12, "aaaa1111", NOW_2026_12, &TrustAnchors::official()).unwrap();
        assert!(info.has_private_key);
        assert_eq!(info.subject_cn.as_deref(), Some("CZ00000019"));
        assert_eq!(info.trust, CertTrust::Playground);
        assert!(info.not_after_unix > NOW_2026_12);
    }

    #[test]
    fn wrong_password_rejected() {
        let p12 = std::fs::read("docs/eet2/CA_EET-Playground-CZ00000019.p12").unwrap();
        assert!(inspect(&p12, "spatneheslo").is_err());
    }

    #[test]
    fn swap_validation_enforces_eic_validity_dates_and_production_ca() {
        let p12 = std::fs::read("docs/eet2/CA_EET-Playground-CZ00000019.p12").unwrap();
        let anchors = TrustAnchors::official();
        // Accepted in playground mode at a valid timestamp.
        let ok = validate_for_swap_with_anchors(&p12, "aaaa1111", "CZ00000019", NOW_2026_12, false, &anchors).unwrap();
        assert_eq!(ok.trust, CertTrust::Playground);
        // Rejected when production CA is required.
        let prod_err = validate_for_swap_with_anchors(&p12, "aaaa1111", "CZ00000019", NOW_2026_12, true, &anchors)
            .err()
            .unwrap()
            .to_string();
        assert!(prod_err.contains("Playground"), "{prod_err}");
        // Rejected on EIČ mismatch.
        assert!(validate_for_swap(&p12, "aaaa1111", "CZ12345678", NOW_2026_12).is_err());
        // Rejected before notBefore (2025-01-01) and after notAfter (2028-01-01).
        let before = validate_for_swap(&p12, "aaaa1111", "CZ00000019", 1_735_689_600)
            .err()
            .unwrap()
            .to_string();
        assert!(before.contains("ještě není platný"), "{before}");
        let after = validate_for_swap(&p12, "aaaa1111", "CZ00000019", 1_830_297_600)
            .err()
            .unwrap()
            .to_string();
        assert!(after.contains("expirovaný"), "{after}");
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
        let pub_der = RsaPublicKey::from(&rsa_key).to_public_key_der().unwrap();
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
    fn modern_and_legacy_files_decrypt_but_self_signed_certs_are_untrusted_and_rejected() {
        for path in [MODERN, LEGACY] {
            let p12 = std::fs::read(path).unwrap();
            let info = inspect_with_anchors(&p12, "aaaa1111", NOW_2026_12, &TrustAnchors::official())
                .unwrap_or_else(|e| panic!("{path}: {e}"));
            assert!(info.has_private_key);
            assert_eq!(info.trust, CertTrust::Untrusted, "{path} must be Untrusted");
            assert!(
                validate_for_swap(&p12, "aaaa1111", "CZ00000019", NOW_2026_12).is_err(),
                "{path}: self-signed cert must be rejected by validate_for_swap"
            );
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

    #[test]
    fn chain_validation_accepts_anchored_ca_chain_and_rejects_tampered_or_foreign() {
        // Test against a real 3-level CA chain (Root -> SubCA -> Leaf) using the
        // official Playground PKCS#12 placed as a Production anchor to test full
        // multi-hop RSA signature verification without inventing a weaker verifier.
        let p12 = std::fs::read("docs/eet2/CA_EET-Playground-CZ00000019.p12").unwrap();
        let (leaf_der, extra_ca_ders, _) = extract_leaf_chain_and_key(&p12, "aaaa1111").unwrap();
        let custom_anchors = TrustAnchors {
            prod_roots: parse_pem_certs(PLAYGROUND_ROOT_CA_PEM),
            prod_intermediates: vec![], // intentionally empty: must discover SubCA from .p12!
            playground_roots: vec![],
            playground_intermediates: vec![],
        };
        assert_eq!(
            classify_chain(&leaf_der, &extra_ca_ders, NOW_2026_12, &custom_anchors),
            CertTrust::Production,
            "must verify leaf -> bundled SubCA -> Root CA"
        );
        // Flipping one byte of the leaf certificate signature must fail verification.
        let mut tampered = leaf_der.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 0x01;
        assert_eq!(
            classify_chain(&tampered, &extra_ca_ders, NOW_2026_12, &custom_anchors),
            CertTrust::Untrusted,
            "tampered signature must fail cryptographic verification"
        );
    }
}
