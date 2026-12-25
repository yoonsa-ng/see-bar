//! Windows Hello key binding: a TPM-backed RSA key in the
//! Microsoft Passport key storage provider ("NGC"). Encrypting to it needs no
//! gesture; decrypting needs a fresh Windows Hello gesture every time
//! (cache type "auth mandatory"). The private key never leaves the TPM.
//!
//! The vault's master key is encrypted to this key; see `vault::bound`.

use crate::error::{AppError, AppResult};
use zeroize::Zeroizing;

/// RSA ciphertext and maximum PKCS#1 v1.5 payload for a 2048-bit key.
#[cfg(windows)]
const KEY_BITS: u32 = 2048;

/// Mac and Linux have no such key for an app like this one: there, unlocking
/// is a check only, and no key can be bound to it.
pub const SUPPORTED: bool = cfg!(windows);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Missing {
    /// No Hello key yet (first use) — create one.
    NotCreated,
    /// Hello isn't set up, or the TPM key is gone (PIN reset, TPM cleared).
    Unavailable,
}

#[cfg(windows)]
mod imp {
    use super::*;
    use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree, NTE_BAD_KEYSET, NTE_NO_KEY};
    use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows::Win32::Security::Cryptography::*;
    use windows::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows::core::{HSTRING, PWSTR, w};

    const NGC_CACHE_TYPE: windows::core::PCWSTR = w!("NgcCacheType");
    const NGC_CACHE_AUTH_MANDATORY: u32 = 1;
    const CANCELLED: i32 = 0x800704C7u32 as i32; // HRESULT_FROM_WIN32(ERROR_CANCELLED)
    const NTE_USER_CANCELLED: i32 = 0x80090036u32 as i32;

    struct Prov(NCRYPT_PROV_HANDLE);
    impl Drop for Prov {
        fn drop(&mut self) {
            unsafe {
                let _ = NCryptFreeObject(NCRYPT_HANDLE(self.0.0));
            }
        }
    }
    struct Key(NCRYPT_KEY_HANDLE);
    impl Drop for Key {
        fn drop(&mut self) {
            if self.0.0 != 0 {
                unsafe {
                    let _ = NCryptFreeObject(NCRYPT_HANDLE(self.0.0));
                }
            }
        }
    }

    fn err(what: &str, e: windows::core::Error) -> AppError {
        match e.code().0 {
            CANCELLED | NTE_USER_CANCELLED => AppError::Invalid("Verification cancelled.".into()),
            _ => AppError::Vault(format!("Windows Hello {what} failed ({})", e.code())),
        }
    }

    /// The Passport KSP names keys "<user SID>//<domain>/<subdomain>/<name>".
    fn key_name() -> AppResult<HSTRING> {
        unsafe {
            let mut token = HANDLE::default();
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).map_err(|e| err("lookup", e))?;
            let mut len = 0u32;
            let _ = GetTokenInformation(token, TokenUser, None, 0, &mut len);
            let mut buf = vec![0u8; len as usize];
            let got = GetTokenInformation(token, TokenUser, Some(buf.as_mut_ptr().cast()), len, &mut len);
            let _ = CloseHandle(token);
            got.map_err(|e| err("lookup", e))?;
            let user = &*(buf.as_ptr() as *const TOKEN_USER);
            let mut s = PWSTR::null();
            ConvertSidToStringSidW(user.User.Sid, &mut s).map_err(|e| err("lookup", e))?;
            let sid = s.to_string().unwrap_or_default();
            let _ = LocalFree(Some(HLOCAL(s.0.cast())));
            // Never change this name: keys already bound to it would be lost.
            Ok(HSTRING::from(format!("{sid}//AI Tracker/vault/master-key-wrap")))
        }
    }

    fn provider() -> AppResult<Prov> {
        let mut h = NCRYPT_PROV_HANDLE::default();
        unsafe { NCryptOpenStorageProvider(&mut h, MS_NGC_KEY_STORAGE_PROVIDER, 0) }
            .map_err(|_| AppError::Invalid("Windows Hello isn't available on this PC.".into()))?;
        Ok(Prov(h))
    }

    fn open(prov: &Prov) -> Result<Key, Missing> {
        let mut k = NCRYPT_KEY_HANDLE::default();
        let name = key_name().map_err(|_| Missing::Unavailable)?;
        match unsafe { NCryptOpenKey(prov.0, &mut k, &name, CERT_KEY_SPEC(0), NCRYPT_SILENT_FLAG) } {
            Ok(()) => Ok(Key(k)),
            Err(e) if e.code() == NTE_BAD_KEYSET || e.code() == NTE_NO_KEY => Err(Missing::NotCreated),
            Err(_) => Err(Missing::Unavailable),
        }
    }

    fn set_u32(h: NCRYPT_HANDLE, prop: windows::core::PCWSTR, v: u32) -> windows::core::Result<()> {
        unsafe { NCryptSetProperty(h, prop, &v.to_le_bytes(), NCRYPT_FLAGS(0)) }
    }

    /// Parents the Hello prompt to the panel and sets the line it shows.
    fn set_prompt(h: NCRYPT_HANDLE, hwnd: isize, message: &str) {
        unsafe {
            let _ = NCryptSetProperty(h, NCRYPT_WINDOW_HANDLE_PROPERTY, &hwnd.to_le_bytes(), NCRYPT_FLAGS(0));
            let wide: Vec<u8> = message.encode_utf16().chain(Some(0)).flat_map(u16::to_le_bytes).collect();
            let _ = NCryptSetProperty(h, NCRYPT_USE_CONTEXT_PROPERTY, &wide, NCRYPT_FLAGS(0));
        }
    }

    pub fn state() -> Result<(), Missing> {
        let prov = provider().map_err(|_| Missing::Unavailable)?;
        open(&prov).map(|_| ())
    }

    pub fn create(hwnd: isize, message: &str) -> AppResult<()> {
        let prov = provider()?;
        let name = key_name()?;
        let mut k = NCRYPT_KEY_HANDLE::default();
        unsafe {
            NCryptCreatePersistedKey(prov.0, &mut k, BCRYPT_RSA_ALGORITHM, &name, CERT_KEY_SPEC(0), NCRYPT_OVERWRITE_KEY_FLAG)
                .map_err(|e| err("key creation", e))?;
        }
        let key = Key(k);
        let h = NCRYPT_HANDLE(key.0.0);
        set_u32(h, NCRYPT_LENGTH_PROPERTY, KEY_BITS).map_err(|e| err("key setup", e))?;
        set_u32(h, NCRYPT_KEY_USAGE_PROPERTY, NCRYPT_ALLOW_DECRYPT_FLAG | NCRYPT_ALLOW_SIGNING_FLAG)
            .map_err(|e| err("key setup", e))?;
        set_u32(h, NGC_CACHE_TYPE, NGC_CACHE_AUTH_MANDATORY).map_err(|e| err("key setup", e))?;
        set_prompt(h, hwnd, message);
        unsafe { NCryptFinalizeKey(key.0, NCRYPT_FLAGS(0)) }.map_err(|e| err("key creation", e))?;
        Ok(())
    }

    pub fn encrypt(data: &[u8]) -> AppResult<Vec<u8>> {
        let prov = provider()?;
        let key = open(&prov).map_err(|_| AppError::Vault("the Windows Hello key is missing".into()))?;
        let mut out = vec![0u8; (KEY_BITS / 8) as usize];
        let mut n = 0u32;
        unsafe { NCryptEncrypt(key.0, Some(data), None, Some(&mut out), &mut n, NCRYPT_PAD_PKCS1_FLAG) }
            .map_err(|e| err("encryption", e))?;
        out.truncate(n as usize);
        Ok(out)
    }

    pub fn decrypt(hwnd: isize, message: &str, data: &[u8]) -> AppResult<Zeroizing<Vec<u8>>> {
        let prov = provider()?;
        let key = open(&prov).map_err(|m| match m {
            Missing::NotCreated | Missing::Unavailable => AppError::Vault(
                "The Windows Hello key for See Bar is gone (Hello was reset or the TPM cleared). Hello-protected keys can't be opened; restore them from an export file.".into(),
            ),
        })?;
        set_prompt(NCRYPT_HANDLE(key.0.0), hwnd, message);
        let mut out = Zeroizing::new(vec![0u8; (KEY_BITS / 8) as usize]);
        let mut n = 0u32;
        unsafe { NCryptDecrypt(key.0, Some(data), None, Some(&mut out), &mut n, NCRYPT_PAD_PKCS1_FLAG) }
            .map_err(|e| err("verification", e))?;
        out.truncate(n as usize);
        Ok(out)
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    pub fn state() -> Result<(), Missing> {
        Err(Missing::Unavailable)
    }
    pub fn create(_: isize, _: &str) -> AppResult<()> {
        Err(AppError::Invalid("Windows Hello is only available on Windows.".into()))
    }
    pub fn encrypt(_: &[u8]) -> AppResult<Vec<u8>> {
        Err(AppError::Invalid("Windows Hello is only available on Windows.".into()))
    }
    pub fn decrypt(_: isize, _: &str, _: &[u8]) -> AppResult<Zeroizing<Vec<u8>>> {
        Err(AppError::Invalid("Windows Hello is only available on Windows.".into()))
    }
}

/// Whether the Hello key exists (no prompt).
pub fn state() -> Result<(), Missing> {
    imp::state()
}

/// Creates (or replaces) the Hello key. Windows asks for a gesture.
pub fn create(hwnd: isize, message: &str) -> AppResult<()> {
    imp::create(hwnd, message)
}

/// Encrypts up to 245 bytes to the Hello key. No prompt.
pub fn encrypt(data: &[u8]) -> AppResult<Vec<u8>> {
    imp::encrypt(data)
}

/// Decrypts with the Hello key. Always prompts for a gesture.
pub fn decrypt(hwnd: isize, message: &str, data: &[u8]) -> AppResult<Zeroizing<Vec<u8>>> {
    imp::decrypt(hwnd, message, data)
}
