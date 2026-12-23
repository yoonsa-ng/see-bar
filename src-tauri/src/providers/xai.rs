//! xAI (A*, management key). Verified against docs.grok.com, Dec 19 2026.
//! Base `https://management-api.x.ai`, `Authorization: Bearer <management key>`.
//! - `GET /auth/management-keys/validation` → `scope`, `scopeId` (team id for
//!   team-scoped keys; deprecated `teamId` as fallback).
//! - `GET /v1/billing/teams/{team}/prepaid/balance` → `changes[]` and `total`,
//!   "USD cents" as strings. Purchases are negative and spend positive, so the
//!   credit left is −total.
//! - `POST /v1/billing/teams/{team}/usage` with an `analyticsRequest`: daily
//!   `usd` sums ("cost in USD") in `timeSeries[].dataPoints[]`.

use super::http::{self, Auth};
use super::{Adapter, FetchError, LeftKind, Reading, admin};
use crate::vault::SecretKey;
use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;
use serde_json::json;

pub struct Xai;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Validation {
    scope: Option<String>,
    scope_id: Option<String>,
    team_id: Option<String>,
}

#[derive(Deserialize)]
struct Balance {
    total: Option<Val>,
}

#[derive(Deserialize)]
struct Val {
    val: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Usage {
    #[serde(default)]
    time_series: Vec<Series>,
    #[serde(default)]
    limit_reached: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Series {
    #[serde(default)]
    data_points: Vec<Point>,
}

#[derive(Deserialize)]
struct Point {
    timestamp: String,
    #[serde(default)]
    values: Vec<f64>,
}

const HOST: &str = "management-api.x.ai";

impl Adapter for Xai {
    const ORIGIN: &'static str = "https://management-api.x.ai";

    async fn fetch(origin: &str, key: &SecretKey) -> Result<Reading, FetchError> {
        let bad = || FetchError::Parse(HOST.into());
        let v: Validation = http::get_required(&format!("{origin}/auth/management-keys/validation"), key, &[]).await?;
        let team = match v.scope.as_deref() {
            Some("SCOPE_TEAM") => v.scope_id,
            _ => v.team_id.filter(|t| !t.is_empty()),
        }
        .ok_or(FetchError::Parse(HOST.into()))?;
        let team = team.trim().to_owned();
        if team.is_empty() || !team.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return Err(bad());
        }

        let b: Balance = http::get_required(&format!("{origin}/v1/billing/teams/{team}/prepaid/balance"), key, &[]).await?;
        let cents: f64 = match b.total {
            Some(t) => t.val.trim().parse().map_err(|_| bad())?,
            None => 0.0,
        };

        let now = Utc::now();
        let start = admin::range_start(now);
        let end = now.date_naive().and_hms_opt(0, 0, 0).expect("midnight").and_utc() + Duration::days(1);
        let fmt = |t: DateTime<Utc>| t.format("%Y-%m-%d %H:%M:%S").to_string();
        let body = json!({
            "analyticsRequest": {
                "timeRange": { "startTime": fmt(start), "endTime": fmt(end), "timezone": "Etc/GMT" },
                "timeUnit": "TIME_UNIT_DAY",
                "values": [{ "name": "usd", "aggregation": "AGGREGATION_SUM" }],
                "groupBy": [],
                "filters": []
            }
        });
        let u: Usage =
            http::post_required_with(&format!("{origin}/v1/billing/teams/{team}/usage"), Auth::Bearer(key), &body).await?;
        let mut days: Vec<(DateTime<Utc>, f64)> = Vec::new();
        for p in u.time_series.iter().flat_map(|s| &s.data_points) {
            let day = DateTime::parse_from_rfc3339(&p.timestamp).map_err(|_| bad())?.with_timezone(&Utc);
            days.push((day, p.values.first().copied().unwrap_or(0.0)));
        }

        let mut r = admin::reading(&days, now, None);
        r.balance = Some(-cents / 100.0);
        r.window.left_kind = LeftKind::Balance;
        let mut notes = vec!["Team-wide prepaid credit and spend, read with the management key.".to_owned()];
        if u.limit_reached {
            notes.push("xAI capped the usage query; figures may be incomplete.".into());
        }
        r.window.note = Some(notes.join(" "));
        Ok(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::testserver::{Reply, serve};

    const TEAM: &str = "65c1e471-205f-4566-9c5a-07198bcdf4ce";

    #[tokio::test]
    async fn balance_is_negated_cents_and_usage_sums_days() {
        let today = Utc::now().date_naive().and_hms_opt(0, 0, 0).unwrap().and_utc().format("%Y-%m-%dT%H:%M:%SZ");
        let usage = format!(
            r#"{{"timeSeries":[{{"group":[],"groupLabels":[],"dataPoints":[{{"timestamp":"{today}","values":[0.75973725]}}]}}],"limitReached":false}}"#
        );
        let srv = serve(vec![
            (
                "/auth/management-keys/validation",
                Reply::ok(&format!(r#"{{"apiKeyId":"k","teamId":"{TEAM}","scope":"SCOPE_TEAM","scopeId":"{TEAM}"}}"#)),
            ),
            (
                // $10 bought, $2.50 spent → $7.50 left.
                "/v1/billing/teams/65c1e471-205f-4566-9c5a-07198bcdf4ce/prepaid/balance",
                Reply::ok(r#"{"changes":[{"changeOrigin":"PURCHASE","amount":{"val":"-1000"}},{"changeOrigin":"SPEND","amount":{"val":"250"}}],"total":{"val":"-750"}}"#),
            ),
            ("/v1/billing/teams/65c1e471-205f-4566-9c5a-07198bcdf4ce/usage", Reply::ok(&usage)),
        ]);
        let r = Xai::fetch(&srv.origin, &SecretKey::new("xai-mgmt-FAKEFAKE0041".into())).await.unwrap();
        assert_eq!(r.balance, Some(7.5));
        assert_eq!(r.window.left_kind, LeftKind::Balance);
        assert!((r.window.today.unwrap() - 0.75973725).abs() < 1e-12);
        assert!(r.window.org_wide);
        let body = &srv.bodies()[0];
        assert!(body.contains("TIME_UNIT_DAY") && body.contains("\"usd\"") && body.contains("Etc/GMT"), "{body}");
        assert_eq!(srv.auth_headers(), vec!["Bearer xai-mgmt-FAKEFAKE0041"]);
    }

    #[tokio::test]
    async fn inference_key_refused() {
        let srv = serve(vec![("/auth/management-keys/validation", Reply::status(401))]);
        let e = Xai::fetch(&srv.origin, &SecretKey::new("xai-FAKEFAKEFAKE0042".into())).await.unwrap_err();
        assert!(e.is_rejected());
    }
}
