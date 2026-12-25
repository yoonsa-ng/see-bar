//! What DPAPI does on Windows, for Mac and Linux: a random key made on this
//! PC and kept in the Mac's Keychain or the desktop's keyring (GNOME Keyring,
//! KWallet) seals everything with AES-256-GCM. The database alone is useless.
//!
//! The key is read once per run and stays in memory: refreshing works while
//! the vault is locked, as on Windows.

#[cfg(not(test))]
use super::super::bound::master_from;
use super::super::bound::{Master, new_master, opened, sealed};
use crate::error::{AppError, AppResult};
use std::sync::Mutex;
use zeroize::Zeroizing;

/// Part of the vault format: never change it.
const AAD: &[u8] = b"See Bar / device key / v1";

static KEY: Mutex<Option<Master>> = Mutex::new(None);

/// This PC's key. Only something being saved makes a new one: when an old
/// vault's key is missing, that has to be said, not papered over.
fn key(may_create: bool) -> AppResult<Master> {
    let mut held = KEY.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(k) = held.as_ref() {
        return Ok(k.clone());
    }
    let k = stored(may_create)?;
    *held = Some(k.clone());
    Ok(k)
}

#[cfg(test)]
fn stored(_: bool) -> AppResult<Master> {
    Ok(new_master())
}

#[cfg(not(test))]
fn stored(may_create: bool) -> AppResult<Master> {
    use keyring::Error::NoEntry;
    let place = if cfg!(target_os = "macos") { "your Mac's Keychain" } else { "your desktop's keyring" };
    let fail = |e: keyring::Error| AppError::Vault(format!("See Bar couldn't use {place}: {e}"));
    let name = if crate::db::dev_data_dir().is_some() { "vault key (dev)" } else { "vault key" };
    let entry = keyring::Entry::new("ng.yoonsa.seebar", name).map_err(fail)?;
    match entry.get_secret().map(Zeroizing::new) {
        Ok(k) => master_from(&k),
        Err(NoEntry) if may_create => {
            let k = new_master();
            entry.set_secret(k.as_ref()).map_err(fail)?;
            // Nothing may be sealed under a key that didn't really get stored.
            let back = Zeroizing::new(entry.get_secret().map_err(fail)?);
            if back.as_slice() != k.as_ref() {
                return Err(AppError::Vault(format!("{place} didn't keep See Bar's key, so nothing was saved")));
            }
            Ok(k)
        }
        Err(NoEntry) => Err(AppError::Vault(format!(
            "the key that opens this vault is no longer in {place}. Bring your keys back from an export file"
        ))),
        Err(e) => Err(fail(e)),
    }
}

pub fn protect(plain: &[u8]) -> AppResult<Vec<u8>> {
    sealed(&key(true)?, plain, AAD)
}

pub fn unprotect(cipher: &[u8]) -> AppResult<Zeroizing<Vec<u8>>> {
    opened(&key(false)?, cipher, AAD).ok_or_else(|| AppError::Vault("this was saved on another PC or account, so it can't be opened here".into()))
}
