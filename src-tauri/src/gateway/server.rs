//! API Relay itself: OpenAI-style chat completions over HTTP. Each
//! request goes to the first key and model in the user's order that can take
//! it. Prompts and answers pass through and are never stored or logged.

use super::config::{self, Route};
use super::net;
use super::spend::{self, Meter, Used};
use super::verdict::{Verdict, judge};
use crate::error::{AppError, AppResult};
use crate::vault::SecretKey;
use http_body_util::{BodyExt, Full, LengthLimitError, Limited, combinators::UnsyncBoxBody};
use hyper::body::{Bytes, Frame, Incoming, SizeHint};
use hyper::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HOST, HeaderValue, RETRY_AFTER};
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::convert::Infallible;
use std::pin::Pin;
use std::sync::{Arc, LazyLock, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::net::TcpListener;

/// What apps may put as the model; anything else works too.
pub const MODEL: &str = "see-bar";
/// An API that said no is asked again after this long, in case it was topped up.
pub const RETRY: Duration = Duration::from_secs(15 * 60);
/// Pictures travel inside the request, so it can be large.
const MAX_BODY: usize = 64 * 1024 * 1024;
const MAX_ERROR: usize = 256 * 1024;
const MAX_CONNECTIONS: usize = 64;

type Body = UnsyncBoxBody<Bytes, Box<dyn std::error::Error + Send + Sync>>;

static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        // Silence, not total time: a long answer may take many minutes.
        .read_timeout(Duration::from_secs(10 * 60))
        // Never follow a redirect with a key attached.
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("See-Bar/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("HTTP client")
});

/// What the server needs from the app; tests bring their own.
pub trait Host: Send + Sync {
    fn routes(&self) -> AppResult<Vec<Route>>;
    fn secret(&self, key_id: i64) -> AppResult<SecretKey>;
    /// `from` have just run out of credits, and `to` answered instead.
    fn switched(&self, from: &[Route], to: &Route);
    /// A step's state changed.
    fn changed(&self);
    /// A reply is over; `used` is None when the provider didn't say what it took.
    fn spent(&self, route: &Route, used: Option<Used>);
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Why {
    Out,
    Rejected,
}

pub struct Gateway {
    pub host: Box<dyn Host>,
    pub password: SecretKey,
    pub busy_too: bool,
    pub lan: bool,
    pub port: u16,
    marks: Mutex<HashMap<i64, (Why, Instant)>>,
    /// The step that answered last.
    last: Mutex<Option<i64>>,
}

impl Gateway {
    pub fn new(host: Box<dyn Host>, password: SecretKey, busy_too: bool, lan: bool, port: u16) -> Gateway {
        Gateway { host, password, busy_too, lan, port, marks: Mutex::default(), last: Mutex::default() }
    }

    /// Why a step is being skipped, and for how much longer.
    pub fn mark(&self, route: i64) -> Option<(Why, Duration)> {
        let marks = self.marks.lock().unwrap_or_else(|e| e.into_inner());
        let (why, at) = marks.get(&route)?;
        RETRY.checked_sub(at.elapsed()).filter(|d| !d.is_zero()).map(|left| (*why, left))
    }

