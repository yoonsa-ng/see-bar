//! What a provider's refusal means. Providers disagree on how they say "out
//! of credits": most send 402, but OpenAI uses 429, xAI 403 and Fireworks 412,
//! and only the error's own words tell those from a rate limit.

use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Verdict {
    /// Paying is what fixes it.
    Out,
    /// The provider doesn't accept the key.
    Rejected,
    /// Rate limited or broken for the moment.
    Busy,
    /// The request itself is the problem: another API is no answer.
    Request,
}

const OUT: &[&str] = &[
    "insufficient_quota",
    "insufficient balance",
    "insufficient_balance",
    "insufficient credit",
    "insufficient_credit",
    "insufficient funds",
    "not enough credits",
    "credit balance is too low",
    "out of credits",
    "used all available credits",
    "credits are depleted",
    "credits have been depleted",
    "billing_hard_limit_reached",
    "billing_error",
    "enforced_spend_limit_reached",
    "monthly spending limit",
    "spending limit",
    "spend limit",
    "specified api usage limits",
    "key limit exceeded",
    "maximum billing reached",
];

const BAD_KEY: &[&str] = &["incorrect api key", "invalid api key", "pass a valid api key", "api key not valid", "api_key_invalid"];

/// The error's own fields, in lower case. Never the whole body: that may quote
/// the user's text.
fn words(body: &[u8]) -> String {
    let Ok(v) = serde_json::from_slice::<Value>(body) else { return String::new() };
    let v = v.get(0).unwrap_or(&v);
    let e = v.get("error").unwrap_or(v);
    let mut out = String::new();
    let fields = [
        Some(e),
        e.get("message"),
        e.get("code"),
        e.get("type"),
        e.get("status"),
        e.pointer("/details/error_code"),
        e.pointer("/metadata/limit_source"),
        v.get("code"),
        v.get("message"),
        v.get("detail"),
    ];
    for s in fields.into_iter().flatten().filter_map(Value::as_str) {
        out.push_str(&s.to_lowercase());
        out.push('\n');
    }
    out
}

pub fn judge(status: u16, body: &[u8]) -> Verdict {
    let w = words(body);
    let says = |list: &[&str]| list.iter().any(|p| w.contains(p));
    match status {
        // OpenRouter: too much in flight at once, not an empty account.
        402 if w.contains("in_flight") => Verdict::Busy,
        402 => Verdict::Out,
        400 | 401 | 403 | 412 | 429 if says(OUT) => Verdict::Out,
        401 => Verdict::Rejected,
        400 | 403 if says(BAD_KEY) => Verdict::Rejected,
        408 | 429 | 500..=599 => Verdict::Busy,
        _ => Verdict::Request,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn providers_ways_of_saying_it() {
        use Verdict::*;
        for (status, body, want) in [
            (402, "", Out),
            (402, r#"{"error":{"message":"Insufficient Balance"}}"#, Out),
            (402, r#"{"error":{"code":402,"metadata":{"limit_source":"openrouter_in_flight_budget"}}}"#, Busy),
            (429, r#"{"error":{"message":"You exceeded your current quota","type":"insufficient_quota","code":"insufficient_quota"}}"#, Out),
            (429, r#"{"error":{"message":"Rate limit reached for requests","code":"rate_limit_exceeded"}}"#, Busy),
            // Gemini's per-minute limit uses OpenAI's out-of-quota sentence.
            (429, r#"[{"error":{"code":429,"message":"You exceeded your current quota","status":"RESOURCE_EXHAUSTED"}}]"#, Busy),
            (429, r#"[{"error":{"code":429,"message":"Your prepayment credits are depleted."}}]"#, Out),
            (400, r#"{"error":{"message":"Your credit balance is too low to access the Anthropic API."}}"#, Out),
            (429, r#"{"error":{"type":"rate_limit_error","details":{"error_code":"enforced_spend_limit_reached"}}}"#, Out),
            (403, r#"{"code":"x","error":"Your team has either used all available credits or reached its monthly spending limit."}"#, Out),
            (412, r#"{"error":{"message":"Account suspended: spending limit reached"}}"#, Out),
            (403, r#"{"error":{"message":"Flagged by moderation"}}"#, Request),
            (401, r#"{"error":{"message":"Invalid API Key"}}"#, Rejected),
            (400, r#"{"code":"invalid-argument","error":"Incorrect API key provided."}"#, Rejected),
            (400, r#"[{"error":{"code":400,"message":"Please pass a valid API key"}}]"#, Rejected),
            (400, r#"{"error":{"message":"max_tokens is too large"}}"#, Request),
            // Words outside the error's own fields don't count.
            (400, r#"{"error":{"message":"bad input","input":"we are out of credits"}}"#, Request),
            (404, r#"{"error":{"message":"model not found"}}"#, Request),
            (503, "<html>", Busy),
        ] {
            assert_eq!(judge(status, body.as_bytes()), want, "{status} {body}");
        }
    }
}
