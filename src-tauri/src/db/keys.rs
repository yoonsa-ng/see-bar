//! The `keys` table. Rows leaving this module (`KeyRow`) never carry
//! ciphertext or plaintext: only what the panel may show.

use super::{catalog, snapshots};
use crate::error::{AppError, AppResult};
use crate::vault::bound::{self, Master};
use crate::vault::{SecretKey, dpapi};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct KeyRow {
    pub id: i64,
    pub provider_id: String,
    pub provider_name: String,
    pub provider_class: String,
    pub label: String,
    pub last4: String,
    pub kind: String,
    pub validated: bool,
    /// Other APIs: the website or API address the user gave.
    pub custom_base_url: Option<String>,
    /// Other APIs: that website's logo, as a `data:` URI.
    pub logo: Option<String>,
    pub sort_order: i64,
    pub created_at: String,
    /// Has a live usage adapter (and, for OpenAI/Anthropic, an admin key).
    pub tracked: bool,
    /// OpenAI/Anthropic: last 4 of the vaulted admin key, if any.
    pub admin_last4: Option<String>,
    pub budget: Option<f64>,
    pub low_balance_threshold: Option<f64>,
    /// Requires a Windows Hello gesture to decrypt.
    pub bound: bool,
    /// OpenAI/Anthropic: whether the admin key is Hello-bound.
    pub admin_bound: Option<bool>,
    /// Last refresh attempt, success or not.
    pub last_checked_at: Option<String>,
    /// The last attempt's error; the figures shown are then stale.
    pub last_error: Option<String>,
    pub usage: Option<snapshots::Summary>,
}

pub struct NewKey {
    pub provider_id: String,
    pub label: String,
    pub secret: SecretKey,
    pub custom_name: Option<String>,
    pub custom_base_url: Option<String>,
}

const SELECT: &str = "
    SELECT k.id, k.provider_id,
           CASE WHEN k.provider_id = 'custom' AND k.custom_name IS NOT NULL
                THEN k.custom_name ELSE p.display_name END,
           p.class, k.label, k.last4, k.kind, k.validated, k.custom_base_url,
           k.sort_order, k.created_at, k.last_checked_at, k.last_status,
           (SELECT a.last4 FROM keys a WHERE a.parent_key_id = k.id AND a.kind = 'admin' LIMIT 1),
           k.budget, k.low_balance_threshold, k.wrap_version,
           (SELECT a.wrap_version FROM keys a WHERE a.parent_key_id = k.id AND a.kind = 'admin' LIMIT 1),
           k.logo
    FROM keys k JOIN providers p ON p.id = k.provider_id";

fn row(r: &Row) -> rusqlite::Result<KeyRow> {
    Ok(KeyRow {
        id: r.get(0)?,
        provider_id: r.get(1)?,
        provider_name: r.get(2)?,
        provider_class: r.get(3)?,
        label: r.get(4)?,
        last4: r.get(5)?,
        kind: r.get(6)?,
        validated: r.get(7)?,
        custom_base_url: r.get(8)?,
        logo: r.get(18)?,
        sort_order: r.get(9)?,
        created_at: r.get(10)?,
        tracked: false,
        last_checked_at: r.get(11)?,
        last_error: r.get::<_, Option<String>>(12)?.filter(|s| s != "ok"),
        admin_last4: r.get(13)?,
        budget: r.get(14)?,
        low_balance_threshold: r.get(15)?,
        bound: r.get::<_, i64>(16)? == bound::WRAP_BOUND,
        admin_bound: r.get::<_, Option<i64>>(17)?.map(|v| v == bound::WRAP_BOUND),
        usage: None,
    })
}

