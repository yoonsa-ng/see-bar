//! Codex plan limits. OpenAI documents `codex app-server` as the interface for
//! other apps: JSON-RPC on stdin/stdout, where `account/rateLimits/read`
//! returns the ChatGPT plan's limits. No thread is started, so it uses no
//! quota. Codex keeps its own sign-in; See Bar never sees it.

use super::cli::{self, Framing, Rpc, RpcError};
use super::{Group, Limit, Reading, future, short};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// PATH first (npm, winget), the standalone installer's folder, a copy the
/// desktop app kept for itself, then the one inside the Store app.
#[cfg(windows)]
pub fn find() -> Option<PathBuf> {
    cli::find("codex", &[cli::env_dir("LOCALAPPDATA", r"Programs\OpenAI\Codex\bin"), cli::env_dir("APPDATA", "npm")])
        .or_else(|| cli::newest_in(cli::env_dir("LOCALAPPDATA", r"OpenAI\Codex\bin"), "codex.exe"))
        .or_else(|| cli::in_store_app("OpenAI.Codex_2p2nqsd0c76g0", r"app\resources\codex.exe"))
}

#[cfg(not(windows))]
pub fn find() -> Option<PathBuf> {
    // The Codex app carries the program inside it.
    let app = |dir: Option<PathBuf>| dir.map(|d| d.join("Codex.app/Contents/Resources"));
    cli::find("codex", &[]).or_else(|| cli::find("codex", &[app(Some("/Applications".into())), app(cli::env_dir("HOME", "Applications"))]))
}

pub fn ask(exe: &Path, timeout: Duration) -> Result<Reading, String> {
    let inner = || -> Result<Value, RpcError> {
        let mut rpc = Rpc::start(exe, &["app-server"], Framing::Lines, timeout).map_err(RpcError::Broken)?;
        rpc.call(
            "initialize",
            json!({"clientInfo": {"name": "see_bar", "title": "See Bar", "version": env!("CARGO_PKG_VERSION")}}),
        )?;
        rpc.notify("initialized")?;
        rpc.call("account/rateLimits/read", Value::Null)
    };
    match inner() {
        Ok(v) => parse(&v, Utc::now()),
        Err(RpcError::Broken(e)) => Err(format!("Codex {e}.")),
        Err(RpcError::Refused(e)) => Err(explain(&e)),
    }
}

fn explain(why: &str) -> String {
    let w = why.to_ascii_lowercase();
    if w.contains("chatgpt authentication required") {
        "Codex is signed in with an API key, which has no plan limits. Sign in to Codex with ChatGPT.".into()
    } else if w.contains("authentication required") || w.contains("not logged in") || w.contains("sign in") {
        "Codex isn't signed in. Open Codex, or run codex login in a terminal, and sign in with ChatGPT.".into()
    } else if w.contains("unknown variant") || w.contains("method not found") {
        "This Codex version is too old to report limits. Update Codex.".into()
    } else {
        format!("Codex: {}", short(why, 160))
    }
}

