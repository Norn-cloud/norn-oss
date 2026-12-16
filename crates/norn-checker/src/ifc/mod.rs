#![doc = " Classification lattice and typed Core v2 information-flow analysis."]

pub mod v2;

use std::collections::BTreeSet;

use norn_ir::{MarkingIr, MarkingSeverity};

#[doc = " Reserved extension slot carrying policy declassification rules."]
pub const DECLASSIFICATION_SLOT: &str = "norn.declassify/1";

#[doc = " Sensitivity order, from public through the strongest declared marking."]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ClassificationLevel {
    #[default]
    Public,
    Low,
    Moderate,
    High,
    Critical,
}

#[doc = " A label ordered by sensitivity, marking compartments and Cell residency."]
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ClassificationLabel {
    level: ClassificationLevel,
    compartments: BTreeSet<String>,
    local_only: bool,
}

impl ClassificationLabel {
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

    #[must_use]
    pub fn join(&self, other: &Self) -> Self {
        Self::new(
            self.level.max(other.level),
            self.compartments.union(&other.compartments).cloned(),
            self.local_only || other.local_only,
        )
    }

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

#[doc = " Fail-closed compatibility shim for v1 action derive totality used by `norn-kernel` until Wave C2b."]
pub mod totality {
    use std::collections::BTreeSet;

    use norn_ir::ActionRoot;

    use crate::entity_instance::EffectiveObjectType;

    pub trait DeriveTypes {
        fn variants(&self, declared: &str) -> Vec<&EffectiveObjectType>;
        fn governed(&self, object: &EffectiveObjectType) -> bool;
    }

    #[must_use]
    pub const fn pc_free_derives(
        _action: &ActionRoot,
        _types: &dyn DeriveTypes,
    ) -> BTreeSet<usize> {
        BTreeSet::new()
    }
}