fn clean(s: Option<String>) -> Option<String> {
    s.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

fn check_label(label: &str) -> AppResult<String> {
    let label = label.trim();
    if label.is_empty() {
        return Err(AppError::Invalid("Give the key a label.".into()));
    }
    if label.chars().count() > 80 {
        return Err(AppError::Invalid("Keep the label under 80 characters.".into()));
    }
    Ok(label.to_owned())
}

fn with_usage(conn: &Connection, mut k: KeyRow) -> AppResult<KeyRow> {
    k.tracked = crate::providers::supports(&k.provider_id)
        && k.kind == "inference"
        && (!crate::providers::needs_admin(&k.provider_id) || k.admin_last4.is_some());
    let ctx = snapshots::KeyCtx { budget: k.budget, threshold: k.low_balance_threshold };
    k.usage = snapshots::summary(conn, k.id, chrono::Utc::now(), ctx)?;
    Ok(k)
}

/// The panel's rows: inference keys only. Admin keys show on their parent.
pub fn list(conn: &Connection) -> AppResult<Vec<KeyRow>> {
    let mut stmt = conn.prepare(&format!("{SELECT} WHERE k.kind = 'inference' ORDER BY k.sort_order, k.id"))?;
    let rows = stmt.query_map([], row)?.collect::<Result<Vec<_>, _>>()?;
    rows.into_iter().map(|k| with_usage(conn, k)).collect()
}

pub fn get(conn: &Connection, id: i64) -> AppResult<KeyRow> {
    let k = conn
        .query_row(&format!("{SELECT} WHERE k.id = ?1"), [id], row)
        .optional()?
        .ok_or(AppError::NotFound)?;
    with_usage(conn, k)
}

/// The checks `insert` makes that need no network, run before a live
/// validation call so a typo'd label never costs a provider round trip.
pub fn precheck(provider_id: &str, label: &str, secret: &SecretKey) -> AppResult<()> {
    if catalog::find(provider_id).is_none() {
        return Err(AppError::Invalid("Unknown provider.".into()));
    }
    check_label(label)?;
    secret.check_shape().map_err(|m| AppError::Invalid(m.into()))
}

/// Records a refresh attempt: `Ok` marks the key validated.
pub fn mark_checked(conn: &Connection, id: i64, at: &str, error: Option<&str>) -> AppResult<()> {
    match error {
        None => conn.execute(
            "UPDATE keys SET last_status = 'ok', last_checked_at = ?1, validated = 1 WHERE id = ?2",
            params![at, id],
        )?,
        Some(e) => conn.execute(
            "UPDATE keys SET last_status = ?1, last_checked_at = ?2 WHERE id = ?3",
            params![e, at, id],
        )?,
    };
    Ok(())
}

/// One refresh job: figures land on `row_id`; the call uses `secret_id`
/// (the row's own key, or its admin key for OpenAI/Anthropic).
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub row_id: i64,
    pub secret_id: i64,
    pub provider_id: String,
    /// `secret_id` needs an open Windows Hello session.
    pub bound: bool,
}

/// Tracked rows whose last attempt is older than `max_age_secs` (or never).
pub fn due(conn: &Connection, max_age_secs: Option<i64>, only: Option<&[i64]>) -> AppResult<Vec<Target>> {
    let cutoff = max_age_secs.map(|s| crate::providers::iso(chrono::Utc::now() - chrono::Duration::seconds(s)));
    let mut stmt = conn.prepare(
        "SELECT k.id, a.id, k.provider_id, k.wrap_version, a.wrap_version FROM keys k
         LEFT JOIN keys a ON a.parent_key_id = k.id AND a.kind = 'admin'
         WHERE k.kind = 'inference' AND (?1 IS NULL OR k.last_checked_at IS NULL OR k.last_checked_at < ?1)
         ORDER BY k.sort_order, k.id",
    )?;
    let rows = stmt
        .query_map([cutoff], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?, r.get::<_, Option<i64>>(4)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows
        .into_iter()
        .filter(|(id, _, p, ..)| crate::providers::supports(p) && only.is_none_or(|o| o.contains(id)))
        .filter_map(|(id, admin, p, wrap, admin_wrap)| {
            let (secret_id, wrap) = if crate::providers::needs_admin(&p) { (admin?, admin_wrap?) } else { (id, wrap) };
            Some(Target { row_id: id, secret_id, provider_id: p, bound: wrap == bound::WRAP_BOUND })
        })
        .collect())
}

