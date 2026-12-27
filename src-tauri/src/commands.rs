//! Every command the webview can call. Nothing here returns key material:
//! the panel only ever sees provider, label, last-4 and (later) numbers.

use crate::db::{self, catalog, keys};
use crate::error::{AppError, AppResult};
use crate::gateway;
use crate::plans::{self, Tool};
use crate::settings;
use crate::shell::dock;
use crate::session;
use crate::vault::bound::{self, Master};
use crate::vault::{SecretKey, ngc};
use rusqlite::Connection;
use std::sync::Mutex;
use tauri::{Emitter, Manager, State};

pub struct AppState {
    pub db: Mutex<Connection>,
}

impl AppState {
    pub(crate) fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        // A panic while holding the lock leaves the connection itself usable.
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[tauri::command]
pub fn list_providers() -> Vec<ProviderInfo> {
    catalog::CATALOG
        .iter()
        .map(|p| ProviderInfo {
            provider: p.clone(),
            tracked: crate::providers::supports(p.id),
            chat: p.id == catalog::CUSTOM || catalog::chat_base(p.id).is_some(),
            key_url: catalog::key_url(p.id),
        })
        .collect()
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderInfo {
    #[serde(flatten)]
    provider: catalog::Provider,
    /// Has a live adapter: keys are checked on add and refreshed.
    tracked: bool,
    /// Its keys can answer through API Relay.
    chat: bool,
    key_url: Option<&'static str>,
}

#[tauri::command]
pub async fn list_keys(state: State<'_, AppState>) -> AppResult<Vec<keys::KeyRow>> {
    keys::list(&state.conn())
}

/// The pasted key arrives from the add form once, is encrypted here, and the
/// Rust copy is wiped when it drops. It is never sent back to the webview.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddOutcome {
    /// The saved key, or None when the live check failed and nothing was saved.
    pub row: Option<keys::KeyRow>,
    /// Why the provider refused or couldn't be reached (a failed
    /// validation never saves silently; the user may save it unvalidated).
    pub check_error: Option<String>,
    /// Saved, with something to know (e.g. Hello protection was skipped).
    pub note: Option<String>,
}

/// Adding a key: one live validation call for providers with an
/// adapter; its reading becomes the key's first snapshot (the "proof").
/// OpenAI/Anthropic: the check uses the optional admin key, which is vaulted
/// separately under the inference key; without one the key saves untracked.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn add_key(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    provider_id: String,
    label: String,
    secret: String,
    custom_name: Option<String>,
    custom_base_url: Option<String>,
    skip_check: Option<bool>,
    admin_secret: Option<String>,
    budget: Option<f64>,
) -> AppResult<AddOutcome> {
    let secret = SecretKey::new(secret);
    keys::precheck(&provider_id, &label, &secret)?;
    let budget = keys::check_budget(budget)?;
    let admin = admin_secret.map(SecretKey::new).filter(|a| !a.expose().is_empty());
    if let Some(a) = &admin {
        if !crate::providers::needs_admin(&provider_id) {
            return Err(AppError::Invalid("Only OpenAI, Anthropic and xAI keys take an admin key.".into()));
        }
        a.check_shape().map_err(|m| AppError::Invalid(format!("Admin key: {m}")))?;
    }
    let check_with = if crate::providers::needs_admin(&provider_id) { admin.as_ref() } else { Some(&secret) };
    let reading = match check_with {
        Some(k) if crate::providers::supports(&provider_id) && !skip_check.unwrap_or(false) => {
            match crate::providers::fetch(&provider_id, k).await {
                Ok(r) => Some(r),
                Err(e) => return Ok(AddOutcome { row: None, check_error: Some(e.to_string()), note: None }),
            }
        }
        _ => None,
    };
    let new = keys::NewKey { provider_id, label, secret, custom_name, custom_base_url };
    let has_admin = admin.is_some();
    let id = {
        let conn = state.conn();
        // All or nothing: an error must never leave a half-added key behind.
        let id = db::atomic(&conn, || {
            let id = keys::insert(&conn, new)?.id;
            if let Some(a) = admin {
                keys::set_admin(&conn, id, a)?;
            }
            if budget.is_some() {
                keys::set_budget(&conn, id, budget)?;
            }
            if let Some(r) = reading {
                let now = chrono::Utc::now();
                crate::db::snapshots::insert(&conn, id, &r, now)?;
                keys::mark_checked(&conn, id, &crate::providers::iso(now), None)?;
            }
            Ok(id)
        })?;
        let toast = crate::alerts::evaluate(&conn, id)?;
        crate::alerts::publish(&app, toast);
        id
    };
    let note = if has_admin && ngc::SUPPORTED { bind_admin(&app, &state, id).await } else { None };
    let row = keys::get(&state.conn(), id)?;
    if row.custom_base_url.is_some() {
        // The row shows at once; its logo follows when the site answers.
        let (app, row) = (app.clone(), row.clone());
        tauri::async_runtime::spawn(async move { fetch_logo(&app, &row).await });
    }
    Ok(AddOutcome { row: Some(row), check_error: None, note })
}

