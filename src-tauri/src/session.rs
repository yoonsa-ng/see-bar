//! Unlock sessions and auto-lock.
//!
//! One Hello verification opens a session (1–15 min, default 5). It ends on
//! expiry, Windows lock, sleep, Lock Now, or (optionally) panel collapse.
//! Background refresh does not need a session except for
//! Hello-bound keys; reveal, copy and export do. Once Hello binding is
//! set up, the unlock gesture decrypts the vault master key, which is held
//! here for the session and wiped on lock. No API key is cached; the webview
//! drops any revealed key on `lock-changed`.

use crate::error::{AppError, AppResult};
use crate::vault::bound::{self, Master};
use crate::vault::ngc;
use serde::Serialize;
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

#[derive(Debug, Default)]
struct Session {
    until: Option<Instant>,
    master: Option<Master>,
}

impl Session {
    fn remaining(&self, now: Instant) -> Option<Duration> {
        self.until.and_then(|u| u.checked_duration_since(now)).filter(|d| !d.is_zero())
    }
    fn unlock(&mut self, now: Instant, minutes: u32) {
        self.until = Some(now + Duration::from_secs(u64::from(minutes.clamp(1, 15)) * 60));
    }
    /// Returns whether it was unlocked. Wipes the master key.
    fn lock(&mut self) -> bool {
        self.master = None; // Zeroizing wipes it on drop
        self.until.take().is_some()
    }
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LockStatus {
    pub unlocked: bool,
    pub remaining_secs: u64,
}

static SESSION: Mutex<Session> = Mutex::new(Session { until: None, master: None });
static APP: OnceLock<AppHandle> = OnceLock::new();
/// One Hello prompt at a time; concurrent requests wait for its outcome.
static PROMPT: LazyLock<tauri::async_runtime::Mutex<()>> = LazyLock::new(|| tauri::async_runtime::Mutex::new(()));

fn session() -> std::sync::MutexGuard<'static, Session> {
    SESSION.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn status() -> LockStatus {
    let rem = session().remaining(Instant::now());
    LockStatus { unlocked: rem.is_some(), remaining_secs: rem.map_or(0, |d| d.as_secs().max(1)) }
}

pub fn is_unlocked() -> bool {
    status().unlocked
}

fn notify() {
    if let Some(app) = APP.get() {
        let st = status();
        let _ = app.emit("lock-changed", st);
        crate::shell::tray::set_locked(app, !st.unlocked);
    }
}

pub fn lock(_reason: &str) {
    let was = session().lock();
    if was {
        notify();
    }
}

fn unlock(minutes: u32, master: Option<Master>) {
    {
        let mut s = session();
        s.unlock(Instant::now(), minutes);
        if master.is_some() {
            s.master = master;
        }
    }
    notify();
}

/// The vault master key, while unlocked with a Hello-key gesture.
pub fn master() -> Option<Master> {
    let s = session();
    s.remaining(Instant::now()).and(s.master.clone())
}

/// Opens a session holding a just-created master key (first-time binding,
/// whose creation gesture stands in for the unlock).
pub fn unlock_with_master(minutes: u32, master: Master) {
    unlock(minutes, Some(master));
}

const PROMPT_TEXT: &str = "See Bar: verify it's you to use your API keys";

/// Starts the expiry ticker. Call once at startup.
pub fn start(app: AppHandle) {
    let _ = APP.set(app);
    std::thread::spawn(|| loop {
        std::thread::sleep(Duration::from_millis(500));
        let expired = {
            let mut s = session();
            s.until.is_some() && s.remaining(Instant::now()).is_none() && s.lock()
        };
        if expired {
            notify();
        }
    });
}

/// Prompts for Windows Hello unless a session is already open. `wrapped` is
/// the master key encrypted to the Hello key (`None` before binding is set
/// up): then the gesture decrypts it. Returns true when this call unlocked.
pub async fn ensure_unlocked(hwnd: isize, minutes: u32, wrapped: Option<Vec<u8>>) -> AppResult<bool> {
    // A lost Hello key (PIN reset, TPM cleared) falls back to the consent gate,
    // so unbound keys stay usable; bound ones then report why they can't open.
    let wrapped = wrapped.filter(|_| ngc::state().is_ok());
    let satisfied = || is_unlocked() && (wrapped.is_none() || master().is_some());
    if satisfied() {
        return Ok(false);
    }
    let _guard = PROMPT.lock().await;
    if satisfied() {
        return Ok(false); // someone else's prompt just succeeded
    }
    let joined = |e: tauri::Error| AppError::Invalid(format!("Hello prompt failed: {e}"));
    match wrapped {
        Some(w) => {
            let bytes = tauri::async_runtime::spawn_blocking(move || ngc::decrypt(hwnd, PROMPT_TEXT, &w))
                .await
                .map_err(joined)??;
            unlock(minutes, Some(bound::master_from(&bytes)?));
        }
        None => {
            tauri::async_runtime::spawn_blocking(move || crate::hello::verify(hwnd, PROMPT_TEXT))
                .await
                .map_err(joined)??;
            unlock(minutes, None);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_lifecycle() {
        let t0 = Instant::now();
        let mut s = Session::default();
        assert!(s.remaining(t0).is_none());
        s.master = Some(crate::vault::bound::new_master());
        s.unlock(t0, 5);
        assert_eq!(s.remaining(t0), Some(Duration::from_secs(300)));
        assert!(s.remaining(t0 + Duration::from_secs(299)).is_some());
        assert!(s.remaining(t0 + Duration::from_secs(300)).is_none(), "expires exactly at the limit");
        assert!(s.lock());
        assert!(s.master.is_none(), "lock wipes the master key");
        assert!(!s.lock(), "second lock is a no-op");
    }

    #[test]
    fn minutes_are_clamped() {
        let t0 = Instant::now();
        let mut s = Session::default();
        s.unlock(t0, 60);
        assert_eq!(s.remaining(t0), Some(Duration::from_secs(15 * 60)));
        s.unlock(t0, 0);
        assert_eq!(s.remaining(t0), Some(Duration::from_secs(60)));
    }
}
