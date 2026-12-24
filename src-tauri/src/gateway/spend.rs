//! What each reply through API Relay cost: the provider's own figure when it
//! sends one, else its token counts at list prices. Only counts and cost are
//! kept, never what was said.

use super::config::Route;
use crate::error::AppResult;
use hyper::body::Bytes;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::LazyLock;

/// A reply longer than this is passed on, but its cost isn't read.
const MAX_KEPT: usize = 16 * 1024 * 1024;
const KEEP_DAYS: i64 = 31;

// ---- Reading a reply -------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Used {
    pub prompt: u64,
    /// The part of `prompt` read from the provider's cache, which is cheaper.
    pub cached: u64,
    pub cache_write: u64,
    pub output: u64,
    /// The provider's own figure.
    pub usd: Option<f64>,
}

/// A cost that can be a cost.
fn money(v: Option<f64>) -> Option<f64> {
    v.filter(|n| n.is_finite() && *n >= 0.0)
}

/// AI/ML API's header, on replies that don't stream.
pub fn from_header(value: Option<&str>) -> Option<Used> {
    money(value?.trim().parse().ok()).map(|usd| Used { usd: Some(usd), ..Used::default() })
}

fn read(v: &Value) -> Option<Used> {
    let u = v.get("usage").filter(|u| u.is_object());
    // AI/ML API; Groq has its own place for the counts while streaming.
    let told = money(v.pointer("/meta/usage/usd_spent").and_then(Value::as_f64));
    let Some(u) = u.or_else(|| v.pointer("/x_groq/usage")) else {
        return told.map(|usd| Used { usd: Some(usd), ..Used::default() });
    };
    let n = |p: &str| u.pointer(p).and_then(Value::as_u64).unwrap_or(0);
    let f = |p: &str| money(u.pointer(p).and_then(Value::as_f64));
    let prompt = n("/prompt_tokens");
    let usd = told
        // OpenRouter; with the user's own provider key, that provider bills separately.
        .or_else(|| {
            let own_key = u.get("is_byok").and_then(Value::as_bool).unwrap_or(false);
            f("/cost").map(|c| c + if own_key { f("/cost_details/upstream_inference_cost").unwrap_or(0.0) } else { 0.0 })
        })
        .or_else(|| f("/cost/total_cost")) // Perplexity
        .or_else(|| f("/cost_in_usd_ticks").map(|t| t / 1e10)); // xAI
    Some(Used {
        prompt,
        cached: n("/prompt_cache_hit_tokens").max(n("/prompt_tokens_details/cached_tokens")).min(prompt),
        cache_write: n("/prompt_tokens_details/cache_write_tokens"),
        // Some leave the thinking out of completion_tokens, but not out of the total.
        output: n("/completion_tokens").max(n("/total_tokens").saturating_sub(prompt)),
        usd,
    })
}

/// Reads the cost from a reply while it passes by.
#[derive(Default)]
pub struct Meter {
    stream: bool,
    /// See Bar asked for the counts, not the app: keep the extra piece that
    /// carries them from the app, which may not expect one without an answer.
    hide_extra: bool,
    buf: Vec<u8>,
    too_long: bool,
    used: Option<Used>,
}

impl Meter {
    pub fn new(stream: bool, hide_extra: bool, used: Option<Used>) -> Meter {
        Meter { stream, hide_extra: stream && hide_extra, used, ..Meter::default() }
    }

    pub fn hides(&self) -> bool {
        self.hide_extra
    }

    /// What of this piece goes on to the app.
    pub fn pass(&mut self, piece: Bytes) -> Bytes {
        if self.too_long {
            return piece;
        }
        self.buf.extend_from_slice(&piece);
        let mut out = Vec::new();
        if self.stream {
            let mut done = 0;
            while let Some(len) = event_len(&self.buf[done..]) {
                let only_counts = self.note(done, len);
                if self.hide_extra && !only_counts {
                    out.extend_from_slice(&self.buf[done..done + len]);
                }
                done += len;
            }
            self.buf.drain(..done);
        }
        if self.buf.len() > MAX_KEPT {
            self.too_long = true;
            out.append(&mut self.buf);
        }
        if self.hide_extra { out.into() } else { piece }
    }

    /// What was held back, once the reply is over.
    pub fn rest(&mut self) -> Bytes {
        if !self.hide_extra {
            return Bytes::new();
        }
        let len = self.buf.len();
        if len == 0 || self.note(0, len) {
            self.buf.clear();
        }
        std::mem::take(&mut self.buf).into()
    }