/// Looks up the logo of the row's website and saves it. No key is involved.
async fn fetch_logo(app: &tauri::AppHandle, row: &keys::KeyRow) {
    let Some(site) = &row.custom_base_url else { return };
    let Some(url) = crate::logo::website(site) else { return };
    let Some(logo) = crate::logo::find(&url).await else { return };
    let _ = keys::set_logo(&app.state::<AppState>().conn(), row.id, site, &logo);
    let _ = app.emit("usage-updated", row.id);
}

/// Changes another API's website and looks up its logo. The returned row has
/// no logo when none was found.
#[tauri::command]
pub async fn set_website(app: tauri::AppHandle, state: State<'_, AppState>, id: i64, website: Option<String>) -> AppResult<keys::KeyRow> {
    let row = keys::set_website(&state.conn(), id, website)?;
    fetch_logo(&app, &row).await;
    keys::get(&state.conn(), id)
}

/// Admin keys are Hello-bound by default. If the gesture is declined
/// or Hello is unavailable, the key stays DPAPI-only and the user is told.
async fn bind_admin(app: &tauri::AppHandle, state: &State<'_, AppState>, parent: i64) -> Option<String> {
    let result = async {
        let m = ensure_master(app, state).await?;
        let conn = state.conn();
        let admin = keys::admin_child(&conn, parent)?.ok_or(AppError::NotFound)?;
        keys::set_bound(&conn, admin, true, &m)
    }
    .await;
    result.err().map(|e| format!("Saved without Windows Hello protection ({e}). You can turn it on in the key's details."))
}

/// Adds or replaces the admin key behind an OpenAI/Anthropic row, after one
/// live cost call proves it (unless `skip_check`).
#[tauri::command]
pub async fn set_admin_key(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    id: i64,
    secret: String,
    skip_check: Option<bool>,
) -> AppResult<AddOutcome> {
    let secret = SecretKey::new(secret);
    secret.check_shape().map_err(|m| AppError::Invalid(format!("Admin key: {m}")))?;
    let provider = keys::get(&state.conn(), id)?.provider_id;
    let reading = if skip_check.unwrap_or(false) {
        None
    } else {
        match crate::providers::fetch(&provider, &secret).await {
            Ok(r) => Some(r),
            Err(e) => return Ok(AddOutcome { row: None, check_error: Some(e.to_string()), note: None }),
        }
    };
    {
        let conn = state.conn();
        keys::set_admin(&conn, id, secret)?;
        if let Some(r) = reading {
            let now = chrono::Utc::now();
            crate::db::snapshots::insert(&conn, id, &r, now)?;
            keys::mark_checked(&conn, id, &crate::providers::iso(now), None)?;
        }
        let toast = crate::alerts::evaluate(&conn, id)?;
        crate::alerts::publish(&app, toast);
    }
    let note = if ngc::SUPPORTED { bind_admin(&app, &state, id).await } else { None };
    Ok(AddOutcome { row: Some(keys::get(&state.conn(), id)?), check_error: None, note })
}

#[tauri::command]
pub fn remove_admin_key(app: tauri::AppHandle, state: State<'_, AppState>, id: i64) -> AppResult<keys::KeyRow> {
    let conn = state.conn();
    let row = keys::remove_admin(&conn, id)?;
    crate::alerts::publish(&app, None);
    Ok(row)
}

/// Re-checks the alert after a setting that moves "left" or the threshold.
fn after_change(app: &tauri::AppHandle, conn: &rusqlite::Connection, id: i64) -> AppResult<keys::KeyRow> {
    let toast = crate::alerts::evaluate(conn, id)?;
    crate::alerts::publish(app, toast);
    keys::get(conn, id)
}

#[tauri::command]
pub fn set_budget(app: tauri::AppHandle, state: State<'_, AppState>, id: i64, budget: Option<f64>) -> AppResult<keys::KeyRow> {
    let conn = state.conn();
    keys::set_budget(&conn, id, budget)?;
    after_change(&app, &conn, id)
}

#[tauri::command]
pub fn set_threshold(app: tauri::AppHandle, state: State<'_, AppState>, id: i64, threshold: Option<f64>) -> AppResult<keys::KeyRow> {
    let conn = state.conn();
    keys::set_threshold(&conn, id, threshold)?;
    after_change(&app, &conn, id)
}

