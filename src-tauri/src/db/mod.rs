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
];

/// `%LOCALAPPDATA%\ng.yoonsa.seebar\`. Local-only,
/// permanently. Kept apart from the per-user install folder
/// (`%LOCALAPPDATA%\See Bar\`) so the uninstaller never touches the vault.
pub fn data_dir() -> AppResult<PathBuf> {
    if let Some(dir) = dev_data_dir() {
        std::fs::create_dir_all(&dir)?;
        return Ok(dir);
    }
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .ok_or_else(|| crate::error::AppError::Invalid("LOCALAPPDATA is not set".into()))?;
    let dir = base.join(DATA_DIR);
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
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
}
