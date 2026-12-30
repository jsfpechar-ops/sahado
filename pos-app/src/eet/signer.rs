//! WS-Security XMLDSig signer for EET 2.0 v4 (RSA-SHA256, exclusive C14N),
//! mirroring the official sample CZ00000019.eet.v4.req.xml byte structure.
//! Pure Rust: p12 + rsa + sha2 — no OpenSSL, so cargo-xwin works.

use super::xml;
use super::EetError;
use base64::Engine;
use rsa::pkcs8::DecodePrivateKey;
use rsa::{Pkcs1v15Sign, RsaPrivateKey};
use sha2::{Digest, Sha256};

const NS_DS: &str = "http://www.w3.org/2000/09/xmldsig#";
const NS_EC: &str = "http://www.w3.org/2001/10/xml-exc-c14n#";
const NS_WSSE: &str = "http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-secext-1.0.xsd";

#[derive(Clone)]
pub struct Signer {
    pub key: RsaPrivateKey,
    pub cert_der: Vec<u8>,
    /// Additional CA certificates carried inside the .p12 (e.g. a future SubCA
    /// issued by the published EET Root CA).
    pub extra_certs_der: Vec<Vec<u8>>,
}

impl Signer {
    /// Load signer from PKCS#12 bytes + password. The LEAF certificate is
    /// matched to the private key (M-6) and failures carry a Czech message
    /// (H-1) — both via the shared p12val helper.
    pub fn from_p12(p12_bytes: &[u8], password: &str) -> Result<Signer, EetError> {
        let (cert_der, extra_certs_der, key_der) =
            super::p12val::extract_leaf_chain_and_key(p12_bytes, password)?;
        let key = RsaPrivateKey::from_pkcs8_der(&key_der)
            .map_err(|e| EetError::Sign(e.to_string()))?;
        Ok(Signer {
            key,
            cert_der,
            extra_certs_der,
        })
    }

    /// True when the leaf certificate is within `[notBefore, notAfter)` at `now_unix`.
    pub fn is_valid_at(&self, now_unix: i64) -> bool {
        use x509_parser::prelude::{FromDer, X509Certificate};
        X509Certificate::from_der(&self.cert_der)
            .map(|(_, c)| {
                c.validity().not_before.timestamp() <= now_unix
                    && now_unix < c.validity().not_after.timestamp()
            })
            .unwrap_or(false)
    }

    /// Cryptographic CA trust classification against the given anchors.
    pub fn cert_trust_with_anchors(
        &self,
        now_unix: i64,
        anchors: &super::p12val::TrustAnchors,
    ) -> super::p12val::CertTrust {
        super::p12val::classify_chain(&self.cert_der, &self.extra_certs_der, now_unix, anchors)
    }

    /// Cryptographic CA trust classification for this register's configuration.
    pub fn cert_trust(
        &self,
        cfg: &crate::config::Config,
        now_unix: i64,
    ) -> super::p12val::CertTrust {
        let anchors = super::p12val::TrustAnchors::for_config(cfg);
        self.cert_trust_with_anchors(now_unix, &anchors)
    }

    /// True when the certificate cryptographically chains to the published
    /// Production EET 2.0 Root CA and is valid at `now_unix`.
    pub fn is_production_eet_cert(
        &self,
        cfg: &crate::config::Config,
        now_unix: i64,
    ) -> bool {
        self.cert_trust(cfg, now_unix) == super::p12val::CertTrust::Production
    }

    /// True for certificates issued by the official EET *playground* CA.
    pub fn is_playground_cert(&self) -> bool {
        super::p12val::is_playground_chain_ignoring_time(
            &self.cert_der,
            &self.extra_certs_der,
            &super::p12val::TrustAnchors::official(),
        )
    }

    /// Subject Common Name (CN) of the leaf certificate — for EET certs this is the EIČ.
    pub fn subject_cn(&self) -> Option<String> {
        use x509_parser::prelude::{FromDer, X509Certificate};
        X509Certificate::from_der(&self.cert_der).ok().and_then(|(_, c)| {
            c.subject()
                .iter_common_name()
                .next()
                .and_then(|atv| atv.as_str().ok())
                .map(|s| s.to_string())
        })
    }

