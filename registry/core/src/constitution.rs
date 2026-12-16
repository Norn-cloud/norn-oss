#![doc = " L1 constitution (decision 2026-11-29; #1450 item 9; #47): all seven"]
#![doc = " concepts, generated read-only from the kernel and IR contracts that own"]
#![doc = " them."]
#![doc = ""]
#![doc = " Each bound concept lists the fields of its source types through"]
#![doc = " [`source_fields!`], whose destructuring pattern names every field: adding,"]
#![doc = " removing or renaming a field of a source type fails to compile here, so a"]
#![doc = " concept cannot drift from its contract. Fields the concept does not carry"]
#![doc = " are listed with `skip`. No concept property is defined here that its"]
#![doc = " source type does not have."]
#![doc = ""]
#![doc = " All seven concepts (`core.Occurrence`, `core.Change`, `core.Observation`"]
#![doc = " with C2 time roles, `core.Principal` for C3 verified attribution,"]
#![doc = " `core.Evidence` for C4 relative knowledge, `core.Measure`, and"]
#![doc = " `core.Entitlement`) and all eight constitution laws (C1–C8) are bound and"]
#![doc = " enforced with joint witnesses (`PENDING` is empty)."]

use norn_ir::entitlement::Entitlement;
use norn_ir::provenance::SourceRecordRef;
use norn_ir::quantity_ledger::EvaluatedLedgerLeg;
use norn_ir::{UnitRef, UnitSystem};
use norn_kernel::authz::ActorKind;
use norn_kernel::constitution::{
    CommitAttributionProjection, EvidenceRefProjection, ObservationTimeRoles, VerifiedDelegation,
};
use norn_kernel::snapshot_observe::ObservationEvent;
use norn_kernel::{CommitReceipt, FactWrite, LinkWrite, ObservationId};
use serde_json::{Value, json};

#[doc = " A concept field projected from a source-type field, or `None` when the"]
#[doc = " concept does not carry that field."]
type Projection = (&'static str, Option<Value>);

#[doc = " Lists `$ty`'s fields as concept projections. The pattern must name every"]
#[doc = " field of `$ty` (no `..`), so the source type's shape is checked at compile"]
#[doc = " time."]
macro_rules! source_fields {
    ($ty:path { $($field:ident => $kind:expr),* $(,)? }) => {{
        #[allow(
            dead_code,
            clippy::unneeded_field_pattern,
            reason = "compile-time shape check: every field is named so a new one fails to compile"
        )]
        fn shape(value: &$ty) {
            let $ty { $($field: _),* } = value;
        }
        vec![$((stringify!($field), $kind)),*]
    }};
}

fn text() -> Value {
    json!({ "kind": "text" })
}

fn integer() -> Value {
    json!({ "kind": "integer" })
}

fn json_ext() -> Value {
    json!({ "kind": "json-ext" })
}

fn enumeration(values: &[&str]) -> Value {
    let values: Vec<Value> = values
        .iter()
        .map(|value| json!({ "value": value }))
        .collect();
    json!({ "kind": "enum", "values": values })
}

const SKIP: Option<Value> = None;

#[doc = " A constitution concept that has no kernel contract yet."]
pub(super) struct Pending {
    #[doc = " The concept, or `concept.role` for a missing part of a bound concept."]
    pub(super) name: &'static str,
    #[doc = " The contract the kernel lane is adding."]
    pub(super) needs: &'static str,
    #[doc = " The laws that cannot be claimed until it exists."]
    pub(super) laws: &'static [&'static str],
}

#[doc = " The constitution's unbound concepts and roles. Empty once all seven"]
#[doc = " concepts and their kernel contracts are bound (C1–C8)."]
pub(super) const PENDING: [Pending; 0] = [];

