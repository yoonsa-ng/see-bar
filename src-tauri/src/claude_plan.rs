//! Claude subscription usage. There is no API for Pro/Max plan
//! limits, but Claude Code tells its plugins: a hooks module hears
//! `session.measure`, which carries the 5-hour and 7-day used % and reset
//! times, in the desktop app's Code tab as well as in a terminal. Connecting
//! writes a small plugin into Claude Code's skills folder. It runs
//! `see-bar.exe --statusline` with those figures (in the shape Claude Code
//! gives a status line), and that short-lived process passes them to the
//! running panel over a named pipe. The pipe's default DACL lets only this
//! account (and admins) write to it, and it refuses remote clients. Nothing
//! here touches keys; the figures are stored in the `settings` table.

use crate::error::{AppError, AppResult};
use chrono::{DateTime, Duration, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// One rate-limit window as Claude Code last reported it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanWindow {
    /// 0–100.
    pub used_pct: f64,
    /// RFC 3339; when the window resets.
    pub resets_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanReading {
    pub five_hour: Option<PlanWindow>,
    pub seven_day: Option<PlanWindow>,
    /// When Claude Code reported it (RFC 3339).
    pub at: String,
    pub model: Option<String>,
}

impl PlanReading {
    /// Clamps what arrived over the pipe; None if it carries nothing usable.
    fn sane(mut self, now: DateTime<Utc>) -> Option<PlanReading> {
        let fix = |w: Option<PlanWindow>| {
            w.filter(|w| w.used_pct.is_finite()).map(|mut w| {
                w.used_pct = w.used_pct.clamp(0.0, 100.0);
                w.resets_at = w.resets_at.filter(|r| plausible(r, now));
                w
            })
        };
        self.five_hour = fix(self.five_hour);
        self.seven_day = fix(self.seven_day);
        self.model = self.model.map(|m| m.chars().take(60).collect());
        if !plausible(&self.at, now) {
            self.at = now.to_rfc3339();
        }
        (self.five_hour.is_some() || self.seven_day.is_some()).then_some(self)
    }
}

fn plausible(iso: &str, now: DateTime<Utc>) -> bool {
    DateTime::parse_from_rfc3339(iso)
        .map(|t| {
            let t = t.with_timezone(&Utc);
            t > now - Duration::days(40) && t < now + Duration::days(40)
        })
        .unwrap_or(false)
}

/// Reads status line JSON (what the plugin sends too): the line to print, and the plan
/// figures if this session reports them (subscribers, after the first reply).
pub fn parse_input(input: &str, now: DateTime<Utc>) -> (String, Option<PlanReading>) {
    let v: Value = serde_json::from_str(input).unwrap_or(Value::Null);
    let model = v.pointer("/model/display_name").and_then(Value::as_str).map(str::to_owned);
    let window = |name: &str| -> Option<PlanWindow> {
        let w = v.pointer(&format!("/rate_limits/{name}"))?;
        let used_pct = w.get("used_percentage")?.as_f64()?;
        let resets_at = w
            .get("resets_at")
            .and_then(Value::as_f64)
            .and_then(|s| DateTime::from_timestamp(s as i64, 0))
            .map(|t| t.to_rfc3339());
        Some(PlanWindow { used_pct, resets_at })
    };
    let reading = PlanReading { five_hour: window("five_hour"), seven_day: window("seven_day"), at: now.to_rfc3339(), model: model.clone() }
        .sane(now);

    let mut parts: Vec<String> = model.into_iter().collect();
    if let Some(r) = &reading {
        if let Some(w) = &r.five_hour {
            parts.push(format!("session {:.0}%", w.used_pct));
        }
        if let Some(w) = &r.seven_day {
            parts.push(format!("week {:.0}%", w.used_pct));
        }
    }
    let line = if parts.is_empty() { "See Bar".to_owned() } else { parts.join(" · ") };
    (line, reading)
}

fn pipe_name() -> String {
    let user: String = std::env::var("USERNAME")
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(40)
        .collect();
    let dev = if crate::db::dev_data_dir().is_some() { "-dev" } else { "" };
    format!(r"\\.\pipe\see-bar-claude-plan-{user}{dev}")
}

/// `see-bar.exe --statusline`: never fails, never blocks for long, always
/// prints one line (Claude Code blanks the status line on a non-zero exit).
pub fn statusline_main() {
    let mut input = String::new();
    let _ = std::io::stdin().take(1 << 20).read_to_string(&mut input);
    let now = Utc::now();
    let (line, reading) = parse_input(&input, now);
    // Always report, even without figures: the panel can then tell "Claude
    // Code is reporting" apart from "nothing has called yet".
    let model = serde_json::from_str::<Value>(&input)
        .ok()
        .and_then(|v| v.pointer("/model/display_name").and_then(Value::as_str).map(str::to_owned));
    send(&reading.unwrap_or(PlanReading { five_hour: None, seven_day: None, at: now.to_rfc3339(), model }));
    let mut out = std::io::stdout();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

fn send(r: &PlanReading) {
    let Ok(body) = serde_json::to_vec(r) else { return };
    for _ in 0..5 {
        match std::fs::OpenOptions::new().write(true).open(pipe_name()) {
            Ok(mut f) => {
                let _ = f.write_all(&body);
                return;
            }
            // ERROR_PIPE_BUSY: the panel is between connections.
            Err(e) if e.raw_os_error() == Some(231) => std::thread::sleep(std::time::Duration::from_millis(40)),
            // Not running: nothing to tell.
            Err(_) => return,
        }
    }
}

/// Listens for reports while the panel runs.
#[cfg(windows)]
pub fn listen(app: tauri::AppHandle) {
    use tauri::{Emitter, Manager};
    use tokio::io::AsyncReadExt;
    use tokio::net::windows::named_pipe::ServerOptions;

    tauri::async_runtime::spawn(async move {
        let name = pipe_name();
        let mut server = match ServerOptions::new().first_pipe_instance(true).reject_remote_clients(true).create(&name) {
            Ok(s) => s,
            // Another See Bar (say, a dev build) already listens.
            Err(_) => return,
        };
        loop {
            if server.connect().await.is_err() {
                continue;
            }
            let client = server;
            server = match ServerOptions::new().reject_remote_clients(true).create(&name) {
                Ok(s) => s,
                Err(_) => return,
            };
            let mut buf = Vec::new();
            let mut limited = client.take(64 * 1024);
            if tokio::time::timeout(std::time::Duration::from_secs(2), limited.read_to_end(&mut buf)).await.is_err() {
                continue;
            }
            let Ok(msg) = serde_json::from_slice::<PlanReading>(&buf) else { continue };
            let state = app.state::<crate::commands::AppState>();
            // Every report counts as a check-in (at most one write a minute).
            let now = Utc::now();
            let seen_moved = {
                let conn = state.conn();
                let last = seen(&conn).ok().flatten().and_then(|s| DateTime::parse_from_rfc3339(&s).ok());
                let due = last.is_none_or(|t| now - t.with_timezone(&Utc) > Duration::seconds(60));
                if due {
                    let _ = mark_seen(&conn, now);
                }
                due
            };
            if seen_moved {
                let _ = app.emit("claude-plan-seen", now.to_rfc3339());
            }
            let Some(reading) = msg.sane(now) else { continue };
            let changed = {
                let conn = state.conn();
                let old = load(&conn).ok().flatten();
                let changed = old.as_ref().map(|o| (&o.five_hour, &o.seven_day)) != Some((&reading.five_hour, &reading.seven_day));
                // Keep `at` fresh at most once a minute when nothing moved.
                let stale = old
                    .and_then(|o| DateTime::parse_from_rfc3339(&o.at).ok())
                    .is_none_or(|t| Utc::now() - t.with_timezone(&Utc) > Duration::seconds(60));
                if changed || stale {
                    let _ = save(&conn, &reading);
                }
                changed || stale
            };
            if changed {
                let _ = app.emit("claude-plan", &reading);
            }
        }
    });
}

#[cfg(not(windows))]
pub fn listen(_app: tauri::AppHandle) {}

const KEY: &str = "claudePlan";

pub fn load(conn: &Connection) -> AppResult<Option<PlanReading>> {
    let raw: Option<String> =
        conn.query_row("SELECT value FROM settings WHERE key = ?1", params![KEY], |r| r.get(0)).optional()?;
    Ok(raw.and_then(|s| serde_json::from_str(&s).ok()))
}

pub fn save(conn: &Connection, r: &PlanReading) -> AppResult<()> {
    let v = serde_json::to_string(r).map_err(|e| AppError::Invalid(e.to_string()))?;
    conn.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![KEY, v],
    )?;
    Ok(())
}

pub fn forget(conn: &Connection) -> AppResult<()> {
    conn.execute("DELETE FROM settings WHERE key IN (?1, ?2)", params![KEY, SEEN])?;
    Ok(())
}

const SEEN: &str = "claudePlanSeen";
const SHOWN: &str = "claudePlanRow";

/// Whether the user added the Claude plan row. Kept apart from `forget`, so
/// disconnecting Claude Code leaves the row (and its Usage button) in place.
pub fn shown(conn: &Connection) -> AppResult<bool> {
    let raw: Option<String> =
        conn.query_row("SELECT value FROM settings WHERE key = ?1", params![SHOWN], |r| r.get(0)).optional()?;
    Ok(raw.as_deref() == Some("true"))
}

pub fn set_shown(conn: &Connection, on: bool) -> AppResult<()> {
    if on {
        conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, 'true') ON CONFLICT(key) DO UPDATE SET value = 'true'",
            params![SHOWN],
        )?;
    } else {
        conn.execute("DELETE FROM settings WHERE key = ?1", params![SHOWN])?;
    }
    Ok(())
}

