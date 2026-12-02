//! What the Plan step found.

use std::collections::BTreeMap;

use crate::tools::tofu::Addresses;
use crate::tools::tofu::plan::Summary;

/// What the Plan step found.
pub struct Findings {
    /// The summary of the plan.
    pub summary: Summary,

    /// The hosts the plan destroys.
    pub destroys: Vec<String>,

    /// The addresses of the hosts, read from the state. `Some` exactly when there are no
    /// changes: then Provision does not run and cannot read them.
    pub addresses: Option<BTreeMap<String, Addresses>>,
}

impl Findings {
    /// Whether there are changes. Only then are the addresses unknown before Provision.
    #[must_use]
    pub const fn changes(&self) -> bool {
        self.addresses.is_none()
    }
}
