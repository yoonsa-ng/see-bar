use std::fmt;
use zeroize::{Zeroize, Zeroizing};

/// A plaintext API key held in memory. Wiped on drop; never printed.
pub struct SecretKey(Zeroizing<String>);

impl SecretKey {
    /// Takes ownership of `raw`, trims surrounding whitespace, and wipes the
    /// original buffer.
    pub fn new(mut raw: String) -> Self {
        let trimmed = Zeroizing::new(raw.trim().to_owned());
        raw.zeroize();
        SecretKey(trimmed)
    }

    pub fn from_bytes(bytes: Zeroizing<Vec<u8>>) -> Result<Self, std::string::FromUtf8Error> {
        // Clone into a String we own, then let `bytes` wipe itself on drop.
        let s = String::from_utf8(bytes.to_vec())?;
        Ok(SecretKey(Zeroizing::new(s)))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Display hint: last 4 characters. Stored in the clear by design.
    pub fn last4(&self) -> String {
        let chars: Vec<char> = self.0.chars().collect();
        chars[chars.len().saturating_sub(4)..].iter().collect()
    }

    /// Basic shape checks before a key is vaulted. Provider-specific
    /// validation is a live API call (see `providers`).
    pub fn check_shape(&self) -> Result<(), &'static str> {
        let s = self.expose();
        if s.chars().count() < 8 {
            return Err("That key looks too short (under 8 characters).");
        }
        if s.chars().any(char::is_whitespace) {
            return Err("That key contains spaces or line breaks.");
        }
        Ok(())
    }
}

impl fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretKey(<redacted>)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_and_reports_last4() {
        let k = SecretKey::new("  sk-test-abcdef123456\n".to_string());
        assert_eq!(k.expose(), "sk-test-abcdef123456");
        assert_eq!(k.last4(), "3456");
    }

    #[test]
    fn debug_is_redacted() {
        let k = SecretKey::new("sk-test-abcdef123456".to_string());
        assert_eq!(format!("{k:?}"), "SecretKey(<redacted>)");
    }

    #[test]
    fn shape_checks() {
        assert!(SecretKey::new("short".into()).check_shape().is_err());
        assert!(SecretKey::new("has space inside".into()).check_shape().is_err());
        assert!(SecretKey::new("sk-0123456789".into()).check_shape().is_ok());
    }
}