/// When Claude Code last reported, figures or not.
pub fn seen(conn: &Connection) -> AppResult<Option<String>> {
    let raw: Option<String> =
        conn.query_row("SELECT value FROM settings WHERE key = ?1", params![SEEN], |r| r.get(0)).optional()?;
    Ok(raw.and_then(|s| serde_json::from_str(&s).ok()))
}

fn mark_seen(conn: &Connection, at: DateTime<Utc>) -> AppResult<()> {
    let v = serde_json::to_string(&at.to_rfc3339()).map_err(|e| AppError::Invalid(e.to_string()))?;
    conn.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![SEEN, v],
    )?;
    Ok(())
}

// ---- Claude Code's folder -------------------------------------------

fn config_dir() -> AppResult<PathBuf> {
    if let Some(d) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty()) {
        return Ok(PathBuf::from(d));
    }
    std::env::var_os("USERPROFILE")
        .map(|h| PathBuf::from(h).join(".claude"))
        .ok_or_else(|| AppError::Invalid("Can't find your user folder.".into()))
}

// ---- The Claude Code plugin -------------------------------------------------

const PLUGIN: &str = "see-bar-usage";
const PLUGIN_JS: &str = include_str!("claude_plugin.js");

/// Claude Code loads plugins in `<config>/skills/<name>` in every new session.
fn plugin_dir() -> AppResult<PathBuf> {
    Ok(config_dir()?.join("skills").join(PLUGIN))
}

