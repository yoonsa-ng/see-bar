//! Anthropic (A*, admin key). Verified against platform.claude.com, Dec 19
//! 2026: `GET /v1/organizations/analytics/cost` (beta
//! `analytics-usage-cost-2026-08-24`) with `x-api-key: <sk-ant-admin…>` and
//! `anthropic-version`. Query `starting_at`/`ending_at` (RFC 3339, ≤31 days),
//! `time_bucket_width=1d`, `order_by=time`, `limit` (≤1000), `page`. Rows carry
//! `starting_at` and `cost.amount`, a decimal string in **cents**. Data lands
//! within 4–24 h; `data_refreshed_at` marks where complete data ends.

use super::http::{self, Auth};
use super::{Adapter, FetchError, Reading, admin, iso};
use crate::vault::SecretKey;
use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;

pub struct Anthropic;

const HEADERS: &[(&str, &str)] = &[
    ("anthropic-version", "2026-10-21"),
    ("anthropic-beta", "analytics-usage-cost-2026-08-24"),
];

#[derive(Deserialize)]
struct Page {
    data: Vec<Row>,
    #[serde(default)]
    has_more: bool,
    next_page: Option<String>,
    data_refreshed_at: Option<String>,
}

#[derive(Deserialize)]
struct Row {
    starting_at: String,
    cost: Cost,
}

#[derive(Deserialize)]
struct Cost {
    amount: String,
}

impl Adapter for Anthropic {
    const ORIGIN: &'static str = "https://api.anthropic.com";

    async fn fetch(origin: &str, key: &SecretKey) -> Result<Reading, FetchError> {
        let now = Utc::now();
        let start = iso(admin::range_start(now));
        // Bucket ends round down to midnight; ask through tomorrow so today's
        // partial bucket is included.
        let tomorrow = now.date_naive().and_hms_opt(0, 0, 0).expect("midnight").and_utc() + Duration::days(1);
        let end = iso(tomorrow);
        let url = format!("{origin}/v1/organizations/analytics/cost");
        let bad = || FetchError::Parse("api.anthropic.com".into());
        let mut days: Vec<(DateTime<Utc>, f64)> = Vec::new();
        let mut refreshed = None;
        let mut page: Option<String> = None;
        for _ in 0..5 {
            let mut q: Vec<(&str, &str)> = vec![
                ("starting_at", &start),
                ("ending_at", &end),
                ("time_bucket_width", "1d"),
                ("order_by", "time"),
                ("limit", "1000"),
            ];
            if let Some(p) = &page {
                q.push(("page", p));
            }
            let p: Page = http::get_required_with(&url, Auth::Header("x-api-key", key, HEADERS), &q).await?;
            for r in p.data {
                let day = DateTime::parse_from_rfc3339(&r.starting_at).map_err(|_| bad())?.with_timezone(&Utc);
                let cents: f64 = r.cost.amount.trim().parse().map_err(|_| bad())?;
                days.push((day, cents / 100.0));
            }
            refreshed = refreshed.or(p.data_refreshed_at);
            if !p.has_more || p.next_page.is_none() {
                break;
            }
            page = p.next_page;
        }
        let mut r = admin::reading(&days, now, refreshed.clone());
        r.window.note = Some(match refreshed {
            Some(_) => "Anthropic cost data lags 4–24 hours; figures are complete up to the time shown.".into(),
            None => "Anthropic hasn't published cost data for this range yet.".into(),
        });
        Ok(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::testserver::{Reply, serve};

    #[tokio::test]
    async fn cents_to_dollars_with_headers() {
        let today = iso(Utc::now().date_naive().and_hms_opt(0, 0, 0).unwrap().and_utc()).replace(".000Z", "Z");
        let body = format!(
            r#"{{"data":[{{"starting_at":"{today}","ending_at":"x","group":{{}},"cost":{{"amount":"41280.000000","list_amount":"51600.000000","currency":"USD","requests":null}}}}],
               "has_more":false,"next_page":null,"data_refreshed_at":"2026-12-19T08:00:00Z"}}"#
        );
        let srv = serve(vec![("/v1/organizations/analytics/cost", Reply::ok(&body))]);
        let r = Anthropic::fetch(&srv.origin, &SecretKey::new("sk-ant-admin01-FAKEFAKE0007".into())).await.unwrap();
        assert_eq!(r.window.today, Some(412.80));
        assert_eq!(r.window.complete_through.as_deref(), Some("2026-12-19T08:00:00Z"));
        assert_eq!(srv.auth_headers(), vec!["sk-ant-admin01-FAKEFAKE0007"]);
        let p = &srv.paths()[0];
        assert!(p.contains("time_bucket_width=1d") && p.contains("order_by=time"), "{p}");
    }

    #[tokio::test]
    async fn inference_key_refused() {
        let srv = serve(vec![("/v1/organizations/analytics/cost", Reply::status(401))]);
        let e = Anthropic::fetch(&srv.origin, &SecretKey::new("sk-ant-api03-FAKEFAKE0008".into())).await.unwrap_err();
        assert!(e.is_rejected());
    }
}
