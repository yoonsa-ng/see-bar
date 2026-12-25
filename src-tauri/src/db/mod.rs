pub mod catalog;
pub mod keys;
pub mod snapshots;
pub mod transfer;

use crate::error::AppResult;
use rusqlite::Connection;
use std::path::{Path, PathBuf};

const MIGRATIONS: &[&str] = &[
    include_str!("migrations/001_init.sql"),
    include_str!("migrations/002_refresh.sql"),
    include_str!("migrations/003_alerts.sql"),
    include_str!("migrations/004_bound.sql"),
    include_str!("migrations/005_logo.sql"),
    include_str!("migrations/006_routes.sql"),
    include_str!("migrations/007_relay_spend.sql"),
];

/// `%LOCALAPPDATA%\ng.yoonsa.seebar\`, or that folder in
/// `~/Library/Application Support` (Mac) or `~/.local/share` (Linux). Local-only,
/// permanently. Kept apart from the per-user install folder
/// (`%LOCALAPPDATA%\See Bar\`) so the uninstaller never touches the vault.
pub fn data_dir() -> AppResult<PathBuf> {
    if let Some(dir) = dev_data_dir() {
        std::fs::create_dir_all(&dir)?;
        return Ok(dir);
    }
    let dir = base_dir()?.join(DATA_DIR);
    std::fs::create_dir_all(&dir)?;
    // Nobody else's business, and the folder holds the socket `claude_plan` listens on.
    #[cfg(unix)]
    std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    Ok(dir)
}

#[cfg(windows)]
fn base_dir() -> AppResult<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .ok_or_else(|| crate::error::AppError::Invalid("LOCALAPPDATA is not set".into()))
}

#[cfg(not(windows))]
fn base_dir() -> AppResult<PathBuf> {
    let set = |var: &str| std::env::var_os(var).map(PathBuf::from).filter(|d| d.is_absolute());
    if cfg!(target_os = "linux")
        && let Some(d) = set("XDG_DATA_HOME")
    {
        return Ok(d);
    }
    let rest = if cfg!(target_os = "macos") { "Library/Application Support" } else { ".local/share" };
    set("HOME").map(|h| h.join(rest)).ok_or_else(|| crate::error::AppError::Invalid("HOME is not set".into()))
}

const DATA_DIR: &str = "ng.yoonsa.seebar";

/// Debug builds only: `SEE_BAR_DATA_DIR` runs a dev panel on its own vault,
/// pipe and instance, beside an installed See Bar.
pub fn dev_data_dir() -> Option<PathBuf> {
    if !cfg!(debug_assertions) {
        return None;
    }
    std::env::var_os("SEE_BAR_DATA_DIR").filter(|d| !d.is_empty()).map(PathBuf::from)
}

pub fn open(path: &Path) -> AppResult<Connection> {
    let conn = Connection::open(path)?;
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         PRAGMA secure_delete = ON;",
    )?;
    migrate(&conn)?;
    catalog::sync(&conn)?;
    Ok(conn)
}

/// Runs `f` as one step: everything it wrote is kept, or none of it. Nests.
pub fn atomic<T>(conn: &Connection, f: impl FnOnce() -> AppResult<T>) -> AppResult<T> {
    conn.execute_batch("SAVEPOINT step")?;
    let done = f().and_then(|v| conn.execute_batch("RELEASE step").map(|_| v).map_err(Into::into));
    if done.is_err() {
        let _ = conn.execute_batch("ROLLBACK TO step; RELEASE step");
    }
    done
}

fn migrate(conn: &Connection) -> AppResult<()> {
    let current: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(current as usize) {
        let version = i as i64 + 1;
        conn.execute_batch(&format!("BEGIN; {sql}\nPRAGMA user_version = {version}; COMMIT;"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_once_and_reopens() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vault.db");
        let conn = open(&path).unwrap();
        let v: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0)).unwrap();
        assert_eq!(v, MIGRATIONS.len() as i64);
        drop(conn);
        let conn = open(&path).unwrap(); // second open must not re-run 001
        let n: i64 = conn.query_row("SELECT COUNT(*) FROM providers", [], |r| r.get(0)).unwrap();
        assert_eq!(n, catalog::CATALOG.len() as i64);
    }

    #[test]
    fn atomic_keeps_all_or_nothing_and_nests() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open(&dir.path().join("vault.db")).unwrap();
        let put = |k: &str| conn.execute("INSERT INTO settings (key, value) VALUES (?1, 'x')", [k]).map(|_| ()).map_err(Into::into);
        let n = || conn.query_row("SELECT COUNT(*) FROM settings", [], |r| r.get::<_, i64>(0)).unwrap();
        let failed: AppResult<()> = atomic(&conn, || {
            put("a")?;
            atomic(&conn, || put("b"))?;
            Err(crate::error::AppError::NotFound)
        });
        assert!(failed.is_err() && n() == 0 && conn.is_autocommit());
        atomic(&conn, || {
            put("a")?;
            let _: AppResult<()> = atomic(&conn, || put("a")); // fails alone
            put("b")
        })
        .unwrap();
        assert!(n() == 2 && conn.is_autocommit());
    }
}
