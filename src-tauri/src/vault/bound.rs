//! Hello-bound keys. A random 32-byte vault master key is encrypted to
//! the TPM-backed Windows Hello key (`ngc`) and stored in `vault_meta`. Only an
//! unlock gesture recovers it; it lives in memory for the unlock session and
//! is wiped on lock.
//!
//! A bound key (`keys.wrap_version = 2`) is AES-256-GCM sealed under the
//! master key, and the result is DPAPI-wrapped as before: the database alone is
//! useless off this account, and on it, still useless without a gesture.

use super::{SecretKey, dpapi};
use crate::error::{AppError, AppResult};
use aes_gcm::aead::{Aead, KeyInit, OsRng, Payload, rand_core::RngCore};
use aes_gcm::{Aes256Gcm, Nonce};
use rusqlite::{Connection, OptionalExtension, params};
use zeroize::Zeroizing;

pub const WRAP_BOUND: i64 = 2;
pub type Master = Zeroizing<[u8; 32]>;

const META_MASTER: &str = "hello_master";
/// Part of the vault format: never change it.
const AAD: &[u8] = b"AI Tracker / bound key / v2";
const NONCE: usize = 12;

pub fn new_master() -> Master {
    let mut k = Zeroizing::new([0u8; 32]);
    OsRng.fill_bytes(k.as_mut());
    k
}

pub fn master_from(bytes: &[u8]) -> AppResult<Master> {
    let arr: [u8; 32] = bytes.try_into().map_err(|_| AppError::Vault("the vault master key is damaged".into()))?;
    Ok(Zeroizing::new(arr))
}

/// The master key as encrypted to the Hello key, if binding was ever set up.
pub fn wrapped_master(conn: &Connection) -> AppResult<Option<Vec<u8>>> {
    Ok(conn
        .query_row("SELECT value FROM vault_meta WHERE name = ?1", [META_MASTER], |r| r.get(0))
        .optional()?)
}

pub fn store_wrapped_master(conn: &Connection, wrapped: &[u8]) -> AppResult<()> {
    conn.execute(
        "INSERT INTO vault_meta (name, value) VALUES (?1, ?2)
         ON CONFLICT(name) DO UPDATE SET value = excluded.value",
        params![META_MASTER, wrapped],
    )?;
    Ok(())
}

/// Forgets a master key nothing can open any more, so unlocking goes back to
/// the plain Windows Hello check.
pub fn clear_wrapped_master(conn: &Connection) -> AppResult<()> {
    conn.execute("DELETE FROM vault_meta WHERE name = ?1", [META_MASTER])?;
    Ok(())
}

/// AES-256-GCM: a fresh nonce, then the ciphertext.
pub(super) fn sealed(master: &Master, plain: &[u8], aad: &[u8]) -> AppResult<Vec<u8>> {
    let cipher = Aes256Gcm::new_from_slice(master.as_ref()).expect("32-byte key");
    let mut nonce = [0u8; NONCE];
    OsRng.fill_bytes(&mut nonce);
    let ct = cipher
        .encrypt(Nonce::from_slice(&nonce), Payload { msg: plain, aad })
        .map_err(|_| AppError::Vault("encrypt failed".into()))?;
    let mut out = nonce.to_vec();
    out.extend_from_slice(&ct);
    Ok(out)
}

/// None when it was changed, cut short, or sealed under another key.
pub(super) fn opened(master: &Master, blob: &[u8], aad: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    let (nonce, ct) = blob.split_at_checked(NONCE)?;
    let cipher = Aes256Gcm::new_from_slice(master.as_ref()).expect("32-byte key");
    cipher.decrypt(Nonce::from_slice(nonce), Payload { msg: ct, aad }).ok().map(Zeroizing::new)
}

/// Seals a key under the master key, then DPAPI-wraps it.
pub fn encrypt(master: &Master, key: &SecretKey) -> AppResult<Vec<u8>> {
    dpapi::protect(&sealed(master, key.expose().as_bytes(), AAD)?)
}

pub fn decrypt(master: &Master, cipher: &[u8]) -> AppResult<SecretKey> {
    let inner = dpapi::unprotect(cipher)?;
    let plain = opened(master, &inner, AAD)
        .ok_or_else(|| AppError::Vault("decrypt failed: this key was sealed under a different Windows Hello key".into()))?;
    SecretKey::from_bytes(plain).map_err(|_| AppError::Vault("decrypted key is not valid UTF-8".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_wrong_master() {
        let m = new_master();
        let k = SecretKey::new("sk-ant-admin01-FAKEFAKE-bound-0001".into());
        let c = encrypt(&m, &k).unwrap();
        assert!(!c.windows(k.expose().len()).any(|w| w == k.expose().as_bytes()));
        assert_eq!(decrypt(&m, &c).unwrap().expose(), k.expose());
        let other = new_master();
        assert!(decrypt(&other, &c).is_err(), "another master key must not open it");
        // DPAPI alone yields only AES-GCM ciphertext, never the key.
        let inner = dpapi::unprotect(&c).unwrap();
        assert!(!inner.windows(k.expose().len()).any(|w| w == k.expose().as_bytes()));
    }

    #[test]
    fn tamper_is_detected() {
        let m = new_master();
        let mut inner = sealed(&m, b"sk-FAKEFAKE-tamper", AAD).unwrap();
        let n = inner.len();
        inner[n - 1] ^= 1;
        assert!(opened(&m, &inner, AAD).is_none());
        assert!(opened(&m, &inner[..5], AAD).is_none());
    }

    #[test]
    fn master_meta_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let conn = crate::db::open(&dir.path().join("v.db")).unwrap();
        assert_eq!(wrapped_master(&conn).unwrap(), None);
        store_wrapped_master(&conn, b"one").unwrap();
        store_wrapped_master(&conn, b"two").unwrap();
        assert_eq!(wrapped_master(&conn).unwrap().as_deref(), Some(&b"two"[..]));
    }
}
