//! One shared HTTP client and the error vocabulary rows show when a refresh
//! fails.

use crate::vault::SecretKey;
use serde::de::DeserializeOwned;
use std::sync::LazyLock;
use std::time::Duration;

static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .connect_timeout(Duration::from_secs(10))
        // Never follow a redirect with a key attached.
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("See-Bar/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("HTTP client")
});

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum FetchError {
    #[error("Key rejected ({0}) — it may be revoked or mistyped")]
    Rejected(u16),
    #[error("This key has no active {0} plan")]
    NoPlan(&'static str),
    #[error("Rate limited by the provider — will retry next refresh")]
    RateLimited,
    #[error("Provider error ({0}) — will retry next refresh")]
    Provider(u16),
    #[error("Couldn't reach {0}")]
    Network(String),
    #[error("Unexpected response from {0}")]
    Parse(String),
    #[error("No usage adapter for this provider yet")]
    Unsupported,
}

#[cfg(test)]
impl FetchError {
    pub fn is_rejected(&self) -> bool {
        matches!(self, FetchError::Rejected(_))
    }
}

pub enum Got<T> {
    Ok(T),
    /// 401/403 on an endpoint that may legitimately refuse this key type.
    Forbidden(u16),
}

fn host(url: &str) -> String {
    url.split("://").nth(1).unwrap_or(url).split('/').next().unwrap_or(url).to_owned()
}

/// How a provider wants the key presented.
pub enum Auth<'a> {
    Bearer(&'a SecretKey),
    /// A key header plus fixed extra headers (Anthropic: `x-api-key`).
    Header(&'static str, &'a SecretKey, &'a [(&'static str, &'static str)]),
}

/// GET `url` with the key as a bearer token, decoding JSON into `T`.
pub async fn get<T: DeserializeOwned>(url: &str, key: &SecretKey, query: &[(&str, &str)]) -> Result<Got<T>, FetchError> {
    get_with(url, Auth::Bearer(key), query).await
}

pub async fn get_with<T: DeserializeOwned>(url: &str, auth: Auth<'_>, query: &[(&str, &str)]) -> Result<Got<T>, FetchError> {
    send(CLIENT.get(url).query(query), url, auth).await
}

/// POST a JSON body (xAI's usage query is a POST that only reads).
pub async fn post_required_with<T: DeserializeOwned>(url: &str, auth: Auth<'_>, body: &serde_json::Value) -> Result<T, FetchError> {
    match send(CLIENT.post(url).json(body), url, auth).await? {
        Got::Ok(v) => Ok(v),
        Got::Forbidden(s) => Err(FetchError::Rejected(s)),
    }
}

async fn send<T: DeserializeOwned>(req: reqwest::RequestBuilder, url: &str, auth: Auth<'_>) -> Result<Got<T>, FetchError> {
    let host = host(url);
    let mut req = req.header("Accept", "application/json");
    req = match auth {
        Auth::Bearer(k) => req.bearer_auth(k.expose()),
        Auth::Header(name, k, extra) => {
            let mut r = req.header(name, k.expose());
            for (h, v) in extra {
                r = r.header(*h, *v);
            }
            r
        }
    };
    let resp = req
        .send()
        .await
        .map_err(|_| FetchError::Network(host.clone()))?;
    let status = resp.status().as_u16();
    match status {
        200..=299 => {}
        401 | 403 => return Ok(Got::Forbidden(status)),
        429 => return Err(FetchError::RateLimited),
        _ => return Err(FetchError::Provider(status)),
    }
    let body = resp.bytes().await.map_err(|_| FetchError::Network(host.clone()))?;
    serde_json::from_slice(&body).map(Got::Ok).map_err(|_| FetchError::Parse(host))
}

pub async fn get_required_with<T: DeserializeOwned>(url: &str, auth: Auth<'_>, query: &[(&str, &str)]) -> Result<T, FetchError> {
    match get_with(url, auth, query).await? {
        Got::Ok(v) => Ok(v),
        Got::Forbidden(s) => Err(FetchError::Rejected(s)),
    }
}

/// Like `get`, but a 401/403 means the key itself was refused.
pub async fn get_required<T: DeserializeOwned>(url: &str, key: &SecretKey, query: &[(&str, &str)]) -> Result<T, FetchError> {
    match get(url, key, query).await? {
        Got::Ok(v) => Ok(v),
        Got::Forbidden(s) => Err(FetchError::Rejected(s)),
    }
}