#[doc = " How a constitution law is held today."]
pub(super) enum LawStatus {
    #[doc = " Refused at admission or commit by the named diagnostic or invariant,"]
    #[doc = " with a joint witness: the `admits` scenario passes and each `refuses`"]
    #[doc = " scenario is refused for that reason. Scenarios are rows of the frozen"]
    #[doc = " corpus (`crates/norn-checker/tests/corpus/ontology-v1.json`) or named"]
    #[doc = " tests (`crate::path::test`)."]
    Enforced {
        by: &'static [&'static str],
        admits: &'static str,
        refuses: &'static [&'static str],
    },
    #[doc = " Not claimed: the contract or enforcement it needs does not exist yet."]
    Pending { needs: &'static str },
}

#[doc = " One constitution law (decision 2026-11-29)."]
pub(super) struct Law {
    pub(super) id: &'static str,
    pub(super) statement: &'static str,
    pub(super) status: LawStatus,
}

#[doc = " C1–C8. A pending law claims nothing; protection by pinned profile (#56)"]
#[doc = " will refuse admission for any profile that depends on one."]
pub(super) const LAWS: [Law; 8] = [
    Law {
        id: "C1",
        statement: "Observation and Change are disjoint",
        status: LawStatus::Enforced {
            by: &["interface.validation.disjoint_violation"],
            admits: "norn-cell::constitution::c1_observation_is_never_a_change",
            refuses: &["norn-cell::constitution::c1_observation_is_never_a_change"],
        },
    },
    Law {
        id: "C2",
        statement: "phenomenon time, result time and knowledge frontier stay separate; forecast targets may be in the future",
        status: LawStatus::Enforced {
            by: &[
                "constitution.c2.improper_interval",
                "constitution.c2.null_time_roles",
            ],
            admits: "norn-cell::constitution::c2_time_roles_stay_separate_and_allow_forecasts",
            refuses: &["norn-cell::constitution::c2_time_roles_stay_separate_and_allow_forecasts"],
        },
    },
    Law {
        id: "C3",
        statement: "every change is attributed to an agent through a verified delegation chain",
        status: LawStatus::Enforced {
            by: &[
                "constitution.c3.unverified_delegation",
                "constitution.c3.invalid_accountable_delegator",
            ],
            admits: "norn-cell::constitution::c3_commit_attribution_requires_verified_delegation",
            refuses: &[
                "norn-cell::constitution::c3_commit_attribution_requires_verified_delegation",
            ],
        },
    },
    Law {
        id: "C4",
        statement: "knowledge is relative to the deciding party: foreign evidence is bound to its issuer, version and local acceptance frontier",
        status: LawStatus::Enforced {
            by: &[
                "constitution.c4.empty_issuer",
                "constitution.c4.empty_source_version",
                "constitution.c4.malformed_digest",
            ],
            admits: "norn-cell::constitution::c4_evidence_bound_to_issuer_version_digest_and_frontier",
            refuses: &[
                "norn-cell::constitution::c4_evidence_bound_to_issuer_version_digest_and_frontier",
            ],
        },
    },
    Law {
        id: "C5",
        statement: "measures keep their dimensions: no arithmetic or assignment across incompatible units",
        status: LawStatus::Enforced {
            by: &[
                "core.values.unit_mismatch",
                "action.validation.invalid_payload",
            ],
            admits: "pass/analytics/compute_and_analytics",
            refuses: &[
                "refuse/units/rate_dimension_mismatch",
                "refuse/units/unknown_unit_code",
                "refuse/units/unpinned_catalog",
            ],
        },
    },
    Law {
        id: "C6",
        statement: "an interval is proper: it starts strictly before it ends",
        status: LawStatus::Enforced {
            by: &["core.TimeInterval.proper_interval"],
            admits: "norn-kernel::temporal_intervals::two_unrelated_domains_share_core_time_interval_admission_and_commit_invariant",
            refuses: &[
                "norn-kernel::temporal_intervals::two_unrelated_domains_share_core_time_interval_admission_and_commit_invariant",
                "norn-kernel::temporal_intervals::shift_rest_decision_evaluates_and_refuses_improper_intervals",
            ],
        },
    },
    Law {
        id: "C7",
        statement: "supersede, never erase: a correction adds a version and history keeps the old one",
        status: LawStatus::Enforced {
            by: &["fact_conflict", "bitemporal_tombstone_monotonicity"],
            admits: "norn-cell::constitution::c7_supersede_never_erase",
            refuses: &[
                "norn-cell::constitution::c7_supersede_never_erase",
                "norn-cell::recovery::deletes_leave_tombstones_so_versions_never_repeat",
            ],
        },
    },
    Law {
        id: "C8",
        statement: "neither an entitlement nor a citation grants action or read rights",
        status: LawStatus::Enforced {
            by: &[
                "authz.entitlement.shadow_no_grant",
                "authz.citation_redacted",
            ],
            admits: "norn-authz::projected_tests::entitlement_enforced_shadow_counterfactual_and_provenance",
            refuses: &[
                "norn-authz::projected_tests::entitlement_enforced_shadow_counterfactual_and_provenance",
                "norn-authz::projected_tests::entitlement_catalog_and_admission_guards",
                "norn-api::mcp_boundary::typed_invariant_pins_and_redaction_survive_without_transport_reinterpretation",
            ],
        },
    },
];

