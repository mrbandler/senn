//! Test decoder for the ssh and ssh-keygen calls of [`Ssh`](super::Ssh): the inverse of its writers.

use std::path::Path;

use crate::executor::Command;

/// What one ssh or ssh-keygen command does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Call {
    /// A check whether root SSH to a host works.
    Probe {
        /// The host the probe connects to, without the `root@` login.
        address: String,

        /// Whether the probe logs in with the install key (a fresh server) and not over the tailnet.
        fresh: bool,
    },

    /// A shell command run as root on a host.
    Run {
        /// The host the command runs on, without the `root@` login.
        address: String,

        /// The shell command.
        remote: String,

        /// The text sent to the stdin of the command.
        input: String,
    },

    /// The removal of a host key from the known hosts file.
    Forget {
        /// The host whose key is removed.
        host: String,
    },
}

impl Call {
    /// Decodes `command`.
    ///
    /// Returns `None` if the program is neither ssh nor ssh-keygen, or if the arguments are not
    /// those of a probe, a run or a forget.
    pub fn of(command: &Command) -> Option<Self> {
        let program = Path::new(&command.program).file_name()?.to_str()?;

        match program {
            "ssh" => Self::ssh(command),
            "ssh-keygen" => Self::keygen(command),
            _ => None,
        }
    }

    /// Decodes an ssh command: the login and the remote command are its last two arguments.
    fn ssh(command: &Command) -> Option<Self> {
        let [.., login, remote] = command.args.as_slice() else {
            return None;
        };

        let address = login.strip_prefix("root@")?.to_owned();

        if remote == "true" {
            let fresh = command.args.first().is_some_and(|a| a == "-i");

            return Some(Self::Probe { address, fresh });
        }

        Some(Self::Run {
            address,
            remote: remote.clone(),
            input: command.stdin.clone().unwrap_or_default(),
        })
    }

    /// Decodes an ssh-keygen command: `-R <host> -f <file>`.
    fn keygen(command: &Command) -> Option<Self> {
        let [remove, host, file, _] = command.args.as_slice() else {
            return None;
        };

        (remove == "-R" && file == "-f").then(|| Self::Forget { host: host.clone() })
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::event::{Step, step};
    use crate::executor::fake::Fake;
    use crate::tools::ssh::Ssh;

    /// The step the tests run in.
    fn step() -> Step {
        Step::new(step::Kind::Install, Some("cloud-a"))
    }

    /// A fake that answers every command with success.
    fn fake() -> Fake {
        Fake::new(|_| Some(String::new()))
    }

    /// The commands of `fake`, decoded.
    fn decoded(fake: &Fake) -> Vec<Option<Call>> {
        fake.calls().iter().map(Call::of).collect()
    }

    #[tokio::test]
    async fn a_known_probe_is_not_fresh() {
        let fake = fake();
        let ssh = Ssh::known(&fake, "ssh", "ssh-keygen", PathBuf::from("/herd/.known_hosts"), 5);

        ssh.probe("cloud-a", &step()).await.unwrap();

        let call = Call::Probe {
            address: "cloud-a".to_owned(),
            fresh: false,
        };
        assert_eq!(decoded(&fake), [Some(call)]);
    }

    #[tokio::test]
    async fn a_fresh_probe_is_fresh() {
        let fake = fake();
        let ssh = Ssh::fresh(&fake, "ssh", PathBuf::from("/tmp/key"), 5);

        ssh.probe("1.2.3.4", &step()).await.unwrap();

        let call = Call::Probe {
            address: "1.2.3.4".to_owned(),
            fresh: true,
        };
        assert_eq!(decoded(&fake), [Some(call)]);
    }

    #[tokio::test]
    async fn a_run_keeps_its_command_and_input() {
        let fake = fake();
        let ssh = Ssh::known(&fake, "/bin/ssh", "ssh-keygen", PathBuf::from("/herd/.known_hosts"), 5);

        ssh.run("cloud-a", "cat > f", "s3cret".to_owned(), &step())
            .await
            .unwrap();

        let call = Call::Run {
            address: "cloud-a".to_owned(),
            remote: "cat > f".to_owned(),
            input: "s3cret".to_owned(),
        };
        assert_eq!(decoded(&fake), [Some(call)]);
    }

    #[tokio::test]
    async fn a_forget_names_the_host() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(".known_hosts");
        std::fs::write(&file, "cloud-b ssh-ed25519 AAAA\n").unwrap();
        let fake = fake();
        let ssh = Ssh::known(&fake, "ssh", "ssh-keygen", file, 5);

        ssh.forget("cloud-b", &step()).await.unwrap();

        let call = Call::Forget {
            host: "cloud-b".to_owned(),
        };
        assert_eq!(decoded(&fake), [Some(call)]);
    }

    #[test]
    fn other_programs_are_not_decoded() {
        let command = Command::new("curl").args(["--config", "-"]).build();

        assert_eq!(Call::of(&command), None);
    }
}
