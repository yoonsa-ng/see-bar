//! OpenRouter (Class A). Verified against openrouter.ai docs, Dec 19 2026:
//! - `GET /api/v1/key` — per-key `limit`, `limit_remaining`, `limit_reset`,
//!   `usage` (all-time), `usage_daily`, `usage_weekly` (current UTC week,
//!   Mon–Sun), `usage_monthly`, all USD. Works with an ordinary key.
//! - `GET /api/v1/credits` — account `total_credits` / `total_usage`; needs a
//!   management key, ordinary keys get 403. Tried only when the key is uncapped.

use super::http::{self, Got};
use super::{Adapter, FetchError, LeftKind, Reading, UsageWindow, iso, week_start};
use crate::vault::SecretKey;
use serde::Deserialize;

pub struct OpenRouter;

#[derive(Deserialize)]
struct Envelope<T> {
    data: T,
}

#[derive(Deserialize)]
struct KeyInfo {
    limit: Option<f64>,
    limit_remaining: Option<f64>,
    limit_reset: Option<String>,
    usage: Option<f64>,
    usage_daily: Option<f64>,
    usage_weekly: Option<f64>,
    usage_monthly: Option<f64>,
}

#[derive(Deserialize)]
struct Credits {
    total_credits: f64,
    total_usage: f64,
}

impl Adapter for OpenRouter {
    const ORIGIN: &'static str = "https://openrouter.ai";

    async fn fetch(origin: &str, key: &SecretKey) -> Result<Reading, FetchError> {
        let k: Envelope<KeyInfo> = http::get_required(&format!("{origin}/api/v1/key"), key, &[]).await?;
        let k = k.data;
        let now = chrono::Utc::now();

        let (balance, left_kind, note) = if let Some(rem) = k.limit_remaining {
            (Some(rem), LeftKind::Limit, None)
        } else {
            // Uncapped key: the account balance, if this key may see it.
            match http::get::<Envelope<Credits>>(&format!("{origin}/api/v1/credits"), key, &[]).await {
                Ok(Got::Ok(c)) => (Some(c.data.total_credits - c.data.total_usage), LeftKind::Balance, None),
                // Out of reach just now is not "not allowed": keep the last figures.
                Err(e) if !e.is_rejected() => return Err(e),
                Ok(Got::Forbidden(_)) | Err(_) => (
                    None,
                    LeftKind::None,
                    Some("No spending cap on this key, and OpenRouter shows the account balance only to a management key.".to_owned()),
                ),
            }
        };

        Ok(Reading {
            balance,
            currency: "USD".into(),
            window: UsageWindow {
                left_kind,
                rolling7: None,
                calendar_week: k.usage_weekly,
                week_start: Some(iso(week_start(now))),
                cumulative: k.usage,
                today: k.usage_daily,
                month: k.usage_monthly,
                limit: k.limit,
                limit_reset: k.limit_reset,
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

    const KEY: &str = r#"{"data":{"label":"sk-or-v1-abc...","limit":50,"limit_remaining":17.5,"limit_reset":"monthly",
        "include_byok_in_limit":false,"usage":32.5,"usage_daily":0.25,"usage_weekly":4.75,"usage_monthly":12.0,
        "byok_usage":0,"byok_usage_daily":0,"byok_usage_weekly":0,"byok_usage_monthly":0,"is_free_tier":false}}"#;

    fn key() -> SecretKey {
        SecretKey::new("sk-or-v1-FAKEFAKEFAKE0001".into())
    }

    #[tokio::test]
    async fn capped_key_reports_limit_remaining() {
        let srv = serve(vec![("/api/v1/key", Reply::ok(KEY))]);
        let r = OpenRouter::fetch(&srv.origin, &key()).await.unwrap();
        assert_eq!(r.balance, Some(17.5));
        assert_eq!(r.window.left_kind, LeftKind::Limit);
        assert_eq!(r.window.calendar_week, Some(4.75));
        assert_eq!(r.window.cumulative, Some(32.5));
        assert_eq!(r.window.limit, Some(50.0));
        assert_eq!(srv.auth_headers(), vec!["Bearer sk-or-v1-FAKEFAKEFAKE0001"]);
    }

    #[tokio::test]
    async fn uncapped_key_without_management_scope() {
        let uncapped = KEY.replace(r#""limit":50,"limit_remaining":17.5"#, r#""limit":null,"limit_remaining":null"#);
        let srv = serve(vec![("/api/v1/key", Reply::ok(&uncapped)), ("/api/v1/credits", Reply::status(403))]);
        let r = OpenRouter::fetch(&srv.origin, &key()).await.unwrap();
        assert_eq!(r.balance, None);
        assert_eq!(r.window.left_kind, LeftKind::None);
        assert!(r.window.note.is_some());
    }

    #[tokio::test]
    async fn credits_out_of_reach_is_an_error() {
        let uncapped = KEY.replace(r#""limit":50,"limit_remaining":17.5"#, r#""limit":null,"limit_remaining":null"#);
        let srv = serve(vec![("/api/v1/key", Reply::ok(&uncapped)), ("/api/v1/credits", Reply::status(502))]);
        assert_eq!(OpenRouter::fetch(&srv.origin, &key()).await.unwrap_err(), FetchError::Provider(502));
    }

    #[tokio::test]
    async fn uncapped_key_with_account_credits() {
        let uncapped = KEY.replace(r#""limit":50,"limit_remaining":17.5"#, r#""limit":null,"limit_remaining":null"#);
        let srv = serve(vec![
            ("/api/v1/key", Reply::ok(&uncapped)),
            ("/api/v1/credits", Reply::ok(r#"{"data":{"total_credits":100,"total_usage":25.5}}"#)),
        ]);
        let r = OpenRouter::fetch(&srv.origin, &key()).await.unwrap();
        assert_eq!(r.balance, Some(74.5));
        assert_eq!(r.window.left_kind, LeftKind::Balance);
    }

    #[tokio::test]
    async fn rejected_key() {
        let srv = serve(vec![("/api/v1/key", Reply::status(401))]);
        let e = OpenRouter::fetch(&srv.origin, &key()).await.unwrap_err();
        assert!(e.is_rejected());
    }

    #[tokio::test]
    async fn server_errors_and_garbage() {
        let srv = serve(vec![("/api/v1/key", Reply::status(502))]);
        assert_eq!(OpenRouter::fetch(&srv.origin, &key()).await.unwrap_err(), FetchError::Provider(502));
        let srv = serve(vec![("/api/v1/key", Reply::ok("<html>oops</html>"))]);
        assert!(matches!(OpenRouter::fetch(&srv.origin, &key()).await.unwrap_err(), FetchError::Parse(_)));
    }
}
