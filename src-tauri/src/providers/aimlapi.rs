//! AI/ML API (Class A). Verified against docs.aimlapi.com, Dec 19 2026:
//! - `GET /v2/billing` — account `current_balance` (USD), `currency`.
//! - `GET /v2/usage?period=7d` — this key's exact `spend` (USD) over the last
//!   7 days; `?start=..&end=..` for an explicit window (≤ 92 days).
//! `/v1/billing/balance` is deprecated and not used.

use super::http;
use super::{Adapter, FetchError, LeftKind, Reading, UsageWindow, iso, week_start};
use crate::vault::SecretKey;
use serde::Deserialize;

pub struct AimlApi;

#[derive(Deserialize)]
struct Billing {
    current_balance: f64,
    #[serde(default)]
    currency: Option<String>,
}

#[derive(Deserialize)]
struct Usage {
    spend: f64,
}

impl Adapter for AimlApi {
    const ORIGIN: &'static str = "https://api.aimlapi.com";

    async fn fetch(origin: &str, key: &SecretKey) -> Result<Reading, FetchError> {
        let b: Billing = http::get_required(&format!("{origin}/v2/billing"), key, &[]).await?;
        let now = chrono::Utc::now();
        let monday = week_start(now);
        let usage_url = format!("{origin}/v2/usage");

        // Usage is secondary: a failure here keeps the balance and says why.
        let rolling = http::get_required::<Usage>(&usage_url, key, &[("period", "7d")]).await;
        let (start, end) = (iso(monday), iso(now));
        let week = if now > monday {
            http::get_required::<Usage>(&usage_url, key, &[("start", start.as_str()), ("end", end.as_str())])
                .await
                .map(|u| u.spend)
        } else {
            Ok(0.0)
        };
        let note = match (&rolling, &week) {
            (Err(e), _) | (_, Err(e)) => Some(format!("Usage figures unavailable: {e}")),
            _ => None,
        };

        Ok(Reading {
            balance: Some(b.current_balance),
            currency: b.currency.unwrap_or_else(|| "USD".into()),
            window: UsageWindow {
                left_kind: LeftKind::Balance,
                rolling7: rolling.ok().map(|u| u.spend),
                calendar_week: week.ok(),
                week_start: Some(start),
                note,
                ..Default::default()
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::testserver::{Reply, serve};

    fn key() -> SecretKey {
        SecretKey::new("aiml-FAKEFAKEFAKE0002".into())
    }

    #[tokio::test]
    async fn balance_and_both_windows() {
        let srv = serve(vec![
            ("/v2/billing", Reply::ok(r#"{"current_balance":12.34,"currency":"USD"}"#)),
            ("/v2/usage", Reply::ok(r#"{"api_key_prefix":null,"start":"x","end":"y","spend":1.5,"currency":"USD","requests":9}"#)),
        ]);
        let r = AimlApi::fetch(&srv.origin, &key()).await.unwrap();
        assert_eq!(r.balance, Some(12.34));
        assert_eq!(r.currency, "USD");
        assert_eq!(r.window.rolling7, Some(1.5));
        assert!(r.window.calendar_week.is_some());
        assert_eq!(r.window.note, None);
        let paths = srv.paths();
        assert!(paths.iter().any(|p| p == "/v2/usage?period=7d"), "{paths:?}");
        assert!(paths.iter().any(|p| p.starts_with("/v2/usage?start=") && p.contains("&end=")), "{paths:?}");
    }

    #[tokio::test]
    async fn usage_failure_keeps_balance() {
        let srv = serve(vec![
            ("/v2/billing", Reply::ok(r#"{"current_balance":3,"currency":"USD"}"#)),
            ("/v2/usage", Reply::status(500)),
        ]);
        let r = AimlApi::fetch(&srv.origin, &key()).await.unwrap();
        assert_eq!(r.balance, Some(3.0));
        assert_eq!(r.window.rolling7, None);
        assert!(r.window.note.unwrap().contains("500"));
    }

    #[tokio::test]
    async fn rejected_key() {
        let srv = serve(vec![("/v2/billing", Reply::status(401))]);
        assert!(AimlApi::fetch(&srv.origin, &key()).await.unwrap_err().is_rejected());
    }
}
