//! The `ActionIR` set check (declared write set ): what
//! an action may write, checked over a resolved artifact set.
//!
//! [`check_action_set`] runs inside [`crate::check_artifact_set`] after
//! resolution against the effective model of candidate and base entity types
//! ([`crate::entity_object_type`], [`crate::EffectiveCatalog`]).
//!
//! # Identities & Effect targets
//!
//! Checks duplicate v1/v2 object types ([`codes::DUPLICATE_OBJECT_TYPE`]),
//! duplicate `actionId`s ([`codes::DUPLICATE_ACTION_ID`]), and closed effect
//! programs ([`norn_ir::ActionEffectProgram`]: resolution, scope visibility,
//! kind match, and `generic_action` writability without computed inputs).
//!
//! # The declared write set
//!
//! Every `writes` entry must name an object type of the effective model
//! ([`codes::UNKNOWN_WRITE_KIND`]) that the action's scope can see and a
//! generic action may write. When the action has an effect program, the
//! write set and the program's targets must be **equal**:
//!
//! - every target is declared ([`codes::UNDECLARED_EFFECT_WRITE`]) — the
//!   subset rule: prepare loads, and the single authority file locks, only
//!   the declared set, so an undeclared write would escape both;
//! - every declared write is a target ([`codes::WRITE_WITHOUT_EFFECT`]) — the
//!   effect program is the action's complete, closed effect whitelist, so a
//!   declared write it cannot perform only widens the load set and the MCP
//!   `destructiveHint`.
//!
//! An upsert may create or modify, so its targets are `(objectKind, created)`
//! and `(objectKind, modified)`; a transition only modifies, so its target is
//! `(objectKind, modified)` ([`norn_ir::ActionEffectProgram::changes`]). An
//! action without an effect program has no statically known targets; its
//! write set is its only declaration and is checked for existence, scope,
//! and writability only.
//!
//! The ruling's "the whole declared set routes to the single scoped authority
//! file" () holds by construction over this model:
//! every target is visible from the action's scope and has generic mutation
//! authority, so a write set cannot span scopes or authority owners.
//!
//! # Lifecycles
//!
//! A lifecycle property changes only through a declared transition
//!
//!
//! - an input schema property that is a lifecycle property of the effective
//!   target type is [`crate::lifecycle_writes::codes::DIRECT_WRITE`], for
//!   both effects: an upsert would write it, and a transition decides the
//!   state itself, so such an input would only read as a status write;
//! - `fire_transition` names a lifecycle of the **effective** target type
//!   (declared, inherited, or narrowed by a subtype;
//!   [`crate::lifecycle_writes::codes::NOT_A_LIFECYCLE`]) and a transition
//!   id that effective lifecycle declares
//!   ([`crate::lifecycle_writes::codes::UNKNOWN_TRANSITION`]);
//! - a parent-and-rows action's row derivations may not target lifecycle
//!   properties on the effective child type, including inherited properties;
//!   lifecycle state changes remain the responsibility of transition effects;
//! - a target whose lifecycles cannot be resolved fails closed
//!   ([`crate::lifecycle_writes::codes::UNRESOLVED_LIFECYCLES`]).
//!
//! An object an upsert creates takes its property's default, which is an
//! initial state. Whether a transition may fire *now* depends on the
//! object's state: [`check_action_firing`] checks one call against it
//! (`lifecycle.validation.undeclared_write` when the state is not a source
//! of the transition); guards and the commit are the kernel's.

use std::collections::{BTreeMap, BTreeSet};

use norn_expr::{EnvOptions, Expression, FieldSource, RecordType, Type, ZenTypeEnv};
use norn_ir::{
    ActionAggregateInput, ActionEffectProgram, ActionEffectTarget, ActionRoot, AggregateFunction,
    ArtifactEnvelope, ArtifactKind, ArtifactPayload, DiagnosticRemediation, DiagnosticSeverity,
    EntityMutationAuthority, JsonObject, JsonValue, ObjectTypeName, OwnedCollectionAction,
    PropertyAdditivity, PropertyId, SliceKey, TransitionId, UpsertWriteMode, WriteChange,
    ZenExpression,
};

use crate::artifact_set::scope_finding;
use crate::entity_artifacts::EntityArtifactSetContext;
use crate::entity_instance::{
    EffectiveCatalog, EffectiveKind, EffectiveLifecycle, EffectiveLink, EffectiveObjectType,
    EffectiveProperty,
};
use crate::entity_lowering::{EntityForm, entity_object_type};
use crate::entity_scopes::{ScopedView, ScopedViews, upsert_extension_scope_findings};
use crate::lifecycle_writes::{codes as codes_lifecycle, finding as lifecycle_finding};
use crate::lifecycles::{check_transition_firing, codes::UNDECLARED_WRITE};
use crate::predicate_property::{
    EQUALITY, ScalarClass, WINDOW, indexed_scalar_property, scalar_class,
};
use crate::property_types::error;
use crate::typed_roots::{
    action_input_field_type, check_action_slice_derivations, check_action_slice_preconditions,
};
use crate::{Diagnostic, DiagnosticCode, Span};

mod actor_binding;
mod compensation;
mod create_links;
mod interval;
mod set_fields;

use actor_binding::{actor_binding_findings, transition_guard_findings, writer_protected_findings};
use compensation::compensation_findings;
use create_links::create_link_findings;

/// Stable `artifact_set.action.*` and `artifact_set.entity.*` codes.
pub mod codes {
    /// A quantity effect or its typed input bindings cannot be admitted.
    pub const QUANTITY_EFFECT: &str = "artifact_set.action.quantity_effect";
    /// A create-only outgoing link lacks its declared authorized target slice.
    pub const CREATE_LINK: &str = "artifact_set.action.create_link";
    /// An object type name is defined by two `entity` artifacts, at least one
    /// of them `EntityIR` v1.
    pub const DUPLICATE_OBJECT_TYPE: &str = "artifact_set.entity.duplicate_object_type";
    /// Two actions of the set or the base share an `actionId`.
    pub const DUPLICATE_ACTION_ID: &str = "artifact_set.action.duplicate_action_id";
    /// The effect program's pinned entity artifact is not in the set or the
    /// base at that version.
    pub const UNRESOLVED_EFFECT_ENTITY: &str = "artifact_set.action.unresolved_effect_entity";
    /// The pinned entity artifact does not define the effect's object kind.
    pub const EFFECT_KIND_MISMATCH: &str = "artifact_set.action.effect_kind_mismatch";
    /// A write set entry names no object type of the effective model.
    pub const UNKNOWN_WRITE_KIND: &str = "artifact_set.action.unknown_write_kind";
    /// An action slice names no object type of the effective model.
    pub const UNKNOWN_SLICE_KIND: &str = "artifact_set.action.unknown_slice_kind";
    /// An action slice reads an unknown key property or link.
    pub const INVALID_SLICE: &str = "artifact_set.action.invalid_slice";
    /// An action aggregate input names an unknown type or property, or a
    /// property whose kind the fold cannot read.
    pub const INVALID_AGGREGATE: &str = "artifact_set.action.invalid_aggregate";
    /// An effect target or declared write is not writable by a generic
    /// action: a domain-engine type, or a computed property.
    pub const TARGET_NOT_WRITABLE: &str = "artifact_set.action.target_not_writable";
    /// An effect target is not in the declared write set.
    pub const UNDECLARED_EFFECT_WRITE: &str = "artifact_set.action.undeclared_effect_write";
    /// A declared write is not a target of the action's effect program.
    pub const WRITE_WITHOUT_EFFECT: &str = "artifact_set.action.write_without_effect";
    /// An upsert's draft-only state is not an initial, writable state of its
    /// declared lifecycle.
    pub const INVALID_WRITE_MODE: &str = "artifact_set.action.invalid_write_mode";
    /// A generated key is not connected to a create-only allocator input, or
    /// the action can bypass allocation for an existing series key.
    pub const NAMING_SERIES_TARGET_MISMATCH: &str =
        "artifact_set.action.naming_series_target_mismatch";
    /// ACTOR-INDEPENDENT-1: independent-actor check names an unprotected or non-text property.
    pub const INDEPENDENT_ACTOR: &str = "artifact_set.action.independent_actor";
    /// ACTION-COMPENSATION-1: `compensation.actionId` names no admitted action.
    pub const UNRESOLVED_COMPENSATION: &str = "artifact_set.action.unresolved_compensation";
    /// ACTION-COMPENSATION-1: action compensation links form a cycle.
    pub const COMPENSATION_CYCLE: &str = "artifact_set.action.compensation_cycle";
    /// ACTION-COMPENSATION-1: compensating action violates ledgering, uniqueness, lifecycle, or scope rules.
    pub const INVALID_COMPENSATION: &str = "artifact_set.action.invalid_compensation";
    /// A string-enum input writes no enum property.
    pub const INPUT_ENUM_UNBOUND: &str = "action.validation.input_enum_unbound";
    /// A string-enum input admits a value its target property does not declare.
    pub const INPUT_ENUM_NOT_SUBSET: &str = "action.validation.input_enum_not_subset";
}

/// Every string-enum input below `properties` as `(field, top_level, values,
/// pointer to its enum)`; the fixed-currency schema is not an enum input.
fn collect_input_enums(
    properties: &BTreeMap<String, JsonValue>,
    at: &str,
    top_level: bool,
    out: &mut Vec<(String, bool, Vec<String>, String)>,
) {
    for (field, schema) in properties {
        let here = format!(
            "{at}/properties/{}",
            field.replace('~', "~0").replace('/', "~1")
        );
        collect_schema_enums(field, schema, &here, top_level, out);
    }
}

/// The enums of one field's schema: its own, its nested properties', and
/// those of its array `items`, at any depth.
fn collect_schema_enums(
    field: &str,
    schema: &JsonValue,
    here: &str,
    top_level: bool,
    out: &mut Vec<(String, bool, Vec<String>, String)>,
) {
    let fields = schema.as_object();
    if let Some(nested) = fields
        .and_then(|fields| fields.get("properties"))
        .and_then(JsonValue::as_object)
    {
        collect_input_enums(nested, here, false, out);
    }
    if let Some(items) = fields.and_then(|fields| fields.get("items")) {
        collect_schema_enums(field, items, &format!("{here}/items"), top_level, out);
    }
    if norn_expr::schema::fixed_currency_schema(schema) {
        return;
    }
    if let Some(values) = fields
        .and_then(|fields| fields.get("enum"))
        .and_then(JsonValue::as_array)
    {
        let values = values
            .iter()
            .filter_map(JsonValue::as_string)
            .map(str::to_owned)
            .collect();
        out.push((field.to_owned(), top_level, values, format!("{here}/enum")));
    }
}

/// Check every candidate action's effect targets and declared write set over
/// the resolved set of `artifacts` and the installed `base` (T3). See the
/// module docs.
/// Informational notes do not refuse admission; consumers check [`Diagnostic::is_error`].
#[must_use]
pub fn check_action_set(
    artifacts: &[ArtifactEnvelope],
    context: &EntityArtifactSetContext<'_>,
) -> Vec<Diagnostic> {
    check_action_set_in(
        artifacts,
        context,
        &mut ScopedViews::new(artifacts, context.base, context.registry),
    )
}

/// [`check_action_set`] reading the shared `views` of the same set.
pub(crate) fn check_action_set_in<'a>(
    artifacts: &'a [ArtifactEnvelope],
    context: &EntityArtifactSetContext<'a>,
    views: &mut ScopedViews<'a>,
) -> Vec<Diagnostic> {
    debug_assert!(views.serves(artifacts, context.base, context.registry));
    let base = context.base;
    let actions: Vec<(&ArtifactEnvelope, ActionRoot)> = artifacts
        .iter()
        .filter_map(|artifact| decode_action(artifact).map(|root| (artifact, root)))
        .collect();
    let mut findings = Model::inventory(artifacts, base).duplicate_findings();
    findings.extend(set_fields::approval_clock_conflict_findings(
        artifacts, base,
    ));
    if actions.is_empty() {
        return findings;
    }

    let mut action_ids: BTreeSet<String> = base
        .iter()
        .filter_map(decode_action)
        .map(|root| root.action_id)
        .collect();
    for (artifact, root) in &actions {
        if !action_ids.insert(root.action_id.clone()) {
            findings.push(finding(
                codes::DUPLICATE_ACTION_ID,
                format!(
                    "actionId {:?} is already used by another action of the artifact set or the installed base; an action id names one command",
                    root.action_id
                ),
                artifact,
                "/payload/actionId",
            ));
        }
        let model = views.of(artifact).model();
        findings.extend(check_action(artifact, root, model, artifacts, base));
    }
    findings.extend(transition_guard_findings(&actions, artifacts, base, views));
    findings.extend(compensation_findings(&actions, base, views));
    findings
}

