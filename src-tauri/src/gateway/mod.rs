//! API Relay: one address on this PC that apps use like OpenAI's. See Bar
//! sends each request to the first key and model in the user's order, and
//! moves to the next when that one is out of credits. Off by default.
//!
//! It listens on 127.0.0.1 only, unless the user lets other PCs on their
//! network in, and wants its own password. Keys are decrypted
//! for one call each and never reach the app that asked.

pub mod config;
pub mod net;
mod server;
mod spend;
mod verdict;

pub use server::{models, try_out};

use crate::commands::AppState;
use crate::db::keys;
use crate::error::AppResult;
use crate::session;
use crate::vault::SecretKey;
use config::Route;
use serde::Serialize;
use server::{Gateway, Host, Why};
use std::sync::{Arc, LazyLock, Mutex};
use tauri::{AppHandle, Emitter, Manager};

struct Running {
    gw: Arc<Gateway>,
    task: tauri::async_runtime::JoinHandle<()>,
}

static RUNNING: Mutex<Option<Running>> = Mutex::new(None);
/// Why it is on but not listening.
static ERROR: Mutex<Option<String>> = Mutex::new(None);
/// One start or stop at a time.
static APPLY: LazyLock<tauri::async_runtime::Mutex<()>> = LazyLock::new(|| tauri::async_runtime::Mutex::new(()));

fn running() -> std::sync::MutexGuard<'static, Option<Running>> {
    RUNNING.lock().unwrap_or_else(|e| e.into_inner())
}

struct Vault(AppHandle);

impl Host for Vault {
    fn routes(&self) -> AppResult<Vec<Route>> {
        config::routes(&self.0.state::<AppState>().conn())
    }
    fn secret(&self, key_id: i64) -> AppResult<SecretKey> {
        keys::decrypt(&self.0.state::<AppState>().conn(), key_id)
    }
    fn switched(&self, from: &[Route], to: &Route) {
        let names: Vec<&str> = from.iter().map(|r| r.provider_name.as_str()).collect();
        let toast = crate::alerts::Toast {
            title: format!("{} ran out of credits", names.join(" and ")),
            body: format!("API Relay now uses {} ({}).", to.provider_name, to.model),
        };
        crate::alerts::publish(&self.0, Some(toast));
        // Their rows should say so too.
        let (app, ids) = (self.0.clone(), from.iter().map(|r| r.key_id).collect());
        tauri::async_runtime::spawn(async move { drop(crate::refresh::run(&app, None, Some(ids)).await) });
    }
    fn changed(&self) {
        let _ = self.0.emit("local-api-changed", ());
    }
    fn spent(&self, route: &Route, used: Option<spend::Used>) {
        // An answer must never fail over its bookkeeping.
        let _ = spend::record(&self.0.state::<AppState>().conn(), route, used);
        self.changed();
    }
}

/// Starts, restarts or stops the server, as the settings say. Also forgets
/// which APIs were out of credits.
pub async fn apply(app: &AppHandle) -> AppResult<()> {
    let _one = APPLY.lock().await;
    let old = running().take();
    if let Some(r) = old {
        r.task.abort();
        // Wait, so the port is free again.
        let _ = r.task.await;
    }
    let set_error = |e: Option<String>| *ERROR.lock().unwrap_or_else(|p| p.into_inner()) = e;
    set_error(None);
    let (c, password) = {
        let state = app.state::<AppState>();
        let conn = state.conn();
        let mut c = config::load(&conn);
        if !c.enabled {
            return Ok(());
        }
        let p = c.password(&conn)?;
        (c, p)
    };
    match tokio::net::TcpListener::bind((net::listen_on(c.lan), c.port)).await {
        Ok(listener) => {
            let gw = Arc::new(Gateway::new(Box::new(Vault(app.clone())), password, c.busy_too, c.lan, c.port));
            let task = tauri::async_runtime::spawn(server::run(listener, gw.clone()));
            *running() = Some(Running { gw, task });
        }
        Err(_) => set_error(Some(format!("Port {} is in use by another program. Pick another one.", c.port))),
    }
    Ok(())
}

pub fn start(app: AppHandle) {
    tauri::async_runtime::spawn(async move { drop(apply(&app).await) });
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Step {
    #[serde(flatten)]
    route: Route,
    /// "ready", "out", "rejected" or "locked".
    state: &'static str,
    /// Minutes until a skipped step is asked again.
    retry_mins: Option<u64>,
    /// It answered the last request.
    last: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    enabled: bool,
    running: bool,
    error: Option<String>,
    port: u16,
    address: String,
    lan: bool,
    /// Where other PCs reach it, while `lan` is on.
    lan_addresses: Vec<net::Address>,
    model: &'static str,
    busy_too: bool,
    steps: Vec<Step>,
    /// What went through it in the last 7 days, by model.
    week: Vec<spend::Line>,
}

pub fn status(app: &AppHandle) -> AppResult<Status> {
    let (c, routes, week) = {
        let state = app.state::<AppState>();
        let conn = state.conn();
        (config::load(&conn), config::routes(&conn)?, spend::week(&conn)?)
    };
    let gw = running().as_ref().map(|r| r.gw.clone());
    let unlocked = session::is_unlocked();
    let steps = routes
        .into_iter()
        .map(|route| {
            let mark = gw.as_ref().and_then(|g| g.mark(route.id));
            let state = match mark {
                Some((Why::Out, _)) => "out",
                Some((Why::Rejected, _)) => "rejected",
                None if route.bound && !unlocked => "locked",
                None => "ready",
            };
            Step {
                last: gw.as_ref().and_then(|g| g.last()) == Some(route.id),
                retry_mins: mark.map(|(_, left)| left.as_secs().div_ceil(60)),
                state,
                route,
            }
        })
        .collect();
    Ok(Status {
        enabled: c.enabled,
        running: gw.is_some(),
        error: ERROR.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        port: c.port,
        address: format!("http://127.0.0.1:{}/v1", c.port),
        lan: c.lan,
        lan_addresses: if c.lan { net::addresses(c.port) } else { Vec::new() },
        model: server::MODEL,
        busy_too: c.busy_too,
        steps,
        week,
    })
}