    /// True when the leaf certificate's CN matches the given EIČ (case-insensitively).
    pub fn matches_eic(&self, eic: &str) -> bool {
        let trimmed = eic.trim();
        !trimmed.is_empty()
            && self
                .subject_cn()
                .as_deref()
                .is_some_and(|cn| cn.eq_ignore_ascii_case(trimmed))
    }

    /// Build the complete signed SOAP envelope for a Trzba payload.
    /// `body_id_hex` / `suffix` are the 32-hex-char ids used in wsu:Id attributes.
    pub fn sign_envelope(
        &self,
        data: &xml::ReceiptData,
        body_id_hex: &str,
        rand_hex: &str,
    ) -> Result<String, EetError> {
        let token_id = format!("X509-{rand_hex}");
        let sig_id = format!("SIG-{rand_hex}");
        let ki_id = format!("KI-{rand_hex}");
        let str_id = format!("STR-{rand_hex}");

        // 1) digest over exc-c14n of the Body (Reference URI="#id-…", PrefixList="v4")
        let canonical_body = xml::body_canonical_xml(data, body_id_hex);
        let digest = Sha256::digest(canonical_body.as_bytes());
        let digest_b64 = base64::engine::general_purpose::STANDARD.encode(digest);

        // 2) canonical SignedInfo (exc-c14n, PrefixList="soapenv v4").
        // NOTE: this string is the *canonical* (exc-c14n, PrefixList="soapenv v4")
        // form of SignedInfo — exactly the bytes that get RSA-signed. It is built
        // by the same helper the official-sample test verifies against.
        let signed_info = xml::signed_info_canonical_xml(&digest_b64, body_id_hex);

        // 3) RSA-SHA256 (PKCS#1 v1.5) over the canonical SignedInfo
        let sig = self
            .key
            .sign(
                Pkcs1v15Sign::new::<Sha256>(),
                &Sha256::digest(signed_info.as_bytes()),
            )
            .map_err(|e| EetError::Sign(format!("podepsání EET zprávy selhalo: {e}")))?;
        let sig_b64 = base64::engine::general_purpose::STANDARD.encode(sig);

        let cert_b64 = base64::engine::general_purpose::STANDARD.encode(&self.cert_der);

        let header = format!(
            "<wsse:Security xmlns:wsse=\"{NS_WSSE}\" xmlns:wsu=\"{wsu}\">\
             <wsse:BinarySecurityToken EncodingType=\"http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-soap-message-security-1.0#Base64Binary\" ValueType=\"http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-x509-token-profile-1.0#X509v3\" wsu:Id=\"{token_id}\">{cert_b64}</wsse:BinarySecurityToken>\
             <ds:Signature Id=\"{sig_id}\" xmlns:ds=\"{NS_DS}\">\
             <ds:SignedInfo>\
             <ds:CanonicalizationMethod Algorithm=\"http://www.w3.org/2001/10/xml-exc-c14n#\"><ec:InclusiveNamespaces PrefixList=\"soapenv v4\" xmlns:ec=\"{NS_EC}\"/></ds:CanonicalizationMethod>\
             <ds:SignatureMethod Algorithm=\"http://www.w3.org/2001/04/xmldsig-more#rsa-sha256\"/>\
             <ds:Reference URI=\"#id-{body_id_hex}\"><ds:Transforms><ds:Transform Algorithm=\"http://www.w3.org/2001/10/xml-exc-c14n#\"><ec:InclusiveNamespaces PrefixList=\"v4\" xmlns:ec=\"{NS_EC}\"/></ds:Transform></ds:Transforms><ds:DigestMethod Algorithm=\"http://www.w3.org/2001/04/xmlenc#sha256\"/><ds:DigestValue>{digest_b64}</ds:DigestValue></ds:Reference>\
             </ds:SignedInfo>\
             <ds:SignatureValue>{sig_b64}</ds:SignatureValue>\
             <ds:KeyInfo Id=\"{ki_id}\"><wsse:SecurityTokenReference wsu:Id=\"{str_id}\"><wsse:Reference URI=\"#{token_id}\" ValueType=\"http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-x509-token-profile-1.0#X509v3\"/></wsse:SecurityTokenReference></ds:KeyInfo>\
             </ds:Signature></wsse:Security>",
            wsu = xml::NS_WSU,
        );

        Ok(xml::envelope_shell(&xml::body_wire_xml(data, body_id_hex)).replace("{HEADER}", &header))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verify our canonicalization + signing against the OFFICIAL sample:
    /// docs/eet2/CZ00000019.eet.v4.req.xml signed with the playground cert.
    #[test]
    fn verifies_against_official_sample() {
        let sample = include_str!("../../docs/eet2/CZ00000019.eet.v4.req.xml");
        let p12_bytes = std::fs::read("docs/eet2/CA_EET-Playground-CZ00000019.p12")
            .expect("playground p12 present");
        let signer = Signer::from_p12(&p12_bytes, "aaaa1111").expect("p12 loads");

        assert!(signer.is_playground_cert(), "test cert must be recognised as playground");

        // extract body id + Trzba from the sample
        let body_id = sample
            .split("wsu:Id=\"id-")
            .nth(1)
            .and_then(|s| s.split('"').next())
            .unwrap()
            .to_string();
        let body_id_hex = body_id.clone();
        let trzba_start = sample.find("<v4:Trzba>").unwrap();
        let trzba_end = sample.find("</v4:Trzba>").unwrap() + "</v4:Trzba>".len();
        let wire_trzba = &sample[trzba_start..trzba_end];
        // C14N expands self-closing tags into open+close pairs
        let mut trzba = String::new();
        let mut rest = wire_trzba;
        while let Some(pos) = rest.find("/>") {
            let tag_start = rest[..pos].rfind('<').unwrap();
            trzba.push_str(&rest[..tag_start]);
            let tag = &rest[tag_start..pos];
            let name_end = tag[1..]
                .find(|c: char| c.is_whitespace())
                .map(|i| i + 1)
                .unwrap_or(tag.len());
            trzba.push_str(tag);
            trzba.push_str("></");
            trzba.push_str(&tag[1..name_end]);
            trzba.push('>');
            rest = &rest[pos + 2..];
        }
        trzba.push_str(rest);

        // rebuild canonical body from the sample's own Trzba and compare digest
        let canonical = format!(
            "<soapenv:Body xmlns:soapenv=\"{soap}\" xmlns:v4=\"{v4}\" xmlns:wsu=\"{wsu}\" wsu:Id=\"id-{hex}\">{trzba}</soapenv:Body>",
            soap = xml::NS_SOAP,
            v4 = xml::NS_V4,
            wsu = xml::NS_WSU,
            hex = body_id_hex,
        );
        let digest = Sha256::digest(canonical.as_bytes());
        let digest_b64 = base64::engine::general_purpose::STANDARD.encode(digest);
        let sample_digest = sample
            .split("<ds:DigestValue>")
            .nth(1)
            .and_then(|s| s.split("</ds:DigestValue>").next())
            .unwrap();
        assert_eq!(
            digest_b64, sample_digest,
            "canonical Body digest must match the official sample"
        );

        // verify the sample's SignatureValue over the canonical SignedInfo built
        // by the SAME helper production signing uses (sample's own digest + body id)
        let signed_info = xml::signed_info_canonical_xml(sample_digest, &body_id_hex);
        let sig_b64 = sample
            .split("<ds:SignatureValue>")
            .nth(1)
            .and_then(|s| s.split("</ds:SignatureValue>").next())
            .unwrap();
        let sig_bytes = base64::engine::general_purpose::STANDARD.decode(sig_b64).unwrap();
        use rsa::RsaPublicKey;
        let pub_key = RsaPublicKey::from(&signer.key);
        pub_key
            .verify(
                Pkcs1v15Sign::new::<Sha256>(),
                &Sha256::digest(signed_info.as_bytes()),
                &sig_bytes,
            )
            .expect("sample signature must verify against our canonical SignedInfo");
    }
}
