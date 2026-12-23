//! Cloudflare (A, any API token). Verified against developers.cloudflare.com/api
//! and live refusals, Dec 23 2026. What a token shows depends on what it may
//! read, so each part is optional:
//! - `GET /user/tokens/verify` proves a user token. Account-owned tokens fail
//!   it, so for those a `/accounts` or `/zones` answer is the proof.
//! - AI Gateway Read: `…/ai-gateway/billing/credit-balance` (US cents) and
//!   `…/usage-history` (USD per day).
//! - Billing Read: `…/billable-usage`, one row per product per day.
//! A DNS or zone token reads neither: valid, with nothing to show.

use super::http::{self, Got};
use super::{Adapter, FetchError, LeftKind, Reading, UsageWindow, admin};
use crate::vault::SecretKey;
use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;
use serde::de::DeserializeOwned;

pub struct Cloudflare;

#[derive(Deserialize)]
struct Answer<T> {
    result: Option<T>,
}

#[derive(Deserialize)]
struct Token {
    status: String,
}

#[derive(Deserialize)]
struct Account {
    id: String,
}

#[derive(Deserialize)]
struct Credit {
    balance: f64,
    first_topup_success: Option<bool>,
}

#[derive(Deserialize)]
struct History {
    #[serde(default)]
    history: Vec<Window>,
}

