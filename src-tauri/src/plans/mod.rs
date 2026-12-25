//! Rows that need no key: what each AI tool's own program says about the
//! user's plan or spend. Every row is opt-in, checked at the same times as the
//! keys, and read-only: no check starts a conversation or uses quota.

mod antigravity;
mod cli;
mod codex;
mod copilot;
mod opencode;

pub use cli::outside;

use crate::commands::AppState;
use crate::error::{AppError, AppResult};
use chrono::{DateTime, Duration, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Emitter, Manager};

/// The tools answer in 0.1 to 3 s; a cold start or slow network takes longer.
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(45);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tool {
    Antigravity,
    Codex,
    Copilot,
    OpenCode,
}

impl Tool {
    pub const ALL: [Tool; 4] = [Tool::Antigravity, Tool::Codex, Tool::Copilot, Tool::OpenCode];

    /// Also its settings key, so part of the on-disk format.
    fn id(self) -> &'static str {
        match self {
            Tool::Antigravity => "antigravity",
            Tool::Codex => "codex",
            Tool::Copilot => "copilot",
            Tool::OpenCode => "opencode",
        }
    }

    fn find(self) -> Option<PathBuf> {
        match self {
            Tool::Antigravity => antigravity::find(),
            Tool::Codex => codex::find(),
            Tool::Copilot => copilot::find(),
            Tool::OpenCode => opencode::find(),
        }
    }

    fn ask(self, exe: &Path) -> Result<Reading, String> {
        match self {
            Tool::Antigravity => antigravity::ask(exe, TIMEOUT),
            Tool::Codex => codex::ask(exe, TIMEOUT),
            Tool::Copilot => copilot::ask(exe, TIMEOUT),
            Tool::OpenCode => opencode::ask(exe, TIMEOUT),
        }
    }

    fn missing(self) -> String {
        match self {
            Tool::Antigravity => "The Antigravity CLI (agy) isn't on this computer.",
            Tool::Codex => "Codex isn't on this computer.",
            Tool::Copilot => "The Copilot CLI isn't on this computer.",
            Tool::OpenCode => "OpenCode isn't on this computer.",
        }
        .into()
    }

    /// One check at a time per tool; different tools run side by side.
    fn lock(self) -> &'static tauri::async_runtime::Mutex<()> {
        use tauri::async_runtime::Mutex;
        static LOCKS: std::sync::LazyLock<[Mutex<()>; 4]> = std::sync::LazyLock::new(|| std::array::from_fn(|_| Mutex::new(())));
        &LOCKS[self as usize]
    }
}

/// One limit, e.g. a 5-hour window. Also stored in snapshots of plan keys.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Limit {
    /// "5h", "weekly", "monthly", or whatever the tool calls it.
    pub window: String,
    /// 0–100; None when the tool gives a count or nothing.
    pub used_pct: Option<f64>,
    /// Count-based limits: how many are left.
    pub left: Option<i64>,
    /// RFC 3339; None when nothing is running down.
    pub resets_at: Option<String>,
}

/// Models or features that share their limits, e.g. "Gemini Models".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Group {
    pub name: String,
    pub limits: Vec<Limit>,
}

/// Estimated spend on one model, USD.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Spend {
    /// The tool's own provider id, e.g. "meta".
    pub provider: String,
    pub model: String,
    pub days7: f64,
    pub days30: f64,
}

/// What one check returns: limits, or spend.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Reading {
    pub groups: Vec<Group>,
    pub spend: Option<Vec<Spend>>,
    /// Shown in the row's details, e.g. the plan's name.
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Stored {
    #[serde(flatten)]
    pub reading: Reading,
    /// When the figures were read (RFC 3339).
    pub at: Option<String>,
    /// Last attempt, good or bad.
    pub checked_at: Option<String>,
    /// Why the last attempt failed; the figures are then older than it.
    pub error: Option<String>,
}

/// What the panel shows.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    pub tool: Tool,
    /// The user added the row.
    pub shown: bool,
    /// The tool is on this PC.
    pub installed: bool,
    pub checking: bool,
    #[serde(flatten)]
    pub stored: Stored,
}

fn short(s: &str, max: usize) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(max).collect()
}

/// A reset time worth showing: ahead of now, and not absurdly far.
pub fn future(unix: i64, now: DateTime<Utc>) -> Option<String> {
    DateTime::from_timestamp(unix, 0).filter(|t| *t > now && *t < now + Duration::days(400)).map(|t| t.to_rfc3339())
}

// ---- Checking ---------------------------------------------------------------

#[derive(Clone, Serialize)]
struct Checking {
    tool: Tool,
    checking: bool,
}

/// Checks every shown row whose last attempt is older than `max_age_secs`
/// (None = now).
pub async fn check_all(app: &AppHandle, max_age_secs: Option<i64>) {
    let [a, b, c, d] = Tool::ALL.map(|t| check(app, t, max_age_secs));
    tokio::join!(a, b, c, d);
}

pub async fn check(app: &AppHandle, tool: Tool, max_age_secs: Option<i64>) {
    let _guard = tool.lock().lock().await;
    let due = {
        let state = app.state::<AppState>();
        let conn = state.conn();
        shown(&conn, tool).unwrap_or(false) && max_age_secs.is_none_or(|max| is_due(&load(&conn, tool), max, Utc::now()))
    };
    if !due {
        return;
    }
    let _ = app.emit("plan-checking", Checking { tool, checking: true });
    let result = tauri::async_runtime::spawn_blocking(move || match tool.find() {
        Some(exe) => tool.ask(&exe),
        None => Err(tool.missing()),
    })
    .await
    .unwrap_or_else(|e| Err(format!("The check stopped early: {e}")));
    {
        let state = app.state::<AppState>();
        let conn = state.conn();
        // Removed from the panel meanwhile: keep nothing.
        if shown(&conn, tool).unwrap_or(false) {
            let _ = save(&conn, tool, &merge(load(&conn, tool), result, Utc::now()));
        }
    }
    let _ = app.emit("plan-checking", Checking { tool, checking: false });
}

