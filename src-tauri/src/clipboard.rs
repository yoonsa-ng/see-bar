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

/// Sequence number right after our last copy, until it is off the clipboard.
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

    fn open(hwnd: isize, tries: u32) -> AppResult<()> {
        // Another app may hold the clipboard for a moment.
        for _ in 0..tries {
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

        open(hwnd, 10)?;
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

    /// Whether the key is off the clipboard: cleared now, or replaced by
    /// something else. False when another app wouldn't let go of it.
    pub fn clear_if_unchanged(hwnd: isize, seq: u32, tries: u32) -> bool {
        unsafe {
            if GetClipboardSequenceNumber() != seq {
                return true;
            }
            if open(hwnd, tries).is_err() {
                return false;
            }
            // It may have changed while we waited.
            let gone = GetClipboardSequenceNumber() != seq || EmptyClipboard().is_ok();
            let _ = CloseClipboard();
            gone
        }
    }
}

#[cfg(not(windows))]
mod win {
    use super::*;
    use arboard::Clipboard;
    use std::hash::{BuildHasher, RandomState};
    use std::sync::LazyLock;
    use std::sync::atomic::{AtomicU32, Ordering};

    static COPIES: AtomicU32 = AtomicU32::new(0);
    /// Which copy is ours, and a hash of it: the key itself isn't kept.
    static OURS: Mutex<Option<(u32, u64)>> = Mutex::new(None);
    static HASH: LazyLock<RandomState> = LazyLock::new(RandomState::new);
    /// Stays open: on Linux a copied text goes when its owner does.
    static BOARD: Mutex<Option<Clipboard>> = Mutex::new(None);

    fn with<T>(f: impl FnOnce(&mut Clipboard) -> Result<T, arboard::Error>) -> Result<T, arboard::Error> {
        let mut board = BOARD.lock().unwrap_or_else(|e| e.into_inner());
        if board.is_none() {
            *board = Some(Clipboard::new()?);
        }
        f(board.as_mut().expect("just opened"))
    }

    fn ours() -> std::sync::MutexGuard<'static, Option<(u32, u64)>> {
        OURS.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_secret(_: isize, secret: &SecretKey) -> AppResult<u32> {
        #[cfg(target_os = "macos")]
        use arboard::SetExtApple as _;
        #[cfg(target_os = "linux")]
        use arboard::SetExtLinux as _;
        // Marked as a password, which clipboard managers skip.
        with(|b| b.set().exclude_from_history().text(secret.expose()))
            .map_err(|_| AppError::Invalid("Couldn't write to the clipboard.".into()))?;
        let copy = COPIES.fetch_add(1, Ordering::SeqCst) + 1;
        *ours() = Some((copy, HASH.hash_one(secret.expose())));
        Ok(copy)
    }

    /// Whether the key is off the clipboard: cleared now, or replaced by
    /// something else. False when it couldn't be cleared.
    pub fn clear_if_unchanged(_: isize, copy: u32, _: u32) -> bool {
        let Some((_, hash)) = ours().filter(|(c, _)| *c == copy) else { return true };
        let gone = match with(|b| b.get_text()).map(zeroize::Zeroizing::new) {
            Ok(text) if HASH.hash_one(text.as_str()) == hash => with(|b| b.clear()).is_ok(),
            Ok(_) | Err(arboard::Error::ContentNotAvailable) => true,
            Err(_) => false,
        };
        if gone {
            *ours() = None;
        }
        gone
    }
}

/// Main thread only (the clipboard owner is the panel window).
pub fn set_secret(hwnd: isize, secret: &SecretKey) -> AppResult<u32> {
    let seq = win::set_secret(hwnd, secret)?;
    *PENDING.lock().unwrap_or_else(|e| e.into_inner()) = Some(seq);
    Ok(seq)
}

/// Main thread only. False means: still there, try again.
fn clear_if_unchanged(hwnd: isize, seq: u32) -> bool {
    let gone = win::clear_if_unchanged(hwnd, seq, 2);
    if gone {
        let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
        if *pending == Some(seq) {
            *pending = None;
        }
    }
    gone
}

/// On quit: don't leave a key behind if it's still on the clipboard.
pub fn clear_pending(hwnd: isize) {
    let seq = PENDING.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(seq) = seq {
        win::clear_if_unchanged(hwnd, seq, 40);
    }
}

pub fn schedule_clear(app: tauri::AppHandle, hwnd: isize, seq: u32, secs: u32) {
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(u64::from(secs)));
        // Keeps at it while another app holds the clipboard.
        loop {
            let (tx, rx) = std::sync::mpsc::channel();
            let sent = app.run_on_main_thread(move || {
                let _ = tx.send(clear_if_unchanged(hwnd, seq));
            });
            if sent.is_err() || rx.recv().unwrap_or(true) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    });
}
