//! What an export carries and how an import lands: every key with its
//! label, admin key, budget, threshold, order and Hello flag, plus its
//! snapshot history. App settings stay with the PC.

use super::keys::{self, NewKey};
use crate::error::{AppError, AppResult};
use crate::vault::SecretKey;
use crate::vault::bound::Master;
use rusqlite::{Connection, params};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use zeroize::Zeroizing;

/// Serializes a key for the encrypted payload only.
struct Plain(SecretKey);
impl Serialize for Plain {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.0.expose())
    }
}

/// Reads a key straight into the type that wipes itself.
fn secret<'de, D: Deserializer<'de>>(d: D) -> Result<SecretKey, D::Error> {
    String::deserialize(d).map(SecretKey::new)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OutKey {
    provider_id: String,
    label: String,
    secret: Plain,
    custom_name: Option<String>,
    custom_base_url: Option<String>,
    logo: Option<String>,
    budget: Option<f64>,
    low_balance_threshold: Option<f64>,
    validated: bool,
    created_at: String,
    bound: bool,
    admin: Option<OutAdmin>,
    snapshots: Vec<Snap>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OutAdmin {
    secret: Plain,
    bound: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Snap {
    ts: String,
    balance: Option<f64>,
    currency: Option<String>,
    usage_window_json: Option<String>,
    source: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OutPayload {
    exported_at: String,
    keys: Vec<OutKey>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InKey {
    provider_id: String,
    label: String,
    #[serde(deserialize_with = "secret")]
    secret: SecretKey,
    custom_name: Option<String>,
    custom_base_url: Option<String>,
    logo: Option<String>,
    budget: Option<f64>,
    low_balance_threshold: Option<f64>,
    #[serde(default)]
    validated: bool,
    created_at: Option<String>,
    #[serde(default)]
    bound: bool,
    admin: Option<InAdmin>,
    #[serde(default)]
    snapshots: Vec<Snap>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InAdmin {
    #[serde(deserialize_with = "secret")]
    secret: SecretKey,
    #[serde(default)]
    bound: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InPayload {
    exported_at: Option<String>,
    keys: Vec<InKey>,
}

/// The whole vault as JSON, in panel order. Needs the master key when any key
/// is Hello-bound.
pub fn build(conn: &Connection, master: Option<&Master>) -> AppResult<(Zeroizing<Vec<u8>>, usize)> {
    let mut out = Vec::new();
    for row in keys::list(conn)? {
        let admin = match keys::admin_child(conn, row.id)? {
            Some(a) => Some(OutAdmin {
                secret: Plain(keys::decrypt_with(conn, a, master)?),
                bound: row.admin_bound.unwrap_or(false),
            }),
            None => None,
        };
        let mut stmt = conn.prepare(
            "SELECT ts, balance, currency, usage_window_json, source FROM snapshots WHERE key_id = ?1 ORDER BY ts, id",
        )?;
        let snapshots = stmt
            .query_map([row.id], |r| {
                Ok(Snap { ts: r.get(0)?, balance: r.get(1)?, currency: r.get(2)?, usage_window_json: r.get(3)?, source: r.get(4)? })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let custom_name = (row.provider_id == super::catalog::CUSTOM).then(|| row.provider_name.clone());
        out.push(OutKey {
            secret: Plain(keys::decrypt_with(conn, row.id, master)?),
            provider_id: row.provider_id,
            label: row.label,
            custom_name,
            custom_base_url: row.custom_base_url,
            logo: row.logo,
            budget: row.budget,
            low_balance_threshold: row.low_balance_threshold,
            validated: row.validated,
            created_at: row.created_at,
            bound: row.bound,
            admin,
            snapshots,
        });
    }
    let n = out.len();
    let payload = OutPayload { exported_at: crate::providers::iso(chrono::Utc::now()), keys: out };
    Ok((wiped_json(&payload), n))
}

/// JSON in a buffer sized beforehand: one that grew would leave copies of the
/// keys behind in freed memory.
fn wiped_json(v: &impl Serialize) -> Zeroizing<Vec<u8>> {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0 += b.len();
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut size = Count(0);
    serde_json::to_writer(&mut size, v).expect("payload serializes");
    let mut out = Zeroizing::new(Vec::with_capacity(size.0));
    serde_json::to_writer(&mut *out, v).expect("payload serializes");
    out
}

#[derive(Debug, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Imported {
    pub added: usize,
    /// Already in the vault (same provider and key).
    pub skipped: usize,
    /// Marked Hello-protected in the file but saved without it.
    pub unbound: usize,
    /// Left out: for a provider this version doesn't know.
    pub unsupported: usize,
    pub exported_at: Option<String>,
}

/// Whether any key in the payload asks for Hello protection.
pub fn wants_binding(payload: &[u8]) -> bool {
    serde_json::from_slice::<InPayload>(payload)
        .map(|p| p.keys.iter().any(|k| k.bound || k.admin.as_ref().is_some_and(|a| a.bound)))
        .unwrap_or(false)
}

/// Adds the payload's keys after the existing ones. `master` seals keys
/// marked Hello-bound; without it they are saved DPAPI-only and counted.
/// All or nothing: after an error the vault is as it was, so a retry brings
/// everything, admin keys and history included.
pub fn apply(conn: &Connection, payload: &[u8], master: Option<&Master>) -> AppResult<Imported> {
    let p: InPayload =
        serde_json::from_slice(payload).map_err(|_| AppError::Invalid("The export's contents aren't readable.".into()))?;
    // Existing keys, to skip duplicates. A bound key we can't open can't match.
    let mut existing: Vec<(String, Zeroizing<String>)> = Vec::new();
    for row in keys::list(conn)? {
        if let Ok(k) = keys::decrypt_with(conn, row.id, master) {
            existing.push((row.provider_id.clone(), Zeroizing::new(k.expose().to_owned())));
        }
    }
    let mut next_order: i64 = conn.query_row("SELECT COALESCE(MAX(sort_order), -1) + 1 FROM keys", [], |r| r.get(0))?;
    let mut res = Imported { exported_at: p.exported_at, ..Default::default() };
    super::atomic(conn, || add_all(conn, p.keys, &existing, &mut next_order, master, &mut res))?;
    Ok(res)
}

fn add_all(
    tx: &Connection,
    incoming: Vec<InKey>,
    existing: &[(String, Zeroizing<String>)],
    next_order: &mut i64,
    master: Option<&Master>,
    res: &mut Imported,
) -> AppResult<()> {
    // Seals `id` when the file asks for it; returns 1 if it couldn't.
    let bind = |id: i64, want: bool| -> AppResult<usize> {
        match (want, master) {
            (true, Some(m)) => keys::set_bound(tx, id, true, m).map(|_| 0),
            (true, None) => Ok(1),
            _ => Ok(0),
        }
    };
    for k in incoming {
        if super::catalog::find(&k.provider_id).is_none() {
            res.unsupported += 1;
            continue;
        }
        let secret = k.secret;
        if existing.iter().any(|(pid, s)| *pid == k.provider_id && s.as_str() == secret.expose()) {
            res.skipped += 1;
            continue;
        }
        let row = keys::insert(
            tx,
            NewKey {
                provider_id: k.provider_id.clone(),
                label: k.label,
                secret,
                custom_name: k.custom_name,
                // Older versions took any text here. The key matters more.
                custom_base_url: k.custom_base_url.filter(|s| crate::logo::website(s).is_some()),
            },
        )?;
        tx.execute(
            "UPDATE keys SET budget = ?1, low_balance_threshold = ?2, validated = ?3, sort_order = ?4,
                    created_at = COALESCE(?5, created_at), logo = ?6
             WHERE id = ?7",
            params![k.budget, k.low_balance_threshold, k.validated, *next_order, k.created_at, k.logo.filter(|l| l.starts_with("data:image/")), row.id],
        )?;
        *next_order += 1;
        res.unbound += bind(row.id, k.bound)?;
        if let Some(a) = k.admin {
            keys::set_admin(tx, row.id, a.secret)?;
            let admin_id = keys::admin_child(tx, row.id)?.ok_or(AppError::NotFound)?;
            res.unbound += bind(admin_id, a.bound)?;
        }
        for s in k.snapshots {
            tx.execute(
                "INSERT INTO snapshots (key_id, ts, balance, currency, usage_window_json, source) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![row.id, s.ts, s.balance, s.currency, s.usage_window_json, s.source],
            )?;
        }
        res.added += 1;
    }
    Ok(())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::db::{open, snapshots};
    use crate::vault::bound::new_master;

    fn nk(p: &str, l: &str, s: &str) -> NewKey {
        NewKey { provider_id: p.into(), label: l.into(), secret: SecretKey::new(s.into()), custom_name: None, custom_base_url: None }
    }

    #[test]
    fn export_then_import_into_a_fresh_vault() {
        let d1 = tempfile::tempdir().unwrap();
        let a = open(&d1.path().join("a.db")).unwrap();
        let m = new_master();
        let ds = keys::insert(&a, nk("deepseek", "FAKE ds", "sk-FAKEFAKE-ds-0031")).unwrap().id;
        keys::set_threshold(&a, ds, Some(5.0)).unwrap();
        snapshots::insert_manual(&a, ds, 9.5, "USD", chrono::Utc::now()).unwrap();
        let oa = keys::insert(&a, nk("openai", "FAKE oa", "sk-proj-FAKEFAKE-0032")).unwrap().id;
        keys::set_admin(&a, oa, SecretKey::new("sk-admin-FAKEFAKE-0033".into())).unwrap();
        keys::set_bound(&a, keys::admin_child(&a, oa).unwrap().unwrap(), true, &m).unwrap();
        keys::set_budget(&a, oa, Some(100.0)).unwrap();

        let other = keys::insert(&a, NewKey { custom_name: Some("Shop".into()), custom_base_url: Some("shop.example".into()), ..nk("custom", "FAKE other", "FAKEFAKE-0034") }).unwrap();
        keys::set_logo(&a, other.id, "https://shop.example", "data:image/png;base64,AAAA").unwrap();

        assert!(build(&a, None).is_err(), "a bound key needs the master key");
        let (payload, n) = build(&a, Some(&m)).unwrap();
        assert_eq!(n, 3);
        assert!(wants_binding(&payload));

        // Another PC: its own (different) master key.
        let d2 = tempfile::tempdir().unwrap();
        let b = open(&d2.path().join("b.db")).unwrap();
        let m2 = new_master();
        let r = apply(&b, &payload, Some(&m2)).unwrap();
        assert_eq!((r.added, r.skipped, r.unbound), (3, 0, 0));
        let rows = keys::list(&b).unwrap();
        assert_eq!(rows.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(), vec!["FAKE ds", "FAKE oa", "FAKE other"]);
        assert_eq!(rows[2].logo.as_deref(), Some("data:image/png;base64,AAAA"));
        let ds2 = &rows[0];
        assert_eq!(ds2.low_balance_threshold, Some(5.0));
        assert_eq!(ds2.usage.as_ref().unwrap().left, Some(9.5));
        let oa2 = &rows[1];
        assert_eq!((oa2.budget, oa2.admin_bound), (Some(100.0), Some(true)));
        let admin2 = keys::admin_child(&b, oa2.id).unwrap().unwrap();
        assert_eq!(keys::decrypt_with(&b, admin2, Some(&m2)).unwrap().expose(), "sk-admin-FAKEFAKE-0033");

        // Importing again adds nothing.
        let again = apply(&b, &payload, Some(&m2)).unwrap();
        assert_eq!((again.added, again.skipped), (0, 3));

        // Without a master key, bound keys arrive DPAPI-only and are counted.
        let d3 = tempfile::tempdir().unwrap();
        let c = open(&d3.path().join("c.db")).unwrap();
        let r = apply(&c, &payload, None).unwrap();
        assert_eq!((r.added, r.unbound), (3, 1));
    }

    #[test]
    fn a_failed_import_leaves_nothing_and_retries_whole() {
        let d = tempfile::tempdir().unwrap();
        let c = open(&d.path().join("v.db")).unwrap();
        let m = new_master();
        let payload = serde_json::json!({"exportedAt": null, "keys": [
            {"providerId": "openai", "label": "FAKE a", "secret": "sk-proj-FAKEFAKE-0041", "budget": 100.0, "bound": true,
             "admin": {"secret": "sk-admin-FAKEFAKE-0042", "bound": true},
             "snapshots": [{"ts": "2026-12-01T00:00:00.000Z", "balance": 1.0, "currency": "USD", "usageWindowJson": null, "source": "manual"}]},
        ]})
        .to_string();
        c.execute_batch("CREATE TRIGGER boom BEFORE INSERT ON keys WHEN NEW.kind = 'admin' BEGIN SELECT RAISE(ABORT, 'disk'); END;").unwrap();
        assert!(apply(&c, payload.as_bytes(), Some(&m)).is_err());
        assert!(keys::list(&c).unwrap().is_empty(), "no half-imported key");
        c.execute_batch("DROP TRIGGER boom;").unwrap();
        let r = apply(&c, payload.as_bytes(), Some(&m)).unwrap();
        assert_eq!((r.added, r.skipped), (1, 0));
        let row = &keys::list(&c).unwrap()[0];
        assert_eq!((row.budget, row.admin_bound, row.usage.is_some()), (Some(100.0), Some(true), true));
    }

    #[test]
    fn one_odd_entry_does_not_block_the_rest() {
        let d = tempfile::tempdir().unwrap();
        let c = open(&d.path().join("v.db")).unwrap();
        let payload = serde_json::json!({"exportedAt": null, "keys": [
            {"providerId": "custom", "label": "FAKE old", "secret": "FAKEFAKE-0043", "customName": "Old", "customBaseUrl": "my office gateway"},
            {"providerId": "from-the-future", "label": "FAKE new", "secret": "FAKEFAKE-0044"},
            {"providerId": "deepseek", "label": "FAKE after", "secret": "sk-FAKEFAKE-0045"},
        ]})
        .to_string();
        let r = apply(&c, payload.as_bytes(), None).unwrap();
        assert_eq!((r.added, r.unsupported), (2, 1));
        assert_eq!(keys::list(&c).unwrap()[0].custom_base_url, None);
    }
}