    /// Reads one event; true when it only carries counts.
    fn note(&mut self, at: usize, len: usize) -> bool {
        let mut only_counts = false;
        for line in self.buf[at..at + len].split(|b| *b == b'\n') {
            let Some(data) = line.strip_prefix(b"data:") else { continue };
            // Most pieces have no counts, and needn't be parsed.
            if !data.windows(6).any(|w| w == b"usage\"") {
                continue;
            }
            let Ok(v) = serde_json::from_slice::<Value>(data) else { continue };
            if let Some(u) = read(&v) {
                self.used = Some(Used { usd: u.usd.or(self.used.and_then(|b| b.usd)), ..u });
                only_counts = v.get("choices").and_then(Value::as_array).is_some_and(Vec::is_empty);
            }
        }
        only_counts
    }

    /// The reply is over, or the app hung up.
    pub fn finish(&mut self) -> Option<Used> {
        if !self.stream && !self.too_long {
            if let Some(u) = serde_json::from_slice::<Value>(&self.buf).ok().as_ref().and_then(read) {
                self.used = Some(Used { usd: self.used.and_then(|h| h.usd).or(u.usd), ..u });
            }
        } else if !self.buf.is_empty() && !self.too_long {
            self.note(0, self.buf.len());
        }
        self.used
    }
}

/// How long the first whole event is, its blank line included.
fn event_len(b: &[u8]) -> Option<usize> {
    (0..b.len()).find_map(|i| {
        let rest = &b[i..];
        if rest.starts_with(b"\n\n") {
            Some(i + 2)
        } else if rest.starts_with(b"\n\r\n") {
            Some(i + 3)
        } else {
            None
        }
    })
}

// ---- List prices -----------------------------------------------------------

