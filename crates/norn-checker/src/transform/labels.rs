//! Column labels a view node declares, and passthrough column sources.

use norn_ir::ViewNode;

use super::valid_name;

/// Optional reader-facing label attached to a typed transform column.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ColumnLabel {
    /// Column carries no explicit display label.
    #[default]
    Unnamed,
    /// Column carries a declared reader-facing label.
    Named(String),
}

impl ColumnLabel {
    /// Returns the label as an optional string slice.
    #[must_use]
    pub fn as_deref(&self) -> Option<&str> {
        match self {
            Self::Unnamed => None,
            Self::Named(label) => Some(label.as_str()),
        }
    }

    /// Clones the label into an optional owned string.
    #[must_use]
    pub fn to_option(&self) -> Option<String> {
        self.as_deref().map(str::to_owned)
    }
}

/// The labels a node declares for the columns it defines: (column, label,
/// pointer below the node).
pub(super) fn declared_labels(node: &ViewNode) -> Vec<(&str, &str, String)> {
    let mut labels = Vec::new();
    match node {
        ViewNode::Project(project) => {
            for (index, column) in project.columns.iter().enumerate() {
                if let Some(label) = &column.label {
                    labels.push((
                        column.name.as_str(),
                        label.as_str(),
                        format!("/columns/{index}/label"),
                    ));
                }
            }
        }
        ViewNode::Aggregate(aggregate) => {
            for (index, key) in aggregate.group_by.iter().enumerate() {
                if let Some(label) = &key.label {
                    labels.push((
                        key.column.as_str(),
                        label.as_str(),
                        format!("/groupBy/{index}/label"),
                    ));
                }
            }
            for (index, measure) in aggregate.measures.iter().enumerate() {
                if let Some(label) = &measure.label {
                    labels.push((
                        measure.name.as_str(),
                        label.as_str(),
                        format!("/measures/{index}/label"),
                    ));
                }
            }
        }
        ViewNode::Window(window) => {
            for (index, column) in window.columns.iter().enumerate() {
                if let Some(label) = &column.label {
                    labels.push((
                        column.name.as_str(),
                        label.as_str(),
                        format!("/columns/{index}/label"),
                    ));
                }
            }
        }
        ViewNode::Scan(_)
        | ViewNode::Filter(_)
        | ViewNode::Join(_)
        | ViewNode::Union(_)
        | ViewNode::Dedupe(_) => {}
    }
    labels
}

/// Exact direct `input.<column>` pass-through recognition (`ProjectColumn::direct_input_column`).
pub(super) fn passthrough(column: &norn_ir::ProjectColumn) -> Option<&str> {
    let name = column.direct_input_column()?;
    valid_name(name).then_some(name)
}