/// Vaults an admin key under its inference key (a second,
/// separately vaulted credential). Replaces any earlier one.
pub fn set_admin(conn: &Connection, parent_id: i64, secret: SecretKey) -> AppResult<KeyRow> {
    let parent = get(conn, parent_id)?;
    if !crate::providers::needs_admin(&parent.provider_id) {
        return Err(AppError::Invalid("Only OpenAI, Anthropic and xAI keys take an admin key.".into()));
    }
    secret.check_shape().map_err(|m| AppError::Invalid(m.into()))?;
    let ciphertext = dpapi::encrypt(&secret)?;
    let last4 = secret.last4();
    drop(secret);
    super::atomic(conn, || {
        conn.execute("DELETE FROM keys WHERE parent_key_id = ?1 AND kind = 'admin'", [parent_id])?;
        conn.execute(
            "INSERT INTO keys (provider_id, label, ciphertext, wrap_version, last4, kind, parent_key_id, sort_order)
             VALUES (?1, ?2, ?3, ?4, ?5, 'admin', ?6, -1)",
            params![parent.provider_id, format!("{} (admin)", parent.label), ciphertext, dpapi::WRAP_VERSION, last4, parent_id],
        )?;
        Ok(())
    })?;
    get(conn, parent_id)
}

/// Removes the admin key; the row stays, untracked. Its figures (org spend)
/// no longer apply, so they go too.
pub fn remove_admin(conn: &Connection, parent_id: i64) -> AppResult<KeyRow> {
    conn.execute("DELETE FROM keys WHERE parent_key_id = ?1 AND kind = 'admin'", [parent_id])?;
    conn.execute("DELETE FROM snapshots WHERE key_id = ?1", [parent_id])?;
    conn.execute("UPDATE keys SET last_status = NULL, last_checked_at = NULL, low_alerted = 0 WHERE id = ?1", [parent_id])?;
    get(conn, parent_id)
}

fn check_amount(v: Option<f64>, what: &str) -> AppResult<Option<f64>> {
    match v {
        Some(x) if !x.is_finite() || x < 0.0 || x > 1e9 => Err(AppError::Invalid(format!("Enter a {what} of zero or more."))),
        other => Ok(other),
    }
}

/// A budget as typed, checked before anything is saved.
pub fn check_budget(v: Option<f64>) -> AppResult<Option<f64>> {
    check_amount(v, "budget")
}

pub fn set_budget(conn: &Connection, id: i64, budget: Option<f64>) -> AppResult<KeyRow> {
    let budget = check_budget(budget)?;
    conn.execute("UPDATE keys SET budget = ?1 WHERE id = ?2", params![budget, id])?;
    get(conn, id)
}

pub fn set_threshold(conn: &Connection, id: i64, threshold: Option<f64>) -> AppResult<KeyRow> {
    let threshold = check_amount(threshold, "threshold")?;
    conn.execute("UPDATE keys SET low_balance_threshold = ?1 WHERE id = ?2", params![threshold, id])?;
    get(conn, id)
}

/// An optional website, with `https://` filled in when it was left out.
fn check_website(input: Option<String>) -> AppResult<Option<String>> {
    let Some(s) = clean(input) else { return Ok(None) };
    let url = crate::logo::website(&s).ok_or_else(|| AppError::Invalid("Enter a website such as example.com.".into()))?;
    Ok(Some(if s.contains("://") { s } else { url.as_str().trim_end_matches('/').to_owned() }))
}

/// Changes another API's website; the old site's logo goes with it.
pub fn set_website(conn: &Connection, id: i64, website: Option<String>) -> AppResult<KeyRow> {
    let website = check_website(website)?;
    let n = conn.execute(
        "UPDATE keys SET custom_base_url = ?1, logo = NULL WHERE id = ?2 AND provider_id = ?3",
        params![website, id, catalog::CUSTOM],
    )?;
    if n == 0 {
        return Err(AppError::NotFound);
    }
    get(conn, id)
}

/// Keeps a logo found for `website`, unless the website changed meanwhile.
pub fn set_logo(conn: &Connection, id: i64, website: &str, logo: &str) -> AppResult<()> {
    conn.execute("UPDATE keys SET logo = ?1 WHERE id = ?2 AND custom_base_url = ?3", params![logo, id, website])?;
    Ok(())
}

