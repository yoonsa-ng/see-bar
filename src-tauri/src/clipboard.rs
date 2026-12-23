//! Clipboard discipline.
//!
//! Keys are written from Rust, never from the webview, with the formats that
//! keep them out of Win+V history and cloud clipboard. After the configured
//! delay the clipboard is emptied, but only if it still holds what we put
//! there (tracked by the clipboard sequence number, so the key itself is
//! never read back).

use crate::error::{AppError, AppResult};
use crate::vault::SecretKey;
use std::sync::Mutex;

/// Sequence number right after our last copy, for clearing on quit.
static PENDING: Mutex<Option<u32>> = Mutex::new(None);

#[cfg(windows)]
mod win {
    use super::*;
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardSequenceNumber, OpenClipboard,
        RegisterClipboardFormatW, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
    use windows::Win32::System::Ole::CF_UNICODETEXT;
    use windows::core::w;
    use zeroize::Zeroizing;

    fn open(hwnd: isize) -> AppResult<()> {
        // Another app may hold the clipboard for a moment.
        for _ in 0..10 {
            if unsafe { OpenClipboard(Some(HWND(hwnd as *mut _))) }.is_ok() {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        Err(AppError::Invalid("The clipboard is busy. Try again.".into()))
    }

    /// Copies `bytes` into a movable global block and hands it to the clipboard.
    unsafe fn put(format: u32, bytes: &[u8]) -> AppResult<()> {
        let fail = |_| AppError::Invalid("Couldn't write to the clipboard.".into());
        unsafe {
            let h: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)).map_err(fail)?;
            let p = GlobalLock(h) as *mut u8;
            if p.is_null() {
                let _ = GlobalFree(Some(h));
                return Err(AppError::Invalid("Couldn't write to the clipboard.".into()));
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
            let _ = GlobalUnlock(h);
            if let Err(e) = SetClipboardData(format, Some(HANDLE(h.0))) {
                let _ = GlobalFree(Some(h));
                return Err(fail(e));
            }
            Ok(())
        }
    }

    pub fn set_secret(hwnd: isize, secret: &SecretKey) -> AppResult<u32> {
        let mut text: Zeroizing<Vec<u16>> = Zeroizing::new(secret.expose().encode_utf16().collect());
        text.push(0);
        // SAFETY: plain byte view of the UTF-16 buffer for the copy into global memory.
        let text_bytes = unsafe { std::slice::from_raw_parts(text.as_ptr() as *const u8, text.len() * 2) };
        let zero = 0u32.to_le_bytes();

        open(hwnd)?;
        let result = unsafe {
            (|| -> AppResult<()> {
                EmptyClipboard().map_err(|_| AppError::Invalid("Couldn't clear the clipboard.".into()))?;
                // Keep the key out of clipboard history, cloud clipboard and
                // clipboard monitors (Win+V). Written before the text, so the
                // text is never present without them.
                put(RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing")), &zero)?;
                put(RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory")), &zero)?;
                put(RegisterClipboardFormatW(w!("CanUploadToCloudClipboard")), &zero)?;
                put(u32::from(CF_UNICODETEXT.0), text_bytes)?;
                Ok(())
            })()
        };
        unsafe {
            if result.is_err() {
                let _ = EmptyClipboard();
            }
            let _ = CloseClipboard();
        }
        result?;
        Ok(unsafe { GetClipboardSequenceNumber() })
    }

    pub fn clear_if_unchanged(hwnd: isize, seq: u32) -> bool {
        unsafe {
            if GetClipboardSequenceNumber() != seq || open(hwnd).is_err() {
                return false;
            }
            let _ = EmptyClipboard();
            let _ = CloseClipboard();
        }
        true
    }
}

#[cfg(not(windows))]
mod win {
    use super::*;
    pub fn set_secret(_: isize, _: &SecretKey) -> AppResult<u32> {
        Err(AppError::Invalid("Clipboard is only implemented on Windows.".into()))
    }
    pub fn clear_if_unchanged(_: isize, _: u32) -> bool {
        false
    }
}

/// Main thread only (the clipboard owner is the panel window).
pub fn set_secret(hwnd: isize, secret: &SecretKey) -> AppResult<u32> {
    let seq = win::set_secret(hwnd, secret)?;
    *PENDING.lock().unwrap_or_else(|e| e.into_inner()) = Some(seq);
    Ok(seq)
}

/// Main thread only.
pub fn clear_if_unchanged(hwnd: isize, seq: u32) -> bool {
    let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    if *pending == Some(seq) {
        *pending = None;
    }
    drop(pending);
    win::clear_if_unchanged(hwnd, seq)
}

/// On quit: don't leave a key behind if it's still on the clipboard.
pub fn clear_pending(hwnd: isize) {
    let seq = PENDING.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(seq) = seq {
        win::clear_if_unchanged(hwnd, seq);
    }
}

pub fn schedule_clear(app: tauri::AppHandle, hwnd: isize, seq: u32, secs: u32) {
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(u64::from(secs)));
        let _ = app.run_on_main_thread(move || {
            clear_if_unchanged(hwnd, seq);
        });
    });
}
