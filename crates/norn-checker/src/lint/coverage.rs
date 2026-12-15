//! Shared mapping-coverage description used by coverage and source-mirroring lints.

use std::collections::BTreeSet;

use norn_ir::{LinkId, ObjectTypeName, PropertyId};

/// Coverage of one mapping into one target object type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MappingCoverage {
    pub mapping_artifact_id: String,
    pub mapping_version: String,
    pub source: SourceRef,
    pub target: ObjectTypeName,
    pub members: Vec<MemberCoverage>,
    pub ignored_source_fields: Vec<IgnoredSourceField>,
}

/// Source entity of a mapping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceRef {
    pub schema_id: String,
    pub entity: String,
    pub fields: Vec<String>,
}

/// Target property or link member reference.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MemberRef {
    Property(PropertyId),
    Link(LinkId),
}

impl MemberRef {
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Property(id) => id.as_str(),
            Self::Link(id) => id.as_str(),
        }
    }
}

/// Coverage entry for one target member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberCoverage {
    pub member: MemberRef,
    pub status: MemberStatus,
}

/// Whether a target member is mapped or an explicit gap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemberStatus {
    Mapped { source_fields: Vec<String> },
    Gap { reason: String },
}

/// Source field deliberately ignored by a mapping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IgnoredSourceField {
    pub field: String,
    pub reason: String,
}

fn has_str(set: &BTreeSet<&str>, key: &str) -> bool {
    set.contains(key)
}

impl MappingCoverage {
    #[must_use]
    pub fn member(&self, member: &MemberRef) -> Option<&MemberCoverage> {
        self.members.iter().find(|e| &e.member == member)
    }

    #[must_use]
    pub fn accounts_for(&self, member: &MemberRef) -> bool {
        self.member(member).is_some()
    }

    #[must_use]
    pub fn read_source_fields(&self) -> BTreeSet<&str> {
        self.members
            .iter()
            .filter_map(|e| match &e.status {
                MemberStatus::Mapped { source_fields } => Some(source_fields),
                MemberStatus::Gap { .. } => None,
            })
            .flatten()
            .map(String::as_str)
            .collect()
    }

    #[must_use]
    pub fn unaccounted_source_fields(&self) -> Vec<&str> {
        let read = self.read_source_fields();
        let ignored: BTreeSet<&str> = self
            .ignored_source_fields
            .iter()
            .map(|i| i.field.as_str())
            .collect();
        self.source
            .fields
            .iter()
            .map(String::as_str)
            .filter(|f| !has_str(&read, f) && !has_str(&ignored, f))
            .collect()
    }
}