/// Manual balance entry for keys without a live adapter.
#[tauri::command]
pub fn add_manual_balance(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    id: i64,
    balance: f64,
    currency: String,
) -> AppResult<keys::KeyRow> {
    let conn = state.conn();
    if keys::get(&conn, id)?.tracked {
        return Err(AppError::Invalid("This key's balance comes from the provider.".into()));
    }
    crate::db::snapshots::insert_manual(&conn, id, balance, &currency, chrono::Utc::now())?;
    after_change(&app, &conn, id)
}

#[tauri::command]
pub fn key_history(state: State<'_, AppState>, id: i64) -> AppResult<Vec<crate::db::snapshots::Point>> {
    crate::db::snapshots::history(&state.conn(), id, chrono::Utc::now())
}

#[tauri::command]
pub fn reorder_keys(state: State<'_, AppState>, ids: Vec<i64>) -> AppResult<()> {
    keys::reorder(&state.conn(), &ids)
}

#[tauri::command]
pub async fn rename_key(state: State<'_, AppState>, id: i64, label: String) -> AppResult<keys::KeyRow> {
    keys::rename(&state.conn(), id, &label)
}

#[tauri::command]
pub async fn remove_key(app: tauri::AppHandle, state: State<'_, AppState>, id: i64) -> AppResult<()> {
    let conn = state.conn();
    keys::remove(&conn, id)?;
    crate::alerts::publish(&app, None);
    Ok(())
}

#[tauri::command]
pub fn vault_location() -> AppResult<String> {
    Ok(db::data_dir()?.display().to_string())
}

// ---- Panel shell -------------------------------------------------------
// Sync commands run on the main thread, which owns the window and the dock.

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PanelState {
    pub settings: settings::Settings,
    pub dock: Option<dock::DockState>,
}

#[tauri::command]
pub fn get_panel(state: State<'_, AppState>) -> PanelState {
    PanelState { settings: settings::load(&state.conn()), dock: dock::state() }
}

#[tauri::command]
pub fn save_settings(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    settings: settings::Settings,
) -> AppResult<PanelState> {
    use tauri_plugin_autostart::ManagerExt;
    let next = settings.normalized();
    let conn = state.conn();
    let prev = settings::load(&conn);
    if next.launch_at_login != prev.launch_at_login {
        let al = app.autolaunch();
        let r = if next.launch_at_login { al.enable() } else { al.disable() };
        r.map_err(|e| AppError::Invalid(format!("Couldn't change launch at login: {e}")))?;
    }
    settings::save(&conn, &next)?;
    let dock = dock::configure(next.width, next.auto_collapse, next.always_on_top);
    Ok(PanelState { settings: next, dock })
}

#[tauri::command]
pub fn dock_hover(state: State<'_, AppState>, on: bool) -> Option<dock::DockState> {
    if !on && settings::load(&state.conn()).lock_on_collapse {
        session::lock("collapsed");
    }
    dock::hover(on)
}

#[tauri::command]
pub fn dock_preview_width(width: u32) {
    dock::preview_width(width)
}

/// Nobody is using the panel (or they are again): see `shell::webview`.
#[tauri::command]
pub fn panel_resting(app: tauri::AppHandle, resting: bool) {
    crate::shell::webview::rest(&app, resting && !crate::session::is_unlocked());
}

#[tauri::command]
pub fn hide_panel(app: tauri::AppHandle) {
    crate::shell::hide(&app)
}

// ---- Hello gate, copy, reveal ------------------------------------------

/// Runs `f` on the main thread and waits for it. Only call from async commands.
fn on_main<T: Send + 'static>(
    app: &tauri::AppHandle,
    f: impl FnOnce() -> AppResult<T> + Send + 'static,
) -> AppResult<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    app.run_on_main_thread(move || {
        let _ = tx.send(f());
    })
    .map_err(|e| AppError::Invalid(e.to_string()))?;
    rx.recv().map_err(|_| AppError::Invalid("The panel isn't responding.".into()))?
}

#[tauri::command]
pub fn lock_status() -> session::LockStatus {
    session::status()
}

#[tauri::command]
pub async fn unlock_vault(app: tauri::AppHandle, state: State<'_, AppState>) -> AppResult<session::LockStatus> {
    unlock(&app, &state).await?;
    Ok(session::status())
}

/// One Hello gesture unless a session is open. With Hello binding set up,
/// the gesture also recovers the vault master key. After an unlock, rows
/// waiting on Hello-bound keys catch up.
async fn unlock(app: &tauri::AppHandle, state: &State<'_, AppState>) -> AppResult<()> {
    let (minutes, wrapped) = {
        let c = state.conn();
        (settings::load(&c).unlock_minutes, bound::wrapped_master(&c)?)
    };
    if session::ensure_unlocked(dock::hwnd(), minutes, wrapped).await? {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            let _ = crate::refresh::run(&app, Some(crate::refresh::STALE_ON_EXPAND_SECS), None).await;
        });
    }
    Ok(())
}

