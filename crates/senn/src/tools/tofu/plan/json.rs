//! The parts of the JSON of `tofu show -json` that Senn reads.

use std::collections::BTreeMap;

use serde::Deserialize;

/// The plan as `tofu show -json` prints it.
#[derive(Deserialize)]
pub(super) struct Plan {
    /// The resource changes.
    #[serde(default)]
    pub(super) resource_changes: Vec<Resource>,

    /// The output changes by name.
    #[serde(default)]
    pub(super) output_changes: BTreeMap<String, Output>,
}

/// One output of the plan.
#[derive(Deserialize)]
pub(super) struct Output {
    /// The value before the change.
    pub(super) before: Option<serde_json::Value>,
}

/// One resource of the plan.
#[derive(Deserialize)]
pub(super) struct Resource {
    /// The address of the resource.
    pub(super) address: String,

    /// The resource type.
    #[serde(rename = "type")]
    pub(super) kind: String,

    /// What happens to the resource.
    pub(super) change: Change,
}

/// What happens to one resource.
#[derive(Deserialize)]
pub(super) struct Change {
    /// The actions tofu takes, such as `create`.
    pub(super) actions: Vec<Operation>,

    /// The attributes before the change.
    pub(super) before: Option<serde_json::Value>,

    /// The attributes after the change.
    pub(super) after: Option<serde_json::Value>,
}

/// One action OpenTofu takes on a resource. A change lists one or two of them; a replace is a
/// `delete` and a `create`, in either order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Operation {
    /// Nothing changes.
    NoOp,

    /// A new resource.
    Create,

    /// A data source is read.
    Read,

    /// A change in place.
    Update,

    /// The resource is destroyed.
    Delete,

    /// The resource leaves the state but stays in the cloud.
    Forget,
}
