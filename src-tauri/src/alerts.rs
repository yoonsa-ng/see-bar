//! Low-balance alerts: the row turns amber and the tray icon
//! gets a badge while a key is below its threshold; a Windows toast fires once
//! per crossing, and re-arms only after the key climbs back above.

use crate::db::keys;
use crate::error::AppResult;
use rusqlite::Connection;

/// (alerted after, fire a toast now) for one evaluation.
pub fn crossing(low: bool, alerted: bool) -> (bool, bool) {
    (low, low && !alerted)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Toast {
    pub title: String,
    pub body: String,
}

fn money(v: f64, currency: &str) -> String {
    match currency {
        "USD" => format!("${v:.2}"),
        "credits" => format!("{} credits", v.round()),
        c => format!("{v:.2} {c}"),
    }
}

/// Re-evaluates one row after its figures or threshold changed. Returns the
/// toast to show when this evaluation is a fresh downward crossing.
pub fn evaluate(conn: &Connection, id: i64) -> AppResult<Option<Toast>> {
    let row = keys::get(conn, id)?;
    let low = row.usage.as_ref().is_some_and(|u| u.low);
    let alerted = keys::low_alerted(conn, id)?;
    let (after, fire) = crossing(low, alerted);
    if after != alerted {
        keys::set_low_alerted(conn, id, after)?;
    }
    if !fire {
        return Ok(None);
    }
    let u = row.usage.expect("low implies figures");
    let (left, threshold) = (u.left.unwrap_or(0.0), row.low_balance_threshold.unwrap_or(0.0));
    let what = if u.left_kind == crate::providers::LeftKind::Budget { "budget left" } else { "left" };
    Ok(Some(Toast {
        title: format!("{} is running low", row.provider_name),
        body: format!(
            "{} — {} {what}, below your {} alert.",
            row.label,
            money(left, &u.currency),
            money(threshold, &u.currency)
        ),
    }))
}

pub fn any_low(conn: &Connection) -> bool {
    keys::list(conn).map(|rows| rows.iter().any(|r| r.usage.as_ref().is_some_and(|u| u.low))).unwrap_or(false)
}

/// Shows the toast (if any) and refreshes the tray badge. Safe to call while
/// holding the database lock: tray calls wait for the main thread, which may
/// itself be waiting for that lock, so the badge is worked out there, later.
pub fn publish(app: &tauri::AppHandle, toast: Option<Toast>) {
    if let Some(t) = toast {
        use tauri_plugin_notification::NotificationExt;
        #[cfg(debug_assertions)]
        eprintln!("[alert] toast: {} | {}", t.title, t.body);
        let _ = app.notification().builder().title(&t.title).body(&t.body).show();
    }
    let app = app.clone();
    // Spawned first: called on the main thread, the closure would run at once,
    // inside the caller's lock.
    tauri::async_runtime::spawn(async move {
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            use tauri::Manager;
            let low = any_low(&handle.state::<crate::commands::AppState>().conn());
            crate::shell::tray::set_low(&handle, low);
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{open, snapshots};
    use crate::vault::SecretKey;
    use chrono::{Duration, Utc};

    #[test]
    fn crossing_table() {
        assert_eq!(crossing(true, false), (true, true));
        assert_eq!(crossing(true, true), (true, false));
        assert_eq!(crossing(false, true), (false, false));
        assert_eq!(crossing(false, false), (false, false));
    }

    /// a threshold crossing toasts exactly once.
    #[test]
    fn one_toast_per_crossing() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open(&dir.path().join("v.db")).unwrap();
        let id = keys::insert(
            &conn,
            keys::NewKey {
                provider_id: "groq".into(),
                label: "FAKE".into(),
                secret: SecretKey::new("gsk_FAKEFAKEFAKE0009".into()),
                custom_name: None,
                custom_base_url: None,
            },
        )
        .unwrap()
        .id;
        keys::set_threshold(&conn, id, Some(25.0)).unwrap();
        let t0 = Utc::now() - Duration::hours(10);
        let mut fired = Vec::new();
        for (i, bal) in [30.0, 20.0, 18.0, 15.0, 40.0, 10.0, 9.0].into_iter().enumerate() {
            snapshots::insert_manual(&conn, id, bal, "USD", t0 + Duration::hours(i as i64)).unwrap();
            if evaluate(&conn, id).unwrap().is_some() {
                fired.push(bal);
            }
        }
        // Down through 25 at 20, back above at 40, down again at 10.
        assert_eq!(fired, vec![20.0, 10.0]);
        assert!(any_low(&conn));
    }

    #[test]
    fn toast_text() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open(&dir.path().join("v.db")).unwrap();
        let id = keys::insert(
            &conn,
            keys::NewKey {
                provider_id: "deepseek".into(),
                label: "FAKE ds".into(),
                secret: SecretKey::new("sk-FAKEFAKEFAKE0010".into()),
                custom_name: None,
                custom_base_url: None,
            },
        )
        .unwrap()
        .id;
        snapshots::insert_manual(&conn, id, 3.0, "CNY", Utc::now()).unwrap();
        keys::set_threshold(&conn, id, Some(5.0)).unwrap();
        let t = evaluate(&conn, id).unwrap().unwrap();
        assert_eq!(t.title, "DeepSeek is running low");
        assert_eq!(t.body, "FAKE ds — 3.00 CNY left, below your 5.00 CNY alert.");
    }
}
