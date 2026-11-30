//! One changed attribute of an update, with the lines that show what changed.

use std::fmt;

use serde_json::Value;

/// Lines of context around each changed line of a multi-line value.
const CONTEXT: usize = 2;

/// Indentation of the name of an attribute under its resource.
const NAME_INDENT: &str = "      ";

/// Indentation of an unchanged line of a multi-line value.
const LINE_INDENT: &str = "          ";

/// Indentation of an added or removed line, in front of its `+` or `-`.
const MARK_INDENT: &str = "        ";

/// One attribute that an update changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attribute {
    /// The name of the attribute, for example `acl`.
    pub name: String,

    /// What changes.
    pub change: Shift,
}

/// How the value of an attribute changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shift {
    /// A value on one line, from `before` to `after`.
    Value {
        /// The value before the change.
        before: String,

        /// The value after the change.
        after: String,
    },

    /// A text on several lines: the changed lines with their context.
    Lines(Vec<Line>),

    /// A list or a map; only its name is shown.
    Other,
}

/// One line of the diff of a multi-line value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// A line both values have.
    Same(String),

    /// A line only the new value has.
    Added(String),

    /// A line only the old value has.
    Removed(String),

    /// Unchanged lines left out between two changes.
    Gap,
}

impl Attribute {
    /// The changed attributes between two states of one resource, in name order.
    ///
    /// - `before`, `after`: the attributes of the resource before and after the change.
    ///
    /// Returns one entry per attribute whose value differs. A value tofu knows only after
    /// the apply counts as changed.
    pub fn changed(before: Option<&Value>, after: Option<&Value>) -> Vec<Self> {
        let empty = serde_json::Map::new();
        let before = before.and_then(Value::as_object).unwrap_or(&empty);
        let after = after.and_then(Value::as_object).unwrap_or(&empty);

        let names: std::collections::BTreeSet<&String> = before.keys().chain(after.keys()).collect();

        names
            .into_iter()
            .filter(|name| before.get(*name) != after.get(*name))
            .map(|name| Self {
                name: name.clone(),
                change: Shift::between(before.get(name), after.get(name)),
            })
            .collect()
    }
}

impl Shift {
    /// How a value changes from `before` to `after`.
    ///
    /// - `before`, `after`: the value before and after the change, `None` if absent.
    ///
    /// Returns [`Shift::Lines`] if either side is text on several lines, [`Shift::Value`] for
    /// plain values, and [`Shift::Other`] for lists and maps.
    fn between(before: Option<&Value>, after: Option<&Value>) -> Self {
        let text = |value: Option<&Value>| match value {
            None | Some(Value::Null) => Some(String::new()),
            Some(Value::String(s)) => Some(s.clone()),
            Some(Value::Bool(_) | Value::Number(_)) => value.map(ToString::to_string),
            Some(Value::Array(_) | Value::Object(_)) => None,
        };

        match (text(before), text(after)) {
            (Some(before), Some(after)) if before.contains('\n') || after.contains('\n') => {
                Self::Lines(Line::diff(&before, &after))
            },
            (Some(before), Some(after)) => Self::Value { before, after },
            _ => Self::Other,
        }
    }
}

impl Line {
    /// The changed lines between two texts, each with [`CONTEXT`] unchanged lines around it.
    ///
    /// - `before`, `after`: the two texts.
    ///
    /// Returns the lines in order, with a [`Line::Gap`] where unchanged lines are left out.
    fn diff(before: &str, after: &str) -> Vec<Self> {
        let all = Self::align(&before.lines().collect::<Vec<_>>(), &after.lines().collect::<Vec<_>>());

        let changed: Vec<bool> = all.iter().map(|l| !matches!(l, Self::Same(_))).collect();
        let near = |i: usize| {
            let from = i.saturating_sub(CONTEXT);
            let to = (i + CONTEXT + 1).min(changed.len());
            changed[from..to].iter().any(|c| *c)
        };

        let mut result = Vec::new();
        let mut skipped = false;
        for (i, line) in all.into_iter().enumerate() {
            if near(i) {
                if skipped && !result.is_empty() {
                    result.push(Self::Gap);
                }
                skipped = false;
                result.push(line);
            } else {
                skipped = true;
            }
        }

        result
    }

