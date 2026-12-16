#![doc = " Pure direct-write lifecycle admission guard for canonical IR artifacts."]
#![doc = ""]
#![doc = " Authority-bearing definitions may be drafted or proposed directly, but the"]
#![doc = " `Approved` and `Active` states are reserved for the governed validation,"]
#![doc = " review, and apply state machine. `SourceSchema` is evidence-only and remains"]
#![doc = " directly writable in every lifecycle state."]
#![doc = ""]
#![doc = " Verus verifies the exhaustive 17-kind x 7-lifecycle truth table directly on"]
#![doc = " this file (see `.github/workflows/nightly.yml`)."]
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
    #[doc = " ViewIR v0 — pure, deterministic, recompute-on-read computed view."]
    #[doc = " Declared over Source-bearing entity/relation facts and other Derived views."]
    #[doc = " No IO, no nondeterminism, no side effects."]
    Derived,
    #[doc = " SourceSchemaIR: what discovery found in a source system."]
    #[doc = " Evidence, never mapped directly to the ontology."]
    SourceSchema,
    #[doc = " MappingIR: an interface-scoped mapping from one source"]
    #[doc = " schema to EntityIR objects."]
    Mapping,
    #[doc = " Scoped temporal laws over ZEN predicates."]
    Law,
    #[doc = " Pure classification over existing base identities."]
    DefinedConcept,
    #[doc = " Localized labels for definitions; never part of a definition's"]
    #[doc = " identity ([`crate::labels`])."]
    Labels,
    #[doc = " `ModelIR`: a typed predictive model with opaque internals"]
    #[doc = " ([`crate::model`])."]
    Model,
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
    #[doc = " Closed classification of all 17 `ArtifactKind` variants. `SourceSchema`"]
    #[doc = " is evidence-only and is not authority-bearing; every other variant"]
    #[doc = " (including `Mapping`, `DefinedConcept`, `Labels`, `Model`, and `Law`) is"]
    #[doc = " authority-bearing."]
    pub open spec fn authority_bearing(kind: ArtifactKind) -> bool {
        match kind {
            ArtifactKind::Entity
            | ArtifactKind::DefinedConcept
            | ArtifactKind::Labels
            | ArtifactKind::Model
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

    #[doc = " Closed classification of all 7 `ArtifactLifecycle` variants. Only"]
    #[doc = " `Approved` and `Active` grant runtime authority."]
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

    #[doc = " Exact total specification for direct catalog-write admission over all"]
    #[doc = " 17 `ArtifactKind` x 7 `ArtifactLifecycle` combinations (119 cases)."]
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

#[doc = " Returns whether the direct authoring/catalog path may persist this lifecycle."]
#[doc = ""]
#[doc = " Authority-bearing definitions may be drafted or proposed directly, but the"]
#[doc = " Approved/Active states are reserved for the governed validation, review, and"]
#[doc = " apply state machine. This function is deliberately pure so Verus verifies"]
#[doc = " the exact production guard directly on this source file."]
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
        | ArtifactKind::Model => true,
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