/// Saves the user's manual row order. `ids` lists every row.
pub fn reorder(conn: &Connection, ids: &[i64]) -> AppResult<()> {
    let tx = conn.unchecked_transaction()?;
    for (i, id) in ids.iter().enumerate() {
        tx.execute("UPDATE keys SET sort_order = ?1 WHERE id = ?2 AND kind = 'inference'", params![i as i64, id])?;
    }
    tx.commit()?;
    Ok(())
}

pub fn low_alerted(conn: &Connection, id: i64) -> AppResult<bool> {
    Ok(conn.query_row("SELECT low_alerted FROM keys WHERE id = ?1", [id], |r| r.get(0))?)
}

pub fn set_low_alerted(conn: &Connection, id: i64, on: bool) -> AppResult<()> {
    conn.execute("UPDATE keys SET low_alerted = ?1 WHERE id = ?2", params![on, id])?;
    Ok(())
}

/// Encrypts and stores a new key. The plaintext is wiped when `new.secret` drops.
pub fn insert(conn: &Connection, new: NewKey) -> AppResult<KeyRow> {
    if catalog::find(&new.provider_id).is_none() {
        return Err(AppError::Invalid("Unknown provider.".into()));
    }
    let label = check_label(&new.label)?;
    new.secret.check_shape().map_err(|m| AppError::Invalid(m.into()))?;

    let is_custom = new.provider_id == catalog::CUSTOM;
    let custom_name = if is_custom { clean(new.custom_name) } else { None };
    let custom_base_url = if is_custom { check_website(new.custom_base_url)? } else { None };
    if is_custom && custom_name.is_none() {
        return Err(AppError::Invalid("Give the API a name.".into()));
    }

    let ciphertext = dpapi::encrypt(&new.secret)?;
    let last4 = new.secret.last4();
    drop(new.secret);

    conn.execute(
        "INSERT INTO keys (provider_id, label, ciphertext, wrap_version, last4,
                           custom_name, custom_base_url, sort_order)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7,
                 (SELECT COALESCE(MAX(sort_order), -1) + 1 FROM keys))",
        params![
            new.provider_id,
            label,
            ciphertext,
            dpapi::WRAP_VERSION,
            last4,
            custom_name,
            custom_base_url
        ],
    )?;
    get(conn, conn.last_insert_rowid())
}

pub fn rename(conn: &Connection, id: i64, label: &str) -> AppResult<KeyRow> {
    let label = check_label(label)?;
    let n = conn.execute("UPDATE keys SET label = ?1 WHERE id = ?2", params![label, id])?;
    if n == 0 {
        return Err(AppError::NotFound);
    }
    get(conn, id)
}

pub fn remove(conn: &Connection, id: i64) -> AppResult<()> {
    let n = conn.execute("DELETE FROM keys WHERE id = ?1", [id])?;
    if n == 0 {
        return Err(AppError::NotFound);
    }
    Ok(())
}

/// Decrypts one key for in-process use (copy/reveal, provider calls). A
/// Hello-bound key needs the master key from an open unlock session.
pub fn decrypt(conn: &Connection, id: i64) -> AppResult<SecretKey> {
    match decrypt_with(conn, id, crate::session::master().as_ref()) {
        // Unlocked, yet no master key: "unlock to use it" would lead nowhere.
        Err(AppError::Locked) if crate::session::is_unlocked() => Err(AppError::Vault(UNOPENABLE.into())),
        r => r,
    }
}

const UNOPENABLE: &str = "Windows Hello couldn't open this key. If you reset Hello or its PIN, remove this key and paste it again, or bring it back from an export";

/// Whether any stored key, admin keys included, is Hello-bound.
pub fn any_bound(conn: &Connection) -> AppResult<bool> {
    Ok(conn.query_row("SELECT EXISTS (SELECT 1 FROM keys WHERE wrap_version = ?1)", [bound::WRAP_BOUND], |r| r.get(0))?)
}

