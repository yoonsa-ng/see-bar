//! Antigravity plan limits. The official Antigravity CLI answers
//! `agy -p "/usage" --output-format json` with the account's quota, for the
//! desktop app and the CLI alike. That starts no agent turn, spends no quota
//! and leaves no conversation behind. See Bar runs the unmodified CLI and
//! reads what it prints; it never touches Antigravity's sign-in token.

use super::cli;
use super::{Group, Limit, Reading, short};
use chrono::{DateTime, Duration, Utc};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Where the official installer puts it, else PATH.
#[cfg(windows)]
pub fn find() -> Option<PathBuf> {
    cli::find("agy", &[cli::env_dir("LOCALAPPDATA", r"agy\bin")])
}

#[cfg(not(windows))]
pub fn find() -> Option<PathBuf> {
    cli::find("agy", &[])
}

pub fn ask(exe: &Path, timeout: std::time::Duration) -> Result<Reading, String> {
    // A check shouldn't also change the user's install.
    let envs = [("AGY_CLI_DISABLE_AUTO_UPDATE", "true")];
    let o = cli::run(exe, &["-p", "/usage", "--output-format", "json"], &envs, timeout)
        .map_err(|e| format!("The Antigravity CLI {e}."))?;
    if o.out.trim().is_empty() {
        let signed_out = o.err.to_ascii_lowercase().contains("authentication required");
        return Err(explain(if signed_out { "authentication required" } else { o.last_error() }));
    }
    Ok(Reading { groups: parse(&o.out, Utc::now())?, ..Default::default() })
}

/// Parses the JSON result; Err is a message for the row.
fn parse(out: &str, now: DateTime<Utc>) -> Result<Vec<Group>, String> {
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

    #[test]
    fn runs_the_cli_and_gives_up_on_a_hung_one() {
        let dir = std::env::temp_dir().join(format!("see-bar-agy-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = |name: &str, bat: &str, sh: &str| cli::script(&dir, name, bat, sh);
        let secs = std::time::Duration::from_secs;
        std::fs::write(dir.join("a.json"), REAL).unwrap();
        // Only answers the exact, quota-free call.
        let ok = script(
            "ok",
            r#"if "%1 %2 %3 %4"=="-p /usage --output-format json" type "%~dp0a.json""#,
            r#"[ "$*" = "-p /usage --output-format json" ] && cat "$(dirname "$0")/a.json""#,
        );
        assert_eq!(ask(&ok, secs(20)).unwrap().groups.len(), 2);
        let out = script(
            "out",
            "echo Error: authentication required 1>&2\r\nexit /b 1",
            "echo Error: authentication required >&2; exit 1",
        );
        assert!(ask(&out, secs(20)).unwrap_err().contains("isn't signed in"));
        let hung = script("hung", "ping -n 6 127.0.0.1 >nul", "sleep 5");
        let t = std::time::Instant::now();
        assert!(ask(&hung, secs(1)).unwrap_err().contains("in time"));
        assert!(t.elapsed() < secs(4));
        assert!(ask(&dir.join("gone.exe"), secs(1)).unwrap_err().contains("couldn't be started"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
