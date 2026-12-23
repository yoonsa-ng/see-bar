use serde::{Serialize, Serializer};

/// Every error a command can return. Messages must never contain key material.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("vault error: {0}")]
    Vault(String),
    #[error("{0}")]
    Invalid(String),
    #[error("not found")]
    NotFound,
    /// A Hello-protected key was needed while the vault is locked.
    #[error("This key requires Windows Hello. Unlock to use it.")]
    Locked,
    #[error("file error: {0}")]
    Io(#[from] std::io::Error),
}

impl Serialize for AppError {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

pub type AppResult<T> = Result<T, AppError>;