    pub fn last(&self) -> Option<i64> {
        *self.last.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set_mark(&self, route: i64, why: Option<Why>) {
        let mut marks = self.marks.lock().unwrap_or_else(|e| e.into_inner());
        let was = match why {
            Some(w) => marks.insert(route, (w, Instant::now())).map(|m| m.0),
            None => marks.remove(&route).map(|m| m.0),
        };
        drop(marks);
        if was != why {
            self.host.changed();
        }
    }

    fn answered(&self, route: i64) {
        self.set_mark(route, None);
        let was = self.last.lock().unwrap_or_else(|e| e.into_inner()).replace(route);
        if was != Some(route) {
            self.host.changed();
        }
    }
}

/// Serves until the task is dropped; open answers end with it.
pub async fn run(listener: TcpListener, gw: Arc<Gateway>) {
    let mut open = tokio::task::JoinSet::new();
    loop {
        while open.try_join_next().is_some() {}
        if open.len() >= MAX_CONNECTIONS {
            open.join_next().await;
        }
        let Ok((stream, peer)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(200)).await;
            continue;
        };
        if !net::may_connect(peer.ip(), gw.lan) {
            continue;
        }
        let _ = stream.set_nodelay(true);
        let gw = gw.clone();
        open.spawn(async move {
            let service = hyper::service::service_fn(move |req| {
                let gw = gw.clone();
                async move { Ok::<_, Infallible>(answer(&gw, req).await) }
            });
            let _ = hyper::server::conn::http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(Duration::from_secs(30))
                .serve_connection(TokioIo::new(stream), service)
                .await;
        });
    }
}

fn full(bytes: impl Into<Bytes>) -> Body {
    Full::new(bytes.into()).map_err(|e| match e {}).boxed_unsync()
}

fn reply(status: StatusCode, v: &Value) -> Response<Body> {
    let mut r = Response::new(full(v.to_string()));
    *r.status_mut() = status;
    r.headers_mut().insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    r
}

fn refuse(status: StatusCode, code: &str, message: &str) -> Response<Body> {
    reply(status, &json!({ "error": { "message": message, "type": "see_bar_error", "param": null, "code": code } }))
}

/// Compares without telling, by how long it takes, how much was right.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

async fn answer(gw: &Arc<Gateway>, req: Request<Incoming>) -> Response<Body> {
    // Only requests addressed to this PC: a web page can point its own domain
    // name at it.
    let host = req.headers().get(HOST).and_then(|h| h.to_str().ok()).unwrap_or_default();
    if !net::is_our_name(host, gw.port, gw.lan) {
        return refuse(StatusCode::FORBIDDEN, "wrong_host", "Use the address See Bar shows.");
    }
    let sent = req.headers().get(AUTHORIZATION).and_then(|h| h.to_str().ok()).and_then(|h| h.split_once(' '));
    if !sent.is_some_and(|(kind, p)| kind.eq_ignore_ascii_case("bearer") && same(p.trim(), gw.password.expose())) {
        return refuse(StatusCode::UNAUTHORIZED, "wrong_password", "Use the key from API Relay in See Bar as the API key.");
    }
    let path = req.uri().path().trim_end_matches('/').to_owned();
    let model = json!({ "id": MODEL, "object": "model", "created": 0, "owned_by": "see-bar" });
    match (req.method(), path.as_str()) {
        (&Method::GET, "/v1/models") => reply(StatusCode::OK, &json!({ "object": "list", "data": [model] })),
        (&Method::GET, "/v1/models/see-bar") => reply(StatusCode::OK, &model),
        (&Method::POST, "/v1/chat/completions") => {
            let body = match Limited::new(req.into_body(), MAX_BODY).collect().await {
                Ok(b) => b.to_bytes(),
                Err(e) if e.is::<LengthLimitError>() => {
                    return refuse(StatusCode::PAYLOAD_TOO_LARGE, "too_large", "The request is over 64 MB.");
                }
                Err(_) => return refuse(StatusCode::BAD_REQUEST, "bad_request", "The request was cut off."),
            };
            match serde_json::from_slice::<Value>(&body) {
                Ok(v @ Value::Object(_)) => chat(gw, v).await,
                _ => refuse(StatusCode::BAD_REQUEST, "bad_request", "The request isn't a JSON object."),
            }
        }
        _ => refuse(StatusCode::NOT_FOUND, "not_found", "API Relay answers /v1/chat/completions and /v1/models."),
    }
}

/// Whether See Bar must ask for the token counts of a streamed answer: the app
/// didn't, and this provider only sends them on request.
fn asks_for_counts(v: &Value, provider: &str) -> bool {
    v.get("stream").and_then(Value::as_bool) == Some(true)
        && v.get("stream_options").is_none_or(Value::is_null)
        && ["openai", "anthropic", "google", "xai", "groq", "together"].contains(&provider)
}

/// The request as this provider wants it: its model name, and the length limit
/// under the name it knows.
fn fitted(v: &Value, provider: &str, model: &str) -> Vec<u8> {
    let count = asks_for_counts(v, provider);
    let mut v = v.clone();
    if let Some(o) = v.as_object_mut() {
        o.insert("model".into(), model.into());
        let (from, to) = match provider {
            "openai" => ("max_tokens", "max_completion_tokens"),
            "deepseek" | "mistral" | "cohere" | "together" | "fireworks" | "perplexity" => ("max_completion_tokens", "max_tokens"),
            _ => ("", ""),
        };
        if let Some(n) = o.shift_remove(from) {
            o.entry(to).or_insert(n);
        }
        if count {
            o.insert("stream_options".into(), json!({ "include_usage": true }));
        }
    }
    v.to_string().into_bytes()
}

async fn send(route: &Route, key: &SecretKey, v: &Value) -> Result<reqwest::Response, String> {
    let base = config::address(&route.provider_id, route.base_url.as_deref()).map_err(|e| e.to_string())?;
    CLIENT
        .post(format!("{}/chat/completions", base))
        .bearer_auth(key.expose())
        .header(CONTENT_TYPE, "application/json")
        .header(ACCEPT, "application/json, text/event-stream")
        .body(fitted(v, &route.provider_id, &route.model))
        .send()
        .await
        .map_err(|e| if e.is_timeout() { "took too long to answer".into() } else { "couldn't be reached".into() })
}


/// An error answer, up to a sensible size.
async fn error_body(mut r: reqwest::Response) -> Vec<u8> {
    let mut out = Vec::new();
    while let Ok(Some(chunk)) = r.chunk().await {
        out.extend_from_slice(&chunk);
        if out.len() > MAX_ERROR {
            break;
        }
    }
    out
}

async fn chat(gw: &Arc<Gateway>, v: Value) -> Response<Body> {
    let routes = match gw.host.routes() {
        Ok(r) if r.is_empty() => {
            return refuse(StatusCode::SERVICE_UNAVAILABLE, "no_apis", "Add an API and model to API Relay in See Bar.");
        }
        Ok(r) => r,
        Err(_) => return refuse(StatusCode::INTERNAL_SERVER_ERROR, "vault_error", "See Bar couldn't read its vault."),
    };
    // Those that just said no come last: tried only when nothing else is left.
    let (marked, ready): (Vec<Route>, Vec<Route>) = routes.into_iter().partition(|r| gw.mark(r.id).is_some());

    let mut ran_out: Vec<Route> = Vec::new();
    let mut said: Vec<String> = Vec::new();
    let mut all_out = true;
    let mut busy: Option<Response<Body>> = None;
    for route in ready.into_iter().chain(marked) {
        let name = &route.provider_name;
        let key = match gw.host.secret(route.key_id) {
            Ok(k) => k,
            Err(e) => {
                all_out = false;
                said.push(match e {
                    AppError::Locked => format!("{name}: locked, unlock See Bar to use it"),
                    _ => format!("{name}: its key couldn't be opened"),
                });
                continue;
            }
        };
        let sent = send(&route, &key, &v).await;
        drop(key);
        let resp = match sent {
            Ok(r) => r,
            Err(why) => {
                all_out = false;
                said.push(format!("{name}: {why}"));
                if gw.busy_too {
                    continue;
                }
                break;
            }
        };
        let status = resp.status();
        if status.is_success() {
            gw.answered(route.id);
            if !ran_out.is_empty() {
                gw.host.switched(&ran_out, &route);
            }
            let hide_counts = asks_for_counts(&v, &route.provider_id);
            return passed_on(resp, route, gw.clone(), hide_counts);
        }
        let kept = keep_headers(&resp);
        let body = error_body(resp).await;
        match judge(status.as_u16(), &body) {
            Verdict::Out => {
                // News only the first time, not on every later retry.
                if gw.mark(route.id).is_none() {
                    ran_out.push(route.clone());
                }
                gw.set_mark(route.id, Some(Why::Out));
                said.push(format!("{name}: out of credits"));
            }
            Verdict::Rejected => {
                all_out = false;
                gw.set_mark(route.id, Some(Why::Rejected));
                said.push(format!("{name}: rejected its key"));
            }
            verdict => {
                all_out = false;
                let r = failed(status, kept, body, &route);
                if verdict == Verdict::Request || !gw.busy_too {
                    return r;
                }
                said.push(format!("{name}: busy ({})", status.as_u16()));
                busy = Some(r);
            }
        }
    }
    if let Some(r) = busy {
        return r;
    }
    let why = format!("No API on See Bar's list could answer. {}.", said.join(". "));
    if all_out {
        refuse(StatusCode::PAYMENT_REQUIRED, "insufficient_quota", &why)
    } else {
        refuse(StatusCode::BAD_GATEWAY, "no_api_available", &why)
    }
}

fn keep_headers(r: &reqwest::Response) -> Vec<(hyper::header::HeaderName, HeaderValue)> {
    [CONTENT_TYPE, RETRY_AFTER].into_iter().filter_map(|h| r.headers().get(&h).cloned().map(|v| (h, v))).collect()
}

fn dress(mut r: Response<Body>, status: StatusCode, headers: Vec<(hyper::header::HeaderName, HeaderValue)>, route: &Route) -> Response<Body> {
    *r.status_mut() = status;
    r.headers_mut().extend(headers);
    if let Ok(v) = HeaderValue::from_str(&route.provider_id) {
        r.headers_mut().insert("x-see-bar-provider", v);
    }
    r
}

/// An answer on its way to the app, read for its cost as it passes. Dropped
/// when it is over or the app hangs up, which ends the provider's side too.
struct Metered {
    body: Body,
    meter: Meter,
    over: bool,
    route: Route,
    gw: Arc<Gateway>,
}

impl hyper::body::Body for Metered {
    type Data = Bytes;
    type Error = Box<dyn std::error::Error + Send + Sync>;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        loop {
            if self.over {
                return Poll::Ready(None);
            }
            let out = match std::task::ready!(Pin::new(&mut self.body).poll_frame(cx)) {
                Some(Ok(frame)) => match frame.into_data() {
                    Ok(piece) => self.meter.pass(piece),
                    Err(other) => return Poll::Ready(Some(Ok(other))),
                },
                Some(Err(e)) => return Poll::Ready(Some(Err(e))),
                None => {
                    self.over = true;
                    self.meter.rest()
                }
            };
            if !out.is_empty() {
                return Poll::Ready(Some(Ok(Frame::data(out))));
            }
        }
    }

