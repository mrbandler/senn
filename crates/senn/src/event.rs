//! Steps of a run and the events the library reports while it works.

/// The stage of a step, in the order `apply` runs them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Stage {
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

impl Stage {
    /// The name of the stage as the output shows it.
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

/// One unit of work in the output: a stage, for the herd or for one host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// Unique within one run.
    pub id: u64,

    /// What the step does.
    pub stage: Stage,

    /// The host, if the step is for one host.
    pub host: Option<String>,
}

impl Step {
    /// A step with `id` in `stage`, for `host` or for the whole herd.
    #[must_use]
    pub fn new(id: u64, stage: Stage, host: Option<&str>) -> Self {
        Self {
            id,
            stage,
            host: host.map(str::to_owned),
        }
    }

    /// `"install cloud-b"`, or `"plan"` for a step without a host.
    #[must_use]
    pub fn label(&self) -> String {
        let stage = self.stage.name().to_lowercase();
        self.host
            .as_ref()
            .map_or_else(|| stage.clone(), |host| format!("{stage} {host}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_name_the_stage_and_the_host() {
        assert_eq!(Step::new(0, Stage::Install, Some("cloud-b")).label(), "install cloud-b");
        assert_eq!(Step::new(1, Stage::Plan, None).label(), "plan");
    }
}
