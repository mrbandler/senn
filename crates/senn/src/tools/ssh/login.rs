//! The SSH login of Senn on a host.

use std::fmt;

/// The SSH login of Senn on a host at an address: `root@<address>`.
pub(super) struct Login<'a>(pub(super) &'a str);

impl fmt::Display for Login<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "root@{}", self.0)
    }
}

#[cfg(test)]
#[allow(clippy::missing_docs_in_private_items, reason = "test functions need no docs")]
mod tests {
    use super::*;

    #[test]
    fn a_login_is_root_at_the_address() {
        assert_eq!(Login("cloud-b").to_string(), "root@cloud-b");
    }
}