fn properties(projections: Vec<Projection>, prefix: &str) -> Vec<Value> {
    projections
        .into_iter()
        .filter_map(|(field, kind)| {
            kind.map(|kind| json!({ "id": format!("{prefix}{field}"), "type": kind }))
        })
        .collect()
}

fn interface(
    name: &str,
    title: &str,
    description: &str,
    disjoint_with: &[&str],
    properties: &[Value],
) -> Value {
    let mut interface = json!({
        "name": name,
        "description": description,
        "role": "happening",
        "properties": properties,
    });
    if !disjoint_with.is_empty() {
        interface["disjointWith"] = json!(disjoint_with);
    }
    envelope(
        &format!("{name}.interface"),
        title,
        "registry/core/src/constitution.rs",
        json!({ "interface": interface }),
    )
}

fn envelope(artifact_id: &str, title: &str, source_path: &str, mut payload: Value) -> Value {
    payload["entityVersion"] = json!("2.0");
    json!({
        "irVersion": "0.1",
        "artifactId": artifact_id,
        "kind": "entity",
        "namespace": "core",
        "name": title,
        "version": "0.1.0",
        "lifecycle": "active",
        "scope": {},
        "dependencies": [],
        "provenance": {
            "source": "system",
            "sourcePath": source_path
        },
        "payload": payload
    })
}

fn nullable_properties(projections: Vec<Projection>, prefix: &str) -> Vec<Value> {
    projections
        .into_iter()
        .filter_map(|(field, kind)| {
            kind.map(|kind| {
                json!({
                    "id": format!("{prefix}{field}"),
                    "type": kind,
                    "constraints": { "nullable": true }
                })
            })
        })
        .collect()
}

#[doc = " Occurrence: a committed command, read from [`CommitReceipt`]."]
fn occurrence() -> Value {
    let required = source_fields!(CommitReceipt {
        seq => Some(integer()),
        written => Some(json_ext()),
        linked => Some(json_ext()),
        attribution => SKIP,
    });
    let optional = source_fields!(CommitReceipt {
        seq => SKIP,
        written => SKIP,
        linked => SKIP,
        attribution => Some(json_ext()),
    });
    let mut props = properties(required, "");
    props.extend(nullable_properties(optional, ""));
    interface(
        "core.Occurrence",
        "Occurrence",
        "L1 constitution: a committed command, as its commit receipt records it (ledger position, written object versions, written link versions, optional verified C3 attribution). Generated from norn_kernel::CommitReceipt; read-only.",
        &[],
        &props,
    )
}

