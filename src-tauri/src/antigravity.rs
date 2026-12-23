//! Antigravity plan usage. The official Antigravity CLI answers
//! `agy -p "/usage" --output-format json` with the account's quota, for the
//! desktop app and the CLI alike. That starts no agent turn, spends no quota
//! and leaves no conversation behind. See Bar runs the unmodified CLI and
//! reads what it prints; it never touches Antigravity's sign-in token.

use crate::commands::AppState;
use crate::error::{AppError, AppResult};
use chrono::{DateTime, Duration, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use tauri::{AppHandle, Emitter, Manager};

/// The CLI answers in about 2 s; a cold start or slow network takes longer.
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(45);
const MAX_OUTPUT: u64 = 1 << 20;

/// One limit of a model group.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Limit {
    /// "5h", "weekly", or whatever Antigravity calls it.
    pub window: String,
    /// 0–100; None when Antigravity gives a count or nothing.
    pub used_pct: Option<f64>,
    /// Count-based limits: how many are left.
    pub left: Option<i64>,
    /// RFC 3339; None when nothing is running down.
    pub resets_at: Option<String>,
}

/// Models that share their limits, e.g. "Gemini Models".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Group {
    pub name: String,
    pub limits: Vec<Limit>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Stored {
    pub groups: Vec<Group>,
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
    /// The user added the row.
    pub shown: bool,
    /// The Antigravity CLI is on this PC.
    pub installed: bool,
    pub checking: bool,
    #[serde(flatten)]
    pub stored: Stored,
}

// ---- Reading the CLI's answer ----------------------------------------------

fn short(s: &str, max: usize) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(max).collect()
}

/// Parses the JSON result; Err is a message for the row.
pub fn parse(out: &str, now: DateTime<Utc>) -> Result<Vec<Group>, String> {
    let v: Value = serde_json::from_str(out.trim()).map_err(|_| "Antigravity's answer wasn't in the expected form.".to_owned())?;
    if v.get("status").and_then(Value::as_str) != Some("SUCCESS") {
        let why = v.get("error").and_then(Value::as_str).unwrap_or("no reason given");
        return Err(explain(why));
    }
    let groups: Vec<Group> = v
        .pointer("/command/data/groups")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(6)
        .filter_map(|g| {
            let limits: Vec<Limit> =
                g.get("buckets")?.as_array()?.iter().take(6).filter_map(|b| limit(b, now)).collect();
            let name = short(g.get("name")?.as_str()?, 40);
            (!limits.is_empty()).then_some(Group { name, limits })
        })
        .collect();
    if groups.is_empty() {
        return Err("Antigravity reports no quota for this account.".into());
    }
    Ok(groups)
}

fn limit(b: &Value, now: DateTime<Utc>) -> Option<Limit> {
    if b.get("disabled").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let window = b.get("window").or_else(|| b.get("name"))?.as_str()?;
    let used_pct = b
        .get("remaining_fraction")
        .and_then(Value::as_f64)
        .filter(|f| f.is_finite())
        .map(|f| ((1.0 - f) * 100.0).clamp(0.0, 100.0));
    // The count may come as a number or (protobuf int64) as text.
    let left = b
        .get("remaining_amount")
        .and_then(|a| a.as_i64().or_else(|| a.as_str()?.parse().ok()))
        .filter(|n| *n >= 0);
    let resets_at = b
        .get("reset_time")
        .and_then(Value::as_str)
        // An unused limit carries 1970, or a reset that hasn't started.
        .filter(|_| used_pct != Some(0.0))
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|t| t.with_timezone(&Utc))
        .filter(|t| *t > now - Duration::days(1) && *t < now + Duration::days(40))
        .map(|t| t.to_rfc3339());
    Some(Limit { window: short(window, 24), used_pct, left, resets_at })
}