fn our_exe() -> AppResult<String> {
    let exe = std::env::current_exe()?;
    let exe = exe.to_string_lossy().replace('\\', "/");
    Ok(exe.strip_prefix("//?/").unwrap_or(&exe).to_owned())
}

/// Path inside the plugin folder → contents.
fn plugin_files(exe: &str) -> AppResult<[(&'static str, String); 3]> {
    let text = |v: Value| serde_json::to_string_pretty(&v).map_err(|e| AppError::Invalid(e.to_string()));
    let manifest = text(json!({
        "name": PLUGIN,
        "version": env!("CARGO_PKG_VERSION"),
        "description": "Shows your Claude plan usage in the See Bar sidebar. Added by See Bar; disconnect it there.",
        "author": { "name": "See Bar" },
    }))?;
    let exe = serde_json::to_string(exe).map_err(|e| AppError::Invalid(e.to_string()))?;
    Ok([
        (".claude-plugin/plugin.json", manifest),
        ("hooks/hooks.json", text(json!({ "modules": ["./register.js"] }))?),
        ("hooks/register.js", PLUGIN_JS.replace("\"__SEE_BAR_EXE__\"", &exe)),
    ])
}

/// The folder holds See Bar's plugin (and not something of the user's).
fn plugin_is_ours(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join(".claude-plugin/plugin.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .is_some_and(|v| v.get("name").and_then(Value::as_str) == Some(PLUGIN))
}

fn write_plugin(dir: &Path, exe: &str) -> AppResult<()> {
    if dir.exists() && !plugin_is_ours(dir) {
        return Err(AppError::Invalid(format!("{} already holds something else, so See Bar won't change it.", dir.display())));
    }
    for (name, text) in plugin_files(exe)? {
        let path = dir.join(name);
        // Unchanged files stay untouched: running sessions reload on a save.
        if std::fs::read_to_string(&path).is_ok_and(|old| old == text) {
            continue;
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, text)?;
    }
    Ok(())
}

fn remove_plugin(dir: &Path) -> AppResult<()> {
    if plugin_is_ours(dir) {
        std::fs::remove_dir_all(dir)?;
    }
    Ok(())
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Link {
    /// See Bar's plugin is in Claude Code's skills folder.
    pub connected: bool,
}

pub fn link() -> AppResult<Link> {
    Ok(Link { connected: plugin_is_ours(&plugin_dir()?) })
}

pub fn connect() -> AppResult<Link> {
    write_plugin(&plugin_dir()?, &our_exe()?)?;
    link()
}

pub fn disconnect() -> AppResult<Link> {
    remove_plugin(&plugin_dir()?)?;
    link()
}

/// At start: brings an installed plugin up to this version. Only one that
/// points at this very exe, so a debug build never takes over the installed
/// app's.
pub fn upgrade() -> AppResult<()> {
    let exe = our_exe()?;
    let dir = plugin_dir()?;
    let quoted = serde_json::to_string(&exe).map_err(|e| AppError::Invalid(e.to_string()))?;
    if plugin_is_ours(&dir) && std::fs::read_to_string(dir.join("hooks/register.js")).is_ok_and(|s| s.contains(&quoted)) {
        write_plugin(&dir, &exe)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-19T20:00:00Z").unwrap().with_timezone(&Utc)
    }

    #[test]
    fn reads_rate_limits_and_prints_a_line() {
        let reset5 = now().timestamp() + 3600;
        let reset7 = now().timestamp() + 3 * 86400;
        let input = format!(
            r#"{{"model":{{"id":"claude-opus-5-5","display_name":"Opus 5.5"}},"workspace":{{"current_dir":"C:/x"}},
               "rate_limits":{{"five_hour":{{"used_percentage":23.4,"resets_at":{reset5}}},
                               "seven_day":{{"used_percentage":41,"resets_at":{reset7}}}}}}}"#
        );
        let (line, r) = parse_input(&input, now());
        assert_eq!(line, "Opus 5.5 · session 23% · week 41%");
        let r = r.unwrap();
        assert_eq!(r.five_hour.as_ref().unwrap().used_pct, 23.4);
        assert_eq!(r.five_hour.unwrap().resets_at.as_deref(), Some("2026-12-19T21:00:00+00:00"));
        assert_eq!(r.seven_day.unwrap().used_pct, 41.0);
    }

    #[test]
    fn no_rate_limits_means_no_reading() {
        let (line, r) = parse_input(r#"{"model":{"display_name":"Sonnet 5.5"}}"#, now());
        assert_eq!(line, "Sonnet 5.5");
        assert!(r.is_none());
        let (line, r) = parse_input("not json", now());
        assert_eq!(line, "See Bar");
        assert!(r.is_none());
    }

    #[test]
    fn values_from_the_pipe_are_clamped() {
        let r = PlanReading {
            five_hour: Some(PlanWindow { used_pct: 250.0, resets_at: Some("1999-01-01T00:00:00Z".into()) }),
            seven_day: Some(PlanWindow { used_pct: f64::NAN, resets_at: None }),
            at: "garbage".into(),
            model: None,
        }
        .sane(now())
        .unwrap();
        assert_eq!(r.five_hour.as_ref().unwrap().used_pct, 100.0);
        assert!(r.five_hour.unwrap().resets_at.is_none());
        assert!(r.seven_day.is_none());
        assert!(plausible(&r.at, now()));
    }

    #[test]
    fn plugin_is_written_and_removed_but_never_over_someone_elses() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("skills").join(PLUGIN);
        write_plugin(&dir, "C:/Users/a b/See Bar/see-bar.exe").unwrap();
        assert!(plugin_is_ours(&dir));
        let js = std::fs::read_to_string(dir.join("hooks/register.js")).unwrap();
        assert!(js.contains("\"C:/Users/a b/See Bar/see-bar.exe\""));
        assert!(!js.contains("__SEE_BAR_EXE__"));
        remove_plugin(&dir).unwrap();
        assert!(!dir.exists());

        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), "mine").unwrap();
        assert!(write_plugin(&dir, "x").is_err());
        remove_plugin(&dir).unwrap();
        assert!(dir.join("SKILL.md").exists());
    }

    #[test]
    fn readings_round_trip_through_settings() {
        let dir = tempfile::tempdir().unwrap();
        let conn = crate::db::open(&dir.path().join("vault.db")).unwrap();
        assert!(load(&conn).unwrap().is_none());
        let (_, r) = parse_input(
            &format!(r#"{{"rate_limits":{{"five_hour":{{"used_percentage":5,"resets_at":{}}}}}}}"#, now().timestamp() + 60),
            now(),
        );
        save(&conn, r.as_ref().unwrap()).unwrap();
        assert_eq!(load(&conn).unwrap(), r);
        mark_seen(&conn, now()).unwrap();
        assert_eq!(seen(&conn).unwrap().as_deref(), Some("2026-12-19T20:00:00+00:00"));
        assert!(!shown(&conn).unwrap());
        set_shown(&conn, true).unwrap();
        forget(&conn).unwrap();
        assert!(load(&conn).unwrap().is_none());
        assert!(seen(&conn).unwrap().is_none());
        assert!(shown(&conn).unwrap(), "disconnecting keeps the row");
        set_shown(&conn, false).unwrap();
        assert!(!shown(&conn).unwrap());
    }
}