fn is_due(s: &Stored, max_age_secs: i64, now: DateTime<Utc>) -> bool {
    s.checked_at
        .as_deref()
        .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
        .is_none_or(|t| now - t.with_timezone(&Utc) >= Duration::seconds(max_age_secs))
}

/// A failure keeps the last good figures and says why they are old.
fn merge(old: Stored, result: Result<Reading, String>, now: DateTime<Utc>) -> Stored {
    let now = Some(now.to_rfc3339());
    match result {
        Ok(reading) => Stored { reading, at: now.clone(), checked_at: now, error: None },
        Err(e) => Stored { checked_at: now, error: Some(e), ..old },
    }
}

// ---- Storage (settings table) -----------------------------------------------

fn shown_key(tool: Tool) -> String {
    format!("{}Row", tool.id())
}

fn get(conn: &Connection, key: &str) -> AppResult<Option<String>> {
    Ok(conn.query_row("SELECT value FROM settings WHERE key = ?1", params![key], |r| r.get(0)).optional()?)
}

fn put(conn: &Connection, key: &str, value: &str) -> AppResult<()> {
    conn.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

fn load(conn: &Connection, tool: Tool) -> Stored {
    get(conn, tool.id()).ok().flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn save(conn: &Connection, tool: Tool, s: &Stored) -> AppResult<()> {
    put(conn, tool.id(), &serde_json::to_string(s).map_err(|e| AppError::Invalid(e.to_string()))?)
}

fn shown(conn: &Connection, tool: Tool) -> AppResult<bool> {
    Ok(get(conn, &shown_key(tool))?.as_deref() == Some("true"))
}

/// Adds the row, or takes it away along with its figures.
pub fn set_shown(conn: &Connection, tool: Tool, on: bool) -> AppResult<()> {
    if on {
        put(conn, &shown_key(tool), "true")
    } else {
        conn.execute("DELETE FROM settings WHERE key IN (?1, ?2)", params![tool.id(), shown_key(tool)])?;
        Ok(())
    }
}

pub fn state(conn: &Connection, tool: Tool) -> AppResult<State> {
    Ok(State {
        tool,
        shown: shown(conn, tool)?,
        installed: tool.find().is_some(),
        checking: tool.lock().try_lock().is_err(),
        stored: load(conn, tool),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        "2026-12-23T02:06:42Z".parse().unwrap()
    }

    fn reading() -> Reading {
        let limits = vec![Limit { window: "5h".into(), used_pct: Some(40.0), left: None, resets_at: None }];
        Reading { groups: vec![Group { name: "G".into(), limits }], ..Default::default() }
    }

    #[test]
    fn a_failure_keeps_the_last_figures() {
        let good = merge(Stored::default(), Ok(reading()), now());
        let later = now() + Duration::hours(1);
        let bad = merge(good.clone(), Err("offline".into()), later);
        assert_eq!(bad.reading, good.reading);
        assert_eq!(bad.at, good.at);
        assert_eq!(bad.error.as_deref(), Some("offline"));
        assert!(!is_due(&bad, 900, later + Duration::seconds(899)));
        assert!(is_due(&bad, 900, later + Duration::seconds(900)));
        assert!(is_due(&Stored::default(), 900, later));
    }

    #[test]
    fn removing_a_row_forgets_only_its_figures() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute("CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)", []).unwrap();
        for t in Tool::ALL {
            assert!(!shown(&conn, t).unwrap());
            set_shown(&conn, t, true).unwrap();
            save(&conn, t, &merge(Stored::default(), Ok(reading()), now())).unwrap();
        }
        set_shown(&conn, Tool::Codex, false).unwrap();
        assert!(!shown(&conn, Tool::Codex).unwrap());
        assert_eq!(load(&conn, Tool::Codex), Stored::default());
        assert!(shown(&conn, Tool::OpenCode).unwrap());
        assert_eq!(load(&conn, Tool::OpenCode).reading, reading());
    }

    /// Written by 0.3.0, which only knew Antigravity.
    #[test]
    fn reads_the_antigravity_row_of_0_3_0() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute("CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)", []).unwrap();
        put(&conn, "antigravityRow", "true").unwrap();
        put(&conn, "antigravity", r#"{"groups":[{"name":"Gemini Models","limits":[{"window":"5h","usedPct":60.0,"left":null,"resetsAt":null}]}],"at":"2026-12-23T02:06:42+00:00","checkedAt":"2026-12-23T02:06:42+00:00","error":null}"#).unwrap();
        assert!(shown(&conn, Tool::Antigravity).unwrap());
        let s = load(&conn, Tool::Antigravity);
        assert_eq!(s.reading.groups[0].limits[0].used_pct, Some(60.0));
        assert!(s.at.is_some());
    }

    #[test]
    fn ids_match_what_the_panel_sends() {
        for t in Tool::ALL {
            assert_eq!(serde_json::to_value(t).unwrap(), t.id());
        }
    }

    /// Asks whatever is really installed here:
    /// `cargo test real_tools -- --ignored --nocapture`
    #[test]
    #[ignore = "runs the real tools on this PC"]
    fn real_tools() {
        for t in Tool::ALL {
            let exe = t.find();
            println!("{t:?}: {exe:?}\n  {:?}", exe.as_deref().map(|e| t.ask(e)));
        }
    }
}