#[derive(Deserialize)]
struct Window {
    aggregated_value: f64,
    start_time: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Charge {
    billed_cost: f64,
    billing_currency: String,
    /// RFC 3339.
    charge_period_start: String,
}

#[derive(Deserialize)]
struct Info {
    covered: bool,
}

/// `None` when this token or account may not read `url`. Outages still fail,
/// so the last good figures stay on the row.
async fn maybe<T: DeserializeOwned>(url: &str, key: &SecretKey, query: &[(&str, &str)]) -> Result<Option<T>, FetchError> {
    match http::get::<Answer<T>>(url, key, query).await {
        Ok(Got::Ok(a)) => Ok(a.result),
        Ok(Got::Forbidden(_)) | Err(FetchError::Provider(400..=499)) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Metered charges by day, or `None` when they can't be read. The range must
/// contain the billing cycle's anchor day, and 31 days always does.
async fn charges(base: &str, key: &SecretKey, now: DateTime<Utc>) -> Result<Option<Vec<Charge>>, FetchError> {
    let day = |t: DateTime<Utc>| t.format("%Y-%m-%d").to_string();
    let (from, to) = (day(now - Duration::days(31)), day(now));
    let url = format!("{base}/billable-usage");
    let Some(rows) = maybe::<Vec<Charge>>(&url, key, &[("from", &from), ("to", &to)]).await? else {
        return Ok(None);
    };
    // Nothing used, or an account this API doesn't cover: only one is $0.
    if rows.is_empty() && !maybe::<Info>(&format!("{url}/info"), key, &[]).await?.is_some_and(|i| i.covered) {
        return Ok(None);
    }
    Ok(Some(rows))
}

fn amount(v: f64, currency: &str) -> String {
    if currency == "USD" { format!("${v:.2}") } else { format!("{v:.2} {currency}") }
}

impl Adapter for Cloudflare {
    const ORIGIN: &'static str = "https://api.cloudflare.com";

    async fn fetch(origin: &str, key: &SecretKey) -> Result<Reading, FetchError> {
        let api = format!("{origin}/client/v4");
        let refused = match http::get::<Answer<Token>>(&format!("{api}/user/tokens/verify"), key, &[]).await {
            Ok(Got::Ok(a)) if a.result.as_ref().is_some_and(|t| t.status == "active") => None,
            Ok(Got::Ok(_)) => return Err(FetchError::Rejected(401)),
            Ok(Got::Forbidden(s)) => Some(s),
            // Not shaped like a token at all.
            Err(FetchError::Provider(400)) => return Err(FetchError::Rejected(400)),
            Err(e) => return Err(e),
        };
        let accounts: Option<Vec<Account>> = maybe(&format!("{api}/accounts"), key, &[("per_page", "50")]).await?;
        if let Some(status) = refused {
            let zones = format!("{api}/zones");
            if accounts.is_none() && maybe::<Vec<serde_json::Value>>(&zones, key, &[("per_page", "5")]).await?.is_none() {
                return Err(FetchError::Rejected(status));
            }
        }

        let now = Utc::now();
        let since = admin::range_start(now).timestamp_millis().to_string();
        let mut credits: Option<f64> = None;
        let mut ai_days = Vec::new();
        let mut costs: Option<Vec<Charge>> = None;
        for a in accounts.unwrap_or_default().iter().take(10) {
            let base = format!("{api}/accounts/{}", a.id);
            let billing = format!("{base}/ai-gateway/billing");
            if let Some(c) = maybe::<Credit>(&format!("{billing}/credit-balance"), key, &[]).await? {
                // An account that never bought credits isn't "$0 left".
                if c.balance != 0.0 || c.first_topup_success == Some(true) {
                    credits = Some(credits.unwrap_or(0.0) + c.balance / 100.0);
                    let q = [("value_grouping_window", "day"), ("start_time", since.as_str())];
                    let h: Option<History> = maybe(&format!("{billing}/usage-history"), key, &q).await?;
                    for w in h.map(|h| h.history).unwrap_or_default() {
                        let start = DateTime::from_timestamp(w.start_time, 0).ok_or_else(|| FetchError::Parse("api.cloudflare.com".into()))?;
                        ai_days.push((start, w.aggregated_value));
                    }
                }
            }
            if let Some(c) = charges(&base, key, now).await? {
                costs.get_or_insert_default().extend(c);
            }
        }

        let spend = costs.map(|rows| {
            let currency = rows.first().map_or_else(|| "USD".to_owned(), |r| r.billing_currency.clone());
            let mut days = Vec::new();
            for r in rows.iter().filter(|r| r.billing_currency == currency) {
                let at = DateTime::parse_from_rfc3339(&r.charge_period_start).map_err(|_| FetchError::Parse("api.cloudflare.com".into()))?;
                days.push((at.to_utc(), r.billed_cost));
            }
            Ok::<_, FetchError>(Reading { currency, ..admin::reading(&days, now, None) })
        });
        Ok(match (credits, spend.transpose()?) {
            (Some(left), spend) => {
                let mut r = admin::reading(&ai_days, now, None);
                r.balance = Some(left);
                r.window.left_kind = LeftKind::Balance;
                r.window.note =
                    spend.map(|s| format!("Cloudflare usage charges this month: {}.", amount(s.window.month.unwrap_or(0.0), &s.currency)));
                r
            }
            (None, Some(mut r)) => {
                r.window.note = Some("Usage charges only. Fixed plan fees aren't included.".into());
                r
            }
            (None, None) => Reading {
                balance: None,
                currency: "USD".into(),
                window: UsageWindow {
                    left_kind: LeftKind::None,
                    note: Some("Valid token. It can't read billing, so there is no usage to show.".into()),
                    ..Default::default()
                },
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::testserver::{Reply, serve};

    const VERIFY: &str = "/client/v4/user/tokens/verify";
    const ACCOUNTS: &str = "/client/v4/accounts";
    const ZONES: &str = "/client/v4/zones";
    const CREDIT: &str = "/client/v4/accounts/acc1/ai-gateway/billing/credit-balance";
    const HISTORY: &str = "/client/v4/accounts/acc1/ai-gateway/billing/usage-history";
    const USAGE: &str = "/client/v4/accounts/acc1/billable-usage";
    const INFO: &str = "/client/v4/accounts/acc1/billable-usage/info";
    const ACTIVE: &str = r#"{"success":true,"result":{"id":"t","status":"active"}}"#;
    const ONE: &str = r#"{"success":true,"result":[{"id":"acc1","name":"FAKE"}]}"#;

    async fn ask(routes: Vec<(&'static str, Reply)>) -> Result<Reading, FetchError> {
        let srv = serve(routes);
        Cloudflare::fetch(&srv.origin, &SecretKey::new("cfut_FAKEFAKEFAKE0071".into())).await
    }

    fn charge(cost: f64) -> String {
        let at = Utc::now().format("%Y-%m-%dT00:00:00Z");
        format!(r#"{{"BilledCost":{cost},"BillingCurrency":"USD","ChargePeriodStart":"{at}","ServiceName":"Workers"}}"#)
    }

    #[tokio::test]
    async fn a_dns_token_is_valid_with_nothing_to_show() {
        for accounts in [ONE, r#"{"success":true,"result":[]}"#] {
            let r = ask(vec![
                (VERIFY, Reply::ok(ACTIVE)),
                (ACCOUNTS, Reply::ok(accounts)),
                (CREDIT, Reply::status(403)),
                (USAGE, Reply::status(401)),
            ])
            .await
            .unwrap();
            assert_eq!((r.balance, r.window.left_kind, r.window.month), (None, LeftKind::None, None));
            assert!(r.window.note.unwrap().contains("Valid token"));
        }
    }

    #[tokio::test]
    async fn an_account_owned_dns_token_is_proved_by_its_zones() {
        let r = ask(vec![(VERIFY, Reply::status(401)), (ACCOUNTS, Reply::status(403)), (ZONES, Reply::ok(r#"{"result":[]}"#))]).await;
        assert_eq!(r.unwrap().window.left_kind, LeftKind::None);
    }

    #[tokio::test]
    async fn bad_tokens_are_refused() {
        let all = |s| vec![(VERIFY, Reply::status(s)), (ACCOUNTS, Reply::status(403)), (ZONES, Reply::status(403))];
        assert!(ask(all(401)).await.unwrap_err().is_rejected());
        assert!(ask(all(400)).await.unwrap_err().is_rejected());
        let off = r#"{"result":{"id":"t","status":"disabled"}}"#;
        assert!(ask(vec![(VERIFY, Reply::ok(off))]).await.unwrap_err().is_rejected());
    }

    #[tokio::test]
    async fn billing_read_shows_the_months_charges() {
        let r = ask(vec![
            (VERIFY, Reply::ok(ACTIVE)),
            (ACCOUNTS, Reply::ok(ONE)),
            // Never bought AI credits.
            (CREDIT, Reply::ok(r#"{"result":{"balance":0,"has_default_payment_method":true}}"#)),
            (USAGE, Reply::ok(&format!(r#"{{"result":[{},{}]}}"#, charge(0.75), charge(1.5)))),
        ])
        .await
        .unwrap();
        assert_eq!((r.window.left_kind, r.window.month, r.balance), (LeftKind::Budget, Some(2.25), None));
        assert_eq!(r.window.today, Some(2.25));
    }

    #[tokio::test]
    async fn no_rows_is_zero_only_when_the_account_is_covered() {
        for (covered, month) in [(true, Some(0.0)), (false, None)] {
            let r = ask(vec![
                (VERIFY, Reply::ok(ACTIVE)),
                (ACCOUNTS, Reply::ok(ONE)),
                (USAGE, Reply::ok(r#"{"result":[]}"#)),
                (INFO, Reply::ok(&format!(r#"{{"result":{{"covered":{covered},"subscriptions":[]}}}}"#))),
            ])
            .await
            .unwrap();
            assert_eq!(r.window.month, month);
        }
    }

    #[tokio::test]
    async fn ai_credits_lead_and_charges_become_a_note() {
        let today = Utc::now().date_naive().and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp();
        let r = ask(vec![
            (VERIFY, Reply::ok(ACTIVE)),
            (ACCOUNTS, Reply::ok(ONE)),
            (CREDIT, Reply::ok(r#"{"result":{"balance":1250.5,"first_topup_success":true}}"#)),
            (HISTORY, Reply::ok(&format!(r#"{{"result":{{"history":[{{"id":"a","aggregated_value":0.4,"start_time":{today},"end_time":{}}}]}}}}"#, today + 86400))),
            (USAGE, Reply::ok(&format!(r#"{{"result":[{}]}}"#, charge(3.0)))),
        ])
        .await
        .unwrap();
        assert!((r.balance.unwrap() - 12.505).abs() < 1e-9);
        assert_eq!((r.window.left_kind, r.window.rolling7), (LeftKind::Balance, Some(0.4)));
        assert!(r.window.note.unwrap().contains("$3.00"));
    }

    #[tokio::test]
    async fn an_outage_is_an_error_not_an_empty_row() {
        let r = ask(vec![(VERIFY, Reply::ok(ACTIVE)), (ACCOUNTS, Reply::ok(ONE)), (CREDIT, Reply::status(503))]).await;
        assert_eq!(r.unwrap_err(), FetchError::Provider(503));
    }
}