#[doc = " Change: one committed effect, read from [`FactWrite`] and [`LinkWrite`],"]
#[doc = " which share their field names."]
fn change() -> Value {
    let facts = source_fields!(FactWrite {
        key => Some(json_ext()),
        expected => Some(integer()),
        mutation => Some(json_ext()),
    });
    let links = source_fields!(LinkWrite {
        key => Some(json_ext()),
        expected => Some(integer()),
        mutation => Some(json_ext()),
    });
    assert_eq!(
        facts, links,
        "fact and link writes must project to one Change"
    );
    interface(
        "core.Change",
        "Change",
        "L1 constitution: one committed effect on an object or link: its key, the version it expected and its mutation. Generated from norn_kernel::FactWrite and norn_kernel::LinkWrite; read-only. C1: never also an Observation.",
        &["core.Observation"],
        &properties(facts, ""),
    )
}

#[doc = " Observation: an observed record, its source and its C2 time roles, read from"]
#[doc = " [`ObservationId`], [`SourceRecordRef`], [`ObservationEvent`] and"]
#[doc = " [`ObservationTimeRoles`]."]
fn observation() -> Value {
    #[allow(dead_code, reason = "compile-time shape check only")]
    fn shape(event: &ObservationEvent, id: &ObservationId) {
        match event {
            ObservationEvent::ObservedFact { .. }
            | ObservationEvent::ObservedTransition { .. }
            | ObservationEvent::DataQualityFinding { .. }
            | ObservationEvent::ObservedDeleted { .. }
            | ObservationEvent::ObservedDeleteSuperseded { .. }
            | ObservationEvent::ObservedRecreated { .. }
            | ObservationEvent::DisputeResolved { .. } => {}
        }
        let ObservationId(_) = id;
    }
    let source = source_fields!(SourceRecordRef {
        system => Some(text()),
        record => Some(text()),
    });
    let time_roles: Vec<Projection> = source_fields!(ObservationTimeRoles {
        phenomenon => Some(json_ext()),
        result => Some(integer()),
        knowledge_frontier => Some(integer()),
    })
    .into_iter()
    .map(|(field, kind)| {
        let id = match field {
            "phenomenon" => "phenomenon_time",
            "result" => "result_time",
            other => other,
        };
        (id, kind)
    })
    .collect();
    let mut props = vec![json!({ "id": "observation_id", "type": { "kind": "text" } })];
    props.extend(properties(source, "source_"));
    props.extend(nullable_properties(time_roles, ""));
    interface(
        "core.Observation",
        "Observation",
        "L1 constitution: an immutable observed record, the source record it came from and its C2 time roles (phenomenon time, result time, knowledge frontier). Generated from norn_kernel::ObservationId, norn_kernel::snapshot_observe::ObservationEvent, norn_kernel::constitution::ObservationTimeRoles and norn_ir::provenance::SourceRecordRef; read-only. C1: never also a Change.",
        &["core.Change"],
        &props,
    )
}

fn actor_kinds() -> Vec<&'static str> {
    [
        ActorKind::User,
        ActorKind::Agent,
        ActorKind::System,
        ActorKind::Service,
    ]
    .iter()
    .map(|kind| match kind {
        ActorKind::User => "user",
        ActorKind::Agent => "agent",
        ActorKind::System => "system",
        ActorKind::Service => "service",
    })
    .collect()
}

