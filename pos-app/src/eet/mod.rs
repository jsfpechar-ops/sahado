//! Czech EET 2.0 (Act No. 180/2026 Sb.) — SOAP/XML v4 client, signer, outbox worker.
//! All XML tags follow docs/eet2/EETXMLSchema.xsd (v4.1) and the official
//! sample requests (CZ*.eet.v4.req.xml).

pub mod p12val;
pub mod signer;
pub mod worker;
pub mod xml;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum EetError {
    #[error("certificate: {0}")]
    Cert(String),
    #[error("p12 parse: {0}")]
    P12(String),
    #[error("signing: {0}")]
    Sign(String),
    #[error("http: {0}")]
    Http(String),
    #[error("EET server error code {0}: {1}")]
    Server(i64, String),
    #[error("no signer loaded (waiting_for_cert)")]
    NoSigner,
}
