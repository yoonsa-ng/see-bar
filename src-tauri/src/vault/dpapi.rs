//! DPAPI wrap/unwrap (current-user scope).
//!
//! Ciphertext produced here only decrypts for the same Windows account on the
//! same machine. `wrap_version = 1` in the `keys` table marks this format.

use super::secret::SecretKey;
use crate::error::{AppError, AppResult};
use zeroize::Zeroizing;

/// Mixed into every DPAPI call so other DPAPI users on this account cannot
/// casually decrypt our blobs without also knowing this constant.
/// Part of the vault format (from the app's first name): never change it.
const ENTROPY: &[u8] = b"AI Tracker / keyledger / wrap v1";

pub const WRAP_VERSION: i64 = 1;

#[cfg(windows)]
mod imp {
    use super::*;
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };

    fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB {
            cbData: data.len() as u32,
            pbData: data.as_ptr() as *mut u8,
        }
    }

    /// Copies DPAPI's output into a Rust-owned Vec, wipes the system buffer, frees it.
    unsafe fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
        unsafe {
            let slice = std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
            let v = slice.to_vec();
            slice.fill(0);
            let _ = LocalFree(Some(HLOCAL(out.pbData as *mut _)));
            v
        }
    }

    pub fn protect(plain: &[u8]) -> AppResult<Vec<u8>> {
        let input = blob(plain);
        let entropy = blob(ENTROPY);
        let mut out = CRYPT_INTEGER_BLOB::default();
        unsafe {
            CryptProtectData(
                &input,
                None,
                Some(&entropy),
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
            .map_err(|e| AppError::Vault(format!("encrypt failed ({})", e.code())))?;
            Ok(take(out))
        }
    }

    pub fn unprotect(cipher: &[u8]) -> AppResult<Zeroizing<Vec<u8>>> {
        let input = blob(cipher);
        let entropy = blob(ENTROPY);
        let mut out = CRYPT_INTEGER_BLOB::default();
        unsafe {
            CryptUnprotectData(
                &input,
                None,
                Some(&entropy),
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
            .map_err(|e| AppError::Vault(format!("decrypt failed ({})", e.code())))?;
            Ok(Zeroizing::new(take(out)))
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    pub fn protect(_: &[u8]) -> AppResult<Vec<u8>> {
        Err(AppError::Vault("DPAPI is only available on Windows".into()))
    }
    pub fn unprotect(_: &[u8]) -> AppResult<Zeroizing<Vec<u8>>> {
        Err(AppError::Vault("DPAPI is only available on Windows".into()))
    }
}

pub fn protect(plain: &[u8]) -> AppResult<Vec<u8>> {
    imp::protect(plain)
}

pub fn unprotect(cipher: &[u8]) -> AppResult<Zeroizing<Vec<u8>>> {
    imp::unprotect(cipher)
}

pub fn encrypt(key: &SecretKey) -> AppResult<Vec<u8>> {
    imp::protect(key.expose().as_bytes())
}

/// Decrypts for in-process use only (copy, reveal, provider calls).
pub fn decrypt(cipher: &[u8]) -> AppResult<SecretKey> {
    let bytes = imp::unprotect(cipher)?;
    SecretKey::from_bytes(bytes).map_err(|_| AppError::Vault("decrypted key is not valid UTF-8".into()))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let k = SecretKey::new("sk-roundtrip-0123456789abcdef".into());
        let c = encrypt(&k).unwrap();
        assert!(!c.windows(k.expose().len()).any(|w| w == k.expose().as_bytes()));
        assert_eq!(decrypt(&c).unwrap().expose(), k.expose());
    }

    #[test]
    fn tampered_ciphertext_fails() {
        let k = SecretKey::new("sk-tamper-0123456789abcdef".into());
        let mut c = encrypt(&k).unwrap();
        let n = c.len();
        c[n - 5] ^= 0xFF;
        assert!(decrypt(&c).is_err());
    }

    #[test]
    fn wrong_entropy_fails() {
        // Blob from a different "application" (no entropy) must not open with ours.
        use windows::Win32::Security::Cryptography::*;
        let plain = b"sk-other-app-0123456789";
        let input = CRYPT_INTEGER_BLOB { cbData: plain.len() as u32, pbData: plain.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB::default();
        let foreign = unsafe {
            CryptProtectData(&input, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out).unwrap();
            imp_take(out)
        };
        assert!(decrypt(&foreign).is_err());
    }

    unsafe fn imp_take(out: windows::Win32::Security::Cryptography::CRYPT_INTEGER_BLOB) -> Vec<u8> {
        unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec() }
    }
}
