//! DeepSeek (Class B). Verified against api-docs.deepseek.com, Dec 19 2026:
//! `GET /user/balance` returns `is_available` and `balance_infos[]`, each with
//! `currency` (CNY or USD) and string amounts `total_balance`,
//! `granted_balance`, `topped_up_balance`. There is no usage API, so weekly
//! use is derived from balance snapshots, with top-ups excluded.

use super::http;
use super::{Adapter, FetchError, LeftKind, Reading, UsageWindow};
use crate::vault::SecretKey;
use serde::Deserialize;

pub struct DeepSeek;

#[derive(Deserialize)]
struct Balance {
    #[serde(default)]
    is_available: bool,
    #[serde(default)]
    balance_infos: Vec<Info>,
}

#[derive(Deserialize)]
struct Info {
    currency: String,
    total_balance: String,
}

impl Adapter for DeepSeek {
    const ORIGIN: &'static str = "https://api.deepseek.com";

    async fn fetch(origin: &str, key: &SecretKey) -> Result<Reading, FetchError> {
        let b: Balance = http::get_required(&format!("{origin}/user/balance"), key, &[]).await?;
        // One currency per row: USD when present, else the first. Never a
        // silent conversion.
        let info = b
            .balance_infos
            .iter()
            .find(|i| i.currency.eq_ignore_ascii_case("USD"))
            .or_else(|| b.balance_infos.first())
            .ok_or_else(|| FetchError::Parse("api.deepseek.com".into()))?;
        let balance: f64 = info.total_balance.trim().parse().map_err(|_| FetchError::Parse("api.deepseek.com".into()))?;
        let others: Vec<String> = b
            .balance_infos
            .iter()
            .filter(|i| !std::ptr::eq(*i, info))
            .map(|i| format!("{} {}", i.total_balance, i.currency))
            .collect();
        let mut notes = Vec::new();
        if !others.is_empty() {
            notes.push(format!("Also holds {}.", others.join(", ")));
        }
        if !b.is_available {
            notes.push("DeepSeek reports the balance is too low for API calls.".into());
        }
        Ok(Reading {
            balance: Some(balance),
            currency: info.currency.to_ascii_uppercase(),
            window: UsageWindow {
                left_kind: LeftKind::Balance,
                note: (!notes.is_empty()).then(|| notes.join(" ")),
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
        SecretKey::new("sk-FAKEFAKEFAKE0004".into())
    }

    #[tokio::test]
    async fn cny_balance_as_strings() {
        let srv = serve(vec![(
            "/user/balance",
            Reply::ok(r#"{"is_available":true,"balance_infos":[{"currency":"CNY","total_balance":"110.00","granted_balance":"10.00","topped_up_balance":"100.00"}]}"#),
        )]);
        let r = DeepSeek::fetch(&srv.origin, &key()).await.unwrap();
        assert_eq!((r.balance, r.currency.as_str()), (Some(110.0), "CNY"));
        assert_eq!(r.window.note, None);
    }

    #[tokio::test]
    async fn prefers_usd_and_mentions_the_rest() {
        let srv = serve(vec![(
            "/user/balance",
            Reply::ok(r#"{"is_available":false,"balance_infos":[{"currency":"CNY","total_balance":"5.00","granted_balance":"0","topped_up_balance":"5.00"},{"currency":"USD","total_balance":"2.50","granted_balance":"0","topped_up_balance":"2.50"}]}"#),
        )]);
        let r = DeepSeek::fetch(&srv.origin, &key()).await.unwrap();
        assert_eq!((r.balance, r.currency.as_str()), (Some(2.5), "USD"));
        let note = r.window.note.unwrap();
        assert!(note.contains("5.00 CNY") && note.contains("too low"), "{note}");
    }

    #[tokio::test]
    async fn rejected() {
        let srv = serve(vec![("/user/balance", Reply::status(401))]);
        assert!(DeepSeek::fetch(&srv.origin, &key()).await.unwrap_err().is_rejected());
    }
}