/// The vault master key, unlocking or (first use) setting up the Windows
/// Hello key: Windows asks for a gesture to create it, and once more to prove
/// the master key opens before anything is sealed under it.
///
/// Setting up replaces the Hello key for good, so it never happens while keys
/// sealed under the present one might still open.
async fn ensure_master(app: &tauri::AppHandle, state: &State<'_, AppState>) -> AppResult<Master> {
    /// One caller at a time: two setups at once would each make a master key.
    static SETUP: std::sync::LazyLock<tauri::async_runtime::Mutex<()>> =
        std::sync::LazyLock::new(|| tauri::async_runtime::Mutex::new(()));
    let _one = SETUP.lock().await;
    if let Some(m) = session::master() {
        return Ok(m);
    }
    let wrapped = bound::wrapped_master(&state.conn())?;
    if wrapped.is_some() {
        let hello = ngc::state();
        if hello.is_ok() {
            unlock(app, state).await?;
            if let Some(m) = session::master() {
                return Ok(m);
            }
        }
        if !may_replace(hello, keys::any_bound(&state.conn())?) {
            return Err(AppError::Vault(
                "Windows Hello couldn't open See Bar's key, so nothing was changed. Lock See Bar and try again. If you reset Hello or its PIN, first remove the keys that require Windows Hello".into(),
            ));
        }
        // Stale from here on. Dropped before the new key exists, so stopping
        // halfway leaves the plain Hello check working.
        bound::clear_wrapped_master(&state.conn())?;
    }
    let _prompt = session::prompting().await;
    let hwnd = dock::hwnd();
    let joined = |e: tauri::Error| AppError::Invalid(format!("Hello prompt failed: {e}"));
    tauri::async_runtime::spawn_blocking(move || {
        ngc::create(hwnd, "See Bar: set up Windows Hello protection for your keys")
    })
    .await
    .map_err(joined)??;
    let master = bound::new_master();
    let wrapped = ngc::encrypt(master.as_ref())?;
    let check = wrapped.clone();
    let back = tauri::async_runtime::spawn_blocking(move || {
        ngc::decrypt(hwnd, "See Bar: confirm once more to finish setting up", &check)
    })
    .await
    .map_err(joined)??;
    if back.as_slice() != master.as_ref() {
        return Err(AppError::Vault("Windows Hello returned a different key; nothing was changed".into()));
    }
    let minutes = {
        let c = state.conn();
        bound::store_wrapped_master(&c, &wrapped)?;
        settings::load(&c).unlock_minutes
    };
    session::unlock_with_master(minutes, master.clone());
    Ok(master)
}

/// Whether setup may replace a Hello key that didn't yield the master key:
/// when Windows says it no longer exists, or when nothing is sealed under it.
fn may_replace(hello: Result<(), ngc::Missing>, any_bound: bool) -> bool {
    hello == Err(ngc::Missing::NotCreated) || !any_bound
}

/// Turns Windows Hello protection on or off for one stored key: the row's
/// own key, or (`admin`) its admin key.
#[tauri::command]
pub async fn set_key_bound(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    id: i64,
    admin: bool,
    on: bool,
) -> AppResult<keys::KeyRow> {
    if !ngc::SUPPORTED {
        return Err(AppError::Invalid("Only Windows can bind a key to its own check.".into()));
    }
    let master = ensure_master(&app, &state).await?;
    let conn = state.conn();
    let target = if admin { keys::admin_child(&conn, id)?.ok_or(AppError::NotFound)? } else { id };
    keys::set_bound(&conn, target, on, &master)?;
    keys::get(&conn, id)
}

#[tauri::command]
pub fn lock_vault() -> session::LockStatus {
    session::lock("lock-now");
    session::status()
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CopyResult {
    /// Seconds until the clipboard is cleared; None = never.
    pub clears_in_secs: Option<u32>,
}

/// Copy: Hello if locked → clipboard set from Rust →
/// timed clear. The key never passes through the webview.
#[tauri::command]
pub async fn copy_key(app: tauri::AppHandle, state: State<'_, AppState>, id: i64) -> AppResult<CopyResult> {
    unlock(&app, &state).await?;
    let secret = keys::decrypt(&state.conn(), id)?;
    copy_secret(&app, &state, secret)
}

fn copy_secret(app: &tauri::AppHandle, state: &State<'_, AppState>, secret: SecretKey) -> AppResult<CopyResult> {
    let secs = settings::load(&state.conn()).clipboard_clear_secs;
    let hwnd = dock::hwnd();
    // `secret` moves into the closure and is wiped when it drops there.
    let seq = on_main(app, move || crate::clipboard::set_secret(hwnd, &secret))?;
    if secs > 0 {
        crate::clipboard::schedule_clear(app.clone(), hwnd, seq, secs);
    }
    Ok(CopyResult { clears_in_secs: (secs > 0).then_some(secs) })
}

/// Serializes the key for the one deliberate reveal, then wipes it on drop.
pub struct Revealed(SecretKey);

impl serde::Serialize for Revealed {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.0.expose())
    }
}