    fn size_hint(&self) -> SizeHint {
        if self.meter.hides() { SizeHint::default() } else { self.body.size_hint() }
    }
}

impl Drop for Metered {
    fn drop(&mut self) {
        let used = self.meter.finish();
        self.gw.host.spent(&self.route, used);
    }
}

/// The answer as it arrives, piece by piece.
fn passed_on(resp: reqwest::Response, route: Route, gw: Arc<Gateway>, hide_counts: bool) -> Response<Body> {
    let (status, headers) = (resp.status(), keep_headers(&resp));
    let text = |name: &str| resp.headers().get(name).and_then(|h| h.to_str().ok());
    let stream = text("content-type").is_some_and(|t| t.starts_with("text/event-stream"));
    let meter = Meter::new(stream, hide_counts, spend::from_header(text("x-aimlapi-usd-spent")));
    let body = reqwest::Body::from(resp).map_err(Into::into).boxed_unsync();
    let metered = Metered { body, meter, over: false, route: route.clone(), gw };
    dress(Response::new(metered.boxed_unsync()), status, headers, &route)
}

fn failed(status: StatusCode, headers: Vec<(hyper::header::HeaderName, HeaderValue)>, body: Vec<u8>, route: &Route) -> Response<Body> {
    dress(Response::new(full(body)), status, headers, route)
}