/// Check one call of `action` on an existing object: the
/// object's effective type is `object_type` (its own type, so a subtype's
/// narrowed lifecycle applies) and its stored property values are `values`.
///
/// Only a `fire_transition` effect is checked; every other action has no
/// findings here. The object must be of the effect's object kind or a
/// subtype ([`codes::EFFECT_KIND_MISMATCH`]), the effect's lifecycle must be
/// a lifecycle of its type
/// ([`crate::lifecycle_writes::codes::NOT_A_LIFECYCLE`]), and the object's
/// current state must be a source state of the transition
/// ([`crate::check_transition_firing`]; `lifecycle.validation.undeclared_write`
/// otherwise, also when the object holds no state). This is the static
/// semantics of the refusal (an agent's `submit_invoice` on an order that is
/// not approved yet); guards, the commit, and the ledger are the kernel's.
/// Spans point into the action artifact.
#[must_use]
pub fn check_action_firing(
    action: &ActionRoot,
    object_type: &EffectiveObjectType,
    values: &BTreeMap<String, JsonValue>,
) -> Vec<Diagnostic> {
    let Some(ActionEffectProgram::FireTransition {
        object_kind,
        lifecycle,
        transition,
        ..
    }) = &action.effect_program
    else {
        return Vec::new();
    };
    let at = |member: &str| Span::pointer(format!("/payload/effectProgram/{member}"));
    let name = object_type.name.as_str();
    if !object_type
        .lineage
        .iter()
        .any(|ancestor| ancestor.as_str() == object_kind)
    {
        return vec![error(
            codes::EFFECT_KIND_MISMATCH,
            format!(
                "the transition writes {object_kind:?}, but the object is a {name:?}, which is not that type or a subtype"
            ),
            at("objectKind"),
        )];
    }
    let property = lifecycle.as_str();
    let Some(effective) = object_type.lifecycle(property) else {
        return vec![error(
            codes_lifecycle::NOT_A_LIFECYCLE,
            format!("{property:?} of {name:?} has no declared lifecycle to transition"),
            at("lifecycle"),
        )];
    };
    let Some(current) = values.get(property).and_then(JsonValue::as_string) else {
        return vec![error(
            UNDECLARED_WRITE,
            format!(
                "the object holds no {property} state, so firing {:?} cannot follow a declared transition",
                transition.as_str()
            ),
            at("transition"),
        )];
    };
    check_transition_firing(
        &effective.lifecycle,
        transition.as_str(),
        current,
        at("transition"),
    )
}