/// The single exception to "plaintext stays in Rust": one key,
/// shown in the detail view, only inside an unlock session.
#[tauri::command]
pub async fn reveal_key(app: tauri::AppHandle, state: State<'_, AppState>, id: i64) -> AppResult<Revealed> {
    unlock(&app, &state).await?;
    Ok(Revealed(keys::decrypt(&state.conn(), id)?))
}

// ---- Usage refresh -----------------------------------------------------

/// Manual refresh: all tracked keys, or just `ids`, regardless of age.
#[tauri::command]
pub async fn refresh_keys(app: tauri::AppHandle, ids: Option<Vec<i64>>) -> AppResult<usize> {
    // "Refresh all" covers the plan rows too, side by side with the keys.
    if ids.is_none() {
        check_plans(&app, None);
    }
    crate::refresh::run(&app, None, ids).await
}

/// On panel expand: only rows older than 15 minutes.
#[tauri::command]
pub async fn refresh_stale(app: tauri::AppHandle) -> AppResult<usize> {
    check_plans(&app, Some(crate::refresh::STALE_ON_EXPAND_SECS));
    crate::refresh::run(&app, Some(crate::refresh::STALE_ON_EXPAND_SECS), None).await
}

#[tauri::command]
pub fn refresh_status() -> crate::refresh::RefreshState {
    crate::refresh::RefreshState { running: crate::refresh::is_running() }
}

// ---- Export / import ---------------------------------------------------

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Exported {
    pub path: String,
    pub keys: usize,
}

fn joined(e: tauri::Error) -> AppError {
    AppError::Invalid(format!("Background task failed: {e}"))
}

/// Hello-gated: writes every key, encrypted under a passphrase, to a file the
/// user picks. Returns None if the save dialog was cancelled.
#[tauri::command]
pub async fn export_vault(app: tauri::AppHandle, state: State<'_, AppState>, passphrase: String) -> AppResult<Option<Exported>> {
    use tauri_plugin_dialog::DialogExt;
    let passphrase = zeroize::Zeroizing::new(passphrase);
    crate::vault::export::check_passphrase(&passphrase)?;
    unlock(&app, &state).await?;
    let needs_master = keys::list(&state.conn())?.iter().any(|r| r.bound || r.admin_bound == Some(true));
    let master = if needs_master { Some(ensure_master(&app, &state).await?) } else { None };

    let name = format!("See Bar {}.{}", chrono::Utc::now().format("%Y-%m-%d"), crate::vault::export::EXTENSION);
    let dlg = app.clone();
    let picked = tauri::async_runtime::spawn_blocking(move || {
        dlg.dialog()
            .file()
            .set_title("Save encrypted See Bar export")
            .set_file_name(&name)
            .add_filter("See Bar export", &[crate::vault::export::EXTENSION])
            .blocking_save_file()
    })
    .await
    .map_err(joined)?;
    let Some(picked) = picked else { return Ok(None) };
    let path = picked.into_path().map_err(|_| AppError::Invalid("Pick a folder on this computer.".into()))?;

    let (payload, n) = crate::db::transfer::build(&state.conn(), master.as_ref())?;
    drop(master);
    let sealed = tauri::async_runtime::spawn_blocking(move || crate::vault::export::seal(&passphrase, &payload))
        .await
        .map_err(joined)??;
    if sealed.len() as u64 > MAX_EXPORT {
        return Err(AppError::Invalid("This vault is too large to export.".into()));
    }
    replace_file(&path, &sealed)?;
    Ok(Some(Exported { path: path.display().to_string(), keys: n }))
}

/// The largest export file read back, and so the largest written.
const MAX_EXPORT: u64 = 256 * 1024 * 1024;

/// Writes beside `path`, then swaps it in: a full disk or a crash halfway
/// never costs the older export of the same name.
fn replace_file(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(".part");
    let part = path.with_file_name(name);
    let done = std::fs::File::create(&part)
        .and_then(|mut f| f.write_all(bytes).and_then(|()| f.sync_all()))
        .and_then(|()| std::fs::rename(&part, path));
    if done.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    done
}