/// Sends one tiny message to one step, to see that its key and model work.
pub async fn try_out(route: &Route, key: &SecretKey) -> AppResult<()> {
    let v = json!({ "messages": [{ "role": "user", "content": "Reply with OK." }], "max_tokens": 16 });
    let name = &route.provider_name;
    let resp = send(route, key, &v).await.map_err(|why| AppError::Invalid(format!("{name} {why}.")))?;
    let status = resp.status();
    if status.is_success() {
        return Ok(());
    }
    let body = error_body(resp).await;
    Err(AppError::Invalid(match judge(status.as_u16(), &body) {
        Verdict::Out => format!("{name} says this key is out of credits."),
        Verdict::Rejected => format!("{name} rejected this key."),
        Verdict::Busy => format!("{name} is busy ({}). Try again in a minute.", status.as_u16()),
        Verdict::Request => match message(&body) {
            Some(m) => format!("{name} said ({}): {m}", status.as_u16()),
            None => format!("{name} refused the test ({}). Check the model name.", status.as_u16()),
        },
    }))
}

fn message(body: &[u8]) -> Option<String> {
    let v: Value = serde_json::from_slice(body).ok()?;
    let v = v.get(0).unwrap_or(&v);
    let e = v.get("error").unwrap_or(v);
    let m = e.get("message").or_else(|| v.get("message")).or_else(|| v.get("detail")).unwrap_or(e).as_str()?;
    Some(m.chars().take(200).collect())
}