/// The CLI's own errors, in plain words where they are known.
fn explain(why: &str) -> String {
    let w = why.to_ascii_lowercase();
    if w.contains("authentication required") || w.contains("not signed in") || w.contains("not logged in") {
        "The Antigravity CLI isn't signed in. Run agy once in a terminal and sign in.".into()
    } else if w.contains("api key") || w.contains("api_key") {
        "Antigravity is using a Gemini API key, which has no plan quota.".into()
    } else {
        format!("Antigravity: {}", short(why, 160))
    }
}

// ---- Running the CLI --------------------------------------------------------

/// Where the official installer puts it, else PATH.
fn find_cli() -> Option<PathBuf> {
    #[cfg(debug_assertions)]
    if let Some(p) = std::env::var_os("SEE_BAR_AGY") {
        return Some(PathBuf::from(p)).filter(|p| p.is_file());
    }
    let home = std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join(r"agy\bin\agy.exe"));
    home.filter(|p| p.is_file()).or_else(|| {
        std::env::split_paths(&std::env::var_os("PATH")?)
            // Never a relative entry: it would depend on the current folder.
            .filter(|d| d.is_absolute())
            .map(|d| d.join("agy.exe"))
            .find(|p| p.is_file())
    })
}

fn ask(exe: &Path, timeout: std::time::Duration) -> Result<Vec<Group>, String> {
    let mut cmd = Command::new(exe);
    cmd.args(["-p", "/usage", "--output-format", "json"])
        // A check shouldn't also change the user's install.
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Its own folder, so no project of the user's is treated as a workspace.
    if let Some(dir) = exe.parent() {
        cmd.current_dir(dir);
    }
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000); // CREATE_NO_WINDOW
    let mut child = cmd.spawn().map_err(|e| format!("Couldn't start the Antigravity CLI: {e}"))?;

    // Drain both pipes on threads, so a full one can't stall the child.
    fn drain(p: Option<impl Read + Send + 'static>) -> std::sync::mpsc::Receiver<String> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(p) = p {
                let _ = p.take(MAX_OUTPUT).read_to_end(&mut buf);
            }
            let _ = tx.send(String::from_utf8_lossy(&buf).into_owned());
        });
        rx
    }
    let out = drain(child.stdout.take());
    let err = drain(child.stderr.take());
    let deadline = std::time::Instant::now() + timeout;
    let done = loop {
        match child.try_wait() {
            Ok(Some(_)) => break true,
            Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(std::time::Duration::from_millis(100)),
            _ => break false,
        }
    };
    if !done {
        let _ = child.kill();
        let _ = child.wait();
        return Err("Antigravity didn't answer in time.".into());
    }
    // A helper it left running could hold the pipes open; don't wait on that.
    let grace = std::time::Duration::from_secs(2);
    let out = out.recv_timeout(grace).unwrap_or_default();
    if out.trim().is_empty() {
        let err = err.recv_timeout(grace).unwrap_or_default();
        let last = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("it printed nothing");
        return Err(explain(if err.to_ascii_lowercase().contains("authentication required") { "authentication required" } else { last }));
    }
    parse(&out, Utc::now())
}

// ---- Checking ---------------------------------------------------------------

/// One check at a time.
static RUN: LazyLock<tauri::async_runtime::Mutex<()>> = LazyLock::new(|| tauri::async_runtime::Mutex::new(()));

/// Asks the CLI if the row is shown and the last attempt is older than
/// `max_age_secs` (None = now).
pub async fn check(app: &AppHandle, max_age_secs: Option<i64>) {
    let _guard = RUN.lock().await;
    let due = {
        let state = app.state::<AppState>();
        let conn = state.conn();
        shown(&conn).unwrap_or(false) && max_age_secs.is_none_or(|max| is_due(&load(&conn), max, Utc::now()))
    };
    if !due {
        return;
    }
    let _ = app.emit("antigravity-checking", true);
    let result = match find_cli() {
        Some(exe) => tauri::async_runtime::spawn_blocking(move || ask(&exe, TIMEOUT))
            .await
            .unwrap_or_else(|e| Err(format!("The check stopped early: {e}"))),
        None => Err("The Antigravity CLI (agy) isn't on this PC.".into()),
    };
    {
        let state = app.state::<AppState>();
        let conn = state.conn();
        // Removed from the panel meanwhile: keep nothing.
        if shown(&conn).unwrap_or(false) {
            let _ = save(&conn, &merge(load(&conn), result, Utc::now()));
        }
    }
    let _ = app.emit("antigravity-checking", false);
}

