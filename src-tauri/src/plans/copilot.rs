//! GitHub Copilot allowance. GitHub documents `account.getQuota` for apps that
//! run the Copilot CLI through its SDK; this makes the same two calls the SDK
//! makes, over the CLI's stdin/stdout. No session is started, so it uses no
//! allowance. The CLI keeps its own sign-in; See Bar never sees it.

use super::cli::{self, Framing, Rpc, RpcError};
use super::{Group, Limit, Reading, future, short};
use chrono::{DateTime, NaiveDate, Utc};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[cfg(windows)]
pub fn find() -> Option<PathBuf> {
    cli::find("copilot", &[cli::env_dir("LOCALAPPDATA", r"Microsoft\WinGet\Links"), cli::env_dir("APPDATA", "npm")])
}

#[cfg(not(windows))]
pub fn find() -> Option<PathBuf> {
    cli::find("copilot", &[])
}

pub fn ask(exe: &Path, timeout: Duration) -> Result<Reading, String> {
    let inner = || -> Result<Value, RpcError> {
        // The SDK's own arguments.
        let args = ["--headless", "--no-auto-update", "--stdio"];
        let mut rpc = Rpc::start(exe, &args, Framing::Headers, timeout).map_err(RpcError::Broken)?;
        rpc.call("connect", json!({}))?;
        rpc.call("account.getQuota", json!({}))
    };
    match inner() {
        Ok(v) => parse(&v, Utc::now()),
        Err(RpcError::Broken(e)) => Err(format!("The Copilot CLI {e}.")),
        Err(RpcError::Refused(e)) => Err(explain(&e)),
    }
}

fn explain(why: &str) -> String {
    let w = why.to_ascii_lowercase();
    if w.contains("not authenticated") || w.contains("authenticate first") {
        "The Copilot CLI isn't signed in. Run copilot login in a terminal.".into()
    } else if w.contains("unhandled method") || w.contains("method not found") {
        "This Copilot CLI is too old to report your allowance. Update it.".into()
    } else {
        // "Request account.getQuota failed with message: …"
        let why = why.split_once("failed with message:").map_or(why, |(_, m)| m);
        format!("Copilot: {}", short(why, 160))
    }
}

pub fn parse(v: &Value, now: DateTime<Utc>) -> Result<Reading, String> {
    let snaps = v.get("quotaSnapshots").and_then(Value::as_object).ok_or("Copilot's answer wasn't in the expected form.")?;
    let mut keys: Vec<&String> = snaps.keys().collect();
    keys.sort_by_key(|k| (k.as_str() != "premium_interactions", k.as_str()));
    let mut unlimited = Vec::new();
    let mut groups = Vec::new();
    for k in keys.into_iter().take(8) {
        let q = &snaps[k];
        let name = quota_name(k);
        let entitled = q.get("entitlementRequests").and_then(Value::as_f64);
        if q.get("isUnlimitedEntitlement").and_then(Value::as_bool) == Some(true) || entitled == Some(-1.0) {
            unlimited.push(name);
            continue;
        }
        let Some(left) = q.get("remainingPercentage").and_then(Value::as_f64).filter(|p| p.is_finite()) else { continue };
        // Not part of this plan at all.
        if entitled == Some(0.0) && q.get("usedRequests").and_then(Value::as_f64) == Some(0.0) {
            continue;
        }
        groups.push(Group {
            name,
            limits: vec![Limit {
                window: "monthly".into(),
                used_pct: Some((100.0 - left).clamp(0.0, 100.0)),
                left: None,
                resets_at: q.get("resetDate").and_then(Value::as_str).and_then(|d| reset(d, now)),
            }],
        });
    }
    if groups.is_empty() && unlimited.is_empty() {
        return Err("Copilot reports no allowance for this account.".into());
    }
    let note = (!unlimited.is_empty()).then(|| format!("Unlimited on your plan: {}.", unlimited.join(", ")));
    Ok(Reading { groups, note, ..Default::default() })
}

/// A full timestamp or a plain date.
fn reset(s: &str, now: DateTime<Utc>) -> Option<String> {
    let t = DateTime::parse_from_rfc3339(s)
        .map(|t| t.timestamp())
        .or_else(|_| s.parse::<NaiveDate>().map(|d| d.and_time(chrono::NaiveTime::MIN).and_utc().timestamp()))
        .ok()?;
    future(t, now)
}

fn quota_name(k: &str) -> String {
    match k {
        "premium_interactions" => "Premium requests".into(),
        "chat" => "Chat".into(),
        "completions" => "Completions".into(),
        other => short(&other.replace('_', " "), 40),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        "2026-12-23T03:00:00Z".parse().unwrap()
    }

    #[test]
    fn premium_allowance_leads_and_unlimited_is_a_note() {
        let v = json!({"quotaSnapshots": {
            "chat": {"isUnlimitedEntitlement": true, "entitlementRequests": -1, "usedRequests": 0, "remainingPercentage": 100},
            "completions": {"isUnlimitedEntitlement": false, "entitlementRequests": 2000, "usedRequests": 500, "remainingPercentage": 75, "resetDate": "2027-01-01"},
            "premium_interactions": {"isUnlimitedEntitlement": false, "entitlementRequests": 300, "usedRequests": 90, "remainingPercentage": 70.0, "resetDate": "2027-01-01T00:00:00Z"}}});
        let r = parse(&v, now()).unwrap();
        assert_eq!(r.groups.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["Premium requests", "Completions"]);
        assert_eq!((r.groups[0].limits[0].window.as_str(), r.groups[0].limits[0].used_pct), ("monthly", Some(30.0)));
        for g in &r.groups {
            assert!(g.limits[0].resets_at.as_deref().unwrap().starts_with("2027-01-01T00:00:00"));
        }
        assert_eq!(r.note.as_deref(), Some("Unlimited on your plan: Chat."));
    }

    #[test]
    fn odd_answers() {
        assert!(parse(&json!({}), now()).is_err());
        assert!(parse(&json!({"quotaSnapshots": {}}), now()).unwrap_err().contains("no allowance"));
        let none = json!({"quotaSnapshots": {"premium_interactions": {"entitlementRequests": 0, "usedRequests": 0, "remainingPercentage": 0}}});
        assert!(parse(&none, now()).is_err(), "a plan without it isn't 100% used");
        let all = json!({"quotaSnapshots": {"chat": {"isUnlimitedEntitlement": true}}});
        assert!(parse(&all, now()).unwrap().groups.is_empty());
    }

    /// The first text is Copilot CLI 1.0.129's own.
    #[test]
    fn errors_say_what_to_do() {
        let e = explain("Request account.getQuota failed with message: Not authenticated. Please authenticate first.");
        assert!(e.contains("copilot login"), "{e}");
        assert_eq!(explain("Request account.getQuota failed with message: GitHub is down"), "Copilot: GitHub is down");
        assert!(explain("Unhandled method account.getQuota").contains("Update it"));
    }
}