pub fn parse(v: &Value, now: DateTime<Utc>) -> Result<Reading, String> {
    let main = v.get("rateLimits");
    // Per-limit view when there is one; the single view repeats one of them.
    let by_id: Vec<(&str, &Value)> = v
        .get("rateLimitsByLimitId")
        .and_then(Value::as_object)
        .map(|m| m.iter().map(|(k, v)| (k.as_str(), v)).collect())
        .unwrap_or_default();
    let mut snaps = if by_id.is_empty() { main.map(|m| ("codex", m)).into_iter().collect() } else { by_id };
    // The shared Codex limit leads.
    snaps.sort_by_key(|(id, _)| *id != "codex");
    let groups: Vec<Group> = snaps
        .iter()
        .take(6)
        .filter_map(|(id, s)| {
            let limits: Vec<Limit> = ["primary", "secondary"]
                .iter()
                .filter_map(|w| window(s.get(w)?, now))
                .chain(spend_cap(s.get("individualLimit"), now))
                .collect();
            let name = s.get("limitName").and_then(Value::as_str).filter(|n| !n.trim().is_empty()).unwrap_or(id);
            let name = if name == "codex" { "Codex".into() } else { short(name, 40) };
            (!limits.is_empty()).then_some(Group { name, limits })
        })
        .collect();
    if groups.is_empty() {
        return Err("Codex reports no limits for this account.".into());
    }
    let first = snaps.first().map(|(_, s)| *s);
    let field = |k: &str| first.and_then(|s| s.get(k)).or_else(|| main?.get(k)).filter(|v| !v.is_null());
    let mut notes = Vec::new();
    if let Some(p) = field("planType").and_then(Value::as_str).filter(|p| *p != "unknown") {
        notes.push(format!("ChatGPT plan: {}.", plan_name(p)));
    }
    if let Some(c) = field("credits").filter(|c| c.get("hasCredits").and_then(Value::as_bool) == Some(true)) {
        match (c.get("unlimited").and_then(Value::as_bool), c.get("balance").and_then(Value::as_str)) {
            (Some(true), _) => notes.push("Extra credits: unlimited.".into()),
            (_, Some(b)) => notes.push(format!("Extra credits left: {}.", short(b, 20))),
            _ => {}
        }
    }
    match v.pointer("/rateLimitResetCredits/availableCount").and_then(Value::as_i64) {
        Some(1) => notes.push("You have 1 limit reset to use in Codex.".into()),
        Some(n) if n > 1 => notes.push(format!("You have {n} limit resets to use in Codex.")),
        _ => {}
    }
    Ok(Reading { groups, note: (!notes.is_empty()).then(|| notes.join(" ")), ..Default::default() })
}

fn window(w: &Value, now: DateTime<Utc>) -> Option<Limit> {
    let used = w.get("usedPercent")?.as_f64()?.clamp(0.0, 100.0);
    let mins = w.get("windowDurationMins").and_then(Value::as_i64);
    Some(Limit {
        window: mins.map_or_else(|| "limit".into(), window_name),
        used_pct: Some(used),
        left: None,
        resets_at: w.get("resetsAt").and_then(Value::as_i64).filter(|_| used > 0.0).and_then(|t| future(t, now)),
    })
}

/// A business account's monthly spend cap.
fn spend_cap(c: Option<&Value>, now: DateTime<Utc>) -> Option<Limit> {
    let c = c?;
    if c.get("limit").and_then(Value::as_str) == Some("unlimited") {
        return None;
    }
    let used = (100.0 - c.get("remainingPercent")?.as_f64()?).clamp(0.0, 100.0);
    Some(Limit {
        window: "spend cap".into(),
        used_pct: Some(used),
        left: None,
        resets_at: c.get("resetsAt").and_then(Value::as_i64).and_then(|t| future(t, now)),
    })
}

fn window_name(mins: i64) -> String {
    match mins {
        300 => "5h".into(),
        10_080 => "weekly".into(),
        // 28–31 days.
        40_320..=44_640 => "monthly".into(),
        m if m >= 1440 && m % 1440 == 0 => format!("{} days", m / 1440),
        m if m >= 60 && m % 60 == 0 => format!("{} h", m / 60),
        m => format!("{m} min"),
    }
}