/// TXN-RULE-1: bind the exact admitted writer without an ambient latest lookup.
fn synchronous_rule_findings(
    artifact: &ArtifactEnvelope,
    root: &ActionRoot,
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Vec<Diagnostic> {
    let mut findings = Vec::new();
    if let Some(pin) = &root.synchronous_rule {
        let matched: Vec<_> = artifacts
            .iter()
            .chain(base)
            .filter(|candidate| {
                candidate.artifact_id == pin.artifact_id
                    && candidate.version == pin.version
                    && candidate.kind() == ArtifactKind::Rule
            })
            .collect();
        let valid = !pin.artifact_id.trim().is_empty()
            && !pin.version.trim().is_empty()
            && matches!(
                root.effect_program.as_ref(),
                Some(
                    ActionEffectProgram::FireTransition { .. }
                        | ActionEffectProgram::UpsertInputObject {
                            write_mode: UpsertWriteMode::CreateOnly,
                            ..
                        }
                )
            )
            && matched.len() == 1
            && artifact.dependencies.iter().any(|dependency| {
                dependency.artifact_id == pin.artifact_id
                    && dependency.kind == ArtifactKind::Rule
                    && dependency.version.as_deref() == Some(pin.version.as_str())
                    && dependency.required
            })
            && matched
                .first()
                .and_then(|candidate| serde_json::to_value(candidate.payload.to_json_value()).ok())
                .and_then(|payload| serde_json::from_value::<norn_ir::RuleRoot>(payload).ok())
                .is_some_and(|rule| {
                    rule.contract == Some(norn_ir::RuleContractV2::Decide)
                        && rule
                            .scope_required
                            .iter()
                            .all(|scope| root.scope_required.contains(scope))
                });
        if valid {
            if let Some(candidate) = matched.first() {
                findings.extend(scope_finding(
                    artifact,
                    candidate,
                    "/payload/synchronousRule",
                ));
            }
        } else {
            findings.push(finding("action.validation.invalid_payload",
                "synchronousRule requires a transition or create-only action, one exact decide artifact and a required dependency at that version, with scope covered by the action".to_owned(),
                artifact, "/payload/synchronousRule"));
        }
    }
    findings
}

/// TXN-CLOSED-1: every permitted fact writer contributes to admission's footprint.
fn synchronous_writer_targets(
    payload: &serde_json::Value,
) -> Option<BTreeSet<(&str, WriteChange)>> {
    let properties = payload.pointer("/outputSchema/properties/facts/items/properties")?;
    let kinds = properties.get("objectType")?.get("enum")?.as_array()?;
    let operations = properties.get("op")?.get("enum")?.as_array()?;
    if kinds.is_empty() || operations.is_empty() {
        return None;
    }
    let mut result = BTreeSet::new();
    for kind in kinds {
        let kind = kind.as_str().filter(|kind| !kind.trim().is_empty())?;
        for operation in operations {
            let change = match operation.as_str()? {
                "create" => WriteChange::Created,
                "set" | "patch" | "transition" => WriteChange::Modified,
                _ => return None,
            };
            result.insert((kind, change));
        }
    }
    Some(result)
}

fn synchronous_writer_payload(
    root: &ActionRoot,
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Option<serde_json::Value> {
    root.synchronous_rule
        .as_ref()
        .and_then(|pin| {
            artifacts.iter().chain(base).find(|candidate| {
                candidate.artifact_id == pin.artifact_id
                    && candidate.version == pin.version
                    && candidate.kind() == ArtifactKind::Rule
            })
        })
        .and_then(|artifact| serde_json::to_value(artifact.payload.to_json_value()).ok())
}

/// The findings of one action.
fn check_action(
    artifact: &ArtifactEnvelope,
    root: &ActionRoot,
    model: &Model<'_>,
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Vec<Diagnostic> {
    let mut findings = action_slice_findings(artifact, root, model);
    findings.extend(synchronous_rule_findings(artifact, root, artifacts, base));
    findings.extend(quantity_effect_findings(artifact, root, model));
    findings.extend(create_link_findings(artifact, root, model));
    findings.extend(interval::interval_findings(artifact, root, model));
    findings.extend(actor_binding_findings(artifact, root, model));
    let writer = synchronous_writer_payload(root, artifacts, base);
    let mut targets: BTreeSet<(&str, WriteChange)> = BTreeSet::new();
    if let Some(writer) = &writer {
        if let Some(writes) = synchronous_writer_targets(writer) {
            targets.extend(writes);
        } else {
            findings.push(finding(codes::UNDECLARED_EFFECT_WRITE, "synchronousRule requires finite objectType and supported op enums in its closed fact schema".to_owned(), artifact, "/payload/synchronousRule"));
        }
        findings.extend(crate::decision_links::synchronous_writer_link_findings(
            artifact, root, writer, model,
        ));
        findings.extend(writer_protected_findings(artifact, writer, model));
    }
    if let Some(program) = &root.effect_program {
        let kind = program.target().object_kind;
        targets.extend(program.changes().iter().map(|change| (kind, *change)));
        if matches!(
            program,
            ActionEffectProgram::UpsertInputObject { .. }
                | ActionEffectProgram::FireTransition { .. }
        ) && model.is_owned_child_target(kind)
        {
            findings.push(finding(
                codes::TARGET_NOT_WRITABLE,
                format!(
                    "ordinary action effects cannot target owned child type {kind:?}; mutate owned rows through the parent's parent-and-rows effect"
                ),
                artifact,
                "/payload/effectProgram/objectKind",
            ));
        }
        if matches!(program, ActionEffectProgram::MutateParentWithRows { .. })
            && let Some(parent) = model.effective_object_type_named(kind)
        {
            for collection in &parent.owned_collections {
                targets.extend(
                    [
                        WriteChange::Created,
                        WriteChange::Modified,
                        WriteChange::Deleted,
                    ]
                    .iter()
                    .map(|change| (collection.child_type.as_str(), *change)),
                );
            }
        }
        findings.extend(effect_target_findings(
            artifact, root, program, model, artifacts, base,
        ));
    }

    findings.extend(declared_write_findings(artifact, root, model));

    if root.effect_program.is_some() {
        let declared: BTreeSet<(&str, WriteChange)> = root
            .writes
            .iter()
            .map(|write| (write.entity_kind.as_str(), write.change))
            .collect();
        for (kind, change) in targets.difference(&declared) {
            findings.push(finding(
                codes::UNDECLARED_EFFECT_WRITE,
                format!(
                    "the effect program may write {kind:?} ({}), but the write set does not declare it",
                    change_name(*change)
                ),
                artifact,
                "/payload/effectProgram",
            ));
        }
        for (index, write) in root.writes.iter().enumerate() {
            if !targets.contains(&(write.entity_kind.as_str(), write.change)) {
                findings.push(finding(
                    codes::WRITE_WITHOUT_EFFECT,
                    format!(
                        "the write set declares {:?} ({}), which the effect program never writes",
                        write.entity_kind,
                        change_name(write.change)
                    ),
                    artifact,
                    &format!("/payload/writes/{index}"),
                ));
            }
        }
    }
    findings
}

fn declared_write_findings(
    artifact: &ArtifactEnvelope,
    root: &ActionRoot,
    model: &Model<'_>,
) -> Vec<Diagnostic> {
    let mut findings = Vec::new();
    for (index, write) in root.writes.iter().enumerate() {
        let kind = write.entity_kind.as_str();
        let pointer = format!("/payload/writes/{index}/entityKind");
        if root.synchronous_rule.is_some() && model.is_owned_child_target(kind) {
            findings.push(finding(
                codes::TARGET_NOT_WRITABLE,
                "a synchronous writer cannot bypass the parent's owned-row authority".to_owned(),
                artifact,
                &pointer,
            ));
        }

        let unknown = || {
            finding(
                codes::UNKNOWN_WRITE_KIND,
                format!(
                    "the write set names {kind:?}, which is not an object type of the artifact set or the installed base"
                ),
                artifact,
                &pointer,
            )
        };
        match model.resolve(artifact, kind, &pointer, unknown) {
            Err(refusal) => findings.push(*refusal),
            Ok(defined) => findings.extend(defined.authority_finding(artifact, kind, &pointer)),
        }
    }
    findings
}

fn action_slice_findings(
    artifact: &ArtifactEnvelope,
    root: &ActionRoot,
    model: &Model<'_>,
) -> Vec<Diagnostic> {
    let mut findings = Vec::new();
    if !root.slice.is_empty() || !root.aggregates.is_empty() {
        // An aggregate-only action has no slice to type; its aggregates report
        // their own findings.
        let slice = if root.slice.is_empty() {
            ActionSliceTypes {
                findings: Vec::new(),
                records: BTreeMap::new(),
                fields: BTreeMap::new(),
                typed_slice: true,
            }
        } else {
            action_slice_types(artifact, root, model)
        };
        findings.extend(slice.findings);
        let aggregates = action_aggregate_types(artifact, root, model);
        findings.extend(aggregates.findings);
        if slice.typed_slice && aggregates.typed {
            findings.extend(set_fields::post_slice_effect_findings(
                artifact, root, model,
            ));
            let mut locations = crate::expression_diagnostics::ExpressionLocations::new();
            let derivations = check_action_slice_derivations(
                root,
                &slice.records,
                &slice.fields,
                &aggregates.fields,
                Some(&artifact.artifact_id),
                &mut locations,
            );
            findings.extend(crate::expression_diagnostics::convert(
                artifact,
                derivations,
                locations,
                None,
            ));
            let mut locations = crate::expression_diagnostics::ExpressionLocations::new();
            let preconditions = check_action_slice_preconditions(
                root,
                slice.records,
                slice.fields,
                aggregates.fields,
                Some(&artifact.artifact_id),
                &mut locations,
            );
            findings.extend(crate::expression_diagnostics::convert(
                artifact,
                preconditions,
                locations,
                None,
            ));
        }
    }
    findings
}

struct ActionSliceTypes {
    findings: Vec<Diagnostic>,
    records: BTreeMap<String, BTreeMap<String, Type>>,
    fields: BTreeMap<String, Type>,
    typed_slice: bool,
}

fn action_slice_types(
    artifact: &ArtifactEnvelope,
    root: &ActionRoot,
    model: &Model<'_>,
) -> ActionSliceTypes {
    let mut findings = Vec::new();
    let mut records = BTreeMap::new();
    let mut slice_fields = BTreeMap::new();
    let mut typed_slice = true;
    let environment = match &model.expression_environment {
        Ok(environment) => environment,
        Err(errors) => {
            findings.push(finding(
                codes::INVALID_SLICE,
                format!("slice property types cannot be resolved: {errors:?}"),
                artifact,
                "/payload/slice",
            ));
            return ActionSliceTypes {
                findings,
                records,
                fields: slice_fields,
                typed_slice: false,
            };
        }
    };

    for (index, entry) in root.slice.iter().enumerate() {
        let path = format!("/payload/slice/{index}");
        let kind = entry.object_type.as_str();
        let pointer = format!("{path}/objectType");
        let unknown = || {
            finding(
                codes::UNKNOWN_SLICE_KIND,
                format!(
                    "slice entry {:?} names {kind:?}, which is not an object type of the artifact set or the installed base",
                    entry.name
                ),
                artifact,
                &pointer,
            )
        };
        let defined = match model.resolve(artifact, kind, &pointer, unknown) {
            Ok(defined) => defined,
            Err(refusal) => {
                findings.push(*refusal);
                typed_slice = false;
                continue;
            }
        };
        let Some(Ok(_)) = &defined.effective_object_type else {
            findings.push(finding(
                codes::INVALID_SLICE,
                format!("slice object type {kind:?} has no admitted effective definition"),
                artifact,
                &format!("{path}/objectType"),
            ));
            typed_slice = false;
            continue;
        };
        let Some(record) = environment.record(kind) else {
            findings.push(finding(
                codes::INVALID_SLICE,
                format!("slice object type {kind:?} has no resolved property record"),
                artifact,
                &format!("{path}/objectType"),
            ));
            typed_slice = false;
            continue;
        };
        // The host loads properties only. Related records must be separate,
        // bounded slice declarations; model links are never implicit reads.
        let fields = record
            .fields
            .iter()
            .filter(|(_, field)| matches!(field.source, FieldSource::Property { .. }))
            .map(|(name, field)| (name.clone(), field.ty.clone()))
            .collect();
        records.entry(kind.to_owned()).or_insert(fields);

        findings.extend(action_slice_key_findings(
            artifact,
            root,
            index,
            model,
            environment,
        ));

        let object = Type::Record(kind.to_owned());
        let object = if entry.is_list() {
            object.list()
        } else {
            object
        };
        let object = if entry.optional {
            object.optional()
        } else {
            object
        };
        slice_fields.insert(entry.name.clone(), object);
    }

    ActionSliceTypes {
        findings,
        records,
        fields: slice_fields,
        typed_slice,
    }
}

struct ActionAggregateTypes {
    findings: Vec<Diagnostic>,
    fields: BTreeMap<String, Type>,
    typed: bool,
}

/// Resolve each aggregate input against the effective model: its
/// type, the scalar filter properties and their input fields, the window
/// property, and the summed property. The result type of a sum is the summed
/// property's type (an exact decimal keeps its scale, unit and currency); a
/// count is an integer.
fn action_aggregate_types(
    artifact: &ArtifactEnvelope,
    root: &ActionRoot,
    model: &Model<'_>,
) -> ActionAggregateTypes {
    let mut types = ActionAggregateTypes {
        findings: Vec::new(),
        fields: BTreeMap::new(),
        typed: true,
    };
    if root.aggregates.is_empty() {
        return types;
    }
    let Ok(environment) = &model.expression_environment else {
        types.findings.push(finding(
            codes::INVALID_AGGREGATE,
            "aggregate property types cannot be resolved".to_owned(),
            artifact,
            "/payload/aggregates",
        ));
        types.typed = false;
        return types;
    };
    let input_schema = JsonValue::Object(root.input_schema.clone());
    for (index, aggregate) in root.aggregates.iter().enumerate() {
        let site = AggregateSite {
            artifact,
            aggregate,
            path: format!("/payload/aggregates/{index}"),
            input_schema: &input_schema,
        };
        match aggregate_result_type(&site, model, environment, &mut types.findings) {
            Some(ty) => {
                types.fields.insert(aggregate.name.clone(), ty);
            }
            None => types.typed = false,
        }
    }
    types
}

struct AggregateSite<'a> {
    artifact: &'a ArtifactEnvelope,
    aggregate: &'a ActionAggregateInput,
    path: String,
    input_schema: &'a JsonValue,
}

impl AggregateSite<'_> {
    fn finding(&self, suffix: &str, message: &str) -> Diagnostic {
        finding(
            codes::INVALID_AGGREGATE,
            format!("aggregate {:?}: {message}", self.aggregate.name),
            self.artifact,
            &format!("{}{suffix}", self.path),
        )
    }
}

/// Whether an action input field can be compared with a stored property of
/// `class`. Inputs carry dates and timestamps as strings.
fn input_comparable(input: ScalarClass, property: ScalarClass) -> bool {
    match property {
        ScalarClass::Date | ScalarClass::Timestamp => input == ScalarClass::Text,
        ScalarClass::Decimal => matches!(input, ScalarClass::Decimal | ScalarClass::Integer),
        ScalarClass::Text | ScalarClass::Integer | ScalarClass::Bool => input == property,
    }
}

/// METRIC-ADDITIVITY-1: only an explicit numeric contract admits a sum. A
/// semi-additive property sums across objects at one instant, never across a
/// time window.
fn sum_admitted(property: &EffectiveProperty, windowed: bool) -> bool {
    let EffectiveKind::Base(kind) = &property.kind else {
        return false;
    };
    match kind.additivity() {
        PropertyAdditivity::Additive {} => true,
        PropertyAdditivity::SemiAdditive {} => !windowed,
        PropertyAdditivity::Undeclared {}
        | PropertyAdditivity::NonAdditive {}
        | PropertyAdditivity::Ratio { .. } => false,
    }
}

fn aggregate_result_type(
    site: &AggregateSite<'_>,
    model: &Model<'_>,
    environment: &ZenTypeEnv,
    findings: &mut Vec<Diagnostic>,
) -> Option<Type> {
    let aggregate = site.aggregate;
    let kind = aggregate.object_type.as_str();
    let unknown = || {
        site.finding(
            "/objectType",
            &format!("{kind:?} is not an object type of the artifact set or the installed base"),
        )
    };
    let pointer = format!("{}/objectType", site.path);
    let defined = match model.resolve(site.artifact, kind, &pointer, unknown) {
        Ok(defined) => defined,
        Err(refusal) => {
            findings.push(*refusal);
            return None;
        }
    };
    let (Some(Ok(effective)), Some(record)) =
        (&defined.effective_object_type, environment.record(kind))
    else {
        findings.push(site.finding(
            "/objectType",
            &format!("{kind:?} has no admitted effective definition"),
        ));
        return None;
    };
    let mut admitted = true;
    let mut compare =
        |suffix: String, property: &PropertyId, input: &str, allowed: &[ScalarClass]| {
            let class = match indexed_scalar_property(record, effective, property.as_str(), allowed)
            {
                Ok((class, _)) => class,
                Err(error) => {
                    findings.push(site.finding(
                        &suffix,
                        &format!("property {:?} {}", property.as_str(), error.reason()),
                    ));
                    admitted = false;
                    return;
                }
            };
            let input_class = action_input_field_type(Some(site.input_schema), input)
                .as_ref()
                .and_then(scalar_class);
            if input_class.is_some_and(|input_class| !input_comparable(input_class, class)) {
                findings.push(site.finding(
                    &suffix,
                    &format!(
                        "input field {input:?} cannot be compared with property {:?}",
                        property.as_str()
                    ),
                ));
                admitted = false;
            }
        };
    for (property, input) in &aggregate.filter {
        compare(
            format!("/filter/{}", property.as_str()),
            property,
            input,
            EQUALITY,
        );
    }
    if let Some(window) = &aggregate.window {
        compare(
            "/window/start".to_owned(),
            &window.property,
            &window.start,
            WINDOW,
        );
        compare(
            "/window/end".to_owned(),
            &window.property,
            &window.end,
            WINDOW,
        );
    }
    let result = match &aggregate.aggregate {
        AggregateFunction::Count {} => Some(Type::Integer),
        AggregateFunction::Sum { property } => {
            sum_result_type(site, record, effective, property, findings)
        }
    };
    result.filter(|_| admitted)
}

/// The result type of a sum: the summed property's type, when it is a
/// stored, non-nullable decimal or integer with an additive contract.
fn sum_result_type(
    site: &AggregateSite<'_>,
    record: &RecordType,
    effective: &EffectiveObjectType,
    property: &PropertyId,
    findings: &mut Vec<Diagnostic>,
) -> Option<Type> {
    let id = property.as_str();
    // Only stored properties are folded; links are never implicit reads.
    let stored = record
        .fields
        .get(id)
        .filter(|field| matches!(field.source, FieldSource::Property { .. }))
        .map(|field| field.ty.clone());
    let message = match stored {
        Some(ty @ (Type::Decimal { .. } | Type::Integer)) => {
            let windowed = site.aggregate.window.is_some();
            if effective
                .property(id)
                .is_some_and(|stored| sum_admitted(stored, windowed))
            {
                return Some(ty);
            }
            format!(
                "summed property {id:?} must declare additive aggregation (semi-additive only without a window)"
            )
        }
        Some(_) => format!("summed property {id:?} must be a non-nullable decimal or integer"),
        None => format!(
            "{id:?} is not a stored property of {:?}",
            site.aggregate.object_type.as_str()
        ),
    };
    findings.push(site.finding("/aggregate/property", &message));
    None
}

fn action_slice_key_findings(
    artifact: &ArtifactEnvelope,
    root: &ActionRoot,
    index: usize,
    model: &Model<'_>,
    environment: &ZenTypeEnv,
) -> Vec<Diagnostic> {
    let mut findings = Vec::new();
    let Some(entry) = root.slice.get(index) else {
        return findings;
    };
    let path = format!("/payload/slice/{index}");
    let kind = entry.object_type.as_str();
    if let SliceKey::Property { from, .. } = &entry.key
        && from != "input"
    {
        findings.extend(crate::predicate_slice::action_property_slice_findings(
            artifact,
            root,
            index,
            entry,
            &path,
            environment,
        ));
    }

    if let SliceKey::Link { from, link } = &entry.key
        && let Some(source) = root
            .slice
            .iter()
            .take(index)
            .find(|prior| prior.name == *from)
    {
        match model.link_target(source.object_type.as_str(), link) {
            None => findings.push(finding(
                codes::INVALID_SLICE,
                format!(
                    "slice entry {:?} reads undeclared link {link:?} of {:?}",
                    entry.name,
                    source.object_type.as_str()
                ),
                artifact,
                &format!("{path}/key"),
            )),
            Some(target) if target != kind => findings.push(finding(
                codes::INVALID_SLICE,
                format!(
                    "slice entry {:?} names {kind:?}, but link {link:?} targets {target:?}",
                    entry.name
                ),
                artifact,
                &format!("{path}/objectType"),
            )),
            Some(_) => {}
        }
    }

    if let SliceKey::Parameter { .. } = &entry.key {
        findings.extend(action_parameter_slice_findings(
            artifact,
            root,
            index,
            entry,
            &path,
            environment,
        ));
    }
    if let SliceKey::Predicate { .. } = &entry.key
        && let (Some(effective), Some(record)) = (
            model.effective_object_type_named(kind),
            environment.record(kind),
        )
    {
        findings.extend(crate::predicate_slice::action_predicate_slice_findings(
            artifact, root, entry, &path, effective, record,
        ));
    }
    findings
}

fn action_parameter_slice_findings(
    artifact: &ArtifactEnvelope,
    root: &ActionRoot,
    index: usize,
    entry: &norn_ir::SliceDeclaration,
    path: &str,
    environment: &ZenTypeEnv,
) -> Vec<Diagnostic> {
    let SliceKey::Parameter {
        from, default_from, ..
    } = &entry.key
    else {
        return Vec::new();
    };
    let kind = entry.object_type.as_str();
    let mut findings = Vec::new();
    if let Some(source) = root
        .slice
        .iter()
        .take(index)
        .find(|prior| prior.name == *from)
        && source.object_type.as_str() != kind
    {
        findings.push(finding(
            codes::INVALID_SLICE,
            format!(
                "slice entry {:?} names {kind:?}, but parameter source {from:?} loads {:?}",
                entry.name,
                source.object_type.as_str()
            ),
            artifact,
            &format!("{path}/objectType"),
        ));
    }
    if let Some(default_name) = default_from
        && let Some(default_source) = root
            .slice
            .iter()
            .take(index)
            .find(|prior| prior.name == *default_name)
        && default_source.object_type.as_str() != kind
    {
        findings.push(finding(
            codes::INVALID_SLICE,
            format!(
                "slice entry {:?} names {kind:?}, but parameter defaultFrom {default_name:?} loads {:?}",
                entry.name,
                default_source.object_type.as_str()
            ),
            artifact,
            &format!("{path}/key/defaultFrom"),
        ));
    }
    if let Some(record) = environment.record(kind) {
        validate_parameter_fact_profile(
            artifact,
            entry.name.as_str(),
            kind,
            record,
            &format!("{path}/objectType"),
            &mut findings,
        );
    }
    findings
}

fn unwrap_optional_type(ty: &Type) -> &Type {
    if let Type::Optional(inner) = ty {
        inner.as_ref()
    } else {
        ty
    }
}

fn validate_parameter_fact_profile(
    artifact: &ArtifactEnvelope,
    entry_name: &str,
    kind: &str,
    record: &RecordType,
    pointer: &str,
    findings: &mut Vec<Diagnostic>,
) {
    let stored = |name: &str| {
        record
            .fields
            .get(name)
            .filter(|field| matches!(field.source, FieldSource::Property { read_only: false }))
            .map(|field| &field.ty)
    };
    let require = |findings: &mut Vec<Diagnostic>, name: &str, ok: bool, expected: &str| {
        if !ok {
            findings.push(finding(
                codes::INVALID_SLICE,
                format!(
                    "parameter slice entry {entry_name:?} type {kind:?} must declare stored property {name:?} as {expected}"
                ),
                artifact,
                pointer,
            ));
        }
    };
    require(
        findings,
        "setting_key",
        stored("setting_key").is_some_and(|ty| matches!(ty, Type::Text { .. })),
        "a non-nullable string",
    );
    require(
        findings,
        "value",
        stored("value").is_some_and(|ty| matches!(ty, Type::Decimal { .. })),
        "a non-nullable exact decimal",
    );
    require(
        findings,
        "effective_from",
        stored("effective_from")
            .is_some_and(|ty| matches!(ty, Type::Timestamp { .. } | Type::Text { .. })),
        "a non-nullable timestamp or string",
    );
    require(
        findings,
        "effective_to",
        stored("effective_to").is_some_and(|ty| {
            matches!(
                unwrap_optional_type(ty),
                Type::Timestamp { .. } | Type::Text { .. }
            )
        }),
        "a nullable or non-nullable timestamp or string",
    );
    require(
        findings,
        "review_state",
        stored("review_state")
            .is_some_and(|ty| matches!(ty, Type::Text { .. } | Type::Enum { .. })),
        "a non-nullable string or enum",
    );
    for dimension in [
        "org_id",
        "tenant_id",
        "workspace_id",
        "environment_id",
        "business_unit_id",
    ] {
        require(
            findings,
            dimension,
            stored(dimension)
                .is_some_and(|ty| matches!(unwrap_optional_type(ty), Type::Text { .. })),
            "a nullable or non-nullable string",
        );
    }
}

/// The findings of an action's effect program target: it resolves, is the
/// pinned artifact's object type, and is writable.
fn effect_target_findings(
    artifact: &ArtifactEnvelope,
    root: &ActionRoot,
    program: &ActionEffectProgram,
    model: &Model<'_>,
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Vec<Diagnostic> {
    let ActionEffectTarget {
        object_kind,
        entity_artifact_id,
        entity_artifact_version,
        ..
    } = program.target();
    let mut findings = Vec::new();
    let pinned = artifacts.iter().chain(base).find(|candidate| {
        candidate.artifact_id == entity_artifact_id && candidate.version == entity_artifact_version
    });
    match pinned {
        Some(pinned) if matches!(pinned.payload, ArtifactPayload::Entity(_)) => {
            if let Some(refusal) = scope_finding(artifact, pinned, "/payload/effectProgram/entityArtifactId") {
                findings.push(refusal);
                return findings;
            }
            match model.defined_by(pinned) {
                Some(defined) if defined.name == object_kind => {
                    findings.extend(defined.writability(artifact, root, program, model, artifacts, base));
                }
                defined => findings.push(finding(
                    codes::EFFECT_KIND_MISMATCH,
                    format!(
                        "the effect writes {object_kind:?}, but entity artifact {entity_artifact_id:?} version {entity_artifact_version:?} {}",
                        defined.map_or_else(
                            || "defines no object type".to_owned(),
                            |defined| format!("defines object type {:?}", defined.name)
                        )
                    ),
                    artifact,
                    "/payload/effectProgram/objectKind",
                )),
            }
        }
        other => findings.push(finding(
            codes::UNRESOLVED_EFFECT_ENTITY,
            format!(
                "the effect pins entity artifact {entity_artifact_id:?} version {entity_artifact_version:?}, which {}",
                if other.is_some() {
                    "is not an entity artifact"
                } else {
                    "is neither in the artifact set nor installed"
                }
            ),
            artifact,
            "/payload/effectProgram/entityArtifactVersion",
        )),
    }
    findings
}

/// One object type definition of the effective model.
pub(crate) struct Defined<'a> {
    name: String,
    pub(crate) artifact: &'a ArtifactEnvelope,
    form: EntityForm,
    authority: Option<EntityMutationAuthority>,
    /// Effective computed (read-only) property ids.
    computed: BTreeSet<String>,
    /// Whether the artifact is a candidate (not the base).
    candidate: bool,
    /// Effective lifecycles: empty for a v1 type (it declares
    /// none); `Err(reason)` for a v2 type the effective catalog cannot build,
    /// so a write of it fails closed
    /// ([`crate::lifecycle_writes::codes::UNRESOLVED_LIFECYCLES`]).
    pub(crate) lifecycles: Result<Vec<EffectiveLifecycle>, String>,
    /// Effective stored-property contracts; absent only when the model was
    /// built without effective views.
    pub(crate) effective_object_type: Option<Result<EffectiveObjectType, String>>,
    /// Effective forward links, including inherited and extension links.
    /// Unavailable models have no admitted links.
    links: Vec<EffectiveLink>,
}

impl Defined<'_> {
    fn authority_finding(
        &self,
        action: &ArtifactEnvelope,
        kind: &str,
        pointer: &str,
    ) -> Option<Diagnostic> {
        let Some(EntityMutationAuthority::DomainEngine { domain }) = self.authority else {
            return None;
        };
        Some(finding(
            codes::TARGET_NOT_WRITABLE,
            format!(
                "{kind:?} is mutated only by the {domain:?} domain engine (mutationAuthority), not by a generic action"
            ),
            action,
            pointer,
        ))
    }

    /// The findings of writing `program`'s target, a type this definition
    /// defines: generic mutation authority, resolvable lifecycles, no
    /// lifecycle property in the input, and per effect, no computed input
    /// property (an upsert) or a declared transition of the effective
    /// lifecycle (a transition).
    #[allow(
        clippy::too_many_lines,
        reason = "effect writability evaluates one cohesive lifecycle and read-only contract"
    )]
    fn writability(
        &self,
        action: &ArtifactEnvelope,
        root: &ActionRoot,
        program: &ActionEffectProgram,
        model: &Model<'_>,
        artifacts: &[ArtifactEnvelope],
        base: &[ArtifactEnvelope],
    ) -> Vec<Diagnostic> {
        let kind = program.target().object_kind;
        let mut findings: Vec<Diagnostic> = self
            .authority_finding(action, kind, "/payload/effectProgram/objectKind")
            .into_iter()
            .collect();
        let effect = match program {
            ActionEffectProgram::UpsertInputObject { .. } => "the upsert",
            ActionEffectProgram::FireTransition { .. } => "the transition",
            ActionEffectProgram::MutateParentWithRows { .. } => "the parent-and-rows mutation",
        };
        let lifecycles: Option<&[EffectiveLifecycle]> = match &self.lifecycles {
            Ok(lifecycles) => Some(lifecycles.as_slice()),
            Err(reason) => {
                findings.push(lifecycle_finding(
                    codes_lifecycle::UNRESOLVED_LIFECYCLES,
                    format!(
                        "{effect} writes {kind:?}, whose lifecycles cannot be resolved ({reason}); a status write cannot be checked, so it fails closed"
                    ),
                    action,
                    "/payload/effectProgram/objectKind",
                ));
                None
            }
        };
        let owned = |id: &str| {
            lifecycles
                .unwrap_or_default()
                .iter()
                .any(|lifecycle| lifecycle.lifecycle.property.as_str() == id)
        };
        if !matches!(program, ActionEffectProgram::MutateParentWithRows { .. })
            && let Some(JsonValue::Object(properties)) = root.input_schema.get("properties")
        {
            let remedy = match program {
                ActionEffectProgram::UpsertInputObject { .. } => {
                    "fire a declared transition instead (effect kind fire_transition), and omit it (a created object takes its default initial state)"
                }
                ActionEffectProgram::FireTransition { .. } => {
                    "the transition alone decides the state written, so omit it"
                }
                ActionEffectProgram::MutateParentWithRows { .. } => {
                    "the parent-and-rows effect controls its declared values, so omit lifecycle properties"
                }
            };
            findings.extend(properties.keys().filter(|id| owned(id.as_str())).map(|property| {
                lifecycle_finding(
                    codes_lifecycle::DIRECT_WRITE,
                    format!(
                        "{effect} takes input property {property:?}, which the lifecycle of {kind:?} owns; {remedy}"
                    ),
                    action,
                    &format!("/payload/inputSchema/properties/{property}"),
                )
            }));
            if matches!(program, ActionEffectProgram::UpsertInputObject { .. }) {
                for property in properties.keys().filter(|id| self.computed.contains(*id)) {
                    let mut diagnostic = finding(
                        codes::TARGET_NOT_WRITABLE,
                        format!(
                            "the upsert writes input property {property:?}, which is a computed (read-only) property of {kind:?}"
                        ),
                        action,
                        "",
                    );
                    diagnostic.span = Some(Span::from_segments([
                        "payload",
                        "inputSchema",
                        "properties",
                        property,
                    ]));
                    findings.push(diagnostic);
                }
                findings.extend(upsert_extension_scope_findings(
                    action,
                    kind,
                    properties,
                    self.effective_object_type
                        .as_ref()
                        .and_then(|v| v.as_ref().ok()),
                    artifacts,
                    base,
                ));
            }
        }
        if let ActionEffectProgram::MutateParentWithRows {
            parent_values_field,
            row_ops_field,
            parent_version_field,
            parent_delete_field,
            collections,
            ..
        } = program
        {
            findings.extend(owned_rows_effect_findings(
                action,
                root,
                kind,
                self.effective_object_type
                    .as_ref()
                    .and_then(|view| view.as_ref().ok()),
                model,
                parent_values_field,
                row_ops_field,
                parent_version_field,
                parent_delete_field.as_deref(),
                collections,
            ));
        }
        if let ActionEffectProgram::FireTransition {
            accept_receipt: Some(binding),
            ..
        } = program
        {
            let reference = root
                .input_schema
                .get("properties")
                .and_then(JsonValue::as_object)
                .and_then(|properties| properties.get(&binding.reference_field));
            let required = root
                .input_schema
                .get("required")
                .and_then(JsonValue::as_array)
                .is_some_and(|fields| {
                    fields
                        .iter()
                        .any(|field| field.as_string() == Some(binding.reference_field.as_str()))
                });
            let view = self
                .effective_object_type
                .as_ref()
                .and_then(|view| view.as_ref().ok());
            let writable = |id: &norn_ir::PropertyId| {
                !id.as_str().starts_with("_norn")
                    && id.as_str() != program.target().object_id_field
                    && view.is_some_and(|view| {
                        view.property(id.as_str())
                            .is_some_and(|property| !property.is_computed())
                            && view.lifecycle(id.as_str()).is_none()
                            && !view.keys.iter().any(|key| key.components.contains(id))
                    })
            };
            let digest_text = view
                .and_then(|view| view.property(binding.digest_property.as_str()))
                .is_some_and(|property| {
                    matches!(
                        property.kind,
                        crate::EffectiveKind::Base(norn_ir::PropertyType::Text { .. })
                    )
                });
            if !required
                || reference
                    .and_then(JsonValue::as_object)
                    .and_then(|field| field.get("type"))
                    .and_then(JsonValue::as_string)
                    != Some("string")
                || !binding.manifest_digest.is_well_formed()
                || !writable(&binding.digest_property)
                || !digest_text
                || binding.result_bindings.is_empty()
                || binding
                    .result_bindings
                    .keys()
                    .any(|id| !writable(id) || id == &binding.digest_property)
                || binding.result_bindings.values().any(|id| {
                    !crate::property_types::matches_grammar(
                        &crate::object_types::MEMBER_ID_GRAMMAR,
                        id.as_str(),
                    )
                })
            {
                findings.push(finding(codes::TARGET_NOT_WRITABLE, "acceptReceipt requires a required string reference, a manifest digest, and writable typed result/digest properties".to_owned(), action, "/payload/effectProgram/acceptReceipt"));
            }
        }
        if let ActionEffectProgram::FireTransition {
            lifecycle,
            transition,
            accept_receipt,
            set_fields,
            ..
        } = program
        {
            let view = self
                .effective_object_type
                .as_ref()
                .and_then(|v| v.as_ref().ok());
            findings.extend(set_fields::fire_transition_set_fields_findings(
                action,
                root,
                view,
                lifecycle,
                transition,
                accept_receipt.as_ref(),
                set_fields,
            ));
        }
        findings.extend(self.naming_series_findings(action, root, program));
        findings.extend(self.input_enum_findings(action, root, program));
        if let (
            ActionEffectProgram::FireTransition {
                lifecycle,
                transition,
                ..
            },
            Some(lifecycles),
        ) = (program, lifecycles)
        {
            findings.extend(transition_findings(
                action, kind, lifecycles, lifecycle, transition,
            ));
        }
        if let (
            ActionEffectProgram::UpsertInputObject {
                write_mode: UpsertWriteMode::DraftOnly { lifecycle, state },
                ..
            },
            Some(lifecycles),
        ) = (program, lifecycles)
        {
            findings.extend(draft_write_mode_findings(
                action, kind, lifecycles, lifecycle, state,
            ));
        }
        findings
    }

    /// A string input may declare an `enum` only when the action writes
    /// it to an enum property declaring every one of its values. An upsert
    /// writes each top-level input field to the property of the same name;
    /// no other effect writes an input field to a property, so an enum input
    /// of any other effect, or one nested in an object, binds to none.
    fn input_enum_findings(
        &self,
        action: &ArtifactEnvelope,
        root: &ActionRoot,
        program: &ActionEffectProgram,
    ) -> Vec<Diagnostic> {
        let Some(properties) = root
            .input_schema
            .get("properties")
            .and_then(JsonValue::as_object)
        else {
            return Vec::new();
        };
        let view = self
            .effective_object_type
            .as_ref()
            .and_then(|view| view.as_ref().ok());
        let mut enums = Vec::new();
        collect_input_enums(properties, "/payload/inputSchema", true, &mut enums);
        set_fields::check_input_enums(action, program, view, &enums)
    }

    #[allow(
        clippy::too_many_lines,
        reason = "generated key, write mode, and required scope are checked as one action contract"
    )]
    fn naming_series_findings(
        &self,
        action: &ArtifactEnvelope,
        root: &ActionRoot,
        program: &ActionEffectProgram,
    ) -> Vec<Diagnostic> {
        let ActionEffectProgram::UpsertInputObject {
            object_id_field,
            write_mode,
            ..
        } = program
        else {
            return Vec::new();
        };
        let Some(Ok(effective)) = self.effective_object_type.as_ref() else {
            return Vec::new();
        };
        let declared_series_key = effective
            .keys
            .iter()
            .find(|key| key.naming_series.is_some());
        let series_key = declared_series_key.filter(|key| {
            key.components.len() == 1
                && key
                    .components
                    .first()
                    .is_some_and(|id| id.as_str() == object_id_field)
        });
        let field_required = input_schema_field_required(&root.input_schema, object_id_field);

        if declared_series_key.is_some() && series_key.is_none() {
            let message = match write_mode {
                UpsertWriteMode::Upsert => format!(
                    "upsert objectIdField {object_id_field:?} must target the generated naming-series key"
                ),
                UpsertWriteMode::CreateOnly => format!(
                    "create_only objectIdField {object_id_field:?} must target the generated naming-series key"
                ),
                UpsertWriteMode::DraftOnly { .. } => format!(
                    "draft_only objectIdField {object_id_field:?} must target the generated naming-series key"
                ),
                UpsertWriteMode::UpdateOnly => format!(
                    "update_only objectIdField {object_id_field:?} must target the generated naming-series key"
                ),
            };
            return vec![finding(
                codes::NAMING_SERIES_TARGET_MISMATCH,
                message,
                action,
                "/payload/effectProgram/objectIdField",
            )];
        }

        if series_key.is_some()
            && !matches!(
                write_mode,
                UpsertWriteMode::CreateOnly | UpsertWriteMode::DraftOnly { .. }
            )
        {
            return vec![finding(
                codes::NAMING_SERIES_TARGET_MISMATCH,
                format!(
                    "series key {object_id_field:?} may be created only through create_only allocation; use draft_only for an existing object"
                ),
                action,
                "/payload/effectProgram/writeMode",
            )];
        }

        if !field_required {
            let Some(key) =
                series_key.filter(|_| matches!(write_mode, UpsertWriteMode::CreateOnly))
            else {
                return vec![finding(
                    codes::NAMING_SERIES_TARGET_MISMATCH,
                    format!(
                        "optional objectIdField {object_id_field:?} requires create_only and a matching naming-series key"
                    ),
                    action,
                    "/payload/effectProgram/objectIdField",
                )];
            };
            let Some(series) = key.naming_series.as_ref() else {
                return vec![finding(
                    codes::NAMING_SERIES_TARGET_MISMATCH,
                    "the selected key has no naming-series declaration".to_owned(),
                    action,
                    "/payload/effectProgram/objectIdField",
                )];
            };
            let mut findings = Vec::new();
            for (index, derivation) in root.derive.iter().enumerate() {
                if derivation.field == *object_id_field {
                    findings.push(finding(
                        codes::NAMING_SERIES_TARGET_MISMATCH,
                        format!("generated key {object_id_field:?} is allocated by the kernel and cannot be derived"),
                        action,
                        &format!("/payload/derive/{index}/field"),
                    ));
                }
            }
            for scope_field in &series.scope_fields {
                if !input_schema_field_required(&root.input_schema, scope_field.as_str())
                    || !input_schema_field_is_string(&root.input_schema, scope_field.as_str())
                {
                    findings.push(finding(
                        codes::NAMING_SERIES_TARGET_MISMATCH,
                        format!(
                            "generated key scope field {:?} must be a required string in the action input",
                            scope_field.as_str()
                        ),
                        action,
                        &format!(
                            "/payload/inputSchema/properties/{}",
                            scope_field.as_str()
                        ),
                    ));
                }
            }
            return findings;
        }

        if series_key.is_some() && matches!(write_mode, UpsertWriteMode::CreateOnly) {
            return vec![finding(
                codes::NAMING_SERIES_TARGET_MISMATCH,
                format!(
                    "create_only series key {object_id_field:?} must be optional so the kernel allocates it"
                ),
                action,
                "/payload/effectProgram/objectIdField",
            )];
        }
        Vec::new()
    }
}

