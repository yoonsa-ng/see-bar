//! Encrypted export file: moves the vault to another PC, where DPAPI and
//! the Hello key can't follow. Argon2id(passphrase) → AES-256-GCM. The JSON
//! header is authenticated as associated data, so its parameters can't be
//! swapped. The file holds plaintext keys under that one passphrase only.

use crate::error::{AppError, AppResult};
use aes_gcm::aead::{Aead, KeyInit, OsRng, Payload, rand_core::RngCore};
use aes_gcm::{Aes256Gcm, Nonce};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

/// Part of the file format: never change it.
pub const FORMAT: &str = "ai-tracker-export";
pub const EXTENSION: &str = "seebar";
pub const MIN_PASSPHRASE: usize = 12;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Kdf {
    pub alg: String,
    /// Memory in KiB.
    pub m: u32,
    pub t: u32,
    pub p: u32,
    pub salt: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Header {
    pub format: String,
    pub version: u32,
    pub kdf: Kdf,
    pub cipher: String,
    pub nonce: String,
}

#[derive(Serialize, Deserialize)]
struct File {
    header: Header,
    data: String,
}

fn derive(passphrase: &str, kdf: &Kdf) -> AppResult<Zeroizing<[u8; 32]>> {
    if kdf.alg != "argon2id" || kdf.m > 1 << 21 || kdf.t > 20 || kdf.p > 16 {
        return Err(AppError::Invalid("This export file uses settings See Bar doesn't support.".into()));
    }
    let salt = B64.decode(&kdf.salt).map_err(|_| damaged())?;
    let params = Params::new(kdf.m, kdf.t, kdf.p, Some(32)).map_err(|_| damaged())?;
    let mut out = Zeroizing::new([0u8; 32]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(passphrase.as_bytes(), &salt, out.as_mut())
        .map_err(|_| damaged())?;
    Ok(out)
}

fn damaged() -> AppError {
    AppError::Invalid("That file isn't a See Bar export, or it's damaged.".into())
}

pub fn check_passphrase(p: &str) -> AppResult<()> {
    if p.chars().count() < MIN_PASSPHRASE {
        return Err(AppError::Invalid(format!("Use a passphrase of at least {MIN_PASSPHRASE} characters.")));
    }
    Ok(())
}

/// Encrypts `payload` (the vault as JSON) into the file's bytes.
pub fn seal(passphrase: &str, payload: &[u8]) -> AppResult<Vec<u8>> {
    seal_with(passphrase, payload, 64 * 1024, 3)
}

fn seal_with(passphrase: &str, payload: &[u8], m: u32, t: u32) -> AppResult<Vec<u8>> {
    check_passphrase(passphrase)?;
    let mut salt = [0u8; 16];
    let mut nonce = [0u8; 12];
    OsRng.fill_bytes(&mut salt);
    OsRng.fill_bytes(&mut nonce);
    let header = Header {
        format: FORMAT.into(),
        version: 1,
        kdf: Kdf { alg: "argon2id".into(), m, t, p: 1, salt: B64.encode(salt) },
        cipher: "aes-256-gcm".into(),
        nonce: B64.encode(nonce),
    };
    let aad = serde_json::to_vec(&header).expect("header serializes");
    let key = derive(passphrase, &header.kdf)?;
    let ct = Aes256Gcm::new_from_slice(key.as_ref())
        .expect("32-byte key")
        .encrypt(Nonce::from_slice(&nonce), Payload { msg: payload, aad: &aad })
        .map_err(|_| AppError::Vault("export encryption failed".into()))?;
    let file = File { header, data: B64.encode(ct) };
    Ok(serde_json::to_vec_pretty(&file).expect("file serializes"))
}

/// Decrypts an export file's bytes back to the payload.
pub fn open(passphrase: &str, bytes: &[u8]) -> AppResult<Zeroizing<Vec<u8>>> {
    let file: File = serde_json::from_slice(bytes).map_err(|_| damaged())?;
    if file.header.format != FORMAT || file.header.cipher != "aes-256-gcm" {
        return Err(damaged());
    }
    if file.header.version != 1 {
        return Err(AppError::Invalid("This export comes from a newer See Bar. Update the app first.".into()));
    }
    let aad = serde_json::to_vec(&file.header).expect("header serializes");
    let nonce = B64.decode(&file.header.nonce).map_err(|_| damaged())?;
    if nonce.len() != 12 {
        return Err(damaged());
    }
    let ct = B64.decode(&file.data).map_err(|_| damaged())?;
    let key = derive(passphrase, &file.header.kdf)?;
    Aes256Gcm::new_from_slice(key.as_ref())
        .expect("32-byte key")
        .decrypt(Nonce::from_slice(&nonce), Payload { msg: &ct, aad: &aad })
        .map(Zeroizing::new)
        .map_err(|_| AppError::Invalid("Wrong passphrase, or the file was changed.".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASS: &str = "correct horse battery";

    fn small(p: &str, payload: &[u8]) -> Vec<u8> {
        seal_with(p, payload, 1024, 1).unwrap()
    }

    #[test]
    fn round_trip() {
        let f = small(PASS, b"{\"keys\":[\"sk-FAKE\"]}");
        assert!(!String::from_utf8_lossy(&f).contains("sk-FAKE"));
        assert_eq!(open(PASS, &f).unwrap().as_slice(), b"{\"keys\":[\"sk-FAKE\"]}");
    }

    #[test]
    fn wrong_passphrase_and_tampering_fail() {
        let f = small(PASS, b"payload");
        assert!(open("correct horse battery!", &f).is_err());
        // Weakening the KDF in the header breaks the authentication tag.
        let tampered = String::from_utf8(f.clone()).unwrap().replace("\"t\": 1", "\"t\": 2");
        assert!(open(PASS, tampered.as_bytes()).is_err());
        assert!(open(PASS, b"not json").is_err());
    }

    #[test]
    fn short_passphrase_refused() {
        assert!(seal("short", b"x").is_err());
    }

    #[test]
    fn default_parameters_work() {
        let f = seal(PASS, b"x").unwrap();
        assert_eq!(open(PASS, &f).unwrap().as_slice(), b"x");
    }
}
