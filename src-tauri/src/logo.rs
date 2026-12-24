//! A website's own logo, for APIs that aren't in the catalog. Reads the
//! site's page once for the icons it declares, then falls back to
//! `/favicon.ico`. No key or cookie is ever sent, no icon service is asked,
//! and only public host names are visited. The panel draws the result in an
//! `<img>`, where an SVG can't run scripts or load anything.

use base64::Engine;
use reqwest::Url;
use std::net::IpAddr;
use std::sync::LazyLock;
use std::time::Duration;

const MAX_PAGE: usize = 1024 * 1024;
const MAX_ICON: usize = 256 * 1024;

static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(12))
        .connect_timeout(Duration::from_secs(6))
        .redirect(reqwest::redirect::Policy::custom(|a| {
            if a.previous().len() > 5 || !public(a.url()) { a.stop() } else { a.follow() }
        }))
        .dns_resolver(std::sync::Arc::new(PublicOnly))
        .user_agent(concat!("See-Bar/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("HTTP client")
});

/// What the user typed, as an address: `stripe.com` means https.
pub fn website(input: &str) -> Option<Url> {
    let s = input.trim();
    let url = Url::parse(&if s.contains("://") { s.to_owned() } else { format!("https://{s}") }).ok()?;
    let typed_host = matches!(url.scheme(), "https" | "http") && url.host_str().is_some_and(|h| !h.is_empty());
    (typed_host && url.username().is_empty() && url.password().is_none()).then_some(url)
}

/// A host name on the internet: not an IP address, this PC or a local network.
fn public(url: &Url) -> bool {
    #[cfg(test)]
    if url.host_str() == Some("127.0.0.1") {
        return true;
    }
    let Some(host) = url.domain() else { return false };
    let host = host.trim_end_matches('.');
    matches!(url.scheme(), "https" | "http")
        && host.contains('.')
        && ![".local", ".localhost", ".internal", ".lan", ".home", ".arpa", ".test"].iter().any(|s| host.ends_with(s))
}

/// A public name can still point at a router or this PC: only addresses on the
/// internet are connected to.
struct PublicOnly;