fn input_schema_field_required(schema: &JsonObject, field: &str) -> bool {
    schema
        .get("required")
        .and_then(JsonValue::as_array)
        .is_some_and(|required| {
            required
                .iter()
                .any(|required| required.as_string() == Some(field))
        })
}

fn input_schema_field_is_string(schema: &JsonObject, field: &str) -> bool {
    schema
        .get("properties")
        .and_then(JsonValue::as_object)
        .and_then(|properties| properties.get(field))
        .and_then(JsonValue::as_object)
        .and_then(|property| property.get("type"))
        .and_then(JsonValue::as_string)
        == Some("string")
}

#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "owned row effect admission checks the complete trusted contract at once"
)]
fn owned_rows_effect_findings(
    artifact: &ArtifactEnvelope,
    root: &ActionRoot,
    kind: &str,
    effective: Option<&EffectiveObjectType>,
    model: &Model<'_>,
    parent_values_field: &str,
    row_ops_field: &str,
    parent_version_field: &str,
    parent_delete_field: Option<&str>,
    configs: &[OwnedCollectionAction],
) -> Vec<Diagnostic> {
    let mut findings = Vec::new();
    let input_properties = root
        .input_schema
        .get("properties")
        .and_then(JsonValue::as_object);
    let required = root
        .input_schema
        .get("required")
        .and_then(JsonValue::as_array)
        .unwrap_or_default();
    if let Some(program) = &root.effect_program {
        let mut names = BTreeSet::new();
        for field in [
            Some(program.target().object_id_field),
            Some(parent_values_field),
            Some(row_ops_field),
            Some(parent_version_field),
            parent_delete_field,
        ]
        .into_iter()
        .flatten()
        {
            if !names.insert(field) {
                findings.push(finding(
                    codes::TARGET_NOT_WRITABLE,
                    format!("parent-and-rows input fields must be distinct; {field:?} is reused"),
                    artifact,
                    "/payload/effectProgram",
                ));
            }
        }
    }
    let typed_fields = [
        (parent_values_field, "object", true),
        (row_ops_field, "array", true),
        (parent_version_field, "string", false),
    ];
    let typed_fields = typed_fields
        .into_iter()
        .chain(parent_delete_field.map(|field| (field, "boolean", false)));
    for (field, expected_type, allow_union) in typed_fields {
        let schema = input_properties.and_then(|properties| properties.get(field));
        let type_ok = schema.is_some_and(|schema| {
            if allow_union {
                schema_includes_type(schema, expected_type)
            } else {
                schema
                    .as_object()
                    .and_then(|schema| schema.get("type"))
                    .and_then(JsonValue::as_string)
                    == Some(expected_type)
            }
        });
        let is_required = required
            .iter()
            .any(|value| value.as_string() == Some(field));
        if !type_ok || !is_required {
            findings.push(finding(
                codes::TARGET_NOT_WRITABLE,
                format!("the parent-and-rows effect field {field:?} must be required and accept {expected_type:?} in the action input schema"),
                artifact,
                "/payload/effectProgram",
            ));
        }
    }
    if let Some(items) = input_properties
        .and_then(|properties| properties.get(row_ops_field))
        .and_then(JsonValue::as_object)
        .and_then(|schema| schema.get("items"))
        && !(items.as_object().is_some_and(|schema| schema.len() == 1)
            && schema_includes_type(items, "object")
            && items
                .as_object()
                .and_then(|schema| schema.get("type"))
                .is_some_and(|kind| matches!(kind, JsonValue::Array(_))))
    {
        findings.push(finding(
            codes::TARGET_NOT_WRITABLE,
            "row-operation items must use the unrestricted bounded JSON type union; the kernel validates canonical operations".to_owned(),
            artifact,
            "/payload/effectProgram/rowOpsField",
        ));
    }
    let Some(effective) = effective else {
        findings.push(finding(
            codes::TARGET_NOT_WRITABLE,
            format!("owned collections of {kind:?} cannot be resolved; the parent-and-rows effect fails closed"),
            artifact,
            "/payload/effectProgram/collections",
        ));
        return findings;
    };
    if !effective.properties.iter().any(|property| {
        !property.is_computed() && effective.lifecycle(property.id.as_str()).is_none()
    }) {
        findings.push(finding(
            codes::TARGET_NOT_WRITABLE,
            "parent-and-rows effects require a stored non-lifecycle parent property for row-only CAS touches".to_owned(),
            artifact,
            "/payload/effectProgram",
        ));
    }
    let declared = effective
        .owned_collections
        .iter()
        .map(|collection| (collection.id.as_str(), collection))
        .collect::<BTreeMap<_, _>>();
    if declared.is_empty() {
        findings.push(finding(
            codes::TARGET_NOT_WRITABLE,
            format!(
                "the parent-and-rows effect target {kind:?} must declare at least one owned child collection"
            ),
            artifact,
            "/payload/effectProgram/collections",
        ));
    }
    let mut seen = BTreeSet::new();
    for config in configs {
        let id = config.id.as_str();
        if !seen.insert(id) {
            findings.push(finding(
                codes::TARGET_NOT_WRITABLE,
                format!("owned collection {id:?} is configured more than once"),
                artifact,
                "/payload/effectProgram/collections",
            ));
            continue;
        }
        if !declared.contains_key(id) {
            findings.push(finding(
                codes::TARGET_NOT_WRITABLE,
                format!("{kind:?} does not declare owned collection {id:?}"),
                artifact,
                "/payload/effectProgram/collections",
            ));
        } else if let Some(collection) = declared.get(id)
            && let Some(child) = model.object_type(collection.child_type.as_str())
        {
            let pinned = artifact.dependencies.iter().any(|dependency| {
                dependency.kind == child.artifact.kind()
                    && dependency.artifact_id == child.artifact.artifact_id
                    && dependency.version.as_deref() == Some(child.artifact.version.as_str())
                    && dependency.required
            });
            if !pinned {
                findings.push(finding(
                    codes::UNRESOLVED_EFFECT_ENTITY,
                    format!("owned collection {id:?} child type {:?} must be pinned by an exact required action dependency", collection.child_type.as_str()),
                    artifact,
                    "/payload/effectProgram/collections",
                ));
            }
        }
        for property in config.derive.keys() {
            let reserved = declared.get(id).is_some_and(|collection| {
                property == &collection.row_id_property || property == &collection.ordering_key
            });
            let child_effective = declared.get(id).and_then(|collection| {
                model.effective_object_type_named(collection.child_type.as_str())
            });
            let computed = child_effective
                .and_then(|child| child.property(property.as_str()))
                .is_none_or(set_fields::is_owned_row_property_restricted);
            let lifecycle =
                child_effective.is_some_and(|child| child.lifecycle(property.as_str()).is_some());
            if lifecycle {
                findings.push(lifecycle_finding(
                    codes_lifecycle::DIRECT_WRITE,
                    format!(
                        "row derivation for {id:?} targets lifecycle property {:?}; lifecycle states may change only through declared transition effects",
                        property.as_str()
                    ),
                    artifact,
                    "/payload/effectProgram/collections",
                ));
            }
            let generated = child_effective.is_some_and(|child| {
                child
                    .keys
                    .iter()
                    .any(|key| key.naming_series.is_some() && key.components.contains(property))
            });
            if reserved || computed || generated {
                findings.push(finding(
                    codes::TARGET_NOT_WRITABLE,
                    format!(
                        "row derivation for {id:?} may not write reserved, generated naming-series, computed, protected, or unknown property {:?}",
                        property.as_str()
                    ),
                    artifact,
                    "/payload/effectProgram/collections",
                ));
            }
        }
        if let Some(collection) = declared.get(id) {
            findings.extend(owned_row_expression_findings(
                artifact, root, model, collection, config,
            ));
        }
    }
    for id in declared.keys().filter(|id| !seen.contains(**id)) {
        findings.push(finding(
            codes::TARGET_NOT_WRITABLE,
            format!("the effect must declare trusted behavior for owned collection {id:?}"),
            artifact,
            "/payload/effectProgram/collections",
        ));
    }
    let parent_values_properties = input_properties
        .and_then(|properties| properties.get(parent_values_field))
        .and_then(JsonValue::as_object)
        .and_then(|schema| schema.get("properties"))
        .and_then(JsonValue::as_object);
    for name in parent_values_properties
        .into_iter()
        .flat_map(|fields| fields.keys())
    {
        if name.starts_with("_norn") || effective.property(name).is_none() {
            findings.push(finding(
                codes::TARGET_NOT_WRITABLE,
                format!("parent values may not write unknown or reserved property {name:?}"),
                artifact,
                "/payload/effectProgram/parentValuesField",
            ));
        }
    }
    for property in &effective.properties {
        if !parent_values_properties.is_some_and(|fields| fields.contains_key(property.id.as_str()))
        {
            continue;
        }
        if property.is_computed() || property.protected() {
            findings.push(finding(
                codes::TARGET_NOT_WRITABLE,
                format!(
                    "parent values may not write computed or protected property {:?}",
                    property.id.as_str()
                ),
                artifact,
                "/payload/effectProgram/parentValuesField",
            ));
        }
        if effective.lifecycle(property.id.as_str()).is_some() {
            findings.push(lifecycle_finding(
                codes_lifecycle::DIRECT_WRITE,
                format!(
                    "parent values may not write lifecycle property {:?}; lifecycle states may change only through declared transition effects",
                    property.id.as_str()
                ),
                artifact,
                "/payload/effectProgram/parentValuesField",
            ));
        }
    }
    findings
}

