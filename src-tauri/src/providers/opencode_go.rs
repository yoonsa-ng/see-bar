//! OpenCode Go (P). Verified against opencode.ai/docs/go, Dec 22 2026.
//! `GET /inference/go/v1/usage` with the Go key returns one meter per limit:
//! rolling (5 hours), weekly and monthly, as percent used.

use super::http::{self, Got};
use super::{Adapter, FetchError, Reading, plan_reading};
use crate::plans::{Limit, future};
use crate::vault::SecretKey;
use chrono::{DateTime, Utc};
use serde::Deserialize;

pub struct OpenCodeGo;

#[derive(Deserialize)]
struct Answer {
    usage: Meters,
}

#[derive(Deserialize)]
struct Meters {
    rolling: Option<Meter>,
    weekly: Option<Meter>,
    monthly: Option<Meter>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Meter {
    percent: f64,
    resets_at: Option<String>,
}

impl Adapter for OpenCodeGo {
    const ORIGIN: &'static str = "https://opencode.ai";

    async fn fetch(origin: &str, key: &SecretKey) -> Result<Reading, FetchError> {
        let a: Answer = match http::get(&format!("{origin}/inference/go/v1/usage"), key, &[]).await? {
            Got::Ok(a) => a,
            // The docs: 403 is a good key without an active Go subscription.
            Got::Forbidden(403) => return Err(FetchError::NoPlan("OpenCode Go")),
            Got::Forbidden(s) => return Err(FetchError::Rejected(s)),
        };
        let now = Utc::now();
        let limit = |window: &str, m: Option<Meter>| {
            m.map(|m| Limit {
                window: window.into(),
                used_pct: Some(m.percent.clamp(0.0, 100.0)),
                left: None,
                // An unstarted window "resets" five hours from any moment.
                resets_at: m
                    .resets_at
                    .filter(|_| m.percent > 0.0)
                    .and_then(|t| DateTime::parse_from_rfc3339(&t).ok())
                    .and_then(|t| future(t.timestamp(), now)),
            })
        };
        let u = a.usage;
        plan_reading([limit("5h", u.rolling), limit("weekly", u.weekly), limit("monthly", u.monthly)], "opencode.ai")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::LeftKind;
    use crate::providers::testserver::{Reply, serve};

    const PATH: &str = "/inference/go/v1/usage";

    fn key() -> SecretKey {
        SecretKey::new("sk-FAKEFAKEFAKE0061".into())
    }

    #[tokio::test]
    async fn three_meters() {
        let soon = (Utc::now() + chrono::Duration::hours(2)).to_rfc3339();
        let body = format!(
            r#"{{"usage":{{"rolling":{{"status":"ok","percent":0,"resetsAt":"{soon}"}},
                "weekly":{{"status":"rate-limited","percent":100,"resetsAt":"{soon}"}},
                "monthly":{{"status":"ok","percent":50,"resetsAt":"2020-12-01T00:00:00.000Z"}}}}}}"#
        );
        let srv = serve(vec![(PATH, Reply::ok(&body))]);
        let r = OpenCodeGo::fetch(&srv.origin, &key()).await.unwrap();
        assert_eq!((r.balance, r.window.left_kind), (None, LeftKind::None));
        let l = &r.window.limits;
        assert_eq!(l.iter().map(|l| (l.window.as_str(), l.used_pct.unwrap())).collect::<Vec<_>>(), [("5h", 0.0), ("weekly", 100.0), ("monthly", 50.0)]);
        assert_eq!(l[0].resets_at, None, "not started");
        assert!(l[1].resets_at.is_some());
        assert_eq!(l[2].resets_at, None, "long past");
        assert_eq!(srv.auth_headers(), vec!["Bearer sk-FAKEFAKEFAKE0061"]);
    }

    #[tokio::test]
    async fn no_subscription_is_not_a_bad_key() {
        let srv = serve(vec![(PATH, Reply::status(403))]);
        let e = OpenCodeGo::fetch(&srv.origin, &key()).await.unwrap_err();
        assert!(e.to_string().contains("no active OpenCode Go plan"), "{e}");
        let srv = serve(vec![(PATH, Reply::status(401))]);
        assert!(OpenCodeGo::fetch(&srv.origin, &key()).await.unwrap_err().is_rejected());
        let srv = serve(vec![(PATH, Reply::ok(r#"{"usage":{}}"#))]);
        assert!(OpenCodeGo::fetch(&srv.origin, &key()).await.is_err());
    }
}
