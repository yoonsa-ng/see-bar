//! OpenAI (A*, admin key). Verified against the OpenAI API reference, Dec 19
//! 2026: `GET /v1/organization/costs` with an Admin key (Bearer), query
//! `start_time` (unix s), `bucket_width=1d`, `limit` (1–180), `page`; returns
//! `data[]` buckets with `start_time` and `results[].amount.value` (USD),
//! `has_more`, `next_page`. Ordinary project keys are refused.

use super::http;
use super::{Adapter, FetchError, Reading, admin};
use crate::vault::SecretKey;
use chrono::{DateTime, Utc};
use serde::Deserialize;

pub struct OpenAi;

#[derive(Deserialize)]
struct Page {
    data: Vec<Bucket>,
    #[serde(default)]
    has_more: bool,
    next_page: Option<String>,
}

#[derive(Deserialize)]
struct Bucket {
    start_time: i64,
    #[serde(default)]
    results: Vec<Result_>,
}

#[derive(Deserialize)]
struct Result_ {
    amount: Option<Amount>,
}

#[derive(Deserialize)]
struct Amount {
    value: f64,
}

impl Adapter for OpenAi {
    const ORIGIN: &'static str = "https://api.openai.com";

    async fn fetch(origin: &str, key: &SecretKey) -> Result<Reading, FetchError> {
        let now = Utc::now();
        let start = admin::range_start(now).timestamp().to_string();
        let url = format!("{origin}/v1/organization/costs");
        let mut days: Vec<(DateTime<Utc>, f64)> = Vec::new();
        let mut page: Option<String> = None;
        for _ in 0..5 {
            let mut q: Vec<(&str, &str)> = vec![("start_time", &start), ("bucket_width", "1d"), ("limit", "60")];
            if let Some(p) = &page {
                q.push(("page", p));
            }
            let p: Page = http::get_required(&url, key, &q).await?;
            for b in p.data {
                let day = DateTime::from_timestamp(b.start_time, 0).ok_or_else(|| FetchError::Parse("api.openai.com".into()))?;
                days.push((day, b.results.iter().filter_map(|r| r.amount.as_ref()).map(|a| a.value).sum()));
            }
            if !p.has_more || p.next_page.is_none() {
                break;
            }
            page = p.next_page;
        }
        Ok(admin::reading(&days, now, None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::LeftKind;
    use crate::providers::testserver::{Reply, serve};

    #[tokio::test]
    async fn sums_daily_buckets() {
        let today = Utc::now().date_naive().and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp();
        let body = format!(
            r#"{{"object":"page","data":[
              {{"object":"bucket","start_time":{today},"end_time":{},"results":[
                {{"object":"organization.costs.result","amount":{{"value":0.054,"currency":"usd"}},"line_item":null,"project_id":null}},
                {{"object":"organization.costs.result","amount":{{"value":1.0,"currency":"usd"}},"line_item":null,"project_id":null}}]}}],
              "has_more":false,"next_page":null}}"#,
            today + 86400
        );
        let srv = serve(vec![("/v1/organization/costs", Reply::ok(&body))]);
        let r = OpenAi::fetch(&srv.origin, &SecretKey::new("sk-admin-FAKEFAKE0005".into())).await.unwrap();
        assert_eq!(r.window.left_kind, LeftKind::Budget);
        assert!((r.window.today.unwrap() - 1.054).abs() < 1e-9);
        assert!(r.window.org_wide);
        assert!(srv.paths()[0].contains("bucket_width=1d"));
        assert_eq!(srv.auth_headers(), vec!["Bearer sk-admin-FAKEFAKE0005"]);
    }

    #[tokio::test]
    async fn project_key_refused() {
        let srv = serve(vec![("/v1/organization/costs", Reply::status(403))]);
        let e = OpenAi::fetch(&srv.origin, &SecretKey::new("sk-proj-FAKEFAKE0006".into())).await.unwrap_err();
        assert!(e.is_rejected());
    }
}
