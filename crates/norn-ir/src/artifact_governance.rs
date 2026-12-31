#![deny(clippy::default_numeric_fallback)]

#[cfg(not(verus_keep_ghost))]
use schemars::JsonSchema;
#[cfg(not(verus_keep_ghost))]
use serde::{Deserialize, Serialize};
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(
    not(verus_keep_ghost),
    derive(
        Debug,
        Clone,
        PartialEq,
        Eq,
        PartialOrd,
        Ord,
        Hash,
        Serialize,
        Deserialize,
        JsonSchema,
    )
)]
#[cfg_attr(not(verus_keep_ghost), serde(rename_all = "snake_case"))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub enum ArtifactKind {
    Entity,
    Relation,
    Action,
    Rule,
    Connector,
    Widget,
    Customization,
    Setting,
    BusinessPack,
    Policy,
    Derived,
    SourceSchema,
    Mapping,
    Law,
    DefinedConcept,
    Labels,
    Model,
    Membership,
}

#[cfg_attr(
    not(verus_keep_ghost),
    derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)
)]
#[cfg_attr(not(verus_keep_ghost), serde(rename_all = "snake_case"))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub enum ArtifactLifecycle {
    Draft,
    Proposed,
    Approved,
    Active,
    Deprecated,
    Superseded,
    Rejected,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub open spec fn authority_bearing(kind: ArtifactKind) -> bool {
        match kind {
            ArtifactKind::Entity
            | ArtifactKind::DefinedConcept
            | ArtifactKind::Labels
            | ArtifactKind::Model
            | ArtifactKind::Membership
            | ArtifactKind::Relation
            | ArtifactKind::Action
            | ArtifactKind::Rule
            | ArtifactKind::Law
            | ArtifactKind::Connector
            | ArtifactKind::Widget
            | ArtifactKind::Customization
            | ArtifactKind::Setting
            | ArtifactKind::BusinessPack
            | ArtifactKind::Policy
            | ArtifactKind::Derived
            | ArtifactKind::Mapping => true,
            ArtifactKind::SourceSchema => false,
        }
    }

    pub open spec fn grants_runtime_authority(lifecycle: ArtifactLifecycle) -> bool {
        match lifecycle {
            ArtifactLifecycle::Approved | ArtifactLifecycle::Active => true,
            ArtifactLifecycle::Draft
            | ArtifactLifecycle::Proposed
            | ArtifactLifecycle::Deprecated
            | ArtifactLifecycle::Superseded
            | ArtifactLifecycle::Rejected => false,
        }
    }

    pub open spec fn expected_direct_write(
        kind: ArtifactKind,
        lifecycle: ArtifactLifecycle,
    ) -> bool {
        !(authority_bearing(kind) && grants_runtime_authority(lifecycle))
    }

    proof fn active_authority_bearing_rejected(kind: ArtifactKind)
        requires authority_bearing(kind),
        ensures !expected_direct_write(kind, ArtifactLifecycle::Active),
    {}

    proof fn approved_authority_bearing_rejected(kind: ArtifactKind)
        requires authority_bearing(kind),
        ensures !expected_direct_write(kind, ArtifactLifecycle::Approved),
    {}

    proof fn source_schema_always_directly_writable(lifecycle: ArtifactLifecycle)
        ensures expected_direct_write(ArtifactKind::SourceSchema, lifecycle),
    {}

    proof fn non_authoritative_lifecycle_directly_writable(
        kind: ArtifactKind,
        lifecycle: ArtifactLifecycle,
    )
        requires !grants_runtime_authority(lifecycle),
        ensures expected_direct_write(kind, lifecycle),
    {}

    proof fn direct_artifact_write_truth_table(
        kind: ArtifactKind,
        lifecycle: ArtifactLifecycle,
    )
        ensures
            expected_direct_write(kind, lifecycle)
                == !(authority_bearing(kind) && grants_runtime_authority(lifecycle)),
            authority_bearing(kind) && grants_runtime_authority(lifecycle)
                ==> !expected_direct_write(kind, lifecycle),
            !authority_bearing(kind) ==> expected_direct_write(kind, lifecycle),
            !grants_runtime_authority(lifecycle) ==> expected_direct_write(kind, lifecycle),
    {}
}

#[must_use]
#[allow(
    clippy::match_like_matches_macro,
    reason = "explicit exhaustive match for Verus verification and compiler exhaustiveness on new variants"
)]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    #![verifier::proof_note("direct_artifact_write_truth_table")]
    r == expected_direct_write(*kind, *lifecycle),
))]
pub const fn direct_artifact_write_allowed(
    kind: &ArtifactKind,
    lifecycle: &ArtifactLifecycle,
) -> bool {
    let authority_bearing = match *kind {
        ArtifactKind::Entity
        | ArtifactKind::Relation
        | ArtifactKind::Action
        | ArtifactKind::Rule
        | ArtifactKind::Connector
        | ArtifactKind::Customization
        | ArtifactKind::Setting
        | ArtifactKind::BusinessPack
        | ArtifactKind::Policy
        | ArtifactKind::Widget
        | ArtifactKind::Derived
        | ArtifactKind::Mapping
        | ArtifactKind::Law
        | ArtifactKind::DefinedConcept
        | ArtifactKind::Labels
        | ArtifactKind::Model
        | ArtifactKind::Membership => true,
        ArtifactKind::SourceSchema => false,
    };
    let grants_runtime_authority = match *lifecycle {
        ArtifactLifecycle::Approved | ArtifactLifecycle::Active => true,
        ArtifactLifecycle::Draft
        | ArtifactLifecycle::Proposed
        | ArtifactLifecycle::Deprecated
        | ArtifactLifecycle::Superseded
        | ArtifactLifecycle::Rejected => false,
    };

    !(authority_bearing && grants_runtime_authority)
}
