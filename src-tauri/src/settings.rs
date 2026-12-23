//! Panel settings, one JSON value per key.

use crate::error::AppResult;
use crate::shell::dock;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// Logical px, 300–700.
    pub width: u32,
    pub always_on_top: bool,
    /// Default off: the strip is permanently reserved.
    pub auto_collapse: bool,
    /// Default off.
    pub launch_at_login: bool,
    /// Unlock session length after a Hello verification, 1–15.
    pub unlock_minutes: u32,
    /// Clear a copied key after this many seconds, 10–120; 0 = never.
    pub clipboard_clear_secs: u32,
    /// Lock when the auto-collapsed panel folds back.
    pub lock_on_collapse: bool,
    /// Refresh tracked keys this often while the app runs; 0 = off.
    pub refresh_minutes: u32,
    /// Row order: "manual" (drag to reorder, the default), "provider", or
    /// "lowestLeft". Switching back to manual restores the user's order.
    pub sort_mode: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            width: 360,
            always_on_top: true,
            auto_collapse: false,
            launch_at_login: false,
            unlock_minutes: 5,
            clipboard_clear_secs: 30,
            lock_on_collapse: false,
            refresh_minutes: 60,
            sort_mode: "manual".into(),
        }
    }
}

impl Settings {
    pub fn normalized(mut self) -> Self {
        self.width = dock::clamp_width(self.width);
        self.unlock_minutes = self.unlock_minutes.clamp(1, 15);
        if !matches!(self.sort_mode.as_str(), "manual" | "provider" | "lowestLeft") {
            self.sort_mode = "manual".into();
        }
        if self.refresh_minutes != 0 {
            self.refresh_minutes = self.refresh_minutes.clamp(15, 24 * 60);
        }
        if self.clipboard_clear_secs != 0 {
            self.clipboard_clear_secs = self.clipboard_clear_secs.clamp(10, 120);
        }
        self
    }
}

const KEY: &str = "panel";

pub fn load(conn: &Connection) -> Settings {
    let raw: Option<String> = conn
        .query_row("SELECT value FROM settings WHERE key = ?1", [KEY], |r| r.get(0))
        .optional()
        .ok()
        .flatten();
    raw.and_then(|s| serde_json::from_str::<Settings>(&s).ok())
        .unwrap_or_default()
        .normalized()
}

pub fn save(conn: &Connection, s: &Settings) -> AppResult<()> {
    let json = serde_json::to_string(s).expect("settings serialize");
    conn.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![KEY, json],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    #[test]
    fn defaults_then_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let conn = db::open(&dir.path().join("vault.db")).unwrap();
        assert_eq!(load(&conn), Settings::default());
        let s = Settings {
            width: 480,
            always_on_top: false,
            auto_collapse: true,
            launch_at_login: true,
            unlock_minutes: 10,
            clipboard_clear_secs: 0,
            lock_on_collapse: true,
            refresh_minutes: 0,
            sort_mode: "lowestLeft".into(),
        };
        save(&conn, &s).unwrap();
        assert_eq!(load(&conn), s);
    }

    #[test]
    fn out_of_range_width_is_clamped_on_load() {
        let dir = tempfile::tempdir().unwrap();
        let conn = db::open(&dir.path().join("vault.db")).unwrap();
        conn.execute(
            "INSERT INTO settings (key, value) VALUES ('panel', '{\"width\": 9000, \"unlockMinutes\": 60, \"clipboardClearSecs\": 3, \"refreshMinutes\": 5}')",
            [],
        )
        .unwrap();
        let s = load(&conn);
        assert_eq!((s.width, s.unlock_minutes, s.clipboard_clear_secs, s.refresh_minutes), (700, 15, 10, 15));
        assert!(s.always_on_top, "missing fields fall back to defaults");
    }
}
