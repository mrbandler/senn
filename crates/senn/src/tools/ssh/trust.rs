//! How an ssh client trusts the server and logs in: with the herd's known hosts over the
//! tailnet, or with only the install key on a fresh server.

use std::path::PathBuf;

use tokio::sync::RwLockReadGuard;

use super::known_hosts::KnownHosts;

/// How an ssh client trusts the server and logs in.
#[allow(
    async_fn_in_trait,
    reason = "all futures run in one task, so callers never need a Send bound"
)]
pub trait Trust {
    /// The ssh arguments of this trust, in front of the login.
    fn options(&self) -> Vec<String>;

    /// The environment variables the [`Trust::options`] need.
    ///
    /// Returns the name and value of each variable, empty if the options need none.
    fn env(&self) -> Vec<(String, String)>;

    /// A guard that keeps the known hosts of this trust safe during one ssh call, or `None`
    /// if the trust has no known hosts file.
    async fn read(&self) -> Option<RwLockReadGuard<'_, ()>>;
}

/// The herd's known hosts and the operator's keys. For hosts on the tailnet.
pub struct Known {
    /// The `.known_hosts` of the herd.
    pub(super) known_hosts: KnownHosts,

    /// The ssh-keygen program.
    pub(super) keygen: String,
}

impl Trust for Known {
    fn options(&self) -> Vec<String> {
        KnownHosts::options()
    }

    fn env(&self) -> Vec<(String, String)> {
        self.known_hosts.env()
    }

    async fn read(&self) -> Option<RwLockReadGuard<'_, ()>> {
        Some(self.known_hosts.read().await)
    }
}

/// No known hosts, only the install key. For a fresh server.
pub struct Fresh {
    /// The private install key.
    pub(super) key: PathBuf,
}

impl Fresh {
    /// The ssh options for a fresh server, whose host key is not known yet: no known hosts
    /// file, no host key check, and never a prompt. The counterpart of [`Known`], also for
    /// tools that run ssh themselves (nixos-anywhere `--ssh-option`).
    pub const NO_KNOWN_HOSTS: [&str; 3] = [
        "UserKnownHostsFile=/dev/null",
        "StrictHostKeyChecking=no",
        "BatchMode=yes",
    ];
}

impl Trust for Fresh {
    fn options(&self) -> Vec<String> {
        let identity = ["-i".to_owned(), self.key.display().to_string()];

        let options = [
            "IdentitiesOnly=yes", // Only the install key, no key of the operator.
            "IdentityAgent=none", // No keys from the ssh agent.
            "LogLevel=ERROR",
        ]
        .into_iter()
        .chain(Self::NO_KNOWN_HOSTS)
        .flat_map(|option| ["-o".to_owned(), option.to_owned()]);

        identity.into_iter().chain(options).collect()
    }

    fn env(&self) -> Vec<(String, String)> {
        Vec::new()
    }

    fn read(&self) -> impl Future<Output = Option<RwLockReadGuard<'_, ()>>> {
        std::future::ready(None)
    }
}

#[cfg(test)]
#[allow(clippy::missing_docs_in_private_items, reason = "test functions need no docs")]
mod tests {
    use super::*;

    #[test]
    fn known_options_point_ssh_at_the_herd_file() {
        let known = Known {
            known_hosts: KnownHosts::new(PathBuf::from("/herd/.known_hosts")),
            keygen: "ssh-keygen".to_owned(),
        };

        assert_eq!(
            known.options(),
            [
                "-o",
                "BatchMode=yes",
                "-o",
                "UserKnownHostsFile=${SENN_KNOWN_HOSTS}",
                "-o",
                "StrictHostKeyChecking=accept-new",
                "-o",
                "HashKnownHosts=no",
            ]
        );
        assert_eq!(
            known.env(),
            [("SENN_KNOWN_HOSTS".to_owned(), "/herd/.known_hosts".to_owned())]
        );
    }

    #[test]
    fn fresh_options_use_only_the_key_and_no_known_hosts() {
        let fresh = Fresh {
            key: PathBuf::from("/tmp/install-key"),
        };

        assert_eq!(
            fresh.options(),
            [
                "-i",
                "/tmp/install-key",
                "-o",
                "IdentitiesOnly=yes",
                "-o",
                "IdentityAgent=none",
                "-o",
                "LogLevel=ERROR",
                "-o",
                "UserKnownHostsFile=/dev/null",
                "-o",
                "StrictHostKeyChecking=no",
                "-o",
                "BatchMode=yes",
            ]
        );
        assert_eq!(fresh.env(), []);
    }
}