    /// Aligns two lists of lines by their longest common subsequence.
    ///
    /// - `before`, `after`: the lines of the two texts.
    ///
    /// Returns every line of both, as [`Line::Same`], [`Line::Removed`] or [`Line::Added`].
    fn align(before: &[&str], after: &[&str]) -> Vec<Self> {
        // common[i][j]: the length of the common subsequence of before[i..] and after[j..].
        let mut common = vec![vec![0_usize; after.len() + 1]; before.len() + 1];
        for i in (0..before.len()).rev() {
            for j in (0..after.len()).rev() {
                common[i][j] = if before[i] == after[j] {
                    common[i + 1][j + 1] + 1
                } else {
                    common[i + 1][j].max(common[i][j + 1])
                };
            }
        }

        let (mut i, mut j) = (0, 0);
        let mut result = Vec::new();
        while i < before.len() || j < after.len() {
            if i < before.len() && j < after.len() && before[i] == after[j] {
                result.push(Self::Same(before[i].to_owned()));
                (i, j) = (i + 1, j + 1);
            } else if i < before.len() && (j == after.len() || common[i + 1][j] >= common[i][j + 1]) {
                // On a tie the removed line comes first, as in a unified diff.
                result.push(Self::Removed(before[i].to_owned()));
                i += 1;
            } else {
                result.push(Self::Added(after[j].to_owned()));
                j += 1;
            }
        }

        result
    }
}

impl fmt::Display for Attribute {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.change {
            Shift::Value { before, after } => write!(f, "{NAME_INDENT}{}: {before} → {after}", self.name),
            Shift::Other => write!(f, "{NAME_INDENT}{}", self.name),
            Shift::Lines(lines) => {
                write!(f, "{NAME_INDENT}{}", self.name)?;
                for line in lines {
                    match line {
                        Line::Same(text) => write!(f, "\n{LINE_INDENT}{text}")?,
                        Line::Added(text) => write!(f, "\n{MARK_INDENT}+ {text}")?,
                        Line::Removed(text) => write!(f, "\n{MARK_INDENT}- {text}")?,
                        Line::Gap => write!(f, "\n{LINE_INDENT}…")?,
                    }
                }

                Ok(())
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_plain_value_shows_old_and_new() {
        let before = json!({ "server_type": "cx22", "location": "nbg1" });
        let after = json!({ "server_type": "cx23", "location": "nbg1" });

        let changed = Attribute::changed(Some(&before), Some(&after));

        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].to_string(), "      server_type: cx22 → cx23");
    }

    #[test]
    fn a_text_shows_its_changed_lines_with_context() {
        let lines: Vec<String> = (1..=10).map(|n| format!("line {n}")).collect();
        let before = lines.join("\n");
        let after = format!("{before}\n// prompt test").replace("line 2", "line two");

        let changed = Attribute::changed(Some(&json!({ "acl": before })), Some(&json!({ "acl": after })));

        assert_eq!(
            changed[0].to_string(),
            [
                "      acl",
                "          line 1",
                "        - line 2",
                "        + line two",
                "          line 3",
                "          line 4",
                "          …",
                "          line 9",
                "          line 10",
                "        + // prompt test",
            ]
            .join("\n")
        );
    }

    #[test]
    fn a_list_or_map_shows_only_its_name() {
        let before = json!({ "labels": { "a": "1" } });
        let after = json!({ "labels": { "a": "2" } });

        let changed = Attribute::changed(Some(&before), Some(&after));

        assert_eq!(changed[0].to_string(), "      labels");
    }
}
