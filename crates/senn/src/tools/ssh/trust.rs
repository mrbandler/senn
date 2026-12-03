//! How an ssh client trusts the server and logs in: with the herd's known hosts over the
//! tailnet, or with only the install key on a fresh server.

use std::path::{Path, PathBuf};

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

    /// The bare ssh options of this trust for tools that run ssh themselves, such as
    /// `BatchMode=yes`. Those tools hold no lock, so these options never write a known hosts
    /// file.
    fn tool_options(&self) -> Vec<String>;

    /// The private key file this trust logs in with, or `None` if it uses the operator's keys.
    fn identity(&self) -> Option<&Path>;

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

    fn tool_options(&self) -> Vec<String> {
        KnownHosts::read_only_options()
    }

    fn identity(&self) -> Option<&Path> {
        None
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
    /// The ssh options for a fresh server, whose host key is not known yet: only the install
    /// key, no known hosts file, no host key check, and never a prompt. The counterpart of
    /// [`Known`].
    const OPTIONS: [&str; 6] = [
        "IdentitiesOnly=yes", // Only the install key, no key of the operator.
        "IdentityAgent=none", // No keys from the ssh agent.
        "LogLevel=ERROR",
        "UserKnownHostsFile=/dev/null",
        "StrictHostKeyChecking=no",
        "BatchMode=yes",
    ];
}

impl Trust for Fresh {
    fn options(&self) -> Vec<String> {
        let identity = ["-i".to_owned(), self.key.display().to_string()];
        let options = self
            .tool_options()
            .into_iter()
            .flat_map(|option| ["-o".to_owned(), option]);

        identity.into_iter().chain(options).collect()
    }

    fn tool_options(&self) -> Vec<String> {
        Self::OPTIONS.map(str::to_owned).to_vec()
    }

    fn identity(&self) -> Option<&Path> {
        Some(&self.key)
    }

    fn env(&self) -> Vec<(String, String)> {
        Vec::new()
    }

    fn read(&self) -> impl Future<Output = Option<RwLockReadGuard<'_, ()>>> {
        std::future::ready(None)
    }
}

#[cfg(test)]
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
