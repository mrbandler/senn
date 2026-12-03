//! SSH to the hosts of a herd, run with ssh and ssh-keygen through the [`Executor`].
//!
//! Tailnet SSH (probe, secret push, deploy-rs) logs in as root and trusts only the keys in
//! the herd's `.known_hosts` ([`Known`]). Public SSH to install systems uses no known hosts
//! at all, only the install key ([`Fresh`]).

mod known_hosts;
mod trust;

use std::path::PathBuf;

use known_hosts::KnownHosts;
pub use trust::{Fresh, Known, Trust};

use crate::error::{Error, Result};
use crate::event::Step;
use crate::executor::{Command, Executor};

/// An SSH client for the hosts of one herd, backed by ssh. `T` says how it trusts the server
/// and logs in.
pub struct Ssh<'a, E: Executor, T: Trust> {
    /// Runs ssh and ssh-keygen.
    executor: &'a E,

    /// The ssh program.
    program: String,

    /// How the client trusts the server and logs in.
    trust: T,

    /// Seconds one connection attempt may take.
    connect_timeout: u64,
}

impl<'a, E: Executor> Ssh<'a, E, Known> {
    /// A client for the tailnet that runs `ssh` and `ssh_keygen` (the manifest's tool paths),
    /// trusts the known hosts file at `known_hosts` (see [`crate::Layout::known_hosts`]) and
    /// gives up a connection attempt after `connect_timeout` seconds.
    #[must_use]
    pub fn known(executor: &'a E, ssh: &str, ssh_keygen: &str, known_hosts: PathBuf, connect_timeout: u64) -> Self {
        let trust = Known {
            known_hosts: KnownHosts::new(known_hosts),
            keygen: ssh_keygen.to_owned(),
        };

        Self {
            executor,
            program: ssh.to_owned(),
            trust,
            connect_timeout,
        }
    }

    /// Forgets the host key of `host`: removes it from the herd's `.known_hosts`. Does
    /// nothing if the file doesn't exist.
    ///
    /// # Errors
    ///
    /// The errors of [`Executor::run`], and [`crate::Error::Io`] if the backup of ssh-keygen
    /// can't be deleted.
    pub async fn forget(&self, host: &str, step: &Step) -> Result<()> {
        self.trust
            .known_hosts
            .remove(self.executor, &self.trust.keygen, host, step)
            .await
    }

    /// Runs `program`, a tool that connects to `host` with ssh itself (deploy-rs), with `args`
    /// and then `flag` followed by the ssh options as one string.
    ///
    /// A probe records the host key first. The tool then trusts only the keys in the file and
    /// never writes it, so it needs no lock while it runs, however long that takes.
    ///
    /// - `host`: the host the tool connects to.
    /// - `program`: the tool.
    /// - `args`: the arguments of the tool, in front of the ssh options.
    /// - `flag`: the flag of the tool that takes the ssh options (`--ssh-opts`).
    /// - `step`: the step the calls belong to.
    ///
    /// # Errors
    ///
    /// The errors of [`Ssh::probe`], [`crate::Error::Unreachable`] if the host doesn't answer,
    /// and the errors of [`Executor::run`] if the tool fails.
    pub async fn tool(&self, host: &str, program: &str, args: &[&str], flag: &str, step: &Step) -> Result<()> {
        if !self.probe(host, step).await? {
            return Err(Error::Unreachable(host.to_owned()));
        }

        let mut options = KnownHosts::read_only_options();
        options.extend(["-o".to_owned(), self.connect_timeout()]);
        let options = options.join(" ");

        let args = args.iter().copied().chain([flag, options.as_str()]);
        let command = &Command::new(program).args(args).env(self.env()).build();

        self.executor.run(command, step).await.map(drop)
    }
}

impl<'a, E: Executor> Ssh<'a, E, Fresh> {
    /// A client for a fresh server that runs `ssh` (the manifest's tool path), logs in only
    /// with the private key at `key`, trusts no known hosts and gives up a connection attempt
    /// after `connect_timeout` seconds.
    #[must_use]
    pub fn fresh(executor: &'a E, ssh: &str, key: PathBuf, connect_timeout: u64) -> Self {
        Self {
            executor,
            program: ssh.to_owned(),
            trust: Fresh { key },
            connect_timeout,
        }
    }
}