/// Dollars per million tokens.
#[derive(Debug, Clone, Copy, Deserialize)]
struct Rate {
    #[serde(rename = "in")]
    input: f64,
    out: f64,
    read: Option<f64>,
    write: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct Price {
    #[serde(flatten)]
    rate: Rate,
    /// Prompts longer than this cost `long` instead.
    over: Option<u64>,
    long: Option<Rate>,
}

/// From models.dev; `node scripts/prices.mjs` refreshes it.
static PRICES: LazyLock<HashMap<String, HashMap<String, Price>>> =
    LazyLock::new(|| serde_json::from_str(include_str!("prices.json")).expect("the price list parses"));

fn estimate(provider: &str, model: &str, u: &Used) -> Option<f64> {
    if u.prompt + u.output == 0 {
        return None;
    }
    let list = PRICES.get(provider)?;
    let model = model.strip_prefix("models/").unwrap_or(model);
    let p = list.get(model).or_else(|| list.get(undated(model)?))?;
    let r = match (p.over, p.long) {
        (Some(over), Some(long)) if u.prompt > over => long,
        _ => p.rate,
    };
    let write = u.cache_write.min(u.prompt - u.cached);
    let fresh = u.prompt - u.cached - write;
    let sum = fresh as f64 * r.input
        + u.cached as f64 * r.read.unwrap_or(r.input)
        + write as f64 * r.write.unwrap_or(r.input)
        + u.output as f64 * r.out;
    Some(sum / 1e6)
}

/// "name-2026-08-13" is priced as "name".
fn undated(model: &str) -> Option<&str> {
    let (name, date) = model.split_at_checked(model.len().checked_sub(11)?)?;
    let date = date.strip_prefix('-')?;
    chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").ok().map(|_| name)
}

// ---- The week --------------------------------------------------------------

pub fn record(conn: &Connection, route: &Route, used: Option<Used>) -> AppResult<()> {
    let told = used.and_then(|u| u.usd);
    let usd = told.or_else(|| estimate(&route.provider_id, &route.model, &used?));
    conn.execute(
        "INSERT INTO relay_spend (hour, provider_id, provider_name, model, replies, unpriced, usd, estimated)
         VALUES (strftime('%Y-%m-%dT%H', 'now'), ?1, ?2, ?3, 1, ?4, ?5, ?6)
         ON CONFLICT DO UPDATE SET replies = replies + 1, unpriced = unpriced + excluded.unpriced,
            usd = usd + excluded.usd, estimated = MAX(estimated, excluded.estimated)",
        params![route.provider_id, route.provider_name, route.model, usd.is_none(), usd.unwrap_or(0.0), told.is_none() && usd.is_some()],
    )?;
    conn.execute("DELETE FROM relay_spend WHERE hour < strftime('%Y-%m-%dT%H', 'now', ?1)", [format!("-{KEEP_DAYS} days")])?;
    Ok(())
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Line {
    provider_name: String,
    model: String,
    replies: i64,
    /// Replies whose cost is unknown, so not in `usd`.
    unpriced: i64,
    usd: f64,
    estimated: bool,
}

/// The last 7 days by model, dearest first.
pub fn week(conn: &Connection) -> AppResult<Vec<Line>> {
    let mut stmt = conn.prepare_cached(
        "SELECT provider_name, model, SUM(replies), SUM(unpriced), SUM(usd), MAX(estimated) FROM relay_spend
         WHERE hour > strftime('%Y-%m-%dT%H', 'now', '-7 days')
         GROUP BY provider_id, provider_name, model ORDER BY SUM(usd) DESC, SUM(replies) DESC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(Line {
            provider_name: r.get(0)?,
            model: r.get(1)?,
            replies: r.get(2)?,
            unpriced: r.get(3)?,
            usd: r.get(4)?,
            estimated: r.get(5)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn metered(stream: bool, hide: bool, pieces: &[&str]) -> (String, Option<Used>) {
        let mut m = Meter::new(stream, hide, None);
        let mut out: Vec<u8> = Vec::new();
        for p in pieces {
            out.extend_from_slice(&m.pass(Bytes::copy_from_slice(p.as_bytes())));
        }
        out.extend_from_slice(&m.rest());
        (String::from_utf8(out).unwrap(), m.finish())
    }

    #[test]
    fn reads_what_each_provider_says() {
        let usd = |v: Value| read(&v).unwrap().usd;
        assert_eq!(usd(json!({ "meta": { "usage": { "credits_used": 2480, "usd_spent": 0.00124 } } })), Some(0.00124));
        assert_eq!(usd(json!({ "usage": { "prompt_tokens": 1, "cost": 0.5 } })), Some(0.5));
        assert_eq!(usd(json!({ "usage": { "cost": 0.25, "is_byok": true, "cost_details": { "upstream_inference_cost": 0.5 } } })), Some(0.75));
        assert_eq!(usd(json!({ "usage": { "cost": { "total_cost": 0.006 } } })), Some(0.006));
        assert_eq!(usd(json!({ "usage": { "cost_in_usd_ticks": 20_000_000_000u64 } })), Some(2.0));
        assert_eq!(usd(json!({ "usage": { "cost": -1.0 } })), None);
        assert_eq!(from_header(Some("0.001240000")).unwrap().usd, Some(0.00124));
        assert!(from_header(Some("NaN")).is_none() && from_header(Some("x")).is_none() && from_header(None).is_none());
        assert_eq!(read(&json!({ "usage": null })), None);

        let deepseek = read(&json!({ "usage": { "prompt_tokens": 100, "prompt_cache_hit_tokens": 60, "completion_tokens": 7, "total_tokens": 107 } }));
        assert_eq!(deepseek, Some(Used { prompt: 100, cached: 60, output: 7, ..Used::default() }));
        // Thinking only in the total.
        assert_eq!(read(&json!({ "usage": { "prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 40 } })).unwrap().output, 30);
        assert_eq!(read(&json!({ "x_groq": { "usage": { "prompt_tokens": 3 } } })).unwrap().prompt, 3);
    }

    #[test]
    fn a_stream_passes_unchanged_and_is_read() {
        let pieces = ["data: {\"choices\":[{\"delta\":{}}],\"usage\":null}\n\nda", "ta: {\"choices\":[],\"us", "age\":{\"prompt_tokens\":9,\"completion_tokens\":2}}\n\ndata: [DONE]\n\n"];
        let (out, used) = metered(true, false, &pieces);
        assert_eq!(out, pieces.concat());
        assert_eq!(used, Some(Used { prompt: 9, output: 2, ..Used::default() }));
        // Cut off before its blank line.
        assert_eq!(metered(true, false, &["data: {\"usage\":{\"prompt_tokens\":4}}"]).1.unwrap().prompt, 4);
        // The cost arrives apart from the counts.
        let (_, u) = metered(true, false, &["data: {\"meta\":{\"usage\":{\"usd_spent\":0.5}}}\n\n", "data: {\"usage\":{\"prompt_tokens\":4}}\n\n"]);
        assert_eq!(u.unwrap().usd, Some(0.5));
    }

    #[test]
    fn counts_the_app_did_not_ask_for_stay_here() {
        let answer = "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\r\n\r\n";
        let extra = "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":9}}\r\n\r\n";
        let done = "data: [DONE]\r\n\r\n";
        let whole = [answer, extra, done].concat();
        for size in [1, 7, 1000] {
            let pieces: Vec<&str> = whole.as_bytes().chunks(size).map(|c| std::str::from_utf8(c).unwrap()).collect();
            let (out, used) = metered(true, true, &pieces);
            assert_eq!(out, [answer, done].concat());
            assert_eq!(used.unwrap().prompt, 9);
        }
        // Counts on the last piece of the answer itself: that one goes on.
        let last = "data: {\"choices\":[{\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":9}}\n\n";
        assert_eq!(metered(true, true, &[last]).0, last);
        assert_eq!(metered(true, true, &["data: [DONE]"]).0, "data: [DONE]");
    }

    #[test]
    fn whole_replies_are_read_too() {
        let body = r#"{"choices":[{}],"usage":{"prompt_tokens":9,"completion_tokens":2}}"#;
        let (out, used) = metered(false, true, &[&body[..20], &body[20..]]);
        assert_eq!((out.as_str(), used.unwrap().output), (body, 2));
        assert_eq!(metered(false, false, &["not json"]).1, None);
        let mut m = Meter::new(false, false, from_header(Some("0.25")));
        m.pass(Bytes::from_static(body.as_bytes()));
        assert_eq!(m.finish(), Some(Used { prompt: 9, output: 2, usd: Some(0.25), ..Used::default() }));
    }

    #[test]
    fn list_prices_fill_in() {
        for id in PRICES.keys() {
            assert!(crate::db::catalog::chat_base(id).is_some(), "{id}");
        }
        let (model, p) = PRICES["deepseek"].iter().next().unwrap();
        let u = Used { prompt: 1_000_000, cached: 400_000, output: 1_000_000, ..Used::default() };
        let want = 0.6 * p.rate.input + 0.4 * p.rate.read.unwrap() + p.rate.out;
        assert!((estimate("deepseek", model, &u).unwrap() - want).abs() < 1e-9);
        assert_eq!(estimate("deepseek", "no-such-model", &u), None);
        assert_eq!(estimate("custom", model, &u), None);
        assert_eq!(estimate("deepseek", model, &Used::default()), None);
        assert_eq!((undated("gpt-x-2026-08-13"), undated("gpt-x"), undated("é")), (Some("gpt-x"), None, None));
    }

    #[test]
    fn a_week_adds_up() {
        let dir = tempfile::tempdir().unwrap();
        let conn = crate::db::open(&dir.path().join("v.db")).unwrap();
        let route = |provider: &str, model: &str| Route {
            id: 1,
            key_id: 1,
            provider_id: provider.into(),
            provider_name: provider.into(),
            label: "FAKE".into(),
            model: model.into(),
            base_url: None,
            bound: false,
        };
        let told = |usd| Some(Used { usd: Some(usd), ..Used::default() });
        for r in [told(0.25), told(0.5), None] {
            record(&conn, &route("aimlapi", "a"), r).unwrap();
        }
        let model = PRICES["deepseek"].keys().next().unwrap();
        record(&conn, &route("deepseek", model), Some(Used { prompt: 1000, ..Used::default() })).unwrap();
        let w = week(&conn).unwrap();
        assert_eq!((w[0].replies, w[0].unpriced, w[0].usd, w[0].estimated), (3, 1, 0.75, false));
        assert!(w[1].estimated && w[1].usd > 0.0 && w[1].unpriced == 0);

        conn.execute("UPDATE relay_spend SET hour = strftime('%Y-%m-%dT%H', 'now', '-8 days') WHERE provider_id = 'aimlapi'", []).unwrap();
        assert_eq!(week(&conn).unwrap().len(), 1);
        conn.execute("UPDATE relay_spend SET hour = strftime('%Y-%m-%dT%H', 'now', '-40 days') WHERE provider_id = 'aimlapi'", []).unwrap();
        record(&conn, &route("deepseek", model), None).unwrap();
        assert_eq!(conn.query_row("SELECT COUNT(*) FROM relay_spend", [], |r| r.get::<_, i64>(0)).unwrap(), 1, "old hours go");
    }
}
