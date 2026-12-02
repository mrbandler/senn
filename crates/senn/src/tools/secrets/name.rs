//! The name of a host secret.

use std::borrow::Borrow;
use std::fmt;

use serde::Deserialize;

use crate::error::{Error, Result};

/// The name of a host secret, checked to be safe.
///
/// Secret names become file names in the secrets directory of each host and appear in
/// remote shell commands, so only lowercase ASCII letters, digits and dashes are allowed.
/// The manifest checks every name while it parses.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(try_from = "String")]
pub struct Name(String);

impl Name {
    /// The name as a string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Name {
    type Error = Error;

    fn try_from(name: String) -> Result<Self> {
        let ok = !name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if ok {
            Ok(Self(name))
        } else {
            Err(Error::InvalidSecretName(name))
        }
    }
}

impl Borrow<str> for Name {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_names_are_restricted() {
        assert!(Name::try_from("tailscale-authkey".to_owned()).is_ok());
        for bad in ["", "../x", "a b", "A", "x;rm", "a/b"] {
            assert!(Name::try_from(bad.to_owned()).is_err(), "{bad} accepted");
        }
    }
}