/// `decrypt` with an explicit master key (export, tests).
pub fn decrypt_with(conn: &Connection, id: i64, master: Option<&Master>) -> AppResult<SecretKey> {
    let (cipher, ver): (Vec<u8>, i64) = conn
        .query_row("SELECT ciphertext, wrap_version FROM keys WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?
        .ok_or(AppError::NotFound)?;
    match ver {
        dpapi::WRAP_VERSION => dpapi::decrypt(&cipher),
        bound::WRAP_BOUND => bound::decrypt(master.ok_or(AppError::Locked)?, &cipher),
        v => Err(AppError::Vault(format!("unknown key format {v}"))),
    }
}

/// The admin key stored under an OpenAI/Anthropic row, if any.
pub fn admin_child(conn: &Connection, parent_id: i64) -> AppResult<Option<i64>> {
    Ok(conn
        .query_row("SELECT id FROM keys WHERE parent_key_id = ?1 AND kind = 'admin'", [parent_id], |r| r.get(0))
        .optional()?)
}

/// Re-wraps one stored key: Hello-bound (`on`) or DPAPI only. `id` may be an
/// inference key or an admin key.
pub fn set_bound(conn: &Connection, id: i64, on: bool, master: &Master) -> AppResult<()> {
    let (cipher, ver): (Vec<u8>, i64) = conn
        .query_row("SELECT ciphertext, wrap_version FROM keys WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?
        .ok_or(AppError::NotFound)?;
    if (ver == bound::WRAP_BOUND) == on {
        return Ok(());
    }
    let secret = if ver == bound::WRAP_BOUND { bound::decrypt(master, &cipher)? } else { dpapi::decrypt(&cipher)? };
    let (new, ver) = if on {
        (bound::encrypt(master, &secret)?, bound::WRAP_BOUND)
    } else {
        (dpapi::encrypt(&secret)?, dpapi::WRAP_VERSION)
    };
    drop(secret);
    conn.execute("UPDATE keys SET ciphertext = ?1, wrap_version = ?2 WHERE id = ?3", params![new, ver, id])?;
    Ok(())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::db;

    fn new_key(provider: &str, label: &str, secret: &str) -> NewKey {
        NewKey {
            provider_id: provider.into(),
            label: label.into(),
            secret: SecretKey::new(secret.into()),
            custom_name: None,
            custom_base_url: None,
        }
    }

    fn db() -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let conn = db::open(&dir.path().join("vault.db")).unwrap();
        (dir, conn)
    }

    #[test]
    fn due_says_which_keys_wait_for_hello() {
        let (_d, conn) = db();
        let id = insert(&conn, new_key("openrouter", "FAKE", "sk-or-v1-FAKEFAKE-0051")).unwrap().id;
        assert!(!any_bound(&conn).unwrap() && !due(&conn, None, None).unwrap()[0].bound);
        set_bound(&conn, id, true, &bound::new_master()).unwrap();
        assert!(any_bound(&conn).unwrap() && due(&conn, None, None).unwrap()[0].bound);
    }

    #[test]
    fn add_list_rename_remove() {
        let dir = tempfile::tempdir().unwrap();
        let conn = db::open(&dir.path().join("vault.db")).unwrap();

        let a = insert(&conn, new_key("openrouter", " OpenCode, laptop ", "sk-or-v1-aaaaaaaaaaaa3f9a")).unwrap();
        let b = insert(&conn, new_key("deepseek", "Main", "sk-deepseek-bbbbbbbbbbbb")).unwrap();
        assert_eq!(a.label, "OpenCode, laptop");
        assert_eq!(a.last4, "3f9a");
        assert_eq!(a.provider_name, "OpenRouter");
        assert!(b.sort_order > a.sort_order);

        assert_eq!(list(&conn).unwrap().len(), 2);
        assert_eq!(rename(&conn, a.id, "Renamed").unwrap().label, "Renamed");
        assert_eq!(decrypt(&conn, b.id).unwrap().expose(), "sk-deepseek-bbbbbbbbbbbb");

        remove(&conn, a.id).unwrap();
        assert_eq!(list(&conn).unwrap(), vec![get(&conn, b.id).unwrap()]);
        assert!(matches!(remove(&conn, a.id), Err(AppError::NotFound)));
    }

    #[test]
    fn rejects_bad_input() {
        let dir = tempfile::tempdir().unwrap();
        let conn = db::open(&dir.path().join("vault.db")).unwrap();
        assert!(insert(&conn, new_key("nope", "x", "sk-0123456789")).is_err());
        assert!(insert(&conn, new_key("openai", "  ", "sk-0123456789")).is_err());
        assert!(insert(&conn, new_key("openai", "x", "short")).is_err());
        // Custom provider needs a name.
        assert!(insert(&conn, new_key("custom", "x", "sk-0123456789")).is_err());
        assert!(list(&conn).unwrap().is_empty());
    }

    #[test]
    fn custom_provider_shows_its_own_name() {
        let dir = tempfile::tempdir().unwrap();
        let conn = db::open(&dir.path().join("vault.db")).unwrap();
        let mut k = new_key("custom", "Venice main", "vn-0123456789abcd");
        k.custom_name = Some(" Venice ".into());
        k.custom_base_url = Some("https://api.venice.ai".into());
        let row = insert(&conn, k).unwrap();
        assert_eq!(row.provider_name, "Venice");
        assert_eq!(row.custom_base_url.as_deref(), Some("https://api.venice.ai"));
    }

    /// no plaintext key anywhere in the vault file(s),
    /// including after a remove (secure_delete).
    #[test]
    fn no_plaintext_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vault.db");
        let secrets = [
            "sk-plaintext-canary-AAAA1111BBBB2222",
            "sk-or-v1-plaintext-canary-CCCC3333DDDD",
            "dsk-plaintext-canary-EEEE5555FFFF6666",
        ];
        {
            let conn = db::open(&path).unwrap();
            let mut ids = vec![];
            for (i, s) in secrets.iter().enumerate() {
                ids.push(insert(&conn, new_key("openai", &format!("k{i}"), s)).unwrap().id);
            }
            remove(&conn, ids[0]).unwrap();
        }
        for entry in std::fs::read_dir(dir.path()).unwrap() {
            let bytes = std::fs::read(entry.unwrap().path()).unwrap();
            for s in secrets {
                // Check the full key and its body without the last 4 (which is stored by design).
                let body = &s[..s.len() - 4];
                for needle in [s, body] {
                    assert!(
                        !bytes.windows(needle.len()).any(|w| w == needle.as_bytes()),
                        "plaintext found on disk"
                    );
                }
                // UTF-16 too, in case anything ever writes wide strings.
                let wide: Vec<u8> = body.encode_utf16().flat_map(u16::to_le_bytes).collect();
                assert!(!bytes.windows(wide.len()).any(|w| w == wide.as_slice()));
            }
        }
    }

    #[test]
    fn admin_key_is_a_child_row_and_drives_refresh() {
        let (_d, conn) = db();
        let id = insert(&conn, new_key("openai", "FAKE oa", "sk-proj-FAKEFAKE0011")).unwrap().id;
        // No admin key: listed, untracked, not due.
        let row = list(&conn).unwrap().pop().unwrap();
        assert!(!row.tracked && row.admin_last4.is_none());
        assert!(due(&conn, None, None).unwrap().is_empty());

        let row = set_admin(&conn, id, SecretKey::new("sk-admin-FAKEFAKE0012".into())).unwrap();
        assert!(row.tracked);
        assert_eq!(row.admin_last4.as_deref(), Some("0012"));
        assert_eq!(list(&conn).unwrap().len(), 1, "admin key is not a row of its own");
        let t = due(&conn, None, None).unwrap();
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].row_id, id);
        assert_ne!(t[0].secret_id, id);
        assert_eq!(decrypt(&conn, t[0].secret_id).unwrap().expose(), "sk-admin-FAKEFAKE0012");

        // Replacing keeps one admin key; removing the row removes it too.
        set_admin(&conn, id, SecretKey::new("sk-admin-FAKEFAKE0013".into())).unwrap();
        let n: i64 = conn.query_row("SELECT COUNT(*) FROM keys WHERE kind = 'admin'", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
        remove(&conn, id).unwrap();
        let n: i64 = conn.query_row("SELECT COUNT(*) FROM keys", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0);
    }

    #[test]
    fn admin_key_only_for_admin_providers() {
        let (_d, conn) = db();
        let id = insert(&conn, new_key("deepseek", "FAKE ds", "sk-FAKEFAKEFAKE0014")).unwrap().id;
        assert!(set_admin(&conn, id, SecretKey::new("sk-admin-FAKEFAKE0015".into())).is_err());
    }

    #[test]
    fn reorder_budget_threshold() {
        let (_d, conn) = db();
        let a = insert(&conn, new_key("groq", "a", "gsk_FAKEFAKEFAKE0016")).unwrap().id;
        let b = insert(&conn, new_key("groq", "b", "gsk_FAKEFAKEFAKE0017")).unwrap().id;
        reorder(&conn, &[b, a]).unwrap();
        let ids: Vec<i64> = list(&conn).unwrap().iter().map(|k| k.id).collect();
        assert_eq!(ids, vec![b, a]);
        assert_eq!(set_budget(&conn, a, Some(50.0)).unwrap().budget, Some(50.0));
        assert_eq!(set_threshold(&conn, a, Some(5.0)).unwrap().low_balance_threshold, Some(5.0));
        assert!(set_threshold(&conn, a, Some(-1.0)).is_err());
        assert_eq!(set_budget(&conn, a, None).unwrap().budget, None);
    }

    #[test]
    fn bound_keys_need_the_master_key() {
        let (_d, conn) = db();
        let id = insert(&conn, new_key("openai", "FAKE oa", "sk-proj-FAKEFAKE0021")).unwrap().id;
        set_admin(&conn, id, SecretKey::new("sk-admin-FAKEFAKE0022".into())).unwrap();
        let admin = admin_child(&conn, id).unwrap().unwrap();
        let m = crate::vault::bound::new_master();
        set_bound(&conn, admin, true, &m).unwrap();
        let row = get(&conn, id).unwrap();
        assert_eq!((row.bound, row.admin_bound), (false, Some(true)));
        // No unlock session in tests: the bound key refuses, the other opens.
        assert!(matches!(decrypt(&conn, admin), Err(AppError::Locked)));
        assert_eq!(decrypt(&conn, id).unwrap().expose(), "sk-proj-FAKEFAKE0021");
        set_bound(&conn, admin, false, &m).unwrap();
        assert_eq!(decrypt(&conn, admin).unwrap().expose(), "sk-admin-FAKEFAKE0022");
        assert_eq!(get(&conn, id).unwrap().admin_bound, Some(false));
    }

    #[test]
    fn a_website_and_its_logo() {
        let dir = tempfile::tempdir().unwrap();
        let conn = db::open(&dir.path().join("v.db")).unwrap();
        let mut k = new_key("custom", "FAKE", "FAKEFAKE-0081");
        k.custom_name = Some("Stripe".into());
        k.custom_base_url = Some(" stripe.com ".into());
        let row = insert(&conn, k).unwrap();
        assert_eq!(row.custom_base_url.as_deref(), Some("https://stripe.com"));
        set_logo(&conn, row.id, "https://stripe.com", "data:image/png;base64,AA").unwrap();
        assert!(get(&conn, row.id).unwrap().logo.is_some());

        // A new website drops the old logo, and a late answer can't restore it.
        let row = set_website(&conn, row.id, Some("resend.com".into())).unwrap();
        assert!(row.logo.is_none());
        set_logo(&conn, row.id, "https://stripe.com", "data:image/png;base64,AA").unwrap();
        assert!(get(&conn, row.id).unwrap().logo.is_none());
        assert!(set_website(&conn, row.id, Some("not a site".into())).is_err());
        assert!(set_website(&conn, row.id, None).unwrap().custom_base_url.is_none());

        // Catalog providers keep their bundled logo.
        let ds = insert(&conn, new_key("deepseek", "FAKE", "sk-FAKEFAKE-0082")).unwrap();
        assert!(set_website(&conn, ds.id, Some("stripe.com".into())).is_err());
    }
}