/// Hello-gated: reads an export the user picks and adds its keys (duplicates
/// skipped). Keys the file marks Hello-protected are sealed under this PC's
/// Hello key, set up on first use. Returns None if the dialog was cancelled.
#[tauri::command]
pub async fn import_vault(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    passphrase: String,
) -> AppResult<Option<crate::db::transfer::Imported>> {
    use tauri_plugin_dialog::DialogExt;
    let passphrase = zeroize::Zeroizing::new(passphrase);
    unlock(&app, &state).await?;
    let dlg = app.clone();
    let picked = tauri::async_runtime::spawn_blocking(move || {
        dlg.dialog()
            .file()
            .set_title("Open See Bar export")
            .add_filter("See Bar export", &[crate::vault::export::EXTENSION])
            .add_filter("All files", &["*"])
            .blocking_pick_file()
    })
    .await
    .map_err(joined)?;
    let Some(picked) = picked else { return Ok(None) };
    let path = picked.into_path().map_err(|_| AppError::Invalid("Pick a file on this computer.".into()))?;
    if std::fs::metadata(&path)?.len() > MAX_EXPORT {
        return Err(AppError::Invalid("That file is too large to be a See Bar export.".into()));
    }
    let bytes = std::fs::read(&path)?;
    let payload = tauri::async_runtime::spawn_blocking(move || crate::vault::export::open(&passphrase, &bytes))
        .await
        .map_err(joined)??;

    // Seal keys the file marks Hello-protected; if Hello can't be set up,
    // they arrive DPAPI-only and the result says how many.
    let any_bound = keys::any_bound(&state.conn())?;
    let master = match session::master() {
        Some(m) => Some(m),
        None if any_bound || (ngc::SUPPORTED && crate::db::transfer::wants_binding(&payload)) => match ensure_master(&app, &state).await {
            Ok(m) => Some(m),
            // Cancelled: without the master key the bound keys here can't be
            // compared, and would arrive a second time.
            Err(e @ AppError::Invalid(_)) if any_bound => return Err(e),
            Err(_) => None,
        },
        None => None,
    };
    let result = {
        let conn = state.conn();
        let r = crate::db::transfer::apply(&conn, &payload, master.as_ref())?;
        for row in keys::list(&conn)? {
            let toast = crate::alerts::evaluate(&conn, row.id)?;
            if toast.is_some() {
                crate::alerts::publish(&app, toast);
            }
        }
        crate::alerts::publish(&app, None);
        r
    };
    let refresh = app.clone();
    tauri::async_runtime::spawn(async move {
        let _ = crate::refresh::run(&refresh, Some(crate::refresh::STALE_ON_EXPAND_SECS), None).await;
    });
    Ok(Some(result))
}

// ---- Claude plan usage -------------------------------------------

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudePlan {
    #[serde(flatten)]
    pub link: crate::claude_plan::Link,
    pub reading: Option<crate::claude_plan::PlanReading>,
    /// Last time Claude Code reported, with or without figures.
    pub seen_at: Option<String>,
    /// The user added the Claude plan row (Add key → Claude plan).
    pub shown: bool,
}

fn claude_plan_state(state: &State<'_, AppState>, link: crate::claude_plan::Link) -> AppResult<ClaudePlan> {
    let conn = state.conn();
    Ok(ClaudePlan {
        link,
        reading: crate::claude_plan::load(&conn)?,
        seen_at: crate::claude_plan::seen(&conn)?,
        shown: crate::claude_plan::shown(&conn)?,
    })
}

#[tauri::command]
pub fn claude_plan(state: State<'_, AppState>) -> AppResult<ClaudePlan> {
    let link = crate::claude_plan::link()?;
    claude_plan_state(&state, link)
}

/// Adds See Bar's plugin to Claude Code.
#[tauri::command]
pub fn claude_plan_connect(state: State<'_, AppState>) -> AppResult<ClaudePlan> {
    let link = crate::claude_plan::connect()?;
    claude_plan_state(&state, link)
}

/// Removes See Bar's plugin and the stored figures.
#[tauri::command]
pub fn claude_plan_disconnect(state: State<'_, AppState>) -> AppResult<ClaudePlan> {
    let link = crate::claude_plan::disconnect()?;
    crate::claude_plan::forget(&state.conn())?;
    claude_plan_state(&state, link)
}

/// Adds or removes the Claude plan row. Adding connects Claude Code; removing takes See Bar's
/// plugin back out of Claude Code.
#[tauri::command]
pub fn claude_plan_show(state: State<'_, AppState>, shown: bool) -> AppResult<ClaudePlan> {
    let link = if shown {
        crate::claude_plan::connect()?
    } else {
        let link = crate::claude_plan::disconnect()?;
        crate::claude_plan::forget(&state.conn())?;
        link
    };
    crate::claude_plan::set_shown(&state.conn(), shown)?;
    claude_plan_state(&state, link)
}