#[doc = " Principal: an authenticated actor and its verified C3 delegation chain, read"]
#[doc = " from [`CommitAttributionProjection`], [`ActorKind`] and [`VerifiedDelegation`]."]
fn principal() -> Value {
    #[allow(dead_code, reason = "compile-time shape check only")]
    fn delegation_shape(delegation: VerifiedDelegation) {
        match delegation {
            VerifiedDelegation::Direct => {}
        }
    }
    let required = source_fields!(CommitAttributionProjection {
        principal => Some(text()),
        actor_kind => Some(enumeration(&actor_kinds())),
        acting_session => SKIP,
        accountable_delegator => SKIP,
        delegation => Some(json_ext()),
    });
    let optional = source_fields!(CommitAttributionProjection {
        principal => SKIP,
        actor_kind => SKIP,
        acting_session => Some(text()),
        accountable_delegator => Some(text()),
        delegation => SKIP,
    });
    let mut props = properties(required, "");
    props.extend(nullable_properties(optional, ""));
    let mut root = interface(
        "core.Principal",
        "Principal",
        "L1 constitution: an authenticated principal, its actor kind, optional acting session, optional accountable delegator and verified delegation chain (C3). Generated from norn_kernel::constitution::CommitAttribution; read-only.",
        &[],
        &props,
    );
    if let Some(iface) = root["payload"]["interface"].as_object_mut() {
        iface["role"] = json!("thing");
    }
    root
}

#[doc = " Evidence: a reference to foreign evidence bound to issuer, source version,"]
#[doc = " content digest and local acceptance frontier (C4), read from"]
#[doc = " [`EvidenceRefProjection`]."]
fn evidence() -> Value {
    let fields = source_fields!(EvidenceRefProjection {
        issuer => Some(text()),
        source_version => Some(text()),
        digest => Some(text()),
        accepted_at => Some(integer()),
    });
    let mut root = interface(
        "core.Evidence",
        "Evidence",
        "L1 constitution: foreign evidence bound to its issuer, issuer source version, content digest and local acceptance frontier (C4). Generated from norn_kernel::constitution::EvidenceRef; read-only.",
        &[],
        &properties(fields, ""),
    );
    if let Some(iface) = root["payload"]["interface"].as_object_mut() {
        iface.remove("role");
    }
    root
}

#[doc = " Measure: an exact amount in a declared unit, read from [`UnitRef`] and"]
#[doc = " the quantity ledger's [`EvaluatedLedgerLeg`]."]
fn measure() -> Value {
    let unit = source_fields!(UnitRef {
        system => Some(enumeration(&unit_systems())),
        code => Some(text()),
    });
    let amount = source_fields!(EvaluatedLedgerLeg {
        leg_id => SKIP,
        account_id => SKIP,
        unit_id => SKIP,
        layer => SKIP,
        unit_precision => Some(integer()),
        amount_unscaled => Some(text()),
    });
    let mut properties = properties(unit, "unit_");
    properties.extend(self::properties(amount, ""));
    let mut root = interface(
        "core.Measure",
        "Measure",
        "L1 constitution: an exact amount (unscaled integer text at a unit precision) in a declared unit of a standard vocabulary. Generated from norn_ir::UnitRef and norn_ir::quantity_ledger::EvaluatedLedgerLeg; read-only.",
        &[],
        &properties,
    );
    if let Some(interface) = root["payload"]["interface"].as_object_mut() {
        interface.remove("role");
    }
    root
}

fn unit_systems() -> Vec<&'static str> {
    [UnitSystem::Ucum, UnitSystem::Qudt]
        .iter()
        .map(|system| match system {
            UnitSystem::Ucum => "ucum",
            UnitSystem::Qudt => "qudt",
        })
        .collect()
}

#[doc = " Entitlement: a provenance-bearing permission grant, read from"]
#[doc = " [`Entitlement`]. C8: holding one grants no action or read right by itself."]
fn entitlement() -> Value {
    let fields = source_fields!(Entitlement {
        entitlement_version => Some(enumeration(&["0.1"])),
        id => Some(text()),
        grantee => Some(json_ext()),
        target_type => Some(text()),
        actions => Some(json_ext()),
        scope_attributes => Some(json_ext()),
        condition => Some(json_ext()),
        source => Some(json_ext()),
        status => Some(enumeration(&["shadow", "enforced"])),
    });
    envelope(
        "core.Entitlement.entity",
        "Entitlement",
        "registry/core/artifacts/core.Entitlement.entity.json",
        json!({
            "objectType": {
                "name": "core.Entitlement",
                "description": "A versioned, provenance-bearing permission grant or shadow candidate evaluated by Core's fixed entitlement rules.",
                "identity": [{ "name": "primary", "properties": ["id"] }],
                "properties": properties(fields, "")
            }
        }),
    )
}

