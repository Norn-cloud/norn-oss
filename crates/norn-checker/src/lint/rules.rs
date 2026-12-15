use norn_ir::DiagnosticSeverity;

use super::smells::{
    DEEP_HIERARCHY_MAX_DEPTH, MEGA_OBJECT_MAX_MEMBERS, SOURCE_MIRROR_MIN_PERCENT,
    SOURCE_MIRROR_MIN_SHARED,
};
use super::{duplicates, gaps, mapping, naming, provenance, smells};
use crate::codes;

/// Lint tier of a rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LintTier {
    One,
    Two,
}

/// Named deterministic threshold of a lint rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Threshold {
    pub name: &'static str,
    pub default: usize,
    pub meaning: &'static str,
}

/// One registered ontology lint rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LintRule {
    pub id: &'static str,
    pub code: &'static str,
    pub tier: LintTier,
    pub summary: &'static str,
    pub thresholds: &'static [Threshold],
}

impl LintRule {
    #[must_use]
    pub fn severity(&self) -> Option<DiagnosticSeverity> {
        codes::lookup(self.code).map(|e| e.severity.clone())
    }
}

const fn rule(
    id: &'static str,
    code: &'static str,
    tier: LintTier,
    summary: &'static str,
    thresholds: &'static [Threshold],
) -> LintRule {
    LintRule {
        id,
        code,
        tier,
        summary,
        thresholds,
    }
}

const MEGA_T: &[Threshold] = &[Threshold {
    name: "mega_object_max_members",
    default: MEGA_OBJECT_MAX_MEMBERS,
    meaning: "fires when own properties plus own links exceed this",
}];
const DEEP_T: &[Threshold] = &[Threshold {
    name: "deep_hierarchy_max_depth",
    default: DEEP_HIERARCHY_MAX_DEPTH,
    meaning: "fires when the number of supertypes above a type exceeds this",
}];
const MIRROR_T: &[Threshold] = &[
    Threshold {
        name: "source_mirror_min_shared",
        default: SOURCE_MIRROR_MIN_SHARED,
        meaning: "fires only when at least this many normalized member names equal source field names",
    },
    Threshold {
        name: "source_mirror_min_percent",
        default: SOURCE_MIRROR_MIN_PERCENT,
        meaning: "fires only when the shared names reach this percentage of both the type's members and the source entity's fields",
    },
];

/// Every lint rule, ordered by rule id.
pub static RULES: &[LintRule] = &[
    rule(
        "NORN-GAP-001",
        gaps::codes::UNATTACHED_STATE_ENUM,
        LintTier::Two,
        "state-like enum properties attach a lifecycle state machine",
        &[],
    ),
    rule(
        "NORN-GAP-002",
        gaps::codes::MISSING_UPPER_LIFECYCLE,
        LintTier::Two,
        "object types linking to stateful upper-ontology types declare or inherit a lifecycle",
        &[],
    ),
    rule(
        "NORN-GAP-003",
        gaps::codes::UNWIRED_LIFECYCLE_TRANSITION,
        LintTier::Two,
        "manual lifecycle transitions are wired to at least one action or rule",
        &[],
    ),
    rule(
        "NORN-GAP-004",
        gaps::codes::LAW_MAGIC_CONSTANT,
        LintTier::Two,
        "laws bind policy thresholds through effective-dated settings rather than numeric literals",
        &[],
    ),
    rule(
        "NORN-MAP-001",
        mapping::codes::UNKNOWN_MAPPING_TARGET,
        LintTier::One,
        "a mapping targets an object type or member the ontology does not declare",
        &[],
    ),
    rule(
        "NORN-MAP-002",
        mapping::codes::UNMAPPED_REQUIRED_MEMBER,
        LintTier::One,
        "every required property and link of a mapping's target is mapped or an explicit gap",
        &[],
    ),
    rule(
        "NORN-MAP-003",
        mapping::codes::UNMAPPED_SOURCE_FIELD,
        LintTier::One,
        "every source field a mapping reads from is mapped or explicitly ignored",
        &[],
    ),
    rule(
        "NORN-NAME-001",
        naming::codes::PLURAL_TYPE_NAME,
        LintTier::One,
        "object type and interface local names are singular",
        &[],
    ),
    rule(
        "NORN-NAME-002",
        naming::codes::REDUNDANT_MEMBER_PREFIX,
        LintTier::One,
        "member ids do not repeat their type's name as a prefix",
        &[],
    ),
    rule(
        "NORN-NAME-003",
        naming::codes::VERSIONED_NAME,
        LintTier::One,
        "type and member names carry no version or copy marker",
        &[],
    ),
    rule(
        "NORN-OBJ-001",
        duplicates::codes::DUPLICATE_DEFINITION,
        LintTier::One,
        "no two differently named definitions have exactly the same structure",
        &[],
    ),
    rule(
        "NORN-OBJ-002",
        smells::codes::MEGA_OBJECT,
        LintTier::Two,
        "an object type does not combine several concepts in one oversized member list",
        MEGA_T,
    ),
    rule(
        "NORN-OBJ-003",
        smells::codes::DEEP_HIERARCHY,
        LintTier::Two,
        "inheritance chains stay shallow",
        DEEP_T,
    ),
    rule(
        "NORN-REL-001",
        smells::codes::WEAK_RELATIONSHIP,
        LintTier::Two,
        "relationships between object types are links, not scalar <type>_id properties",
        &[],
    ),
    rule(
        "NORN-SRC-001",
        provenance::codes::UNTRACEABLE_PROVENANCE,
        LintTier::One,
        "imported and migrated artifacts name their source path; agent artifacts name their actor",
        &[],
    ),
    rule(
        "NORN-SRC-002",
        provenance::codes::INCOMPLETE_PROVENANCE,
        LintTier::One,
        "artifact provenance records its actor and creation time",
        &[],
    ),
    rule(
        "NORN-SRC-003",
        smells::codes::SOURCE_MIRRORING,
        LintTier::Two,
        "object types model business concepts rather than copying a source entity's columns",
        MIRROR_T,
    ),
];

/// Look up a lint rule by stable id.
#[must_use]
pub fn rule_by_id(id: &str) -> Option<&'static LintRule> {
    RULES.iter().find(|r| r.id == id)
}

/// Look up a lint rule by diagnostic code.
#[must_use]
pub fn rule_by_code(code: &str) -> Option<&'static LintRule> {
    RULES.iter().find(|r| r.code == code)
}