// ---- Plan and spend rows (no key) ------------------------------------

fn check_plans(app: &tauri::AppHandle, max_age_secs: Option<i64>) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move { plans::check_all(&app, max_age_secs).await });
}

fn check_plan(app: tauri::AppHandle, tool: Tool) {
    tauri::async_runtime::spawn(async move { plans::check(&app, tool, None).await });
}

#[tauri::command]
pub fn plan_row(state: State<'_, AppState>, tool: Tool) -> AppResult<plans::State> {
    plans::state(&state.conn(), tool)
}

/// Adds a tool's row (and checks it at once), or removes it.
#[tauri::command]
pub fn plan_row_show(app: tauri::AppHandle, state: State<'_, AppState>, tool: Tool, shown: bool) -> AppResult<plans::State> {
    let now = {
        let conn = state.conn();
        plans::set_shown(&conn, tool, shown)?;
        plans::state(&conn, tool)?
    };
    if shown {
        check_plan(app, tool);
    }
    Ok(now)
}

/// "Check now" in a row's details.
#[tauri::command]
pub fn plan_row_check(app: tauri::AppHandle, tool: Tool) {
    check_plan(app, tool);
}

/// Opens the provider's billing page, or another API's website, in the user's
/// own browser. The page comes from the vault's row, never from the panel, and
/// nothing about the key goes with it.
#[tauri::command]
pub fn open_billing(state: State<'_, AppState>, id: i64) -> AppResult<()> {
    let row = keys::get(&state.conn(), id)?;
    let page = match catalog::billing_url(&row.provider_id) {
        Some(url) => Some(url.to_owned()),
        None => row.custom_base_url,
    };
    // `website` lets only http and https through, so no program can be started.
    let url = page.and_then(|p| crate::logo::website(&p)).ok_or_else(|| AppError::Invalid("This key has no website yet.".into()))?;
    browse(url.as_str())
}

/// Opens the page where the user gets a key for this provider. The panel only
/// names the provider; the address is the catalog's.
#[tauri::command]
pub fn open_key_page(provider_id: String) -> AppResult<()> {
    browse(catalog::key_url(&provider_id).ok_or_else(|| AppError::Invalid("This service has no key page.".into()))?)
}

#[cfg(not(windows))]
fn browse(url: &str) -> AppResult<()> {
    let opener = if cfg!(target_os = "macos") { "/usr/bin/open" } else { "xdg-open" };
    let mut cmd = std::process::Command::new(opener);
    crate::plans::outside(&mut cmd);
    // Ours only: the browser picks its own.
    cmd.env_remove("GDK_BACKEND");
    let mut child = cmd
        .arg(url)
        .spawn()
        .map_err(|_| AppError::Invalid("Your browser couldn't be opened.".into()))?;
    // Collects its exit, so no zombie is left; it may stay as long as the browser.
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(windows)]
fn browse(url: &str) -> AppResult<()> {
    use windows::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
    use windows::core::{HSTRING, w};
    let r = unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(url), None, None, SW_SHOWNORMAL) };
    // Above 32 means it worked.
    if r.0 as usize > 32 { Ok(()) } else { Err(AppError::Invalid("Windows couldn't open your browser.".into())) }
}

// ---- API Relay -----------------------------------------------------

#[tauri::command]
pub async fn local_api(app: tauri::AppHandle) -> AppResult<gateway::Status> {
    gateway::status(&app)
}

#[tauri::command]
pub async fn local_api_set(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    enabled: bool,
    port: u16,
    busy_too: bool,
    lan: bool,
) -> AppResult<gateway::Status> {
    {
        let conn = state.conn();
        let mut c = gateway::config::load(&conn);
        (c.enabled, c.port, c.busy_too, c.lan) = (enabled, port, busy_too, lan);
        gateway::config::save(&conn, &c)?;
    }
    gateway::apply(&app).await?;
    gateway::status(&app)
}

/// Saves which key and model answers first, second, and so on. Saving also
/// gives every step a fresh try.
#[tauri::command]
pub async fn local_api_order(app: tauri::AppHandle, state: State<'_, AppState>, steps: Vec<gateway::config::NewRoute>) -> AppResult<gateway::Status> {
    gateway::config::set_routes(&state.conn(), steps)?;
    gateway::status(&app)
}

