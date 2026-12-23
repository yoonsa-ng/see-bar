//! Provider adapters. Each Class A adapter turns one key into a
//! `Reading`: what is left plus the usage windows the provider reports. All
//! provider HTTP happens here, in Rust; the webview never talks to a provider.

mod admin;
mod aimlapi;
mod anthropic;
mod cloudflare;
mod deepseek;
mod elevenlabs;
mod http;
mod minimax;
mod openai;
mod opencode_go;
mod openrouter;
mod xai;
#[cfg(test)]
pub(crate) mod testserver;

pub use http::FetchError;

use crate::plans::Limit;
use crate::vault::SecretKey;
use chrono::{DateTime, Datelike, Duration, Utc};
use serde::{Deserialize, Serialize};

/// What the "left" figure means for this key.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LeftKind {
    /// Prepaid account balance.
    #[default]
    Balance,
    /// Remaining spend on a capped key (OpenRouter limit).
    Limit,
    /// The provider exposes nothing to this key (e.g. uncapped OpenRouter key).
    None,
    /// Postpaid: month-to-date spend against a budget the user sets.
    Budget,
}

/// Usage windows as the provider reported them. Stored as a snapshot's
/// `usage_window_json`, so field names are part of the on-disk format.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UsageWindow {
    pub left_kind: LeftKind,
    /// Exact rolling-7-day spend, when the provider reports one (AI/ML API).
    pub rolling7: Option<f64>,
    /// Spend since Monday 00:00 UTC.
    pub calendar_week: Option<f64>,
    /// The Monday (UTC, RFC 3339) `calendar_week` counts from.
    pub week_start: Option<String>,
    /// All-time spend counter (OpenRouter), for deriving rolling 7 days.
    pub cumulative: Option<f64>,
    pub today: Option<f64>,
    pub month: Option<f64>,
    /// Admin-key providers report the whole organization's spend.
    pub org_wide: bool,
    /// Cost data is complete up to here (Anthropic lags 4–24 h).
    pub complete_through: Option<String>,
    pub limit: Option<f64>,
    pub limit_reset: Option<String>,
    /// Subscription keys: percent-used limits instead of money.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub limits: Vec<Limit>,
    /// Shown in the detail view, e.g. why a window is missing.
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    pub balance: Option<f64>,
    pub currency: String,
    pub window: UsageWindow,
}

/// A subscription's limits; none at all is an answer we can't read.
fn plan_reading<const N: usize>(limits: [Option<Limit>; N], host: &str) -> Result<Reading, FetchError> {
    let limits: Vec<Limit> = limits.into_iter().flatten().collect();
    if limits.is_empty() {
        return Err(FetchError::Parse(host.into()));
    }
    Ok(Reading {
        balance: None,
        currency: "USD".into(),
        window: UsageWindow { left_kind: LeftKind::None, limits, ..Default::default() },
    })
}

/// The adapter interface. One `fetch` both validates the key and
/// reads balance + usage, so a refresh is a single round of calls.
pub trait Adapter {
    /// Default origin, e.g. `https://openrouter.ai`.
    const ORIGIN: &'static str;
    fn fetch(origin: &str, key: &SecretKey) -> impl Future<Output = Result<Reading, FetchError>> + Send;
}

/// Providers with a live adapter. OpenAI and Anthropic report usage only to
/// an admin key: those rows are tracked once one is vaulted.
pub fn supports(provider_id: &str) -> bool {
    matches!(
        provider_id,
        "openrouter" | "aimlapi" | "deepseek" | "openai" | "anthropic" | "xai" | "elevenlabs" | "opencode-go" | "minimax" | "cloudflare"
    )
}

/// Usage for this provider is read with a separate admin key.
pub fn needs_admin(provider_id: &str) -> bool {
    matches!(provider_id, "openai" | "anthropic" | "xai")
}

/// Validates the key and reads its figures. Plaintext stays inside this call.
pub async fn fetch(provider_id: &str, key: &SecretKey) -> Result<Reading, FetchError> {
    match provider_id {
        "openrouter" => openrouter::OpenRouter::fetch(&origin(openrouter::OpenRouter::ORIGIN), key).await,
        "aimlapi" => aimlapi::AimlApi::fetch(&origin(aimlapi::AimlApi::ORIGIN), key).await,
        "deepseek" => deepseek::DeepSeek::fetch(&origin(deepseek::DeepSeek::ORIGIN), key).await,
        "openai" => openai::OpenAi::fetch(&origin(openai::OpenAi::ORIGIN), key).await,
        "anthropic" => anthropic::Anthropic::fetch(&origin(anthropic::Anthropic::ORIGIN), key).await,
        "xai" => xai::Xai::fetch(&origin(xai::Xai::ORIGIN), key).await,
        "elevenlabs" => elevenlabs::ElevenLabs::fetch(&origin(elevenlabs::ElevenLabs::ORIGIN), key).await,
        "opencode-go" => opencode_go::OpenCodeGo::fetch(&origin(opencode_go::OpenCodeGo::ORIGIN), key).await,
        "minimax" => minimax::MiniMax::fetch(&origin(minimax::MiniMax::ORIGIN), key).await,
        "cloudflare" => cloudflare::Cloudflare::fetch(&origin(cloudflare::Cloudflare::ORIGIN), key).await,
        _ => Err(FetchError::Unsupported),
    }
}

/// Debug builds only: `SEE_BAR_MOCK_ORIGIN=http://127.0.0.1:<port>` sends
/// provider calls to a local mock server. Release builds ignore it, and only
/// loopback origins are honoured, so a key can never be redirected elsewhere.
fn origin(default: &str) -> String {
    if cfg!(debug_assertions) {
        if let Ok(o) = std::env::var("SEE_BAR_MOCK_ORIGIN") {
            let o = o.trim_end_matches('/');
            if o.starts_with("http://127.0.0.1:") || o.starts_with("http://localhost:") {
                return o.to_owned();
            }
        }
    }
    default.to_owned()
}

/// Monday 00:00 UTC of the week containing `now`.
pub fn week_start(now: DateTime<Utc>) -> DateTime<Utc> {
    let d = now.date_naive() - Duration::days(i64::from(now.weekday().num_days_from_monday()));
    d.and_hms_opt(0, 0, 0).expect("midnight").and_utc()
}

/// The timestamp format used everywhere in the DB (matches SQLite's default).
pub fn iso(t: DateTime<Utc>) -> String {
    t.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn week_starts_monday_utc() {
        let fri = Utc.with_ymd_and_hms(2026, 12, 18, 15, 30, 0).unwrap();
        assert_eq!(iso(week_start(fri)), "2026-12-14T00:00:00.000Z");
        let mon = Utc.with_ymd_and_hms(2026, 12, 14, 0, 0, 0).unwrap();
        assert_eq!(week_start(mon), mon);
        let sun = Utc.with_ymd_and_hms(2026, 12, 20, 23, 59, 0).unwrap();
        assert_eq!(iso(week_start(sun)), "2026-12-14T00:00:00.000Z");
    }

    #[test]
    fn mock_origin_is_loopback_only() {
        // Not set in tests: always the real origin.
        assert_eq!(origin("https://openrouter.ai"), "https://openrouter.ai");
    }
}