#[doc = " Every generated constitution artifact, keyed by its file name in"]
#[doc = " `registry/core/artifacts`."]
pub(super) fn artifacts() -> Vec<(&'static str, Value)> {
    vec![
        ("core.Occurrence.interface.json", occurrence()),
        ("core.Change.interface.json", change()),
        ("core.Observation.interface.json", observation()),
        ("core.Principal.interface.json", principal()),
        ("core.Evidence.interface.json", evidence()),
        ("core.Measure.interface.json", measure()),
        ("core.Entitlement.entity.json", entitlement()),
    ]
}

#[doc = " The file the core profile pin is generated into."]
pub(super) const CORE_PROFILE_FILE: &str = "core.profile.json";

#[doc = " The file the L2 REA profile pin is generated into (`registry/packs/rea/artifacts`)."]
pub(super) const REA_PROFILE_FILE: &str = "rea.profile.json";

#[doc = " The file the L2 Place profile pin is generated into (`registry/packs/place/artifacts`)."]
pub(super) const PLACE_PROFILE_FILE: &str = "place.profile.json";

#[doc = " The file the Time foundation profile pin is generated into."]
pub(super) const TIME_PROFILE_FILE: &str = "time.profile.json";

#[doc = " Foundation profiles that retain the typed pack source and taxonomy."]
pub(super) const FOUNDATIONS: [(
    &str,
    &str,
    norn_checker::core_preservation::profile::PinSpec<'static>,
); 3] = [
    (
        "agreements",
        "agreements.profile.json",
        norn_checker::core_preservation::profile::PinSpec {
            artifact_id: "agreements.profile",
            namespace: "agree",
            name: "Agreements L1 foundation profile pin",
            profile_id: "norn.profile.agreements",
            version: "0.1.0",
            anchor: "agree.Agreement.entity",
            source_path: "registry/packs/agreements/agreements.ts",
        },
    ),
    (
        "goals",
        "goals.profile.json",
        norn_checker::core_preservation::profile::PinSpec {
            artifact_id: "goals.profile",
            namespace: "goals",
            name: "Goals L1 foundation profile pin",
            profile_id: "norn.profile.goals",
            version: "0.1.0",
            anchor: "goals.Goal.entity",
            source_path: "registry/packs/goals/goals.ts",
        },
    ),
    (
        "governance",
        "governance.profile.json",
        norn_checker::core_preservation::profile::PinSpec {
            artifact_id: "governance.profile",
            namespace: "gov",
            name: "Governance L1 foundation profile pin",
            profile_id: "norn.profile.governance",
            version: "0.1.0",
            anchor: "gov.Approval.entity",
            source_path: "registry/packs/governance/governance.ts",
        },
    ),
];

#[doc = " Bind every compiled member, retaining the foundation category."]
pub(super) fn foundation_profile(
    spec: &norn_checker::core_preservation::profile::PinSpec<'_>,
    members: &[norn_ir::ArtifactEnvelope],
) -> Value {
    let mut profile = norn_checker::core_preservation::profile::pin_envelope(spec, members)
        .expect("one foundation anchor over digestible, distinct members");
    profile["payload"]["extensions"]["norn.pack-taxonomy/1.0.0"] =
        json!({"category": "foundation"});
    profile
}

#[doc = " The file the L2 Roles profile pin is generated into (`registry/profiles/roles`)."]
pub(super) const ROLES_PROFILE_FILE: &str = "roles.profile.json";

#[doc = " The file the L2 Lineage profile pin is generated into (`registry/profiles/lineage`)."]
pub(super) const LINEAGE_PROFILE_FILE: &str = "lineage.profile.json";

