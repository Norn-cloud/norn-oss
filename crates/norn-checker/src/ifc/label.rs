//! Shared classification order for admission and Cell disclosure.

use std::collections::BTreeSet;

use norn_ir::{MarkingIr, MarkingSeverity};

/// Sensitivity order, from public through the strongest declared marking.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ClassificationLevel {
    /// No sensitivity marking.
    #[default]
    Public,
    /// Lower-risk internal data.
    Low,
    /// Sensitive data.
    Moderate,
    /// High-impact data.
    High,
    /// The strongest sensitivity.
    Critical,
}

/// A label ordered by sensitivity, marking compartments and Cell residency.
///
/// Compartments form a dot-delimited hierarchy. For example, a grant for
/// `pii.contact` covers `pii.contact.phone` and leaves `pii.health` isolated.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ClassificationLabel {
    level: ClassificationLevel,
    compartments: BTreeSet<String>,
    local_only: bool,
}

impl ClassificationLabel {
    /// Construct a label, retaining just the maximal compartment paths.
    #[must_use]
    pub fn new(
        level: ClassificationLevel,
        compartments: impl IntoIterator<Item = String>,
        local_only: bool,
    ) -> Self {
        let compartments: BTreeSet<_> = compartments.into_iter().collect();
        let maximal = compartments
            .iter()
            .filter(|path| !has_ancestor(path, &compartments))
            .cloned()
            .collect();
        Self {
            level,
            compartments: maximal,
            local_only,
        }
    }

    /// Convert one declared marking to the shared lattice.
    ///
    /// The reserved `local_only` marking ID and category, including their
    /// descendants, keep the value in its owning Cell.
    #[must_use]
    pub fn from_marking(marking: &MarkingIr) -> Self {
        let level = match marking.severity {
            MarkingSeverity::Low => ClassificationLevel::Low,
            MarkingSeverity::Moderate => ClassificationLevel::Moderate,
            MarkingSeverity::High => ClassificationLevel::High,
            MarkingSeverity::Critical => ClassificationLevel::Critical,
        };
        Self::new(
            level,
            [marking.id.0.clone()],
            covers("local_only", marking.id.as_str()) || covers("local_only", &marking.category),
        )
    }

    /// The least upper bound of both labels.
    #[must_use]
    pub fn join(&self, other: &Self) -> Self {
        Self::new(
            self.level.max(other.level),
            self.compartments.union(&other.compartments).cloned(),
            self.local_only || other.local_only,
        )
    }

    /// Whether this label can flow to the destination without declassification.
    #[must_use]
    pub fn flows_to(&self, destination: &Self) -> bool {
        self.level <= destination.level
            && (!self.local_only || destination.local_only)
            && self.compartments.iter().all(|required| {
                destination
                    .compartments
                    .iter()
                    .any(|grant| covers(grant, required))
            })
    }

    /// Whether disclosure must remain in the owning Cell.
    #[must_use]
    pub const fn local_only(&self) -> bool {
        self.local_only
    }
}

fn has_ancestor(path: &str, compartments: &BTreeSet<String>) -> bool {
    path.match_indices('.').any(|(index, _)| {
        path.get(..index)
            .is_some_and(|parent| compartments.contains(parent))
    })
}

fn covers(parent: &str, child: &str) -> bool {
    parent == child
        || child
            .strip_prefix(parent)
            .is_some_and(|suffix| suffix.starts_with('.'))
}

#[cfg(test)]
mod tests {
    use super::{ClassificationLabel, ClassificationLevel};

    #[test]
    fn join_preserves_hierarchy_compartments_and_residency() {
        let phone = ClassificationLabel::new(
            ClassificationLevel::High,
            ["pii.contact.phone".into()],
            false,
        );
        let contact =
            ClassificationLabel::new(ClassificationLevel::High, ["pii.contact".into()], false);
        let health =
            ClassificationLabel::new(ClassificationLevel::Critical, ["pii.health".into()], true);
        let joined = phone.join(&health).join(&contact);
        assert!(phone.flows_to(&contact));
        assert!(!contact.flows_to(&phone));
        assert!(contact.flows_to(&joined));
        assert!(health.flows_to(&joined));
        assert!(!joined.flows_to(&contact));
        assert_eq!(joined, health.join(&contact));
        assert_eq!(joined, joined.join(&joined));
        assert!(joined.local_only());
    }
}
