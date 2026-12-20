//! Client-side encryption for offsite backups.
//!
//! The plaintext database NEVER leaves the shop machine: it is encrypted
//! locally with AES-256-GCM under a key derived from the shop owner's
//! passphrase via Argon2id. The Cloudflare Worker + R2 only ever sees
//! ciphertext (zero-knowledge offsite backup).
//!
//! Container format (all bytes big-endian where applicable):
//!   magic "POSBKP1" (7) | salt[16] | nonce[12] | ciphertext || tag[16]

use aes_gcm::{aead::Aead, Aes256Gcm, KeyInit, Nonce};
use argon2::{Algorithm, Argon2, Params, Version};
use rand::RngCore;
use thiserror::Error;

const MAGIC: &[u8; 7] = b"POSBKP1";
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 12;
const KEY_LEN: usize = 32;

#[derive(Debug, Error)]
pub enum CryptoError {
    #[error("not a POS backup (bad magic)")]
    BadMagic,
    #[error("blob too short")]
    Truncated,
    #[error("wrong passphrase or corrupted data")]
    DecryptFailed,
    #[error("kdf error: {0}")]
    Kdf(String),
}

fn derive_key(passphrase: &str, salt: &[u8]) -> Result<[u8; KEY_LEN], CryptoError> {
    let params = Params::new(64 * 1024, 3, 1, Some(KEY_LEN))
        .map_err(|e| CryptoError::Kdf(e.to_string()))?;
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut key = [0u8; KEY_LEN];
    argon
        .hash_password_into(passphrase.as_bytes(), salt, &mut key)
        .map_err(|e| CryptoError::Kdf(e.to_string()))?;
    Ok(key)
}

/// Encrypt `plaintext` with `passphrase`. Random salt + nonce per backup.
pub fn encrypt(plaintext: &[u8], passphrase: &str) -> Vec<u8> {
    let mut salt = [0u8; SALT_LEN];
    let mut nonce = [0u8; NONCE_LEN];
    let mut rng = rand::rngs::OsRng;
    rng.fill_bytes(&mut salt);
    rng.fill_bytes(&mut nonce);
    let key = derive_key(passphrase, &salt).expect("argon2 params are valid");
    let cipher = Aes256Gcm::new_from_slice(&key).expect("32-byte key");
    let ct = cipher
        .encrypt(Nonce::from_slice(&nonce), plaintext)
        .expect("encryption of in-memory buffer cannot fail");
    let mut out = Vec::with_capacity(7 + SALT_LEN + NONCE_LEN + ct.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&salt);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    out
}

/// Decrypt a blob produced by [`encrypt`].
pub fn decrypt(blob: &[u8], passphrase: &str) -> Result<Vec<u8>, CryptoError> {
    if blob.len() < MAGIC.len() + SALT_LEN + NONCE_LEN + 16 {
        return Err(CryptoError::Truncated);
    }
    if &blob[..MAGIC.len()] != MAGIC {
        return Err(CryptoError::BadMagic);
    }
    let salt = &blob[MAGIC.len()..MAGIC.len() + SALT_LEN];
    let nonce = &blob[MAGIC.len() + SALT_LEN..MAGIC.len() + SALT_LEN + NONCE_LEN];
    let ct = &blob[MAGIC.len() + SALT_LEN + NONCE_LEN..];
    let key = derive_key(passphrase, salt)?;
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| CryptoError::DecryptFailed)?;
    cipher
        .decrypt(Nonce::from_slice(nonce), ct)
        .map_err(|_| CryptoError::DecryptFailed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let data = b"sqlite pos database bytes \x00\x01\xff";
        let blob = encrypt(data, "tajneheslo");
        assert_eq!(&blob[..7], MAGIC);
        let back = decrypt(&blob, "tajneheslo").unwrap();
        assert_eq!(back, data);
    }

    #[test]
    fn wrong_passphrase_fails() {
        let blob = encrypt(b"secret", "right");
        assert!(matches!(decrypt(&blob, "wrong"), Err(CryptoError::DecryptFailed)));
    }

    #[test]
    fn bad_magic_rejected() {
        assert!(matches!(decrypt(b"XXXXXXXshort", "x"), Err(CryptoError::Truncated)));
        let mut blob = encrypt(b"data", "x");
        blob[0] = b'X';
        assert!(matches!(decrypt(&blob, "x"), Err(CryptoError::BadMagic)));
    }
}