#[doc = " Builds a cryptographic `norn.profile/1.0.0` pin (PROFILE-PIN-1, #56) over"]
#[doc = " every member artifact of a profile, exporting every law id the profile"]
#[doc = " declares."]
pub(super) fn profile_pin(
    artifact_id: &str,
    namespace: &str,
    name: &str,
    pack_id: &str,
    anchor: &str,
    members: &[norn_ir::ArtifactEnvelope],
) -> Value {
    use norn_checker::core_preservation::profile::{PinSpec, pin_envelope};
    pin_envelope(
        &PinSpec {
            artifact_id,
            namespace,
            name,
            profile_id: pack_id,
            version: "0.1.0",
            anchor,
            source_path: "registry/core/src/constitution.rs",
        },
        members,
    )
    .expect("a profile pins exactly one anchor over digestible, distinct members")
}

#[doc = " The domain-neutral L1 core profile pin (PROFILE-PIN-1, #56): every"]
#[doc = " `registry/core` artifact pinned at its exact version and digest. REA and"]
#[doc = " Place live in their own opt-in L2 profiles (#1237, #1963)."]
pub(super) fn core_profile(members: &[norn_ir::ArtifactEnvelope]) -> Value {
    profile_pin(
        "core.profile",
        "core",
        "Core profile pin",
        "norn.core",
        "core.value_types.entity",
        members,
    )
}

#[doc = " The opt-in L2 REA profile pin (#1237): every `registry/packs/rea` artifact"]
#[doc = " pinned at its exact version and digest, exporting every REA law id."]
pub(super) fn rea_profile(members: &[norn_ir::ArtifactEnvelope]) -> Value {
    profile_pin(
        "rea.profile",
        "rea",
        "REA L2 profile pin",
        "norn.profile.rea",
        "core.EconomicEvent.interface",
        members,
    )
}

#[doc = " The opt-in L2 Place profile pin (#1963): every `registry/packs/place`"]
#[doc = " artifact pinned at its exact version and digest, exporting every Place law."]
pub(super) fn place_profile(members: &[norn_ir::ArtifactEnvelope]) -> Value {
    profile_pin(
        "place.profile",
        "place",
        "Place L2 profile pin",
        "norn.profile.place",
        "location.GeoLocated.interface",
        members,
    )
}

#[doc = " Pins the calendar and scheduling artifacts in `registry/packs/time`."]
pub(super) fn time_profile(members: &[norn_ir::ArtifactEnvelope]) -> Value {
    profile_pin(
        "time.profile",
        "time",
        "Time L1 profile pin",
        "norn.profile.time",
        "time.Calendar.entity",
        members,
    )
}

#[doc = " The opt-in L2 Roles profile pin (decision 2026-11-29): every"]
#[doc = " `registry/packs/org` artifact (W3C ORG `org:Organization`, `org:Post`,"]
#[doc = " `org:Membership` with its validity interval) pinned at its exact version"]
#[doc = " and digest, exporting the membership and organization laws."]
pub(super) fn roles_profile(members: &[norn_ir::ArtifactEnvelope]) -> Value {
    profile_pin(
        "roles.profile",
        "org",
        "Roles L2 profile pin",
        "norn.profile.roles",
        "org.Membership.entity",
        members,
    )
}

#[doc = " The opt-in L2 Lineage profile pin (#1170, #351): every `registry/packs/data`"]
#[doc = " artifact (PROV-O activities and derivations, DCAT datasets and snapshots,"]
#[doc = " DQV quality findings) pinned at its exact version and digest, exporting the"]
#[doc = " knowledge-time and quality laws."]
pub(super) fn lineage_profile(members: &[norn_ir::ArtifactEnvelope]) -> Value {
    profile_pin(
        "lineage.profile",
        "data",
        "Lineage L2 profile pin",
        "norn.profile.lineage",
        "data.Derivation.interface",
        members,
    )
}
