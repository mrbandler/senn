//! One resource change of an OpenTofu plan.

mod attribute;

use std::fmt;

pub use attribute::Attribute;

use super::json::{self, Operation};

/// Width of the verb in a line of the summary.
const VERB_WIDTH: usize = 10;

/// Width of the resource address in a line of the summary.
const ADDRESS_WIDTH: usize = 23;

/// What a plan does to one resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// A new resource.
    Create,

    /// A change in place.
    Update,

    /// Destroyed and created again.
    Replace,

    /// Destroyed.
    Destroy,
}

/// One resource the plan changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// The resource address, for example `hcloud_server.cloud-b`.
    pub address: String,

    /// What happens to it.
    pub action: Action,

    /// Key attributes, for example `cx23, nbg1, ubuntu-24.04`, or a warning.
    pub details: String,

    /// For an update, the attributes it changes; empty otherwise.
    pub attributes: Vec<Attribute>,
}

impl fmt::Display for Change {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let verb = match self.action {
            Action::Create => "+ create",
            Action::Update => "~ update",
            Action::Replace => "± replace",
            Action::Destroy => "- destroy",
        };
        let line = format!("{verb:<VERB_WIDTH$} {:<ADDRESS_WIDTH$} {}", self.address, self.details);
        f.write_str(line.trim_end())?;

        for attribute in &self.attributes {
            write!(f, "\n{attribute}")?;
        }

        Ok(())
    }
}

/// Attributes worth showing for a create, in this order.
const KEY_ATTRIBUTES: [&str; 3] = ["server_type", "location", "image"];

impl Change {
    /// The change of one resource of the plan.
    ///
    /// - `rc`: the resource as `tofu show -json` prints it.
    ///
    /// Returns the change, or `None` for an action Senn does not show.
    pub(super) fn parse(rc: &json::Resource) -> Option<Self> {
        let action = match rc.change.actions.as_slice() {
            [Operation::Create] => Action::Create,
            [Operation::Update] => Action::Update,
            [Operation::Delete] => Action::Destroy,
            [Operation::Delete, Operation::Create] | [Operation::Create, Operation::Delete] => Action::Replace,
            _ => return None,
        };

        let details = match action {
            Action::Create => Self::attributes(rc.change.after.as_ref()),
            Action::Destroy | Action::Replace if rc.kind.ends_with("_server") => {
                "⚠ deletes the server and its disk".to_owned()
            },
            Action::Destroy | Action::Replace => "⚠ deletes it".to_owned(),
            Action::Update => String::new(),
        };

        let attributes = match action {
            Action::Update => Attribute::changed(rc.change.before.as_ref(), rc.change.after.as_ref()),
            Action::Create | Action::Replace | Action::Destroy => Vec::new(),
        };

        Some(Self {
            address: rc.address.clone(),
            action,
            details,
            attributes,
        })
    }

    /// The key attributes found in `values`, joined by commas.
    fn attributes(values: Option<&serde_json::Value>) -> String {
        KEY_ATTRIBUTES
            .iter()
            .filter_map(|key| values?.get(key)?.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sample plan as `tofu show -json` prints it.
    const JSON: &str = include_str!("../../../../tests/data/plan.json");

    /// The changes of the resources in the sample plan.
    fn changes() -> Vec<Change> {
        let plan: serde_json::Value = serde_json::from_str(JSON).unwrap();
        let values = plan["resource_changes"].clone();
        let resources: Vec<json::Resource> = serde_json::from_value(values).unwrap();

        resources.iter().filter_map(Change::parse).collect()
    }

    #[test]
    fn shows_key_attributes_and_warns_on_destroy() {
        let changes = changes();

        assert_eq!(
            changes[0].to_string(),
            "+ create   hcloud_server.cloud-b   cx23, nbg1, ubuntu-24.04"
        );
        assert!(
            changes[1]
                .to_string()
                .contains("⚠ deletes the server and its disk")
        );
        assert!(
            changes[2]
                .to_string()
                .starts_with("± replace  hcloud_server.cloud-d")
        );
    }

    #[test]
    fn updates_list_their_changed_attributes() {
        let changes = changes();

        assert_eq!(
            changes[3].to_string(),
            "~ update   tailscale_acl.tailnet\n      acl: {} → {\"tagOwners\":{}}"
        );
    }
}
