//! In-memory validation of uploaded EET .p12 certificates (safe cert swap).

use super::EetError;
use x509_parser::prelude::*;

pub struct CertInfo {
    /// CN of the subject — for EET certs this is the EIČ (e.g. CZ00000019).
    pub subject_cn: Option<String>,
    /// notAfter as unix timestamp
    pub not_after_unix: i64,
    pub has_private_key: bool,
}

/// Parse + validate a .p12: correct password (MAC check), private key present,
/// certificate readable. Returns cert metadata for display / EIČ matching.
pub fn inspect(p12_bytes: &[u8], password: &str) -> Result<CertInfo, EetError> {
    let pfx = p12::PFX::parse(p12_bytes).map_err(|e| EetError::P12(e.to_string()))?;
    if !pfx.verify_mac(password) {
        return Err(EetError::Cert("heslo neodpovídá (MAC check selhala)".into()));
    }
    let certs = pfx
        .cert_bags(password)
        .map_err(|e| EetError::P12(e.to_string()))?;
    let keys = pfx
        .key_bags(password)
        .map_err(|e| EetError::P12(e.to_string()))?;
    let cert_der = certs
        .first()
        .ok_or_else(|| EetError::Cert("v p12 není žádný certifikát".into()))?;
    let (_, cert) =
        X509Certificate::from_der(cert_der).map_err(|e| EetError::Cert(format!("{e:?}")))?;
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
        has_private_key: !keys.is_empty(),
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
}
