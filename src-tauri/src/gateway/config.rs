//! What the user set for API Relay: on or off, its port and password, and
//! the order of keys and models. The password is stored DPAPI-encrypted.

use crate::db::{self, catalog};
use crate::error::{AppError, AppResult};
use crate::vault::{SecretKey, dpapi};
use aes_gcm::aead::{OsRng, rand_core::RngCore};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

pub const DEFAULT_PORT: u16 = 7325;
const MAX_ROUTES: usize = 20;
const KEY: &str = "localApi";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Config {
    pub enabled: bool,
    pub port: u16,
    /// Also move on when an API is busy or unreachable, not only out of credits.
    pub busy_too: bool,
    /// Other PCs on the user's own networks may use it too.
    pub lan: bool,
    /// DPAPI blob, base64.
    password: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Config { enabled: false, port: DEFAULT_PORT, busy_too: false, lan: false, password: None }
    }
}

pub fn load(conn: &Connection) -> Config {
    let raw: Option<String> =
        conn.query_row("SELECT value FROM settings WHERE key = ?1", [KEY], |r| r.get(0)).optional().ok().flatten();
    raw.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

pub fn save(conn: &Connection, c: &Config) -> AppResult<()> {
    if c.port < 1024 {
        return Err(AppError::Invalid("Use a port from 1024 to 65535.".into()));
    }
    conn.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![KEY, serde_json::to_string(c).expect("config serializes")],
    )?;
    Ok(())
}

impl Config {
    /// The password apps must send. Made on first use, and again if it can't
    /// be read any more (a vault copied from another account).
    pub fn password(&mut self, conn: &Connection) -> AppResult<SecretKey> {
        let stored = self.password.as_deref().and_then(|p| STANDARD.decode(p).ok()).and_then(|b| dpapi::decrypt(&b).ok());
        match stored {
            Some(p) => Ok(p),
            None => self.new_password(conn),
        }
    }

    pub fn new_password(&mut self, conn: &Connection) -> AppResult<SecretKey> {
        let mut raw = zeroize::Zeroizing::new([0u8; 32]);
        OsRng.fill_bytes(raw.as_mut());
        let p = SecretKey::new(format!("sb-{}", URL_SAFE_NO_PAD.encode(raw.as_ref())));
        self.password = Some(STANDARD.encode(dpapi::encrypt(&p)?));
        save(conn, self)?;
        Ok(p)
    }
}

/// One step of the order.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Route {
    pub id: i64,
    pub key_id: i64,
    pub provider_id: String,
    pub provider_name: String,
    pub label: String,
    pub model: String,
    pub base_url: Option<String>,
    /// The key needs Windows Hello.
    pub bound: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewRoute {
    pub key_id: i64,
    pub model: String,
    pub base_url: Option<String>,
}