fn schema_includes_type(schema: &JsonValue, expected: &str) -> bool {
    match schema.as_object().and_then(|schema| schema.get("type")) {
        Some(JsonValue::String(actual)) => actual == expected,
        Some(JsonValue::Array(types)) => {
            if !matches!(expected, "object" | "array") || types.len() != 6 {
                return false;
            }
            let names = types
                .iter()
                .map(JsonValue::as_string)
                .collect::<Option<BTreeSet<_>>>();
            names.is_some_and(|names| {
                names.len() == 6
                    && names
                        == ["null", "boolean", "number", "string", "array", "object"]
                            .into_iter()
                            .collect()
                    && names.contains(expected)
            })
        }
        _ => false,
    }
}

fn owned_row_expression_findings(
    artifact: &ArtifactEnvelope,
    root: &ActionRoot,
    model: &Model<'_>,
    collection: &norn_ir::OwnedChildCollection,
    config: &OwnedCollectionAction,
) -> Vec<Diagnostic> {
    if config.preconditions.is_empty() && config.derive.is_empty() {
        return Vec::new();
    }
    let Ok(base_env) = model.expression_environment.clone() else {
        return vec![owned_row_expression_invalid(
            artifact,
            "owned-row expressions cannot be checked because the entity ZEN environment is unresolved"
                .to_owned(),
        )];
    };
    let Some(input_fields) = action_expression_fields(root) else {
        return vec![owned_row_expression_invalid(
            artifact,
            "owned-row expressions cannot be checked because the action input schema is unresolved"
                .to_owned(),
        )];
    };
    let excluded_derive_targets = config
        .derive
        .keys()
        .map(|property| property.as_str().to_owned())
        .collect::<BTreeSet<_>>();
    let bind_row_scope = |excluded_fields: &BTreeSet<String>| {
        base_env
            .clone()
            .bind_self_to_stored_fields(&collection.child_type, excluded_fields)
            .and_then(|env| env.bind_input(input_fields.clone()))
    };
    let row_env = match bind_row_scope(&BTreeSet::new()) {
        Ok(env) => env,
        Err(error) => {
            return vec![owned_row_expression_invalid(
                artifact,
                format!("owned-row expression scope is invalid: {error}"),
            )];
        }
    };
    let derive_env = match bind_row_scope(&excluded_derive_targets) {
        Ok(env) => env,
        Err(error) => {
            return vec![owned_row_expression_invalid(
                artifact,
                format!("owned-row derivation scope is invalid: {error}"),
            )];
        }
    };
    let mut findings = owned_row_precondition_findings(artifact, &config.preconditions, &row_env);
    findings.extend(owned_row_derivation_findings(
        artifact,
        &config.derive,
        &collection.child_type,
        &base_env,
        &derive_env,
    ));
    findings
}