impl reqwest::dns::Resolve for PublicOnly {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        Box::pin(async move {
            let found: Vec<_> = tokio::net::lookup_host((name.as_str(), 0)).await?.filter(|a| on_internet(a.ip())).collect();
            if found.is_empty() {
                return Err("not a public address".into());
            }
            Ok(Box::new(found.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

fn on_internet(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let [a, b, c, _] = v.octets();
            !(v.is_private()
                || v.is_loopback()
                || v.is_link_local()
                || v.is_documentation()
                || a == 0
                || a >= 224
                || (a == 100 && (64..128).contains(&b))
                || (a == 192 && b == 0 && c == 0)
                || (a == 198 && (b & 0xfe) == 18))
        }
        IpAddr::V6(v) => match v.to_ipv4_mapped() {
            Some(v4) => on_internet(v4.into()),
            // Global unicast is 2000::/3; NAT64 (64:ff9b::/96) carries an IPv4.
            None if v.segments()[..6] == [0x64, 0xff9b, 0, 0, 0, 0] => {
                let [.., a, b, c, d] = v.octets();
                on_internet(IpAddr::from([a, b, c, d]))
            }
            None => v.segments()[0] & 0xe000 == 0x2000,
        },
    }
}

/// Hosting domains: the part above belongs to the host, not the site.
const SHARED: &[&str] = &[
    "workers.dev", "pages.dev", "vercel.app", "netlify.app", "github.io", "herokuapp.com", "run.app", "fly.dev",
    "azurewebsites.net", "onrender.com", "amazonaws.com", "railway.app", "web.app",
];

/// Hosts to try: the one given, then its parents. API hosts rarely have a
/// page of their own, so `api.stripe.com` asks `stripe.com` first.
fn hosts(host: &str) -> Vec<String> {
    let labels: Vec<&str> = host.trim_end_matches('.').split('.').collect();
    let n = labels.len();
    let two_part = n >= 3
        && labels[n - 1].len() == 2
        && ["co", "com", "net", "org", "gov", "edu", "ac", "or", "go", "ne"].contains(&labels[n - 2]);
    let base = if two_part { 3 } else { 2 };
    let mut out: Vec<String> = (0..=n.saturating_sub(base)).map(|i| labels[i..].join(".")).collect();
    out.retain(|h| !SHARED.contains(&h.as_str()));
    if out.len() > 1 && labels[0].split('-').any(|w| w == "api") {
        out.rotate_left(1);
    }
    out.truncate(3);
    out
}

/// The logo as a `data:` URI, or `None` when the site offers none we can use.
pub async fn find(url: &Url) -> Option<String> {
    if !public(url) {
        return None;
    }
    for host in hosts(url.host_str()?) {
        let mut page = url.clone();
        page.set_host(Some(&host)).ok()?;
        page.set_path("/");
        page.set_query(None);
        page.set_fragment(None);
        let (at, html) = match read(&page, MAX_PAGE).await {
            Some((at, body)) => (at, String::from_utf8_lossy(&body).into_owned()),
            None => (page, String::new()),
        };
        let mut tries = icons(&html, &at);
        tries.truncate(4);
        tries.extend(at.join("/favicon.ico"));
        for icon in tries.iter().filter(|u| public(u)) {
            if let Some((_, bytes)) = read(icon, MAX_ICON).await {
                if let Some(mime) = sniff(&bytes) {
                    return Some(format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes)));
                }
            }
        }
    }
    None
}

/// The body and final address of a successful GET, unless it is over `max`.
async fn read(url: &Url, max: usize) -> Option<(Url, Vec<u8>)> {
    let mut r = CLIENT.get(url.clone()).header("Accept", "text/html,image/*;q=0.9,*/*;q=0.8").send().await.ok()?;
    if !r.status().is_success() {
        return None;
    }
    let at = r.url().clone();
    let mut body = Vec::new();
    while let Some(chunk) = r.chunk().await.ok()? {
        if body.len() + chunk.len() > max {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    Some((at, body))
}

/// The page's declared icons, best first. Touch icons lead: they are large
/// and have their own background, so they stay visible on a dark panel.
fn icons(html: &str, base: &Url) -> Vec<Url> {
    let lower = html.to_ascii_lowercase();
    let mut found: Vec<(i32, Url)> = Vec::new();
    let mut from = 0;
    while let Some(i) = lower[from..].find("<link") {
        let start = from + i + 5;
        let end = tag_end(html, start);
        from = end;
        let get = |name| attr(&html[start..end], name);
        let (Some(rel), Some(href)) = (get("rel"), get("href")) else { continue };
        if href.trim().is_empty() {
            continue;
        }
        let rel = rel.to_ascii_lowercase();
        let Ok(url) = base.join(href.trim()) else { continue };
        if !matches!(url.scheme(), "https" | "http") {
            continue;
        }
        let px = get("sizes").and_then(|s| s.to_ascii_lowercase().split(['x', ' ']).next()?.parse::<i32>().ok()).unwrap_or(0).min(512);
        let svg = url.path().ends_with(".svg") || get("type").is_some_and(|t| t.contains("svg"));
        let mut score = if rel.starts_with("apple-touch-icon") {
            2000 + px
        } else if !rel.split_whitespace().any(|r| r == "icon") {
            continue;
        } else if svg {
            1500
        } else {
            px
        };
        let media = get("media").unwrap_or_default();
        score += if media.contains("dark") { 100 } else if media.contains("light") { -100 } else { 0 };
        found.push((score, url));
    }
    found.sort_by_key(|(s, _)| -s);
    found.dedup_by(|a, b| a.1 == b.1);
    found.into_iter().map(|(_, u)| u).collect()
}

/// Where a tag closes: the first `>` outside quotes.
fn tag_end(html: &str, start: usize) -> usize {
    let mut quote = None;
    for (i, b) in html.as_bytes()[start..].iter().enumerate() {
        match (quote, b) {
            (Some(q), _) if q == *b => quote = None,
            (None, b'"' | b'\'') => quote = Some(*b),
            (None, b'>') => return start + i,
            _ => {}
        }
    }
    html.len()
}

fn attr(tag: &str, name: &str) -> Option<String> {
    let mut rest = tag;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '/');
        if rest.is_empty() {
            return None;
        }
        let stop = rest.find(|c: char| c == '=' || c == '/' || c.is_ascii_whitespace()).unwrap_or(rest.len());
        let key = &rest[..stop];
        rest = rest[stop..].trim_start();
        let mut value = "";
        if let Some(r) = rest.strip_prefix('=') {
            let r = r.trim_start();
            let (v, after) = match r.chars().next() {
                Some(q @ ('"' | '\'')) => r[1..].split_once(q).unwrap_or((&r[1..], "")),
                _ => r.split_at(r.find(|c: char| c.is_ascii_whitespace()).unwrap_or(r.len())),
            };
            (value, rest) = (v, after);
        }
        if key.eq_ignore_ascii_case(name) {
            return Some(value.replace("&amp;", "&"));
        }
    }
}

/// The image type from the bytes themselves: many sites answer a missing icon
/// with their home page and a 200.
fn sniff(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        // Width, big-endian: skip tracking pixels.
        let w = u32::from_be_bytes(b.get(16..20)?.try_into().ok()?);
        return (w >= 16).then_some("image/png");
    }
    if b.starts_with(&[0, 0, 1, 0]) && b.len() > 22 {
        return Some("image/x-icon");
    }
    if b.starts_with(b"\xff\xd8\xff") {
        return Some("image/jpeg");
    }
    if b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP") {
        return Some("image/webp");
    }
    if b.starts_with(b"GIF8") && b.len() > 100 {
        return Some("image/gif");
    }
    let text = std::str::from_utf8(b).ok()?.to_ascii_lowercase();
    (text.contains("<svg") && !text.contains("<html")).then_some("image/svg+xml")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::testserver::{Reply, serve};

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn addresses_people_type() {
        assert_eq!(website(" stripe.com ").unwrap().as_str(), "https://stripe.com/");
        assert_eq!(website("http://10.0.0.5:8080/v1").unwrap().port(), Some(8080));
        for bad in ["", "ftp://x.com", "https://", "javascript:alert(1)", "https://me:pw@x.com", "two words"] {
            assert!(website(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn only_public_hosts_are_visited() {
        for no in ["http://localhost:11434", "http://192.168.0.1", "http://[::1]/", "https://nas.local", "https://router"] {
            assert!(!public(&u(no)), "{no}");
        }
        assert!(public(&u("https://api.stripe.com")));
    }

    #[test]
    fn only_internet_addresses_are_connected_to() {
        for no in ["10.0.0.5", "192.168.1.1", "172.20.0.1", "127.0.0.1", "169.254.1.1", "100.64.0.1", "0.0.0.0", "224.0.0.1", "::1", "fe80::1", "fd00::1", "::ffff:192.168.1.1", "64:ff9b::a00:5"] {
            assert!(!on_internet(no.parse().unwrap()), "{no}");
        }
        for yes in ["1.1.1.1", "104.18.0.1", "2606:4700::1111", "64:ff9b::101:101"] {
            assert!(on_internet(yes.parse().unwrap()), "{yes}");
        }
    }

    #[tokio::test]
    async fn a_name_for_this_pc_is_refused() {
        let e = CLIENT.get("http://localhost:9/").send().await.unwrap_err();
        assert!(format!("{e:?}").contains("not a public address"), "{e:?}");
    }

    #[test]
    fn which_hosts_to_ask() {
        assert_eq!(hosts("api.stripe.com"), ["stripe.com", "api.stripe.com"]);
        assert_eq!(hosts("console.x.ai"), ["console.x.ai", "x.ai"]);
        assert_eq!(hosts("shop.example.co.uk"), ["shop.example.co.uk", "example.co.uk"]);
        assert_eq!(hosts("mine.workers.dev"), ["mine.workers.dev"]);
        assert_eq!(hosts("github.com"), ["github.com"]);
    }

    #[test]
    fn reads_declared_icons_best_first() {
        let html = r#"<LINK rel=stylesheet href=/a.css><link rel="shortcut icon" href="/f.ico">
            <link href='/i.svg?a=1&amp;b=2' rel='icon' type="image/svg+xml"/>
            <link rel="mask-icon" href="/mask.svg"><link rel="icon" sizes="96x96" href="//cdn.x.com/96.png">
            <link rel="icon" href="data:,"><link rel="apple-touch-icon" title="a > b" sizes="180x180" href="touch.png">"#;
        let got: Vec<String> = icons(html, &u("https://x.com/en/")).iter().map(|u| u.to_string()).collect();
        assert_eq!(got, ["https://x.com/en/touch.png", "https://x.com/i.svg?a=1&b=2", "https://cdn.x.com/96.png", "https://x.com/f.ico"]);
        // Broken markup ends quietly.
        assert!(icons("<link rel=\"icon", &u("https://x.com")).is_empty());
        assert!(icons("<link é rel='icon' href", &u("https://x.com")).is_empty());
    }

    #[tokio::test]
    async fn skips_pages_posing_as_icons_and_sends_no_key() {
        let srv = serve(vec![
            ("/", Reply::ok(r#"<link rel="apple-touch-icon" href="/gone.png"><link rel="icon" href="/i.svg">"#)),
            ("/gone.png", Reply::ok("<!doctype html><html><svg></svg></html>")),
            ("/i.svg", Reply::ok("<svg xmlns='http://www.w3.org/2000/svg'/>")),
        ]);
        let got = find(&u(&format!("{}/v1/models?x=1", srv.origin))).await.unwrap();
        assert!(got.starts_with("data:image/svg+xml;base64,"));
        assert_eq!(srv.paths(), ["/", "/gone.png", "/i.svg"]);
        assert_eq!(srv.auth_headers(), [""]);
    }

    #[tokio::test]
    async fn no_icon_is_none() {
        let srv = serve(vec![("/", Reply::ok("<html></html>"))]);
        assert!(find(&u(&srv.origin)).await.is_none());
    }

    /// Real sites: `cargo test real_sites -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore]
    async fn real_sites() {
        for s in ["cloudflare.com", "api.stripe.com", "github.com", "https://api.notion.com/v1", "resend.com", "api.telegram.org", "supabase.com", "developer.spotify.com", "naver.com", "replicate.com", "openweathermap.org"] {
            let got = find(&website(s).unwrap()).await;
            println!("{s}: {}", got.map_or("none".into(), |g| format!("{} {} B", &g[..g.find(',').unwrap()], g.len() * 3 / 4)));
        }
    }
}
