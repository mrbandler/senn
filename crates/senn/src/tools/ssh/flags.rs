//! How a tool that runs ssh itself takes the ssh settings of Senn.

/// The flags of a tool that runs ssh itself, see [`super::Ssh::tool`].
#[derive(Debug, Clone, Copy)]
pub struct Flags<'a> {
    /// How the tool takes the ssh options.
    pub options: Options<'a>,

    /// The flag before the login, if the tool takes one (nixos-anywhere `--target-host`).
    pub login: Option<&'a str>,

    /// The flag before the private key file, if the tool takes one (nixos-anywhere `-i`).
    pub identity: Option<&'a str>,
}

/// How a tool takes the ssh options.
#[derive(Debug, Clone, Copy)]
pub enum Options<'a> {
    /// All options in one string after this flag, each as `-o <option>` (deploy-rs
    /// `--ssh-opts`).
    Line(&'a str),

    /// Each bare option after its own copy of this flag (nixos-anywhere `--ssh-option`).
    Each(&'a str),
}

impl Flags<'_> {
    /// The arguments that hand the ssh settings to the tool.
    ///
    /// - `options`: the bare ssh options, such as `BatchMode=yes`.
    /// - `login`: the login, such as `root@cloud-a`.
    /// - `identity`: the private key file, if the trust has one.
    ///
    /// Returns the arguments, in front of which the tool's own arguments go.
    pub(super) fn args(&self, options: &[String], login: &str, identity: Option<&str>) -> Vec<String> {
        let mut args = match self.options {
            Options::Line(flag) => {
                let line = options
                    .iter()
                    .map(|o| format!("-o {o}"))
                    .collect::<Vec<_>>()
                    .join(" ");

                vec![flag.to_owned(), line]
            },
            Options::Each(flag) => options
                .iter()
                .flat_map(|o| [flag.to_owned(), o.clone()])
                .collect(),
        };

        if let Some(flag) = self.login {
            args.extend([flag.to_owned(), login.to_owned()]);
        }

        if let (Some(flag), Some(identity)) = (self.identity, identity) {
            args.extend([flag.to_owned(), identity.to_owned()]);
        }

        args
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bare options the tests hand over.
    fn options() -> Vec<String> {
        vec!["BatchMode=yes".to_owned(), "ConnectTimeout=5".to_owned()]
    }

    #[test]
    fn a_line_holds_every_option_and_no_login() {
        let flags = Flags {
            options: Options::Line("--ssh-opts"),
            login: None,
            identity: None,
        };

        let args = flags.args(&options(), "root@cloud-a", Some("/tmp/key"));

        assert_eq!(args, ["--ssh-opts", "-o BatchMode=yes -o ConnectTimeout=5"]);
    }

    #[test]
    fn each_option_gets_its_flag_and_the_login_and_key_follow() {
        let flags = Flags {
            options: Options::Each("--ssh-option"),
            login: Some("--target-host"),
            identity: Some("-i"),
        };

        let args = flags.args(&options(), "root@1.2.3.4", Some("/tmp/key"));

        assert_eq!(
            args,
            [
                "--ssh-option",
                "BatchMode=yes",
                "--ssh-option",
                "ConnectTimeout=5",
                "--target-host",
                "root@1.2.3.4",
                "-i",
                "/tmp/key",
            ]
        );
    }

    #[test]
    fn a_trust_without_a_key_adds_no_identity() {
        let flags = Flags {
            options: Options::Each("--ssh-option"),
            login: Some("--target-host"),
            identity: Some("-i"),
        };

        let args = flags.args(&options(), "root@cloud-a", None);

        assert!(!args.contains(&"-i".to_owned()), "{args:?}");
    }
}