fn is_due(s: &Stored, max_age_secs: i64, now: DateTime<Utc>) -> bool {
    s.checked_at
        .as_deref()
        .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
        .is_none_or(|t| now - t.with_timezone(&Utc) >= Duration::seconds(max_age_secs))
}

/// A failure keeps the last good figures and says why they are old.
fn merge(old: Stored, result: Result<Vec<Group>, String>, now: DateTime<Utc>) -> Stored {
    let now = Some(now.to_rfc3339());
    match result {
        Ok(groups) => Stored { groups, at: now.clone(), checked_at: now, error: None },
        Err(e) => Stored { checked_at: now, error: Some(e), ..old },
    }
}

// ---- Storage (settings table) -----------------------------------------------

const KEY: &str = "antigravity";
const SHOWN: &str = "antigravityRow";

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

fn load(conn: &Connection) -> Stored {
    get(conn, KEY).ok().flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn save(conn: &Connection, s: &Stored) -> AppResult<()> {
    put(conn, KEY, &serde_json::to_string(s).map_err(|e| AppError::Invalid(e.to_string()))?)
}

fn shown(conn: &Connection) -> AppResult<bool> {
    Ok(get(conn, SHOWN)?.as_deref() == Some("true"))
}

/// Adds the row, or takes it away along with its figures.
pub fn set_shown(conn: &Connection, on: bool) -> AppResult<()> {
    if on {
        put(conn, SHOWN, "true")
    } else {
        conn.execute("DELETE FROM settings WHERE key IN (?1, ?2)", params![KEY, SHOWN])?;
        Ok(())
    }
}

pub fn state(conn: &Connection) -> AppResult<State> {
    Ok(State {
        shown: shown(conn)?,
        installed: find_cli().is_some(),
        checking: RUN.try_lock().is_err(),
        stored: load(conn),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        "2026-12-23T02:06:42Z".parse().unwrap()
    }

    /// Recorded from agy 1.5.21 (descriptions shortened), with some use added.
    const REAL: &str = r#"{"conversation_id":"","status":"SUCCESS","response":"…","num_turns":0,"command":{"name":"usage","data":{"description":"…","groups":[
      {"name":"Gemini Models","description":"…","buckets":[
        {"id":"gemini-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":0.9378,"reset_time":"2026-12-30T02:06:42Z"},
        {"id":"gemini-5h","name":"Five Hour Limit Remaining","window":"5h","remaining_fraction":0.4,"reset_time":"2026-12-23T07:06:42Z"}]},
      {"name":"Claude and GPT models","description":"…","buckets":[
        {"id":"3p-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":1,"reset_time":"1970-01-01T00:00:00Z"},
        {"id":"3p-5h","name":"Five Hour Limit Remaining","window":"5h","remaining_fraction":1,"reset_time":"1970-01-01T00:00:00Z"}]}]}}}"#;

    #[test]
    fn reads_the_real_shape() {
        let g = parse(REAL, now()).unwrap();
        assert_eq!(g.len(), 2);
        assert_eq!(g[0].name, "Gemini Models");
        assert!((g[0].limits[0].used_pct.unwrap() - 6.22).abs() < 0.001);
        assert_eq!(g[0].limits[1].window, "5h");
        assert!((g[0].limits[1].used_pct.unwrap() - 60.0).abs() < 0.001);
        assert!(g[0].limits[1].resets_at.as_deref().unwrap().starts_with("2026-12-23T07:06:42"));
        // Unused: 0%, and no made-up reset.
        assert_eq!(g[1].limits[0].used_pct, Some(0.0));
        assert_eq!(g[1].limits[0].resets_at, None);
    }

    #[test]
    fn counts_missing_and_disabled_limits() {
        let j = r#"{"status":"SUCCESS","command":{"data":{"groups":[{"name":"G","buckets":[
          {"window":"5h","remaining_amount":12},{"window":"day","remaining_amount":"7"},
          {"window":"weekly"},{"window":"month","remaining_fraction":0.5,"disabled":true},
          {"window":"odd","remaining_fraction":-3}]}]}}}"#;
        let l = &parse(j, now()).unwrap()[0].limits;
        assert_eq!(l.len(), 4);
        assert_eq!((l[0].left, l[0].used_pct), (Some(12), None));
        assert_eq!(l[1].left, Some(7));
        assert_eq!((l[2].left, l[2].used_pct), (None, None), "missing isn't zero");
        assert_eq!(l[3].used_pct, Some(100.0));
    }

    #[test]
    fn failures_are_explained() {
        let e = parse(r#"{"status":"ERROR","error":"authentication required"}"#, now()).unwrap_err();
        assert!(e.contains("isn't signed in"), "{e}");
        let e = parse(r#"{"status":"ERROR","error":"backend  exploded\n"}"#, now()).unwrap_err();
        assert_eq!(e, "Antigravity: backend exploded");
        assert!(parse("Usage of agy.exe:", now()).is_err());
        assert!(parse(r#"{"status":"SUCCESS","response":"hi"}"#, now()).unwrap_err().contains("no quota"));
    }

    #[cfg(windows)]
    #[test]
    fn runs_the_cli_and_gives_up_on_a_hung_one() {
        let dir = std::env::temp_dir().join(format!("see-bar-agy-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = |name: &str, body: &str| {
            let p = dir.join(name);
            std::fs::write(&p, format!("@echo off\r\n{body}\r\n")).unwrap();
            p
        };
        let secs = std::time::Duration::from_secs;
        std::fs::write(dir.join("a.json"), REAL).unwrap();
        // Only answers the exact, quota-free call.
        let ok = script("ok.cmd", r#"if "%1 %2 %3 %4"=="-p /usage --output-format json" type "%~dp0a.json""#);
        assert_eq!(ask(&ok, secs(20)).unwrap().len(), 2);
        let out = script("out.cmd", "echo Error: authentication required 1>&2\r\nexit /b 1");
        assert!(ask(&out, secs(20)).unwrap_err().contains("isn't signed in"));
        let hung = script("hung.cmd", "ping -n 6 127.0.0.1 >nul");
        let t = std::time::Instant::now();
        assert!(ask(&hung, secs(1)).unwrap_err().contains("in time"));
        assert!(t.elapsed() < secs(4));
        assert!(ask(&dir.join("gone.exe"), secs(1)).unwrap_err().contains("Couldn't start"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failure_keeps_the_last_figures() {
        let good = merge(Stored::default(), parse(REAL, now()), now());
        let later = now() + Duration::hours(1);
        let bad = merge(good.clone(), Err("offline".into()), later);
        assert_eq!(bad.groups, good.groups);
        assert_eq!(bad.at, good.at);
        assert_eq!(bad.error.as_deref(), Some("offline"));
        assert!(!is_due(&bad, 900, later + Duration::seconds(899)));
        assert!(is_due(&bad, 900, later + Duration::seconds(900)));
        assert!(is_due(&Stored::default(), 900, later));
    }

    #[test]
    fn removing_the_row_forgets_the_figures() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute("CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL)", []).unwrap();
        assert!(!shown(&conn).unwrap());
        set_shown(&conn, true).unwrap();
        save(&conn, &merge(Stored::default(), parse(REAL, now()), now())).unwrap();
        assert!(shown(&conn).unwrap());
        assert_eq!(load(&conn).groups.len(), 2);
        set_shown(&conn, false).unwrap();
        assert!(!shown(&conn).unwrap());
        assert_eq!(load(&conn), Stored::default());
    }
}