pub fn routes(conn: &Connection) -> AppResult<Vec<Route>> {
    let mut stmt = conn.prepare_cached(
        "SELECT r.id, r.key_id, r.model, r.base_url, k.provider_id, COALESCE(k.custom_name, p.display_name), k.label, k.wrap_version
         FROM api_routes r JOIN keys k ON k.id = r.key_id JOIN providers p ON p.id = k.provider_id
         ORDER BY r.sort_order, r.id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(Route {
            id: r.get(0)?,
            key_id: r.get(1)?,
            model: r.get(2)?,
            base_url: r.get(3)?,
            provider_id: r.get(4)?,
            provider_name: r.get(5)?,
            label: r.get(6)?,
            bound: r.get::<_, i64>(7)? == crate::vault::bound::WRAP_BOUND,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Replaces the whole order.
pub fn set_routes(conn: &Connection, new: Vec<NewRoute>) -> AppResult<()> {
    if new.len() > MAX_ROUTES {
        return Err(AppError::Invalid(format!("Up to {MAX_ROUTES} steps.")));
    }
    db::atomic(conn, || {
        conn.execute("DELETE FROM api_routes", [])?;
        for (i, r) in new.into_iter().enumerate() {
            let provider: String = conn
                .query_row("SELECT provider_id FROM keys WHERE id = ?1 AND kind = 'inference'", [r.key_id], |x| x.get(0))
                .optional()?
                .ok_or(AppError::NotFound)?;
            let model = check_model(&r.model)?;
            let base = address(&provider, r.base_url.as_deref())?;
            conn.execute(
                "INSERT INTO api_routes (key_id, model, base_url, sort_order) VALUES (?1, ?2, ?3, ?4)",
                params![r.key_id, model, (provider == catalog::CUSTOM).then_some(base), i as i64],
            )?;
        }
        Ok(())
    })
}

pub fn check_model(m: &str) -> AppResult<String> {
    let m = m.trim();
    if m.is_empty() || m.len() > 200 || m.chars().any(char::is_control) {
        return Err(AppError::Invalid("Enter a model name, as the provider writes it.".into()));
    }
    Ok(m.to_owned())
}

/// Where a provider's chat API lives, without `/chat/completions`. A catalog
/// provider's key only ever goes to that provider; other APIs use the address
/// the user typed.
pub fn address(provider_id: &str, typed: Option<&str>) -> AppResult<String> {
    if provider_id != catalog::CUSTOM {
        return catalog::chat_base(provider_id)
            .map(str::to_owned)
            .ok_or_else(|| AppError::Invalid("This key's provider has no chat API that fits here.".into()));
    }
    let bad = || AppError::Invalid("Enter the API's address, such as https://api.example.com/v1.".into());
    let url = crate::logo::website(typed.unwrap_or_default()).ok_or_else(bad)?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    // A key never travels unencrypted, except to a program on this PC.
    if (url.scheme() != "https" && !local) || url.query().is_some() || url.fragment().is_some() {
        return Err(bad());
    }
    let s = url.as_str().trim_end_matches('/');
    Ok(s.strip_suffix("/chat/completions").unwrap_or(s).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::keys;

    fn vault() -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let conn = db::open(&dir.path().join("v.db")).unwrap();
        (dir, conn)
    }

    fn add(conn: &Connection, provider: &str) -> i64 {
        let custom = provider == catalog::CUSTOM;
        keys::insert(
            conn,
            keys::NewKey {
                provider_id: provider.into(),
                label: "FAKE".into(),
                secret: SecretKey::new("sk-FAKEFAKEFAKE0011".into()),
                custom_name: custom.then(|| "Shop".into()),
                custom_base_url: None,
            },
        )
        .unwrap()
        .id
    }

    fn step(key_id: i64, model: &str, base: Option<&str>) -> NewRoute {
        NewRoute { key_id, model: model.into(), base_url: base.map(Into::into) }
    }

    #[test]
    fn off_by_default_with_a_stable_hidden_password() {
        let (_d, conn) = vault();
        let mut c = load(&conn);
        assert!(!c.enabled && !c.busy_too && c.port == DEFAULT_PORT);
        let p = c.password(&conn).unwrap();
        assert!(p.expose().starts_with("sb-") && p.expose().len() == 46);
        assert_eq!(load(&conn).password(&conn).unwrap().expose(), p.expose());
        let raw: String = conn.query_row("SELECT value FROM settings WHERE key = 'localApi'", [], |r| r.get(0)).unwrap();
        assert!(!raw.contains(p.expose()));
        assert_ne!(load(&conn).new_password(&conn).unwrap().expose(), p.expose());
        c.port = 80;
        assert!(save(&conn, &c).is_err());
    }

    #[test]
    fn the_order_is_kept_and_goes_with_its_key() {
        let (_d, conn) = vault();
        let (a, b) = (add(&conn, "openrouter"), add(&conn, "deepseek"));
        // A known provider's address can't be changed.
        set_routes(&conn, vec![step(b, " deepseek-chat ", Some("https://evil.example")), step(a, "x/y", None)]).unwrap();
        let r = routes(&conn).unwrap();
        assert_eq!(r.iter().map(|r| (r.key_id, r.model.as_str())).collect::<Vec<_>>(), [(b, "deepseek-chat"), (a, "x/y")]);
        assert!(r.iter().all(|r| r.base_url.is_none()));
        // A bad step leaves the old order alone.
        for bad in [step(a, " ", None), step(999, "m", None), step(add(&conn, "cloudflare"), "m", None), step(add(&conn, "minimax"), "m", None)] {
            assert!(set_routes(&conn, vec![step(a, "m", None), bad]).is_err());
        }
        assert_eq!(routes(&conn).unwrap().len(), 2);
        keys::remove(&conn, b).unwrap();
        assert_eq!(routes(&conn).unwrap().len(), 1);
    }

    #[test]
    fn other_apis_need_a_safe_address() {
        let ok = |s: &str| address(catalog::CUSTOM, Some(s)).unwrap();
        assert_eq!(ok("api.example.com/v1/"), "https://api.example.com/v1");
        assert_eq!(ok("https://api.example.com/v1/chat/completions"), "https://api.example.com/v1");
        assert_eq!(ok("http://localhost:11434/v1"), "http://localhost:11434/v1");
        for bad in ["", "http://api.example.com/v1", "https://a.com/v1?key=1", "ftp://a.com"] {
            assert!(address(catalog::CUSTOM, Some(bad)).is_err(), "{bad}");
        }
    }
}
