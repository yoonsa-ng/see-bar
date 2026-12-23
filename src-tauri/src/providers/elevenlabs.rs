//! ElevenLabs (B, credits). Verified against elevenlabs.io/docs, Dec 19 2026.
//! `GET /v1/user/subscription` with `xi-api-key`: `character_count` used of
//! `character_limit` this period, resetting at `next_character_count_reset_unix`.
//! ElevenLabs bills in credits, so figures are credits, not money. Use over
//! time is derived from snapshots (the usage endpoint is deprecated); the
//! period reset reads as a top-up and is excluded.

use super::http::{self, Auth};
use super::{Adapter, FetchError, LeftKind, Reading, UsageWindow};
use crate::vault::SecretKey;
use chrono::DateTime;
use serde::Deserialize;

pub struct ElevenLabs;

/// The pseudo-currency the panel formats as a count, not money.
pub const CREDITS: &str = "credits";

#[derive(Deserialize)]
struct Subscription {
    tier: Option<String>,
    character_count: f64,
    character_limit: f64,
    next_character_count_reset_unix: Option<i64>,
    status: Option<String>,
    current_overage: Option<Overage>,
}

#[derive(Deserialize)]
struct Overage {
    amount: Option<String>,
    currency: Option<String>,
}

impl Adapter for ElevenLabs {
    const ORIGIN: &'static str = "https://api.elevenlabs.io";

    async fn fetch(origin: &str, key: &SecretKey) -> Result<Reading, FetchError> {
        let s: Subscription =
            http::get_required_with(&format!("{origin}/v1/user/subscription"), Auth::Header("xi-api-key", key, &[]), &[])
                .await?;
        let left = (s.character_limit - s.character_count).max(0.0);
        let reset = s
            .next_character_count_reset_unix
            .and_then(|t| DateTime::from_timestamp(t, 0))
            .map(|t| format!("on {}", t.format("%b %-d")));

        let mut notes = vec![format!(
            "{} of {} credits used this period{}.",
            group(s.character_count),
            group(s.character_limit),
            s.tier.as_deref().map(|t| format!(" ({t} plan)")).unwrap_or_default()
        )];
        if let Some(o) = &s.current_overage {
            let amount: f64 = o.amount.as_deref().and_then(|a| a.parse().ok()).unwrap_or(0.0);
            if amount > 0.0 {
                notes.push(format!(
                    "Usage-based overage so far: {amount:.2} {}.",
                    o.currency.as_deref().unwrap_or("usd").to_uppercase()
                ));
            }
        }
        if let Some(st) = s.status.as_deref().filter(|s| !matches!(*s, "active" | "free" | "trialing")) {
            notes.push(format!("Subscription status: {}.", st.replace('_', " ")));
        }

        Ok(Reading {
            balance: Some(left),
            currency: CREDITS.into(),
            window: UsageWindow {
                left_kind: LeftKind::Limit,
                limit: Some(s.character_limit),
                limit_reset: reset,
                note: Some(notes.join(" ")),
                ..Default::default()
            },
        })
    }
}

/// 12345 → "12,345".
fn group(v: f64) -> String {
    let n = v.round() as i64;
    let s = n.abs().to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 { format!("-{out}") } else { out }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::testserver::{Reply, serve};

    #[tokio::test]
    async fn credits_left_of_the_period_limit() {
        // The docs' example, trimmed to the fields read here.
        let srv = serve(vec![(
            "/v1/user/subscription",
            Reply::ok(
                r#"{"tier":"starter","character_count":1000,"character_limit":10000,"status":"active",
                    "current_overage":{"amount":"0","currency":"usd"},"next_character_count_reset_unix":1738356858,
                    "voice_limit":10,"open_invoices":[]}"#,
            ),
        )]);
        let r = ElevenLabs::fetch(&srv.origin, &SecretKey::new("sk_FAKEFAKEFAKE0051".into())).await.unwrap();
        assert_eq!(r.balance, Some(9000.0));
        assert_eq!(r.currency, CREDITS);
        assert_eq!(r.window.left_kind, LeftKind::Limit);
        assert_eq!(r.window.limit, Some(10000.0));
        assert_eq!(r.window.limit_reset.as_deref(), Some("on Jan 31"));
        assert!(r.window.note.as_deref().unwrap().contains("1,000 of 10,000 credits used"));
        assert_eq!(srv.auth_headers(), vec!["sk_FAKEFAKEFAKE0051"]);
    }

    #[tokio::test]
    async fn refused_key_is_rejected() {
        let srv = serve(vec![("/v1/user/subscription", Reply::status(401))]);
        let e = ElevenLabs::fetch(&srv.origin, &SecretKey::new("sk_FAKEFAKEFAKE0052".into())).await.unwrap_err();
        assert!(e.is_rejected());
    }

    #[test]
    fn grouping() {
        assert_eq!(group(0.0), "0");
        assert_eq!(group(999.0), "999");
        assert_eq!(group(1000.0), "1,000");
        assert_eq!(group(1234567.0), "1,234,567");
    }
}
