//! MiniMax M Plan / Token Plan (P). Verified against
//! platform.minimax.io/docs/m-plan/usage-rules, Dec 22 2026.
//! `GET /backend/account/token_plan/remains_percent` with the plan's own API
//! key: 5-hour and weekly use as text percents. Errors come as HTTP 200 with
//! a `base_resp.status_code`.

use super::http;
use super::{Adapter, FetchError, Reading, plan_reading};
use crate::plans::{Limit, future};
use crate::vault::SecretKey;
use chrono::Utc;
use serde::Deserialize;

pub struct MiniMax;

#[derive(Deserialize)]
struct Answer {
    #[serde(default)]
    model_remains: Vec<Pool>,
    base_resp: Option<Base>,
}

#[derive(Deserialize)]
struct Base {
    status_code: i64,
}

#[derive(Deserialize)]
struct Pool {
    current_interval_used_percent: Option<String>,
    current_interval_total_percent: Option<String>,
    current_interval_status: Option<i64>,
    end_time: Option<i64>,
    current_weekly_used_percent: Option<String>,
    current_weekly_total_percent: Option<String>,
    current_weekly_status: Option<i64>,
    weekly_end_time: Option<i64>,
}

/// `current_*_status` when the plan has no such window.
const NO_LIMIT: i64 = 3;

fn percent(s: Option<&str>) -> Option<f64> {
    s?.trim().trim_end_matches('%').trim().parse::<f64>().ok().filter(|p| p.is_finite() && *p >= 0.0)
}

fn limit(window: &str, used: Option<&str>, total: Option<&str>, status: Option<i64>, end_ms: Option<i64>) -> Option<Limit> {
    if status == Some(NO_LIMIT) {
        return None;
    }
    let used = percent(used)? / percent(total).filter(|t| *t > 0.0).unwrap_or(100.0) * 100.0;
    Some(Limit {
        window: window.into(),
        used_pct: Some(used.clamp(0.0, 100.0)),
        left: None,
        resets_at: end_ms.filter(|_| used > 0.0).and_then(|t| future(t / 1000, Utc::now())),
    })
}

impl Adapter for MiniMax {
    const ORIGIN: &'static str = "https://api.minimax.io";

    async fn fetch(origin: &str, key: &SecretKey) -> Result<Reading, FetchError> {
        let a: Answer = http::get_required(&format!("{origin}/backend/account/token_plan/remains_percent"), key, &[]).await?;
        match a.base_resp.map_or(0, |b| b.status_code) {
            0 => {}
            1016 => return Err(FetchError::Rejected(1016)),
            // A pay-as-you-go key, or one from another group.
            1003 => return Err(FetchError::NoPlan("MiniMax")),
            _ => return Err(FetchError::Parse("api.minimax.io".into())),
        }
        let p = a.model_remains.into_iter().next().ok_or(FetchError::NoPlan("MiniMax"))?;
        plan_reading(
            [
                limit("5h", p.current_interval_used_percent.as_deref(), p.current_interval_total_percent.as_deref(), p.current_interval_status, p.end_time),
                limit("weekly", p.current_weekly_used_percent.as_deref(), p.current_weekly_total_percent.as_deref(), p.current_weekly_status, p.weekly_end_time),
            ],
            "api.minimax.io",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::testserver::{Reply, serve};

    const PATH: &str = "/backend/account/token_plan/remains_percent";

    fn key() -> SecretKey {
        SecretKey::new("sk-cp-FAKEFAKEFAKE0062".into())
    }

    async fn ask(body: &str) -> Result<Reading, FetchError> {
        let srv = serve(vec![(PATH, Reply::ok(body))]);
        MiniMax::fetch(&srv.origin, &key()).await
    }

    #[tokio::test]
    async fn the_docs_example() {
        let end = (Utc::now().timestamp() + 3600) * 1000;
        let r = ask(&format!(
            r#"{{"model_remains":[{{"model_name":"general","current_interval_used_percent":"8%","current_interval_total_percent":"100%",
                "current_interval_status":1,"end_time":{end},"remains_time":1553506,"current_weekly_used_percent":"19%",
                "current_weekly_total_percent":"100%","current_weekly_status":1,"weekly_end_time":{end},"weekly_remains_time":1}}],
                "base_resp":{{"status_code":0,"status_msg":"success"}}}}"#
        ))
        .await
        .unwrap();
        let l = r.window.limits;
        assert_eq!((l[0].window.as_str(), l[0].used_pct), ("5h", Some(8.0)));
        assert_eq!((l[1].window.as_str(), l[1].used_pct), ("weekly", Some(19.0)));
        assert!(l[0].resets_at.is_some());
    }

    #[tokio::test]
    async fn weekly_only_plan_and_a_raised_total() {
        let r = ask(
            r#"{"model_remains":[{"current_interval_used_percent":"0%","current_interval_status":3,
                "current_weekly_used_percent":"150%","current_weekly_total_percent":"200%","current_weekly_status":1}],"base_resp":{"status_code":0}}"#,
        )
        .await
        .unwrap();
        assert_eq!(r.window.limits.len(), 1);
        assert_eq!(r.window.limits[0].used_pct, Some(75.0));
    }

    #[tokio::test]
    async fn errors_inside_a_200() {
        assert!(ask(r#"{"base_resp":{"status_code":1016,"status_msg":"invalid api key"}}"#).await.unwrap_err().is_rejected());
        let e = ask(r#"{"base_resp":{"status_code":1003,"status_msg":"not allowed"}}"#).await.unwrap_err();
        assert!(e.to_string().contains("no active MiniMax plan"), "{e}");
        assert!(ask(r#"{"base_resp":{"status_code":0},"model_remains":[]}"#).await.is_err());
    }
}