fn owned_row_expression_invalid(artifact: &ArtifactEnvelope, message: String) -> Diagnostic {
    finding(
        codes::TARGET_NOT_WRITABLE,
        message,
        artifact,
        "/payload/effectProgram/collections",
    )
}

fn owned_row_precondition_findings(
    artifact: &ArtifactEnvelope,
    preconditions: &[ZenExpression],
    row_env: &ZenTypeEnv,
) -> Vec<Diagnostic> {
    let mut findings = Vec::new();
    for precondition in preconditions {
        match Expression::compile(precondition.as_str()) {
            Ok(expression) => {
                if let Err(errors) = expression.check_typed(row_env, &Type::Bool) {
                    findings.extend(errors.into_iter().map(|error| {
                        owned_row_expression_invalid(
                            artifact,
                            format!(
                                "row precondition {:?} is invalid: {} ({})",
                                precondition.as_str(),
                                error.message,
                                error.code
                            ),
                        )
                    }));
                }
            }
            Err(error) => findings.push(owned_row_expression_invalid(
                artifact,
                format!(
                    "row precondition {:?} does not compile: {error}",
                    precondition.as_str()
                ),
            )),
        }
    }
    findings
}

fn owned_row_derivation_findings(
    artifact: &ArtifactEnvelope,
    derivations: &BTreeMap<PropertyId, ZenExpression>,
    child_type: &ObjectTypeName,
    base_env: &ZenTypeEnv,
    derive_env: &ZenTypeEnv,
) -> Vec<Diagnostic> {
    let mut findings = Vec::new();
    for (property, source) in derivations {
        let expected = base_env
            .record(child_type.as_str())
            .and_then(|record| record.fields.get(property.as_str()))
            .map(|field| field.ty.clone());
        let Some(expected) = expected else {
            findings.push(owned_row_expression_invalid(
                artifact,
                format!(
                    "row derivation target {:?} is not in the typed child scope",
                    property.as_str()
                ),
            ));
            continue;
        };
        match Expression::compile(source.as_str()) {
            Ok(expression) => {
                if let Err(errors) = expression.check_typed(derive_env, &expected) {
                    findings.extend(errors.into_iter().map(|error| {
                        owned_row_expression_invalid(
                            artifact,
                            format!(
                                "row derivation for {:?} is invalid: {} ({})",
                                property.as_str(),
                                error.message,
                                error.code
                            ),
                        )
                    }));
                }
            }
            Err(error) => findings.push(owned_row_expression_invalid(
                artifact,
                format!(
                    "row derivation for {:?} does not compile: {error}",
                    property.as_str()
                ),
            )),
        }
    }
    findings
}

fn action_expression_fields(root: &ActionRoot) -> Option<BTreeMap<String, Type>> {
    let properties = root.input_schema.get("properties")?.as_object()?;
    let required: BTreeSet<String> = match root.input_schema.get("required") {
        Some(JsonValue::Array(values)) => values
            .iter()
            .map(JsonValue::as_string)
            .map(|value| value.map(str::to_owned))
            .collect::<Option<_>>()?,
        Some(_) => return None,
        None => BTreeSet::new(),
    };
    properties
        .iter()
        .map(|(name, schema)| {
            let mut ty = crate::typed_roots::action_schema_type(schema)?;
            if !required.contains(name) {
                ty = ty.optional();
            }
            Some((name.clone(), ty))
        })
        .collect()
}

fn draft_write_mode_findings(
    action: &ArtifactEnvelope,
    kind: &str,
    lifecycles: &[EffectiveLifecycle],
    lifecycle: &PropertyId,
    state: &str,
) -> Vec<Diagnostic> {
    let property = lifecycle.as_str();
    let pointer = "/payload/effectProgram/writeMode";
    let Some(effective) = lifecycles
        .iter()
        .find(|effective| effective.lifecycle.property == *lifecycle)
    else {
        return vec![lifecycle_finding(
            codes_lifecycle::NOT_A_LIFECYCLE,
            format!("{property:?} of {kind:?} has no declared lifecycle for draft-only writes"),
            action,
            pointer,
        )];
    };
    let mut findings = Vec::new();
    if !effective
        .lifecycle
        .initial
        .iter()
        .any(|initial| initial == state)
    {
        findings.push(finding(
            codes::INVALID_WRITE_MODE,
            format!(
                "draft-only state {state:?} must be an initial state of the {property:?} lifecycle"
            ),
            action,
            pointer,
        ));
    }
    if effective
        .lifecycle
        .immutable
        .iter()
        .any(|immutable| immutable == state)
    {
        findings.push(finding(
            codes::INVALID_WRITE_MODE,
            format!(
                "draft-only state {state:?} cannot also be immutable in the {property:?} lifecycle"
            ),
            action,
            pointer,
        ));
    }
    findings
}

