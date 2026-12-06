//! Shared zeroizing storage for credentials.
#![forbid(unsafe_code)]

use zeroize::Zeroizing;

/// An owned value which is wiped on drop and redacted when formatted.
#[derive(Clone, Eq, PartialEq)]
pub struct Secret(Zeroizing<String>);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(Zeroizing::new(value.into()))
    }

    /// Transfers an already-zeroizing value without copying its contents.
    pub fn from_zeroizing(value: Zeroizing<String>) -> Self {
        Self(value)
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(..)")
    }
}

#[cfg(test)]
mod tests {
    use super::Secret;
    use zeroize::Zeroizing;

    #[test]
    fn debug_redacts_and_zeroizing_handoff_keeps_value() {
        let secret = Secret::from_zeroizing(Zeroizing::new("private-value".to_owned()));
        assert_eq!(secret.expose(), "private-value");
        assert_eq!(format!("{secret:?}"), "Secret(..)");
        assert_eq!(secret.clone(), secret);
    }
}