/// The model names a provider offers this key. Empty when it has no such list.
pub async fn models(provider_id: &str, base_url: Option<&str>, key: &SecretKey) -> AppResult<Vec<String>> {
    let base = config::address(provider_id, base_url)?;
    let mut req = CLIENT.get(format!("{base}/models")).timeout(Duration::from_secs(20));
    req = if provider_id == "anthropic" {
        req.header("x-api-key", key.expose()).header("anthropic-version", "2023-06-01").query(&[("limit", "1000")])
    } else {
        req.bearer_auth(key.expose())
    };
    let Ok(resp) = req.send().await else { return Err(AppError::Invalid("Couldn't reach the provider.".into())) };
    if !resp.status().is_success() {
        return Ok(Vec::new());
    }
    let v: Value = resp.json().await.unwrap_or_default();
    let list = v.get("data").unwrap_or(&v).as_array().cloned().unwrap_or_default();
    let mut ids: Vec<String> = list
        .iter()
        .filter_map(|m| m.get("id")?.as_str())
        .map(|s| s.strip_prefix("models/").unwrap_or(s).to_owned())
        .collect();
    ids.sort();
    ids.dedup();
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::testserver::{Reply, Server, serve};
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const CHAT: &str = "/v1/chat/completions";
    const PASSWORD: &str = "sb-FAKE-password";
    const HELLO: &str = r#"{"choices":[{"message":{"content":"hello"}}]}"#;

    #[derive(Default)]
    struct Fake {
        routes: Vec<Route>,
        locked: Vec<i64>,
        news: Mutex<Vec<String>>,
        spent: Mutex<Vec<(i64, Option<Used>)>>,
    }
    struct Shared(Arc<Fake>);

    impl Host for Shared {
        fn routes(&self) -> AppResult<Vec<Route>> {
            Ok(self.0.routes.clone())
        }
        fn secret(&self, key_id: i64) -> AppResult<SecretKey> {
            if self.0.locked.contains(&key_id) {
                return Err(AppError::Locked);
            }
            Ok(SecretKey::new(format!("sk-FAKE-{key_id}")))
        }
        fn switched(&self, from: &[Route], to: &Route) {
            let from: Vec<&str> = from.iter().map(|r| r.provider_name.as_str()).collect();
            self.0.news.lock().unwrap().push(format!("{}>{}", from.join("+"), to.provider_name));
        }
        fn changed(&self) {}
        fn spent(&self, route: &Route, used: Option<Used>) {
            self.0.spent.lock().unwrap().push((route.id, used));
        }
    }

    fn route(id: i64, name: &str, origin: &str) -> Route {
        Route {
            id,
            key_id: id,
            provider_id: "custom".into(),
            provider_name: name.into(),
            label: "FAKE".into(),
            model: format!("model-{id}"),
            base_url: Some(format!("{origin}/v1")),
            bound: false,
        }
    }

    async fn start(fake: Fake, busy_too: bool) -> (String, Arc<Gateway>, Arc<Fake>) {
        start_for(fake, busy_too, false).await
    }

    async fn start_for(fake: Fake, busy_too: bool, lan: bool) -> (String, Arc<Gateway>, Arc<Fake>) {
        let fake = Arc::new(fake);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let gw = Arc::new(Gateway::new(Box::new(Shared(fake.clone())), SecretKey::new(PASSWORD.into()), busy_too, lan, port));
        tokio::spawn(run(listener, gw.clone()));
        (format!("http://127.0.0.1:{port}"), gw, fake)
    }

    async fn setup(replies: Vec<Reply>, busy_too: bool, locked: Vec<i64>) -> (String, Arc<Gateway>, Arc<Fake>, Vec<Server>) {
        let servers: Vec<Server> = replies.into_iter().map(|r| serve(vec![(CHAT, r)])).collect();
        let routes = servers.iter().zip(["A", "B", "C"]).enumerate().map(|(i, (s, n))| route(i as i64 + 1, n, &s.origin)).collect();
        let (at, gw, fake) = start(Fake { routes, locked, ..Default::default() }, busy_too).await;
        (at, gw, fake, servers)
    }

    async fn ask(at: &str) -> (u16, String, Option<String>) {
        let r = reqwest::Client::new()
            .post(format!("{at}{CHAT}"))
            .bearer_auth(PASSWORD)
            .body(r#"{"model":"gpt-whatever","messages":[{"role":"user","content":"hi"}]}"#)
            .send()
            .await
            .unwrap();
        let by = r.headers().get("x-see-bar-provider").map(|v| v.to_str().unwrap().to_owned());
        (r.status().as_u16(), r.text().await.unwrap(), by)
    }

    #[tokio::test]
    async fn only_apps_with_the_password_get_in() {
        let (at, _gw, _f, servers) = setup(vec![Reply::ok(HELLO)], false, vec![]).await;
        let c = reqwest::Client::new();
        for wrong in ["", "sb-FAKE-passwore", "sk-FAKE-1"] {
            let r = c.post(format!("{at}{CHAT}")).bearer_auth(wrong).body("{}").send().await.unwrap();
            assert_eq!(r.status(), 401);
        }
        assert_eq!(c.get(format!("{at}/v1/models")).send().await.unwrap().status(), 401);
        // A web page's own name pointed at this PC.
        let r = c.get(format!("{at}/v1/models")).bearer_auth(PASSWORD).header("host", "evil.example").send().await.unwrap();
        assert_eq!(r.status(), 403);
        assert!(servers[0].paths().is_empty());

        let r = c.get(format!("{at}/v1/models")).bearer_auth(PASSWORD).send().await.unwrap();
        assert!(r.headers().get("access-control-allow-origin").is_none());
        assert!(r.text().await.unwrap().contains(r#""id":"see-bar""#));
        assert_eq!(c.post(format!("{at}/v1/embeddings")).bearer_auth(PASSWORD).body("{}").send().await.unwrap().status(), 404);
        assert_eq!(c.post(format!("{at}{CHAT}")).bearer_auth(PASSWORD).body("[]").send().await.unwrap().status(), 400);
    }

    #[tokio::test]
    async fn other_pcs_need_the_switch_and_the_password() {
        for (lan, host, password, want) in [
            (false, "192.168.1.5", PASSWORD, 403),
            (true, "192.168.1.5", PASSWORD, 200),
            (true, "192.168.1.5", "sb-wrong", 401),
            (true, "evil.example", PASSWORD, 403),
        ] {
            let (at, ..) = start_for(Fake::default(), false, lan).await;
            let r = reqwest::Client::new().get(format!("{at}/v1/models")).bearer_auth(password).header("host", host).send().await.unwrap();
            assert_eq!(r.status(), want, "{lan} {host}");
        }
    }

    #[tokio::test]
    async fn out_of_credits_moves_to_the_next_and_stays_there() {
        let (at, gw, fake, s) = setup(vec![Reply::status(402), Reply::ok(HELLO)], false, vec![]).await;
        let (status, body, by) = ask(&at).await;
        assert_eq!((status, body.as_str(), by.as_deref()), (200, HELLO, Some("custom")));
        assert_eq!(gw.mark(1).unwrap().0, Why::Out);
        assert_eq!((gw.mark(2), gw.last()), (None, Some(2)));
        ask(&at).await;
        assert_eq!((s[0].paths().len(), s[1].paths().len()), (1, 2), "A isn't asked again yet");
        assert_eq!(*fake.news.lock().unwrap(), ["A>B"], "told once");
        // Each provider got its own key and model, and never the password.
        assert_eq!(s[0].auth_headers(), ["Bearer sk-FAKE-1"]);
        assert_eq!(s[1].auth_headers(), ["Bearer sk-FAKE-2"]);
        assert!(s[0].bodies()[0].contains(r#""model":"model-1""#) && s[1].bodies()[0].contains(r#""model":"model-2""#));
    }

    #[tokio::test]
    async fn when_all_are_out_it_says_so_and_keeps_trying() {
        let (at, _gw, fake, s) = setup(vec![Reply::status(402), Reply::status(402)], false, vec![]).await;
        for n in 1..=2 {
            let (status, body, _) = ask(&at).await;
            assert_eq!(status, 402);
            assert!(body.contains("A: out of credits. B: out of credits") && body.contains("insufficient_quota"), "{body}");
            assert_eq!((s[0].paths().len(), s[1].paths().len()), (n, n));
        }
        assert!(fake.news.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn other_errors_stay_unless_asked_to_move() {
        // The request itself is wrong: never another API's business.
        for busy_too in [false, true] {
            let bad = r#"{"error":{"message":"bad image"}}"#;
            let (at, _g, _f, s) = setup(vec![Reply::with(400, bad), Reply::ok(HELLO)], busy_too, vec![]).await;
            let (status, body, _) = ask(&at).await;
            assert_eq!((status, body.as_str(), s[1].paths().len()), (400, bad, 0));
        }
        let (at, gw, _f, s) = setup(vec![Reply::status(429), Reply::ok(HELLO)], false, vec![]).await;
        assert_eq!((ask(&at).await.0, s[1].paths().len()), (429, 0));
        let (at2, ..) = setup(vec![Reply::status(429), Reply::ok(HELLO)], true, vec![]).await;
        assert_eq!(ask(&at2).await.0, 200);
        assert!(gw.mark(1).is_none(), "busy isn't out");
        // Every one busy: the app sees the provider's own answer, to retry.
        let (at3, ..) = setup(vec![Reply::status(503), Reply::status(429)], true, vec![]).await;
        assert_eq!(ask(&at3).await.0, 429);
    }

    #[tokio::test]
    async fn locked_and_refused_keys_are_skipped() {
        let (at, gw, fake, s) = setup(vec![Reply::ok(HELLO), Reply::status(401), Reply::ok(HELLO)], false, vec![1]).await;
        assert_eq!(ask(&at).await.0, 200);
        assert_eq!((s[0].paths().len(), gw.last()), (0, Some(3)));
        assert_eq!(gw.mark(2).unwrap().0, Why::Rejected);
        assert!(fake.news.lock().unwrap().is_empty(), "nobody ran out of credits");
        // The provider's 401 must not look like a wrong See Bar password.
        let (at, ..) = setup(vec![Reply::status(401), Reply::ok(HELLO)], false, vec![2]).await;
        let (status, body, _) = ask(&at).await;
        assert!(status == 502 && body.contains("rejected its key") && body.contains("locked"), "{body}");
    }

    #[tokio::test]
    async fn unreachable_apis_move_on_only_when_asked() {
        let gone = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
        let b = serve(vec![(CHAT, Reply::ok(HELLO))]);
        for (busy_too, want) in [(false, 502), (true, 200)] {
            let routes = vec![route(1, "A", &format!("http://{gone}")), route(2, "B", &b.origin)];
            let (at, ..) = start(Fake { routes, ..Default::default() }, busy_too).await;
            assert_eq!(ask(&at).await.0, want);
        }
    }

    #[tokio::test]
    async fn answers_stream_and_hanging_up_ends_them() {
        let up = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", up.local_addr().unwrap());
        let ended = Arc::new(AtomicBool::new(false));
        let flag = ended.clone();
        tokio::spawn(async move {
            let (mut s, _) = up.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf).await;
            s.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n").await.unwrap();
            // Never finishes by itself.
            while s.write_all(b"b\r\ndata: tic\n\n\r\n").await.is_ok() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            flag.store(true, Ordering::SeqCst);
        });
        let (at, ..) = start(Fake { routes: vec![route(1, "A", &origin)], ..Default::default() }, false).await;
        let mut r = reqwest::Client::new().post(format!("{at}{CHAT}")).bearer_auth(PASSWORD).body(r#"{"stream":true}"#).send().await.unwrap();
        assert_eq!(r.headers()["content-type"], "text/event-stream");
        let first = tokio::time::timeout(Duration::from_secs(5), r.chunk()).await.expect("arrives while it is still going");
        assert!(first.unwrap().unwrap().starts_with(b"data: tic"));
        assert!(!ended.load(Ordering::SeqCst));
        drop(r);
        for _ in 0..100 {
            if ended.load(Ordering::SeqCst) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the provider was left talking");
    }

    #[tokio::test]
    async fn each_answer_is_counted_once_for_the_one_that_gave_it() {
        const COSTED: &str = r#"{"choices":[{}],"usage":{"prompt_tokens":9,"completion_tokens":2,"cost":0.5}}"#;
        let (at, _g, fake, _s) = setup(vec![Reply::status(402), Reply::ok(COSTED)], false, vec![]).await;
        assert_eq!(ask(&at).await.1, COSTED);
        let (at2, _g2, silent, _s2) = setup(vec![Reply::ok(HELLO)], false, vec![]).await;
        assert_eq!(ask(&at2).await.1, HELLO);
        for _ in 0..50 {
            if fake.spent.lock().unwrap().len() + silent.spent.lock().unwrap().len() == 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(*fake.spent.lock().unwrap(), [(2, Some(Used { prompt: 9, output: 2, usd: Some(0.5), ..Used::default() }))]);
        assert_eq!(*silent.spent.lock().unwrap(), [(1, None)]);
    }

    #[test]
    fn counts_are_asked_for_only_where_needed() {
        let v = json!({ "stream": true });
        let got = |p: &str, v: &Value| serde_json::from_slice::<Value>(&fitted(v, p, "m")).unwrap().get("stream_options").cloned();
        assert_eq!(got("openai", &v), Some(json!({ "include_usage": true })));
        assert_eq!((got("deepseek", &v), got("custom", &v), got("openai", &json!({}))), (None, None, None));
        let own = json!({ "stream": true, "stream_options": { "include_usage": false } });
        assert_eq!(got("openai", &own), Some(json!({ "include_usage": false })), "the app's own choice stands");
    }

    #[test]
    fn requests_are_fitted_to_the_provider() {
        let v = json!({ "model": "x", "max_tokens": 5, "stream": true });
        let got = |p: &str, v: &Value| serde_json::from_slice::<Value>(&fitted(v, p, "m")).unwrap();
        assert_eq!(got("openai", &v), json!({ "model": "m", "max_completion_tokens": 5, "stream": true, "stream_options": { "include_usage": true } }));
        assert_eq!(got("openrouter", &v), json!({ "model": "m", "max_tokens": 5, "stream": true }));
        assert_eq!(got("deepseek", &json!({ "max_completion_tokens": 7 })), json!({ "model": "m", "max_tokens": 7 }));
    }

    #[tokio::test]
    async fn the_test_button_explains_what_went_wrong() {
        for (reply, want) in [
            (Reply::ok(HELLO), None),
            (Reply::status(402), Some("out of credits")),
            (Reply::status(401), Some("rejected")),
            (Reply::with(404, r#"{"error":{"message":"no such model"}}"#), Some("no such model")),
        ] {
            let s = serve(vec![(CHAT, reply)]);
            let got = try_out(&route(1, "A", &s.origin), &SecretKey::new("sk-FAKE".into())).await;
            assert_eq!(got.is_ok(), want.is_none());
            if let Some(w) = want {
                assert!(got.unwrap_err().to_string().contains(w));
            }
        }
        let s = serve(vec![("/v1/models", Reply::ok(r#"{"data":[{"id":"models/b"},{"id":"a"}]}"#))]);
        let got = models("custom", Some(&format!("{}/v1", s.origin)), &SecretKey::new("sk-FAKE".into())).await.unwrap();
        assert_eq!(got, ["a", "b"]);
    }
}