/// A transition effect names a lifecycle of the effective target type
/// (inherited or narrowed) and a transition id that effective lifecycle
/// declares.
fn transition_findings(
    action: &ArtifactEnvelope,
    kind: &str,
    lifecycles: &[EffectiveLifecycle],
    lifecycle: &PropertyId,
    transition: &TransitionId,
) -> Option<Diagnostic> {
    let property = lifecycle.as_str();
    let Some(effective) = lifecycles
        .iter()
        .find(|effective| effective.lifecycle.property == *lifecycle)
    else {
        return Some(lifecycle_finding(
            codes_lifecycle::NOT_A_LIFECYCLE,
            format!("{property:?} of {kind:?} has no declared lifecycle to transition"),
            action,
            "/payload/effectProgram/lifecycle",
        ));
    };
    let declared = effective
        .lifecycle
        .transitions
        .iter()
        .any(|declared| declared.id == *transition);
    (!declared).then(|| {
        lifecycle_finding(
            codes_lifecycle::UNKNOWN_TRANSITION,
            format!(
                "{:?} is not a declared transition of the {property:?} lifecycle of {kind:?} (inherited and narrowed)",
                transition.as_str()
            ),
            action,
            "/payload/effectProgram/transition",
        )
    })
}

/// The object types of the set and the base, by name, in definition order (base first).
pub struct Model<'a> {
    by_name: BTreeMap<String, Vec<Defined<'a>>>,
    hidden: BTreeMap<String, &'a ArtifactEnvelope>,
    expression_environment: Result<ZenTypeEnv, Vec<norn_expr::EnvError>>,
}

impl<'a> Model<'a> {
    /// The object types of candidates `artifacts` and installed `base`, all
    /// scopes together and unresolved: the inventory duplicate names are
    /// found in. Admission reads a [`ScopedView::model`] instead.
    pub(crate) fn inventory(
        artifacts: &'a [ArtifactEnvelope],
        base: &'a [ArtifactEnvelope],
    ) -> Self {
        let pool = base
            .iter()
            .map(|artifact| (artifact, false))
            .chain(artifacts.iter().map(|artifact| (artifact, true)));
        Self::build(pool, None, Err(Vec::new()), BTreeMap::new())
    }

    /// The model of what `view`'s consumer sees.
    pub(crate) fn scoped(view: &ScopedView<'a>) -> Self {
        let pool = view
            .installed()
            .iter()
            .map(|artifact| (*artifact, false))
            .chain(view.candidates().iter().map(|artifact| (*artifact, true)));
        let environment = view.type_env(EnvOptions::default(), true);
        let hidden = view
            .hidden()
            .iter()
            .filter_map(|artifact| {
                let ArtifactPayload::Entity(payload) = &artifact.payload else {
                    return None;
                };
                let object = entity_object_type(payload).ok().flatten()?;
                Some((object.root.object_type.name.0, *artifact))
            })
            .collect();
        Self::build(pool, Some(view.catalog()), environment, hidden)
    }

    fn build(
        pool: impl Iterator<Item = (&'a ArtifactEnvelope, bool)>,
        catalog: Option<&EffectiveCatalog>,
        expression_environment: Result<ZenTypeEnv, Vec<norn_expr::EnvError>>,
        hidden: BTreeMap<String, &'a ArtifactEnvelope>,
    ) -> Self {
        let mut by_name: BTreeMap<String, Vec<Defined<'a>>> = BTreeMap::new();
        for (artifact, candidate) in pool {
            let ArtifactPayload::Entity(payload) = &artifact.payload else {
                continue;
            };
            let Ok(Some(object_type)) = entity_object_type(payload) else {
                continue;
            };
            let declared = || {
                object_type
                    .root
                    .object_type
                    .properties
                    .iter()
                    .filter(|property| property.is_read_only())
                    .map(|property| property.id.0.clone())
                    .collect()
            };
            let effective = catalog.and_then(|catalog| catalog.object_type(&artifact.artifact_id));
            let (computed, lifecycles, effective_object_type) = match effective {
                Some(Ok(effective)) => (
                    effective
                        .properties
                        .iter()
                        .filter(|property| property.is_computed())
                        .map(|property| property.id.0.clone())
                        .collect(),
                    Ok(effective.lifecycles.clone()),
                    Some(Ok(effective.clone())),
                ),
                // A v1 type is a flattened read-side view and declares no
                // lifecycle. Preserve its standalone stored-property
                // contracts when the catalog cannot supply that view.
                _ if object_type.form == EntityForm::V1 => (
                    declared(),
                    Ok(Vec::new()),
                    Some(
                        EffectiveObjectType::standalone(&object_type.root.object_type)
                            .map_err(|unsupported| unsupported.feature),
                    ),
                ),
                Some(Err(blocking)) => {
                    let reason = format!(
                        "{} ({})",
                        blocking.code.as_str(),
                        blocking.artifact_id.as_deref().unwrap_or("the set")
                    );
                    (declared(), Err(reason.clone()), Some(Err(reason)))
                }
                None => {
                    let reason = "the effective catalog does not define it".to_owned();
                    (declared(), Err(reason.clone()), Some(Err(reason)))
                }
            };
            let name = object_type.root.object_type.name.0.clone();
            let links = catalog
                .and_then(|catalog| catalog.links_for_object_type(&name))
                .map_or_default(<[EffectiveLink]>::to_vec);
            by_name.entry(name.clone()).or_default().push(Defined {
                name,
                artifact,
                form: object_type.form,
                authority: object_type.root.mutation_authority,
                computed,
                candidate,
                lifecycles,
                effective_object_type,
                links,
            });
        }
        Self {
            by_name,
            hidden,
            expression_environment,
        }
    }

    /// The definition `name` binds to for the consumer `artifact`, or its
    /// refusal at `pointer`: the scope finding when only a definition the
    /// consumer cannot see declares it, `unknown` when none does.
    pub(crate) fn resolve(
        &self,
        artifact: &ArtifactEnvelope,
        name: &str,
        pointer: &str,
        unknown: impl FnOnce() -> Diagnostic,
    ) -> Result<&Defined<'a>, Box<Diagnostic>> {
        self.object_type(name).ok_or_else(|| {
            Box::new(
                self.hidden
                    .get(name)
                    .and_then(|owner| scope_finding(artifact, owner, pointer))
                    .unwrap_or_else(unknown),
            )
        })
    }

    /// The (first) definition of `name`.
    pub(crate) fn object_type(&self, name: &str) -> Option<&Defined<'a>> {
        self.by_name.get(name).and_then(|defined| defined.first())
    }

    /// The effective lifecycles declared on object type `name`, if present.
    #[must_use]
    pub fn object_type_lifecycles(
        &self,
        name: &str,
    ) -> Option<&Result<Vec<EffectiveLifecycle>, String>> {
        self.object_type(name).map(|defined| &defined.lifecycles)
    }

    pub(crate) fn effective_object_type_named(&self, name: &str) -> Option<&EffectiveObjectType> {
        self.by_name
            .get(name)?
            .iter()
            .find_map(|defined| defined.effective_object_type.as_ref()?.as_ref().ok())
    }

    /// Whether an effect target is an owned child type or its subtype, using
    /// the same effective ownership and lineage model as the runtime catalog.
    pub(crate) fn is_owned_child_target(&self, target_name: &str) -> bool {
        let Some(target) = self.effective_object_type_named(target_name) else {
            return false;
        };
        self.by_name.values().flatten().any(|defined| {
            defined
                .effective_object_type
                .as_ref()
                .and_then(|effective| effective.as_ref().ok())
                .is_some_and(|parent| {
                    parent.owned_collections.iter().any(|collection| {
                        target
                            .lineage
                            .iter()
                            .any(|ancestor| ancestor == &collection.child_type)
                    })
                })
        })
    }

    /// The effective forward link contract for `link` on `name`, including
    /// inherited narrowing, properties, and extension-added links.
    pub(crate) fn effective_link(&self, name: &str, link: &str) -> Option<&EffectiveLink> {
        self.object_type(name)?
            .links
            .iter()
            .find(|candidate| candidate.id.as_str() == link)
    }

    /// The effective forward target of `link` on `name`, including inherited
    /// narrowing and extension-added links. Unavailable models fail closed.
    pub(crate) fn link_target(&self, name: &str, link: &str) -> Option<&str> {
        self.effective_link(name, link)
            .map(|candidate| candidate.target.as_str())
    }

    /// The object type `artifact` defines.
    fn defined_by(&self, artifact: &ArtifactEnvelope) -> Option<&Defined<'a>> {
        self.by_name.values().flatten().find(|defined| {
            defined.artifact.artifact_id == artifact.artifact_id
                && defined.artifact.version == artifact.version
        })
    }

    /// A candidate definition of a name already defined, where one of the two
    /// is v1 (v2 pairs are the whole-model check's).
    fn duplicate_findings(&self) -> Vec<Diagnostic> {
        let mut findings = Vec::new();
        for (name, defined) in &self.by_name {
            let Some(first) = defined.first() else {
                continue;
            };
            for later in defined.iter().skip(1).filter(|later| later.candidate) {
                if first.form == EntityForm::V2 && later.form == EntityForm::V2 {
                    continue;
                }
                let pointer = match later.form {
                    EntityForm::V1 => "/payload/objectKind",
                    EntityForm::V2 => "/payload/objectType/name",
                };
                findings.push(finding(
                    codes::DUPLICATE_OBJECT_TYPE,
                    format!(
                        "object type {name:?} is already defined by entity artifact {:?}; an object kind names one type",
                        first.artifact.artifact_id
                    ),
                    later.artifact,
                    pointer,
                ));
            }
        }
        findings
    }
}

/// One admitted object type definition: what the definition catalog binds
/// through the same [`Model`] the action and lifecycle-write checks resolve with.
#[derive(Clone, Copy)]
pub(crate) struct AdmittedType<'m, 'a> {
    defined: &'m Defined<'a>,
}

impl<'a> Model<'a> {
    /// The definition an object type name binds to (decide-graph
    /// `objectType` values, supertypes, owned-collection child types).
    pub(crate) fn named(&self, name: &str) -> Option<AdmittedType<'_, 'a>> {
        self.object_type(name)
            .map(|defined| AdmittedType { defined })
    }

    /// The definition an entity artifact id declares (mapping targets).
    pub(crate) fn declared_by(
        &self,
        artifact_id: &str,
        version: Option<&str>,
    ) -> Option<AdmittedType<'_, 'a>> {
        let mut definitions = self.by_name.values().flatten().filter(|defined| {
            defined.artifact.artifact_id == artifact_id
                && version.is_none_or(|version| defined.artifact.version == version)
        });
        let defined = definitions.next()?;
        definitions
            .next()
            .is_none()
            .then_some(AdmittedType { defined })
    }

    /// The definition an action effect pins, when its pinned entity artifact
    /// defines the effect's object kind ([`effect_target_findings`]).
    pub(crate) fn effect_target(
        &self,
        program: &ActionEffectProgram,
    ) -> Option<AdmittedType<'_, 'a>> {
        let target = program.target();
        self.by_name
            .values()
            .flatten()
            .find(|defined| {
                defined.artifact.artifact_id == target.entity_artifact_id
                    && defined.artifact.version == target.entity_artifact_version
                    && defined.name == target.object_kind
            })
            .map(|defined| AdmittedType { defined })
    }
}

impl<'m, 'a> AdmittedType<'m, 'a> {
    /// The entity artifact that defines the type.
    pub(crate) const fn artifact(self) -> &'a ArtifactEnvelope {
        self.defined.artifact
    }

    pub(crate) fn name(self) -> &'m str {
        &self.defined.name
    }

    pub(super) fn effective(self) -> Option<&'m EffectiveObjectType> {
        self.defined.effective_object_type.as_ref()?.as_ref().ok()
    }

    /// The effective supertype names, nearest first.
    pub(crate) fn supertypes(self) -> Vec<&'m str> {
        self.effective().map_or_default(|effective| {
            effective
                .lineage
                .iter()
                .skip(1)
                .map(ObjectTypeName::as_str)
                .collect()
        })
    }

    /// The child type names of every effective owned collection, inherited
    /// ones included.
    pub(crate) fn owned_child_types(self) -> Vec<&'m str> {
        self.effective().map_or_default(|effective| {
            effective
                .owned_collections
                .iter()
                .map(|collection| collection.child_type.as_str())
                .collect()
        })
    }
}