/// Like a key: Hello if locked, copied from Rust, cleared again after a while.
#[tauri::command]
pub async fn local_api_copy_password(app: tauri::AppHandle, state: State<'_, AppState>) -> AppResult<CopyResult> {
    unlock(&app, &state).await?;
    let password = {
        let conn = state.conn();
        gateway::config::load(&conn).password(&conn)?
    };
    copy_secret(&app, &state, password)
}

/// Apps that have the old password stop working until they get the new one.
#[tauri::command]
pub async fn local_api_new_password(app: tauri::AppHandle, state: State<'_, AppState>) -> AppResult<gateway::Status> {
    {
        let conn = state.conn();
        gateway::config::load(&conn).new_password(&conn)?;
    }
    gateway::apply(&app).await?;
    gateway::status(&app)
}

/// Opens one key for the settings' model list and test, asking for Hello only
/// when that key needs it.
async fn key_for_setup(app: &tauri::AppHandle, state: &State<'_, AppState>, id: i64) -> AppResult<(keys::KeyRow, SecretKey)> {
    let row = keys::get(&state.conn(), id)?;
    if row.bound {
        unlock(app, state).await?;
    }
    let secret = keys::decrypt(&state.conn(), id)?;
    Ok((row, secret))
}

#[tauri::command]
pub async fn local_api_models(app: tauri::AppHandle, state: State<'_, AppState>, key_id: i64, base_url: Option<String>) -> AppResult<Vec<String>> {
    let (row, secret) = key_for_setup(&app, &state, key_id).await?;
    gateway::models(&row.provider_id, base_url.as_deref(), &secret).await
}

/// One tiny message to one key and model; it costs a fraction of a cent.
#[tauri::command]
pub async fn local_api_test(app: tauri::AppHandle, state: State<'_, AppState>, step: gateway::config::NewRoute) -> AppResult<()> {
    let model = gateway::config::check_model(&step.model)?;
    let (row, secret) = key_for_setup(&app, &state, step.key_id).await?;
    let route = gateway::config::Route {
        id: 0,
        key_id: row.id,
        provider_id: row.provider_id,
        provider_name: row.provider_name,
        label: row.label,
        model,
        base_url: step.base_url,
        bound: row.bound,
    };
    gateway::try_out(&route, &secret).await
}

const USAGE_WINDOW: &str = "claude-usage";
const USAGE_URL: &str = "https://claude.ai/settings/usage";

/// Opens Claude's own usage page in a window beside the panel, only when the
/// user clicks. It is an ordinary signed-in claude.ai page: See Bar never
/// reads it, and remote pages get no access to the app's commands.
/// Async on purpose: building a window inside a synchronous command leaves
/// its webview empty on Windows.
#[tauri::command]
pub async fn open_claude_usage(app: tauri::AppHandle) -> AppResult<()> {
    use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};
    let url: tauri::Url = USAGE_URL.parse().map_err(|_| AppError::Invalid("bad usage URL".into()))?;
    if let Some(w) = app.get_webview_window(USAGE_WINDOW) {
        // Fresh figures on every click.
        let _ = w.navigate(url);
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        return Ok(());
    }
    let mut b = WebviewWindowBuilder::new(&app, USAGE_WINDOW, WebviewUrl::External(url))
        .title("Claude usage — claude.ai")
        .inner_size(560.0, 820.0)
        .min_inner_size(380.0, 400.0)
        // Stay on https pages (claude.ai and its sign-in); nothing else loads.
        .on_navigation(|u| u.scheme() == "https");
    // Right beside the panel's edge.
    if let Some(main) = app.get_webview_window("main") {
        if let (Ok(pos), Ok(size), Ok(scale)) = (main.outer_position(), main.outer_size(), main.scale_factor()) {
            b = b.position((pos.x + size.width as i32) as f64 / scale + 8.0, pos.y as f64 / scale + 40.0);
        }
    }
    b.build().map_err(|e| AppError::Invalid(format!("couldn't open the usage window: {e}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hello_key_in_use_is_never_replaced() {
        use ngc::Missing::*;
        assert!(may_replace(Err(NotCreated), true), "Windows says it is gone");
        assert!(may_replace(Err(Unavailable), false) && may_replace(Ok(()), false), "nothing depends on it");
        assert!(!may_replace(Err(Unavailable), true), "may only be out of reach");
        assert!(!may_replace(Ok(()), true));
    }

    #[test]
    fn exports_replace_whole_files() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("x.seebar");
        std::fs::write(&p, "old").unwrap();
        replace_file(&p, b"new").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"new");
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1);
        // The swap fails: the target is a folder with something in it.
        let dir = d.path().join("y.seebar");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("keep"), "1").unwrap();
        assert!(replace_file(&dir, b"new").is_err());
        assert!(dir.join("keep").exists() && !d.path().join("y.seebar.part").exists());
    }
}
