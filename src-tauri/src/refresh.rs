//! The refresh engine: on start, on a settings interval, on panel
//! expand when data is >15 min old, and on demand. Runs whether or not the
//! vault is unlocked: each key is decrypted just for its call
//! and wiped right after. The plan rows keep the same times. Nothing polls while
//! the app is closed.

use crate::commands::AppState;
use crate::db::{keys, snapshots};
use crate::error::{AppError, AppResult};
use crate::providers;
use crate::settings;
use serde::Serialize;
use std::sync::LazyLock;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};

/// One refresh pass at a time; a second request waits, then finds little due.
static RUN: LazyLock<tauri::async_runtime::Mutex<()>> = LazyLock::new(|| tauri::async_runtime::Mutex::new(()));

/// On expand, refresh rows older than this.
pub const STALE_ON_EXPAND_SECS: i64 = 15 * 60;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshState {
    pub running: bool,
}

/// Refreshes tracked keys whose last attempt is older than `max_age_secs`
/// (None = all), optionally only `only`. Returns how many were attempted.
pub async fn run(app: &AppHandle, max_age_secs: Option<i64>, only: Option<Vec<i64>>) -> AppResult<usize> {
    let _guard = RUN.lock().await;
    let state = app.state::<AppState>();
    let mut due = keys::due(&state.conn(), max_age_secs, only.as_deref())?;
    // Hello-bound keys wait for the next unlock.
    let unlocked = crate::session::is_unlocked();
    due.retain(|t| unlocked || !t.bound);
    if due.is_empty() {
        return Ok(0);
    }
    let _ = app.emit("refresh-state", RefreshState { running: true });
    for t in &due {
        let id = &t.row_id;
        let _ = app.emit("refresh-key", *id);
        let secret = match keys::decrypt(&state.conn(), t.secret_id) {
            Ok(s) => s,
            // Locked or removed meanwhile: leave the row alone.
            Err(AppError::Locked | AppError::NotFound) => continue,
            // A key that can't be opened says so, instead of looking fresh.
            Err(e) => {
                let _ = keys::mark_checked(&state.conn(), *id, &providers::iso(chrono::Utc::now()), Some(&e.to_string()));
                let _ = app.emit("usage-updated", *id);
                continue;
            }
        };
        let result = providers::fetch(&t.provider_id, &secret).await;
        drop(secret);
        let now = chrono::Utc::now();
        let at = providers::iso(now);
        // A failed write affects this row only; the pass carries on.
        let _ = (|| -> AppResult<()> {
            let conn = state.conn();
            match &result {
                Ok(reading) => {
                    snapshots::insert(&conn, *id, reading, now)?;
                    keys::mark_checked(&conn, *id, &at, None)
                }
                Err(e) => keys::mark_checked(&conn, *id, &at, Some(&e.to_string())),
            }?;
            let toast = crate::alerts::evaluate(&conn, *id)?;
            crate::alerts::publish(app, toast);
            Ok(())
        })();
        let _ = app.emit("usage-updated", *id);
    }
    let _ = app.emit("refresh-state", RefreshState { running: false });
    Ok(due.len())
}

pub fn is_running() -> bool {
    RUN.try_lock().is_err()
}

/// Refresh everything shortly after start, then check once a minute for keys
/// older than the configured interval (0 = interval refresh off).
pub fn start(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        tokio::join!(async { drop(run(&app, None, None).await) }, crate::plans::check_all(&app, None));
        for minute in 0u64.. {
            if minute % (24 * 60) == 0 {
                let _ = snapshots::thin(&app.state::<AppState>().conn(), chrono::Utc::now());
            }
            tokio::time::sleep(Duration::from_secs(60)).await;
            let minutes = settings::load(&app.state::<AppState>().conn()).refresh_minutes;
            if minutes > 0 {
                let age = Some(i64::from(minutes) * 60);
                tokio::join!(async { drop(run(&app, age, None).await) }, crate::plans::check_all(&app, age));
            }
        }
    });
}