/// The typed root of an `action` artifact, when its payload decodes.
fn decode_action(artifact: &ArtifactEnvelope) -> Option<ActionRoot> {
    let ArtifactPayload::Action(payload) = &artifact.payload else {
        return None;
    };
    serde_json::to_value(payload.to_json_value())
        .and_then(serde_json::from_value)
        .ok()
}

const fn change_name(change: WriteChange) -> &'static str {
    match change {
        WriteChange::Created => "created",
        WriteChange::Modified => "modified",
        WriteChange::Deleted => "deleted",
    }
}

fn finding(code: &str, message: String, artifact: &ArtifactEnvelope, pointer: &str) -> Diagnostic {
    Diagnostic {
        witness: None,
        code: DiagnosticCode::new(code),
        severity: DiagnosticSeverity::Error,
        message,
        span: Some(Span::pointer(pointer)),
        artifact_id: Some(artifact.artifact_id.clone()),
        remediation: Some(DiagnosticRemediation::FixDefinition),
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "validate the complete closed quantity effect and its input bindings together"
)]
fn quantity_effect_findings(
    artifact: &ArtifactEnvelope,
    root: &ActionRoot,
    model: &Model<'_>,
) -> Vec<Diagnostic> {
    use norn_ir::ActionQuantityOperation;
    let Some(effect) = &root.quantity_effect else {
        return Vec::new();
    };
    let mut errors = Vec::new();
    let identity = |s: &str| {
        !s.is_empty() && s.len() <= 128 && !s.chars().any(|c| c.is_whitespace() || c.is_control())
    };
    let supported = matches!(
        root.effect_program,
        Some(
            ActionEffectProgram::FireTransition { .. }
                | ActionEffectProgram::UpsertInputObject { .. }
        )
    );
    if !supported
        || !root.ledgered
        || !root.scope_required.iter().any(|s| s == "orgId")
        || !root.scope_required.iter().any(|s| s == "environmentId")
        || !identity(&effect.ledger_id)
    {
        errors.push("quantity effects require a ledgered scoped ordinary transition/upsert and a fixed ledger identity".to_owned());
    }
    let props = root
        .input_schema
        .get("properties")
        .and_then(JsonValue::as_object);
    if !input_schema_field_required(&root.input_schema, &effect.balance_versions_field)
        || props
            .and_then(|p| p.get(&effect.balance_versions_field))
            .and_then(JsonValue::as_object)
            .and_then(|v| v.get("type"))
            .and_then(JsonValue::as_string)
            != Some("array")
        || root
            .derive
            .iter()
            .any(|d| d.field == effect.balance_versions_field)
    {
        errors.push("balanceVersionsField must name a required caller-supplied array".to_owned());
    }
    let mut strings = Vec::new();
    match &effect.operation {
        ActionQuantityOperation::Reserve {
            reservation_id_field,
            template_id,
            parameters,
            ttl_ms,
        } => {
            strings.push(reservation_id_field.as_str());
            if !identity(template_id)
                || ttl_ms.0 == 0
                || parameters.len() > 16
                || parameters
                    .iter()
                    .any(|(id, p)| !identity(id) || p.scale.0 > 28)
            {
                errors.push("reserve needs a fixed template, a positive deadline and bounded exact parameter bindings".to_owned());
            }
            strings.extend(parameters.values().map(|p| p.field.as_str()));
        }
        ActionQuantityOperation::PostReservation {
            reservation_id_field,
            posting_id_field,
        } => {
            strings.extend([reservation_id_field.as_str(), posting_id_field.as_str()]);
        }
    }
    for field in strings {
        if field == effect.balance_versions_field
            || !input_schema_field_is_string(&root.input_schema, field)
            || (!input_schema_field_required(&root.input_schema, field)
                && !root
                    .derive
                    .iter()
                    .any(|d| d.field == field && !d.input_required))
        {
            errors.push(format!(
                "quantity binding {field:?} must name a required or derived string input"
            ));
        }
    }
    if let Some(program) = &root.effect_program {
        let target = program.target();
        if target.object_id_field == effect.balance_versions_field {
            errors.push("quantity fences cannot replace the business object key".to_owned());
        }
        if let Some(effective) = model.effective_object_type_named(target.object_kind)
            && (effective
                .properties
                .iter()
                .any(|p| p.id.as_str() == effect.balance_versions_field)
                || effective.keys.iter().any(|k| k.naming_series.is_some()))
        {
            errors.push("quantity fence transport cannot be a business property or accompany a generated key".to_owned());
        }
    }
    errors
        .into_iter()
        .map(|message| {
            finding(
                codes::QUANTITY_EFFECT,
                message,
                artifact,
                "/payload/quantityEffect",
            )
        })
        .collect()
}

#[cfg(test)]
mod synchronous_rule_tests {
    #![allow(
        clippy::expect_used,
        clippy::indexing_slicing,
        reason = "pin conformance fixtures"
    )]
    use super::*;

    fn fixture(version: &str) -> (ArtifactEnvelope, ActionRoot, ArtifactEnvelope) {
        let mut action: ArtifactEnvelope = serde_json::from_str(include_str!(
            "../../../fixtures/ir/commerce-sales-order-submit-invoice.action.json"
        ))
        .expect("action fixture");
        let mut rule: ArtifactEnvelope = serde_json::from_str(include_str!(
            "../../../fixtures/ir/retail-reorder-routing.rule.json"
        ))
        .expect("rule fixture");
        rule.version = version.to_owned();
        let mut payload = rule.payload.to_json_value();
        if let JsonValue::Object(ref mut object) = payload {
            object.insert(
                "contract".to_owned(),
                JsonValue::String("decide".to_owned()),
            );
            object.insert(
                "scopeRequired".to_owned(),
                JsonValue::Array(vec![
                    JsonValue::String("orgId".to_owned()),
                    JsonValue::String("environmentId".to_owned()),
                ]),
            );
        }
        rule.payload =
            ArtifactPayload::from_kind_json(&ArtifactKind::Rule, payload).expect("rule payload");
        action.dependencies.push(norn_ir::ArtifactDependency {
            artifact_id: rule.artifact_id.clone(),
            kind: ArtifactKind::Rule,
            version: Some(version.to_owned()),
            required: true,
        });
        let mut root = decode_action(&action).expect("typed action");
        root.synchronous_rule = Some(norn_ir::ActionRuleRef {
            artifact_id: rule.artifact_id.clone(),
            version: version.to_owned(),
        });
        (action, root, rule)
    }

    proptest::proptest! {
        #[test]
        fn exact_rule_versions_resolve_and_mismatches_refuse(version in 0u16..1000) {
            let (action, root, mut rule) = fixture(&format!("1.0.{version}"));
            proptest::prop_assert!(serde_json::from_value::<norn_ir::ActionRuleRef>(serde_json::json!(["demo.rule", format!("1.0.{version}")])).is_err(), "sequence pins refuse");
            proptest::prop_assert!(serde_json::from_value::<norn_ir::ActionRuleRef>(serde_json::json!({"artifactId":"demo.rule", "version":format!("1.0.{version}")})).is_ok(), "object pins decode");
            proptest::prop_assert!(synchronous_rule_findings(&action, &root, std::slice::from_ref(&rule), &[]).is_empty());
            rule.version.push_str("-changed");
            proptest::prop_assert!(!synchronous_rule_findings(&action, &root, &[rule], &[]).is_empty());
        }
    }

    #[test]
    fn missing_ambiguous_or_uncovered_rule_pins_refuse() {
        let (action, mut root, rule) = fixture("1.0.0");
        assert_ne!(synchronous_rule_findings(&action, &root, &[], &[]), []);
        assert_ne!(
            synchronous_rule_findings(
                &action,
                &root,
                std::slice::from_ref(&rule),
                std::slice::from_ref(&rule)
            ),
            []
        );
        root.scope_required.clear();
        assert_ne!(synchronous_rule_findings(&action, &root, &[rule], &[]), []);
    }
}

#[cfg(test)]
mod writer_footprint_tests {
    #![allow(
        clippy::expect_used,
        clippy::indexing_slicing,
        reason = "closed writer schema conformance"
    )]
    use super::*;

    fn schema(kinds: &[String], operations: &[&str]) -> serde_json::Value {
        serde_json::json!({"outputSchema":{"properties":{"facts":{"items":{"properties":{"objectType":{"enum":kinds},"op":{"enum":operations}}}}}}})
    }

    proptest::proptest! {
        #[test]
        fn every_declared_writer_is_covered_and_unbounded_targets_refuse(kind in "test\\.[A-Z][a-z]{1,20}") {
            let kinds = [kind.clone()];
            let value = schema(&kinds, &["create", "patch", "transition"]);
            let targets = synchronous_writer_targets(&value).expect("finite schema");
            proptest::prop_assert_eq!(targets, BTreeSet::from([(kind.as_str(), WriteChange::Created), (kind.as_str(), WriteChange::Modified)]));
            let mut unbounded = value;
            unbounded["outputSchema"]["properties"]["facts"]["items"]["properties"]["objectType"] = serde_json::json!({"type":"string"});
            proptest::prop_assert!(synchronous_writer_targets(&unbounded).is_none());
        }
    }

    #[test]
    fn typed_atomic_writer_admits_and_an_uncovered_creation_refuses() {
        let mut artifacts: Vec<ArtifactEnvelope> = serde_json::from_str(include_str!(
            "../../norn-kernel/tests/fixtures/action-writer.json"
        ))
        .expect("typed fixture");
        let registry = BTreeSet::new();
        let context = EntityArtifactSetContext {
            base: &[],
            registry: &registry,
            tenant: None,
        };
        let findings = crate::check_artifact_set(&artifacts, &context);
        assert_eq!(findings, [], "{findings:?}");
        let action = artifacts
            .iter_mut()
            .find(|artifact| artifact.kind() == ArtifactKind::Action)
            .expect("typed action");
        let mut root = decode_action(action).expect("action root");
        root.writes
            .retain(|write| write.entity_kind != "commerce.Quote");
        let payload =
            serde_json::from_value(serde_json::to_value(root).expect("root serialization"))
                .expect("IR values");
        action.payload = ArtifactPayload::from_kind_json(&ArtifactKind::Action, payload)
            .expect("action payload");
        assert!(
            crate::check_artifact_set(&artifacts, &context)
                .iter()
                .any(|finding| finding.code.as_str() == codes::UNDECLARED_EFFECT_WRITE)
        );
    }

    #[test]
    fn composed_links_require_written_sources_and_captured_or_created_targets() {
        let artifacts: Vec<ArtifactEnvelope> = serde_json::from_str(include_str!(
            "../../norn-kernel/tests/fixtures/action-writer.json"
        ))
        .expect("typed fixture");
        let action = artifacts
            .iter()
            .find(|artifact| artifact.kind() == ArtifactKind::Action)
            .expect("typed action");
        let view = ScopedView::of(action, &artifacts, &[], &BTreeSet::new());
        let model = view.model();
        let mut root = decode_action(action).expect("root");
        root.create_links.truncate(1);
        root.create_links[0].source = Some(norn_ir::ActionLinkSource {
            object_type: "commerce.SalesOrder".into(),
            id_field: "so_number".into(),
        });
        assert_eq!(create_link_findings(action, &root, model), []);
        root.writes.clear();
        assert_ne!(create_link_findings(action, &root, model), []);
        root.writes.push(norn_ir::ActionWrite {
            entity_kind: "commerce.SalesOrder".into(),
            change: WriteChange::Modified,
        });
        assert_ne!(create_link_findings(action, &root, model), []);
        root.create_links[0]
            .source
            .as_mut()
            .expect("source")
            .id_field = "undeclared".into();
        assert_ne!(create_link_findings(action, &root, model), []);
    }

    #[test]
    fn unsupported_operations_and_empty_enums_refuse_writer_admission() {
        for operations in [vec!["delete"], vec!["custom"], vec![]] {
            assert!(
                synchronous_writer_targets(&schema(&["test.Note".to_owned()], &operations))
                    .is_none()
            );
        }
        assert!(synchronous_writer_targets(&schema(&[], &["create"])).is_none());
    }
}
