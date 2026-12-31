pub(crate) mod flow_core;
pub mod v2;

use std::collections::BTreeSet;

use norn_ir::{MarkingIr, MarkingSeverity};

pub const DECLASSIFICATION_SLOT: &str = "norn.declassify/1";

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ClassificationLevel {
    #[default]
    Public,
    Low,
    Moderate,
    High,
    Critical,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ClassificationLabel {
    level: ClassificationLevel,
    compartments: Vec<String>,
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
        let maximal: Vec<_> = compartments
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
            flow_core::covers("local_only", marking.id.as_str())
                || flow_core::covers("local_only", &marking.category),
        )
    }

    #[must_use]
    pub fn join(&self, other: &Self) -> Self {
        Self::new(
            self.level.max(other.level),
            self.compartments.iter().chain(&other.compartments).cloned(),
            self.local_only || other.local_only,
        )
    }

    #[must_use]
    pub fn flows_to(&self, destination: &Self) -> bool {
        flow_core::flows(
            self.level.rank(),
            self.local_only,
            &self.compartments,
            destination.level.rank(),
            destination.local_only,
            &destination.compartments,
        )
    }

    #[must_use]
    pub const fn local_only(&self) -> bool {
        self.local_only
    }
}

impl ClassificationLevel {
    const fn rank(self) -> u8 {
        match self {
            Self::Public => 0,
            Self::Low => 1,
            Self::Moderate => 2,
            Self::High => 3,
            Self::Critical => 4,
        }
    }
}

fn has_ancestor(path: &str, compartments: &BTreeSet<String>) -> bool {
    path.match_indices('.').any(|(index, _)| {
        path.get(..index)
            .is_some_and(|parent| compartments.contains(parent))
    })
}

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