impl<E: Executor, T: Trust> Ssh<'_, E, T> {
    /// Checks whether root SSH to the host at `address` works with the trust of this client.
    ///
    /// Over the tailnet: a fresh machine is not on the tailnet yet. With the install key: an
    /// installed host doesn't accept it. So a wrong answer can't lead to wiping a running host.
    ///
    /// # Errors
    ///
    /// The errors of [`Executor::exec`] if ssh can't start. A failed connection is `false`.
    pub async fn probe(&self, address: &str, step: &Step) -> Result<bool> {
        let login = self.login(address);

        let args = self.options().into_iter().chain([login, "true".to_owned()]);

        let command = &Command::new(&self.program)
            .args(args)
            .env(self.env())
            .build();

        let _guard = self.trust.read().await;
        Ok(self.executor.exec(command, step).await?.code == Some(0))
    }

    /// Runs the shell command `remote` as root on the host at `address`, with `input` on its
    /// stdin.
    ///
    /// # Errors
    ///
    /// The errors of [`Executor::run`] if ssh can't start or the command fails.
    pub async fn run(&self, address: &str, remote: &str, input: String, step: &Step) -> Result<()> {
        let login = self.login(address);
        let args = self.options().into_iter().chain([login, remote.to_owned()]);
        let command = &Command::new(&self.program)
            .args(args)
            .env(self.env())
            .stdin(input)
            .build();

        let _guard = self.trust.read().await;
        self.executor.run(command, step).await.map(drop)
    }

    /// The SSH login of Senn on the host at `address`: `root@<address>`. Every ssh call of this
    /// client uses it, and tools that run ssh themselves get it too (nixos-anywhere
    /// `--target-host`).
    #[must_use]
    #[allow(clippy::unused_self, reason = "every job reaches ssh through the one Ssh value")]
    pub fn login(&self, address: &str) -> String {
        format!("root@{address}")
    }

    /// The ssh options of this client: those of its trust and the connect timeout. Every ssh call
    /// of Senn uses them.
    fn options(&self) -> Vec<String> {
        let mut options = self.trust.options();
        options.extend(["-o".to_owned(), self.connect_timeout()]);

        options
    }

    /// The `ConnectTimeout` option of this client, for tools that take bare ssh options
    /// (nixos-anywhere `--ssh-option`). It bounds the connection and the handshake, not the
    /// session.
    #[must_use]
    pub fn connect_timeout(&self) -> String {
        format!("ConnectTimeout={}", self.connect_timeout)
    }

    /// The environment variables the [`Ssh::options`] need. Every ssh call of this client sets
    /// them, also [`Ssh::tool`].
    ///
    /// Returns the name and value of each variable.
    fn env(&self) -> Vec<(String, String)> {
        self.trust.env()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::step;
    use crate::executor::fake::Fake;

    /// The step the tests run in.
    fn step() -> Step {
        Step::new(step::Kind::Install, Some("cloud-a"))
    }

    /// A tailnet client for the herd at `/herd` that runs the programs `ssh` and `ssh-keygen`.
    fn known(fake: &Fake) -> Ssh<'_, Fake, Known> {
        let path = PathBuf::from("/herd/.known_hosts");

        Ssh::known(fake, "ssh", "ssh-keygen", path, 5)
    }

    /// A client for a fresh server with the install key `/tmp/install-key`.
    fn fresh(fake: &Fake) -> Ssh<'_, Fake, Fresh> {
        let key = PathBuf::from("/tmp/install-key");

        Ssh::fresh(fake, "ssh", key, 5)
    }

    #[tokio::test]
    async fn a_host_answers_when_root_ssh_over_the_tailnet_works() {
        let up = Fake::new(|_| Some(String::new()));
        assert!(known(&up).probe("cloud-a", &step()).await.unwrap());
        let call = &up.calls()[0];
        assert_eq!(call.args.last().unwrap(), "true");
        assert!(call.args.contains(&"root@cloud-a".to_owned()));
        assert!(call.args.contains(&"ConnectTimeout=5".to_owned()));
        assert!(
            call.args
                .contains(&"UserKnownHostsFile=${SENN_KNOWN_HOSTS}".to_owned())
        );
        let known_hosts = ("SENN_KNOWN_HOSTS".to_owned(), "/herd/.known_hosts".to_owned());
        assert_eq!(call.env, [known_hosts]);

        let down = Fake::new(|_| None);
        assert!(!known(&down).probe("cloud-a", &step()).await.unwrap());
    }

    #[tokio::test]
    async fn run_sends_the_input_on_stdin_and_the_command_last() {
        let fake = Fake::new(|_| Some(String::new()));

        known(&fake)
            .run("cloud-a", "cat > f", "s3cret".to_owned(), &step())
            .await
            .unwrap();

        let call = &fake.calls()[0];
        assert_eq!(call.program, "ssh");
        let n = call.args.len();
        assert_eq!(call.args[n - 2..], ["root@cloud-a", "cat > f"]);
        assert!(call.args.contains(&"ConnectTimeout=5".to_owned()));
        assert_eq!(call.stdin.as_deref(), Some("s3cret"));
        assert_eq!(call.env[0].0, "SENN_KNOWN_HOSTS");
    }

    #[tokio::test]
    async fn a_fresh_probe_uses_only_the_key_and_no_known_hosts() {
        let fake = Fake::new(|_| Some(String::new()));

        let accepted = fresh(&fake).probe("1.2.3.4", &step()).await.unwrap();

        assert!(accepted);
        let call = &fake.calls()[0];
        assert_eq!(call.args[..2], ["-i", "/tmp/install-key"]);
        for option in [
            "IdentitiesOnly=yes",
            "IdentityAgent=none",
            "ConnectTimeout=5",
            "UserKnownHostsFile=/dev/null",
            "BatchMode=yes",
        ] {
            assert!(
                call.args.contains(&option.to_owned()),
                "{option} missing: {:?}",
                call.args
            );
        }
        let n = call.args.len();
        assert_eq!(call.args[n - 2..], ["root@1.2.3.4", "true"]);

        let refused = Fake::new(|_| None);
        assert!(!fresh(&refused).probe("1.2.3.4", &step()).await.unwrap());
    }

    #[test]
    fn a_login_is_root_at_the_address() {
        let fake = Fake::new(|_| None);

        assert_eq!(known(&fake).login("cloud-b"), "root@cloud-b");
    }

    #[tokio::test]
    async fn a_tool_runs_after_a_probe_and_never_writes_the_known_hosts() {
        let fake = Fake::new(|_| Some(String::new()));

        known(&fake)
            .tool("cloud-a", "deploy", &["/herd#cloud-a"], "--ssh-opts", &step())
            .await
            .unwrap();

        let calls = fake.calls();
        assert_eq!(calls[0].args.last().unwrap(), "true");
        assert_eq!(calls[1].program, "deploy");
        assert_eq!(
            calls[1].args,
            [
                "/herd#cloud-a",
                "--ssh-opts",
                "-o BatchMode=yes -o UserKnownHostsFile=${SENN_KNOWN_HOSTS} -o StrictHostKeyChecking=yes -o HashKnownHosts=no -o ConnectTimeout=5"
            ]
        );
        let known_hosts = ("SENN_KNOWN_HOSTS".to_owned(), "/herd/.known_hosts".to_owned());
        assert_eq!(calls[1].env, [known_hosts]);
    }

    #[tokio::test]
    async fn a_tool_never_runs_when_the_host_does_not_answer() {
        let fake = Fake::new(|_| None);

        let result = known(&fake)
            .tool("cloud-a", "deploy", &[], "--ssh-opts", &step())
            .await;

        assert!(
            matches!(result, Err(Error::Unreachable(ref h)) if h == "cloud-a"),
            "{result:?}"
        );
        assert_eq!(fake.programs(), ["ssh"]);
    }
}
