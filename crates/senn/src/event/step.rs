//! The steps of a run and how they end.

use miette::Diagnostic;

use crate::error::Error;

/// The kind of a step, in the order `apply` runs them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Kind {
    /// Building the manifest with Nix.
    Evaluate,

    /// Planning the core root with OpenTofu.
    Plan,

    /// Applying the plan with OpenTofu.
    Provision,

    /// Removing what a destroyed host leaves behind.
    Cleanup,

    /// Installing NixOS on a host that is not on the tailnet.
    Install,

    /// Waiting for a freshly installed host to join the tailnet.
    Join,

    /// Pushing secrets and deploying with deploy-rs.
    Configure,
}

impl Kind {
    /// The name of the step kind as the output shows it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Evaluate => "Evaluate",
            Self::Plan => "Plan",
            Self::Provision => "Provision",
            Self::Cleanup => "Cleanup",
            Self::Install => "Install",
            Self::Join => "Join",
            Self::Configure => "Configure",
        }
    }
}

/// One unit of work in the output, for the herd or for one host. Through its kind and its host,
/// a step is unique among steps that overlap.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Step {
    /// What the step does.
    pub kind: Kind,

    /// The host, if the step is for one host.
    pub host: Option<String>,
}

impl Step {
    /// A step of `kind`, for `host` or for the whole herd.
    #[must_use]
    pub fn new(kind: Kind, host: Option<&str>) -> Self {
        Self {
            kind,
            host: host.map(str::to_owned),
        }
    }

    /// `"install cloud-b"`, or `"plan"` for a step without a host.
    #[must_use]
    pub fn label(&self) -> String {
        let kind = self.kind.name().to_lowercase();
        self.host
            .as_ref()
            .map_or_else(|| kind.clone(), |host| format!("{kind} {host}"))
    }
}

/// How a step ended.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Outcome {
    /// Done, with a short summary such as `1 added`.
    Ok(String),

    /// Failed with this message and the help of its diagnostic.
    Failed {
        /// The error message.
        message: String,

        /// The help text of the diagnostic, if it has one.
        help: Option<String>,
    },

    /// Not run, for this reason.
    Skipped(String),
}

impl Outcome {
    /// The failure for `err`, with its message and help text. Neither holds secret values.
    #[must_use]
    pub fn failed(err: &Error) -> Self {
        Self::Failed {
            message: err.to_string(),
            help: err.help().map(|h| h.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_name_the_step_kind_and_the_host() {
        assert_eq!(Step::new(Kind::Install, Some("cloud-b")).label(), "install cloud-b");
        assert_eq!(Step::new(Kind::Plan, None).label(), "plan");
    }
}