/// OpenAI's plan ids, as a person would write them.
fn plan_name(id: &str) -> String {
    match id {
        "prolite" | "promax" | "pro" => "Pro".into(),
        "self_serve_business_prolite" | "self_serve_business_usage_based" | "team" => "Business".into(),
        other => {
            let s = short(&other.replace('_', " "), 30);
            let mut c = s.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        "2026-12-23T03:00:00Z".parse().unwrap()
    }

    #[test]
    fn plus_plan_with_two_windows() {
        let t = now().timestamp();
        let v = json!({
            "rateLimits": {"limitId": "codex", "primary": {"usedPercent": 25, "windowDurationMins": 300, "resetsAt": t + 3600}},
            "rateLimitsByLimitId": {
                "codex_other": {"limitId": "codex_other", "limitName": "GPT-6 Luna", "primary": {"usedPercent": 0, "windowDurationMins": 60, "resetsAt": t + 60}, "secondary": null},
                "codex": {"limitId": "codex", "limitName": null, "planType": "plus",
                    "primary": {"usedPercent": 25, "windowDurationMins": 300, "resetsAt": t + 3600},
                    "secondary": {"usedPercent": 60, "windowDurationMins": 10080, "resetsAt": t + 90000},
                    "credits": {"hasCredits": true, "unlimited": false, "balance": "12.5"}}
            },
            "rateLimitResetCredits": {"availableCount": 2, "credits": null}
        });
        let r = parse(&v, now()).unwrap();
        assert_eq!(r.groups.len(), 2);
        assert_eq!(r.groups[0].name, "Codex");
        let l = &r.groups[0].limits;
        assert_eq!((l[0].window.as_str(), l[0].used_pct), ("5h", Some(25.0)));
        assert_eq!((l[1].window.as_str(), l[1].used_pct), ("weekly", Some(60.0)));
        assert!(l[0].resets_at.as_deref().unwrap().starts_with("2026-12-23T04:00:00"));
        assert_eq!(r.groups[1].name, "GPT-6 Luna");
        assert_eq!((r.groups[1].limits[0].window.as_str(), &r.groups[1].limits[0].resets_at), ("1 h", &None));
        assert_eq!(r.note.as_deref(), Some("ChatGPT plan: Plus. Extra credits left: 12.5. You have 2 limit resets to use in Codex."));
    }

    /// The docs' own example, and a Pro plan, which has no 5-hour window.
    #[test]
    fn single_view_and_weekly_only() {
        let v = json!({"rateLimits": {"limitId": "codex", "limitName": null,
            "primary": {"usedPercent": 31, "windowDurationMins": 15, "resetsAt": 1730948100}, "secondary": null}});
        let r = parse(&v, now()).unwrap();
        assert_eq!(r.groups[0].limits.len(), 1);
        assert_eq!(r.groups[0].limits[0].window, "15 min");
        assert_eq!(r.groups[0].limits[0].resets_at, None, "a reset long past isn't shown");
        assert_eq!(r.note, None);
        let v = json!({"rateLimits": {"planType": "promax", "primary": {"usedPercent": 101, "windowDurationMins": 10080, "resetsAt": null}}});
        let r = parse(&v, now()).unwrap();
        assert_eq!((r.groups[0].limits[0].window.as_str(), r.groups[0].limits[0].used_pct), ("weekly", Some(100.0)));
        assert_eq!(r.note.as_deref(), Some("ChatGPT plan: Pro."));
    }

    #[test]
    fn business_spend_cap_and_nothing_at_all() {
        let t = now().timestamp();
        let v = json!({"rateLimits": {"primary": null, "secondary": null, "individualLimit":
            {"unit": "usd", "used": "30.00", "limit": "100.00", "remainingPercent": 70, "resetsAt": t + 86400}}});
        assert_eq!(parse(&v, now()).unwrap().groups[0].limits[0].used_pct, Some(30.0));
        let v = json!({"rateLimits": {"primary": null, "individualLimit": {"used": "3", "limit": "unlimited", "remainingPercent": 100, "resetsAt": t}}});
        assert!(parse(&v, now()).unwrap_err().contains("no limits"));
        assert!(parse(&Value::Null, now()).is_err());
    }

    /// The first two texts are Codex 0.180.0's own.
    #[test]
    fn errors_say_what_to_do() {
        assert!(explain("codex account authentication required to read rate limits").contains("isn't signed in"));
        assert!(explain("chatgpt authentication required to read rate limits").contains("API key"));
        assert!(explain("Invalid request: unknown variant `account/rateLimits/read`").contains("Update Codex"));
        assert_eq!(explain("backend\n down"), "Codex: backend down");
    }
}
