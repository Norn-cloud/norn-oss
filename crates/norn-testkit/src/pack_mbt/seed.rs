//! ACTOR-STAMP-1 (#1689) seeding: an object whose type has protected
//! properties is created only through its governed create action.
//!
//! A protected property (FA-PROTECT-1) holds only the kernel's stamp of the
//! verified principal on a governed `create_only` create, so a direct write of
//! one is refused, as it must be. The generic MBT, Cedar matrix and DST create
//! such an object the way a host does: through the pack's stamping create
//! action (`commit_action`, with the action's slice and link targets seeded
//! first), the principal being the synthesized value of the protected
//! property, so the stored object equals what the harness predicted.

use std::collections::{BTreeMap, BTreeSet};

use norn_kernel::cell_host::{
    FactKey, FactMutation, FactVersion, FactWrite, JsonObject, JsonValue,
};
use norn_kernel::pack_mbt_support::{
    ActionEffectProgram, IrJsonValue, ObjectTypeDef, SliceKey, UpsertWriteMode,
};
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial, ActionOutcome,
    ActionReadAuthzRequest, ActionReadTypeAuthzRequest, ActionRefusal, CellCommit, DecisionRefusal,
    DecisionTurn, TypeCatalog, World, commit_action,
};

use super::driver::{
    SeedWalkSpec, bfs_paths_to_states, collect_prefix_guards, seed_and_walk_object_with_visiting,
};
use super::synth::{collect_required_link_graph, synthesize_guard_satisfying, synthesize_object};
use super::{AdmittedAction, AdmittedPack, PackHost};

/// A stamped create's outcome: committed, or the kernel's refusal.
pub(crate) type Seeded<X> = Result<(), DecisionRefusal<X>>;

/// Result of a governed stamped create together with the ledger length captured
/// immediately before the create's own `commit_action` call (after any slice or
/// link target seeding).
pub(crate) struct StampedSeedOutcome<X> {
    pub(crate) before_commit: usize,
    pub(crate) commits: usize,
    pub(crate) result: Seeded<X>,
}

/// The principal a seeded create runs as when no protected value names one.
const SEED_PRINCIPAL: &str = "mbt-seed-creator";

/// Seeding is not an authorization test: every seeded call is allowed.
pub(super) struct Seeder;

impl ActionAuthorizer for Seeder {
    fn authorize_read(&self, _: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
    fn authorize_read_type(&self, _: &ActionReadTypeAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
    fn authorize(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
}

/// The protected properties of `object_type` and its ancestors.
pub(crate) fn protected_properties(
    pack: &AdmittedPack,
    object_type: &ObjectTypeDef,
) -> Vec<String> {
    let mut protected = Vec::new();
    for def in super::object_type_ancestors(pack, object_type) {
        protected.extend(
            def.properties
                .iter()
                .filter(|property| property.protected)
                .map(|property| property.id.as_str().to_owned()),
        );
    }
    protected
}

/// The `create_only` action creating `object_type` that stamps every one of
/// its `protected` properties from the verified principal.
fn stamping_creator<'p>(
    pack: &'p AdmittedPack,
    object_type: &ObjectTypeDef,
    protected: &[String],
) -> Option<&'p AdmittedAction> {
    pack.actions.iter().find(|action| {
        matches!(
            &action.root.effect_program,
            Some(ActionEffectProgram::UpsertInputObject { object_kind, write_mode, .. })
                if object_kind == object_type.name.as_str()
                    && matches!(write_mode, UpsertWriteMode::CreateOnly)
        ) && {
            let stamped = action.root.actor_stamped_fields();
            protected.iter().all(|property| stamped.contains(property))
        }
    })
}

/// Create `id` of `object_type` with `values` through its stamping create
/// action when the type has protected properties. `None` when it has none
/// (seed it directly); otherwise the commit's outcome, a refused create being
/// the kernel's refusal (a duplicate as [`DecisionRefusal::ObjectExists`]).
///
/// # Errors
///
/// A type with protected properties but no create action that stamps them
/// all, a fixture target that cannot be seeded, or a host failure.
pub(crate) fn seed_stamped<H: PackHost>(
    host: &mut H,
    pack: &AdmittedPack,
    catalog: &TypeCatalog<'_>,
    object_type: &ObjectTypeDef,
    id: &str,
    values: &JsonObject,
    seq: u64,
) -> Result<Option<StampedSeedOutcome<H::Error>>, String> {
    seed_stamped_with_visiting(
        host,
        (pack, catalog),
        object_type,
        id,
        values,
        seq,
        &mut BTreeSet::new(),
    )
}

pub(crate) fn seed_stamped_with_visiting<H: PackHost>(
    host: &mut H,
    (pack, catalog): (&AdmittedPack, &TypeCatalog<'_>),
    object_type: &ObjectTypeDef,
    id: &str,
    values: &JsonObject,
    seq: u64,
    visiting: &mut BTreeSet<String>,
) -> Result<Option<StampedSeedOutcome<H::Error>>, String> {
    let protected = protected_properties(pack, object_type);
    if protected.is_empty() {
        return Ok(None);
    }
    let name = object_type.name.as_str();
    let creator = stamping_creator(pack, object_type, &protected).ok_or_else(|| {
        format!("{name} has protected properties {protected:?}, but no create_only action stamps them all")
    })?;
    let Some(ActionEffectProgram::UpsertInputObject {
        object_id_field, ..
    }) = &creator.root.effect_program
    else {
        return Err(format!("{}: not an upsert", creator.artifact_id));
    };
    let principal = protected
        .first()
        .and_then(|property| values.get(property))
        .and_then(JsonValue::as_str)
        .unwrap_or(SEED_PRINCIPAL)
        .to_owned();
    let mut input = values.clone();
    input.insert(object_id_field.clone(), JsonValue::String(id.to_owned()));
    fill_missing_action_input_fields(&creator.root.input_schema, &mut input, id, seq);
    seed_create_links_and_slice_targets_with_visiting(
        pack, catalog, creator, &mut input, host, seq, visiting,
    )?;
    encode_action_wire_input(&creator.root.input_schema, &mut input);
    // ACTION-ACTOR-1 / ACTION-CLOCK-1 / ORIGIN-DATAFLOW-1: server-derived
    // fields come from the kernel, never caller input.
    for field in norn_kernel::pack_mbt_support::server_derived_input_fields(&creator.root) {
        input.remove(&field);
    }
    let before_commit = host.ledger_len();
    let key = format!("seed-{name}-{id}-{before_commit}");
    let call = ActionCall {
        action: &creator.root,
        action_artifact_id: &creator.artifact_id,
        action_version: &creator.version,
        scope: BTreeMap::from([
            ("orgId".to_owned(), "mbt-org".to_owned()),
            ("environmentId".to_owned(), "mbt-env".to_owned()),
        ]),
        actor: principal,
        approved_intent: None,
        input,
        idempotency_key: key.clone(),
        object_type: None,
        turn: DecisionTurn {
            id: key,
            now: host.logical_now(),
            world: World::Main,
            consumes: None,
        },
        trace: None,
    };
    let (result, commits) = match commit_action(host, catalog, &call, &Seeder) {
        Ok(ActionOutcome::Committed { .. }) => {
            let (synced_res, synced) =
                sync_post_stamp_fields(host, catalog, object_type, &protected, id, values)?;
            (synced_res, if synced { 2 } else { 1 })
        }
        Ok(ActionOutcome::Replayed { .. }) => {
            return Err(format!("seed {name}/{id}: replayed a fresh call key"));
        }
        Err(ActionRefusal::Decision(refusal)) => (Err(refusal), 0),
        Err(ActionRefusal::WriteModeFailed { .. }) => (
            Err(DecisionRefusal::ObjectExists {
                key: FactKey::new(name, id),
            }),
            0,
        ),
        Err(other) => {
            return Err(format!(
                "seed {name}/{id} via {}: {other}",
                creator.artifact_id
            ));
        }
    };
    Ok(Some(StampedSeedOutcome {
        before_commit,
        commits,
        result,
    }))
}

/// Applies non-protected, non-lifecycle synthesized properties (such as
/// receipt-bound fields omitted from a create action's input schema) onto a
/// freshly stamped object so guard-satisfying and guard-violating fixtures
/// hold the exact state the harness synthesized.
fn sync_post_stamp_fields<H: PackHost>(
    host: &mut H,
    catalog: &TypeCatalog<'_>,
    object_type: &ObjectTypeDef,
    protected: &[String],
    id: &str,
    values: &JsonObject,
) -> Result<(Seeded<H::Error>, bool), String> {
    if object_type.immutable {
        return Ok((Ok(()), false));
    }
    let name = object_type.name.as_str();
    let fact_key = FactKey::new(name, id);
    let state = host
        .load(&fact_key)
        .map_err(|err| format!("load seeded {name}/{id}: {err}"))?;
    let Some(stored) = state.values.as_ref() else {
        return Ok((Ok(()), false));
    };
    let immutable_state = object_type.lifecycles.iter().any(|lc| {
        stored
            .get(lc.property.as_str())
            .and_then(JsonValue::as_str)
            .is_some_and(|cur| lc.immutable.iter().any(|s| s == cur))
    });
    if immutable_state {
        return Ok((Ok(()), false));
    }
    let protected_set: BTreeSet<&str> = protected.iter().map(String::as_str).collect();
    let lifecycle_props: BTreeSet<&str> = object_type
        .lifecycles
        .iter()
        .map(|lc| lc.property.as_str())
        .collect();
    let key_props: BTreeSet<&str> = object_type
        .identity
        .iter()
        .flat_map(|spec| {
            spec.properties
                .iter()
                .map(norn_kernel::pack_mbt_support::PropertyId::as_str)
        })
        .collect();
    let mut changes = Vec::new();
    for (prop, val) in values {
        let prop_str = prop.as_str();
        if protected_set.contains(prop_str)
            || lifecycle_props.contains(prop_str)
            || key_props.contains(prop_str)
        {
            continue;
        }
        let current = stored.get(prop_str).unwrap_or(&JsonValue::Null);
        if current != val {
            changes.push(norn_kernel::pack_mbt_support::FactChange::Set {
                object_type: object_type.name.clone(),
                key: id.to_owned(),
                property: norn_kernel::pack_mbt_support::PropertyId(prop.clone()),
                value: val.clone(),
            });
        }
    }
    if changes.is_empty() {
        return Ok((Ok(()), false));
    }
    let slice =
        norn_kernel::load_slice(host, [fact_key]).map_err(|err| format!("load_slice: {err}"))?;
    let turn = DecisionTurn {
        id: format!("seed-sync-{name}-{id}-{}", host.ledger_len()),
        now: host.logical_now(),
        world: World::Main,
        consumes: None,
    };
    let output = norn_kernel::pack_mbt_support::DecisionOutput {
        facts: changes,
        links: Vec::new(),
        commands: Vec::new(),
        timers: Vec::new(),
    };
    let res = norn_kernel::commit_decision(host, catalog, &slice, &turn, &output).map(|_| ());
    let committed = res.is_ok();
    Ok((res, committed))
}

/// Arguments for [`try_fire_receipt_transition_action`].
pub(crate) struct ReceiptTransitionSpec<'a> {
    pub(crate) pack: &'a AdmittedPack,
    pub(crate) catalog: &'a TypeCatalog<'a>,
    pub(crate) object_type: &'a ObjectTypeDef,
    pub(crate) prop: &'a str,
    pub(crate) id: &'a str,
    pub(crate) transition_id: &'a str,
    pub(crate) turn_nonce: u64,
}

/// If `pack` declares a `fire_transition` action with `acceptReceipt` for
/// `(object_type, prop, transition_id)` and `host` supports seeding an
/// authenticated receipt, executes that transition through `commit_action`
/// (exercising real `RECEIPT-CONSUME-1` resolution and consumption during
/// lifecycle MBT) and returns the ledger length immediately before the action
/// commit. Returns `Ok(None)` when the transition is not receipt-bound or the
/// host declines receipt seeding.
pub(crate) fn try_fire_receipt_transition_action<H: PackHost>(
    host: &mut H,
    spec: &ReceiptTransitionSpec<'_>,
) -> Result<Option<usize>, String> {
    let ty_name = spec.object_type.name.as_str();
    let Some((admitted, object_id_field, binding)) = spec.pack.actions.iter().find_map(|action| {
        let Some(ActionEffectProgram::FireTransition {
            object_id_field,
            object_kind,
            lifecycle,
            transition,
            accept_receipt: Some(binding),
            ..
        }) = &action.root.effect_program
        else {
            return None;
        };
        (object_kind == ty_name
            && lifecycle.as_str() == spec.prop
            && transition.as_str() == spec.transition_id)
            .then_some((action, object_id_field.as_str(), binding))
    }) else {
        return Ok(None);
    };
    let stored = host
        .load(&FactKey::new(ty_name, spec.id))
        .map_err(|err| {
            format!(
                "load {ty_name}/{} before receipt transition: {err}",
                spec.id
            )
        })?
        .values;
    let synthesized = synthesize_object(spec.pack, spec.object_type, spec.id, spec.turn_nonce);
    let mut summary = JsonObject::new();
    for (target_prop, member) in &binding.result_bindings {
        let value = stored
            .as_ref()
            .and_then(|vals| vals.get(target_prop.as_str()))
            .filter(|val| !matches!(val, JsonValue::Null))
            .cloned()
            .or_else(|| synthesized.get(target_prop.as_str()).cloned());
        if let Some(value) = value {
            summary.insert(member.as_str().to_owned(), value);
        }
    }
    let Some(receipt_digest) =
        host.seed_accepted_receipt(spec.id, binding.manifest_digest.as_str(), summary)?
    else {
        return Ok(None);
    };
    let before = host.ledger_len();
    let key = format!(
        "mbt-receipt-tr-{}-{}-{}-{before}",
        spec.id, spec.transition_id, spec.turn_nonce
    );
    let input = JsonObject::from([
        (
            object_id_field.to_owned(),
            JsonValue::String(spec.id.to_owned()),
        ),
        (
            binding.reference_field.clone(),
            JsonValue::String(receipt_digest),
        ),
    ]);
    let call = ActionCall {
        action: &admitted.root,
        action_artifact_id: &admitted.artifact_id,
        action_version: &admitted.version,
        scope: BTreeMap::from([
            ("orgId".to_owned(), "mbt-org".to_owned()),
            ("environmentId".to_owned(), "mbt-env".to_owned()),
        ]),
        actor: "mbt-receipt-actor".to_owned(),
        approved_intent: None,
        input,
        idempotency_key: key.clone(),
        object_type: None,
        turn: DecisionTurn {
            id: key,
            now: host.logical_now(),
            world: World::Main,
            consumes: None,
        },
        trace: None,
    };
    match commit_action(host, spec.catalog, &call, &Seeder) {
        Ok(ActionOutcome::Committed { .. }) => Ok(Some(before)),
        Ok(ActionOutcome::Replayed { .. }) => Err(format!(
            "{ty_name}.{}.{}: receipt transition replayed a fresh key",
            spec.prop, spec.transition_id
        )),
        Err(err) => Err(format!(
            "{ty_name}.{}.{} via {}: {err}",
            spec.prop, spec.transition_id, admitted.artifact_id
        )),
    }
}

pub(crate) fn fill_missing_action_input_fields(
    schema: &BTreeMap<String, IrJsonValue>,
    values: &mut JsonObject,
    obj_id: &str,
    seq: u64,
) {
    let Some(props) = schema.get("properties").and_then(IrJsonValue::as_object) else {
        return;
    };
    for (name, prop_schema) in props {
        if values.contains_key(name) {
            continue;
        }
        let prop_obj = prop_schema.as_object();
        let is_decimal = prop_obj
            .and_then(|obj| obj.get("nornType"))
            .and_then(IrJsonValue::as_object)
            .and_then(|nt| nt.get("kind"))
            .and_then(IrJsonValue::as_string)
            == Some("decimal");
        let synthesized = if is_decimal {
            JsonValue::String("10.00".to_owned())
        } else {
            match prop_obj
                .and_then(|obj| obj.get("type"))
                .and_then(IrJsonValue::as_string)
            {
                Some("boolean") => JsonValue::Bool(true),
                Some("integer") => JsonValue::from(10_i64),
                Some("number") => JsonValue::String("10.00".to_owned()),
                Some(_) | None => JsonValue::String(format!("{name}-{obj_id}-{seq}")),
            }
        };
        values.insert(name.clone(), synthesized);
    }
}

pub(crate) use super::seed_precond::{encode_action_wire_input, ensure_unchanged, entity_id};

fn seed_create_link_targets<H: PackHost>(
    (pack, catalog): (&AdmittedPack, &TypeCatalog<'_>),
    admitted: &AdmittedAction,
    input: &JsonObject,
    host: &mut H,
    seq: u64,
    seeded_keys: &mut BTreeSet<(String, String)>,
    visiting: &mut BTreeSet<String>,
) -> Result<(), String> {
    for link in &admitted.root.create_links {
        if let Some(JsonValue::String(target_id)) = input.get(&link.target_id_field) {
            let target_ty_name = link.target_type.as_str();
            if seeded_keys.insert((target_ty_name.to_owned(), target_id.clone())) {
                seed_related_target_with_overrides(
                    (pack, catalog),
                    host,
                    (target_ty_name, target_id),
                    None,
                    &[],
                    seq,
                    visiting,
                )?;
            }
        }
    }
    Ok(())
}

pub(crate) fn seed_create_links_and_slice_targets<H: PackHost>(
    pack: &AdmittedPack,
    catalog: &TypeCatalog<'_>,
    admitted: &AdmittedAction,
    input: &mut JsonObject,
    host: &mut H,
    seq: u64,
) -> Result<(), String> {
    seed_create_links_and_slice_targets_with_visiting(
        pack,
        catalog,
        admitted,
        input,
        host,
        seq,
        &mut BTreeSet::new(),
    )
}

pub(super) fn seed_create_links_and_slice_targets_with_visiting<H: PackHost>(
    pack: &AdmittedPack,
    catalog: &TypeCatalog<'_>,
    admitted: &AdmittedAction,
    input: &mut JsonObject,
    host: &mut H,
    seq: u64,
    visiting: &mut BTreeSet<String>,
) -> Result<(), String> {
    let action_key = admitted.artifact_id.as_str().to_owned();
    if !visiting.insert(action_key.clone()) {
        return Err(format!(
            "cyclic creator seeding dependency involving action '{action_key}'"
        ));
    }
    let result = seed_action_dependencies(pack, catalog, admitted, input, host, seq, visiting);
    visiting.remove(&action_key);
    result
}

fn seed_action_dependencies<H: PackHost>(
    pack: &AdmittedPack,
    catalog: &TypeCatalog<'_>,
    admitted: &AdmittedAction,
    input: &mut JsonObject,
    host: &mut H,
    seq: u64,
    visiting: &mut BTreeSet<String>,
) -> Result<(), String> {
    super::seed_precond::prebind_input_literals_and_aggregates(admitted, input);
    let mut seeded_keys: BTreeSet<(String, String)> = BTreeSet::new();
    let mut seeded_slices: BTreeMap<String, FactKey> = BTreeMap::new();
    let desired_states =
        super::seed_precond::parse_slice_precondition_states(&admitted.root.preconditions);
    let overrides = super::seed_precond::slice_input_overrides(&admitted.root.preconditions, input);
    let self_slice = super::seed_precond::update_self_slice(admitted);
    let self_before_states = super::seed_precond::should_seed_self_before_states(
        pack,
        admitted,
        self_slice,
        input,
        &desired_states,
    );
    let deferred_self =
        self_slice.and_then(|(idx, can_defer)| (can_defer && !self_before_states).then_some(idx));

    if self_before_states && let Some((self_idx, _)) = self_slice {
        seed_self_via_creator_first(
            (pack, catalog),
            admitted,
            self_idx,
            input,
            host,
            seq,
            (&mut seeded_keys, &mut seeded_slices),
            visiting,
        )?;
    }

    let mut slice_ctx = SliceSeedCtx {
        pack,
        catalog,
        admitted,
        desired_states: &desired_states,
        overrides: &overrides,
        idx: 0,
        seq,
    };
    for idx in 0..admitted.root.slice.len() {
        if deferred_self == Some(idx)
            || (self_before_states && self_slice.is_some_and(|(s, _)| s == idx))
        {
            continue;
        }
        slice_ctx.idx = idx;
        seed_slice_entry(
            &slice_ctx,
            host,
            input,
            &mut seeded_keys,
            &mut seeded_slices,
            visiting,
        )?;
    }
    seed_create_link_targets(
        (pack, catalog),
        admitted,
        input,
        host,
        seq,
        &mut seeded_keys,
        visiting,
    )?;
    bind_input_to_preconditions(admitted, input, &seeded_slices, host)?;
    if let Some(idx) = deferred_self {
        slice_ctx.idx = idx;
        seed_slice_entry(
            &slice_ctx,
            host,
            input,
            &mut seeded_keys,
            &mut seeded_slices,
            visiting,
        )?;
        bind_input_to_preconditions(admitted, input, &seeded_slices, host)?;
    }
    super::seed_precond::seed_aggregate_members(
        pack, catalog, admitted, input, host, seq, visiting,
    )?;
    Ok(())
}

#[allow(
    clippy::too_many_arguments,
    reason = "seeds update_only target via create_only creator before advancing sibling slice states"
)]
fn seed_self_via_creator_first<H: PackHost>(
    (pack, catalog): (&AdmittedPack, &TypeCatalog<'_>),
    admitted: &AdmittedAction,
    self_idx: usize,
    input: &JsonObject,
    host: &mut H,
    seq: u64,
    (seeded_keys, seeded_slices): (
        &mut BTreeSet<(String, String)>,
        &mut BTreeMap<String, FactKey>,
    ),
    visiting: &mut BTreeSet<String>,
) -> Result<(), String> {
    let Some(spec) = admitted.root.slice.get(self_idx) else {
        return Ok(());
    };
    let Some(target_id) = resolve_slice_target_id(&spec.key, input, seeded_slices, host)? else {
        return Ok(());
    };
    let ty_name = spec.object_type.as_str();
    if super::seed_precond::seed_update_target_via_creator(
        pack, catalog, host, ty_name, &target_id, input, seq, visiting,
    )? {
        seeded_keys.insert((ty_name.to_owned(), target_id.clone()));
        seeded_slices.insert(spec.name.clone(), FactKey::new(ty_name, &target_id));
    }
    Ok(())
}

struct SliceSeedCtx<'a> {
    pack: &'a AdmittedPack,
    catalog: &'a TypeCatalog<'a>,
    admitted: &'a AdmittedAction,
    desired_states: &'a BTreeMap<String, (String, String)>,
    overrides: &'a BTreeMap<String, Vec<(String, JsonValue)>>,
    idx: usize,
    seq: u64,
}

fn seed_slice_entry<H: PackHost>(
    ctx: &SliceSeedCtx<'_>,
    host: &mut H,
    input: &JsonObject,
    seeded_keys: &mut BTreeSet<(String, String)>,
    seeded_slices: &mut BTreeMap<String, FactKey>,
    visiting: &mut BTreeSet<String>,
) -> Result<(), String> {
    let Some(slice_spec) = ctx.admitted.root.slice.get(ctx.idx) else {
        return Ok(());
    };
    let Some(target_id) = resolve_slice_target_id(&slice_spec.key, input, seeded_slices, host)?
    else {
        return Ok(());
    };
    let target_ty_name = slice_spec.object_type.as_str();
    if seeded_keys.insert((target_ty_name.to_owned(), target_id.clone())) {
        let slice_overrides = ctx
            .overrides
            .get(&slice_spec.name)
            .map_or(&[][..], Vec::as_slice);
        let desired_state = ctx.desired_states.get(&slice_spec.name);
        let direct = seed_related_target_with_overrides(
            (ctx.pack, ctx.catalog),
            host,
            (target_ty_name, &target_id),
            desired_state,
            slice_overrides,
            ctx.seq,
            visiting,
        );
        if let Err(err) = direct {
            if !super::seed_precond::seed_update_target_via_creator(
                ctx.pack,
                ctx.catalog,
                host,
                target_ty_name,
                &target_id,
                input,
                ctx.seq,
                visiting,
            )? {
                return Err(err);
            }
            if let Some((lc_prop, target_state)) = desired_state
                && let Some(target_ty) = ctx
                    .pack
                    .object_types
                    .iter()
                    .find(|ty| ty.name.as_str() == target_ty_name)
            {
                let loaded = host
                    .load(&FactKey::new(target_ty_name, &target_id))
                    .map_err(|load_err| format!("load {target_ty_name}/{target_id}: {load_err}"))?;
                super::seed_precond::walk_existing_object_to_state(
                    host,
                    ctx.catalog,
                    target_ty,
                    lc_prop,
                    &target_id,
                    loaded.values.as_ref(),
                    target_state,
                )?;
            }
        }
    }
    seeded_slices.insert(
        slice_spec.name.clone(),
        FactKey::new(target_ty_name, &target_id),
    );
    Ok(())
}

fn resolve_slice_target_id<H: PackHost>(
    key: &SliceKey,
    input: &JsonObject,
    seeded_slices: &BTreeMap<String, FactKey>,
    host: &H,
) -> Result<Option<String>, String> {
    match key {
        SliceKey::Property { from, property } if from == "input" => Ok(input
            .get(property.as_str())
            .and_then(JsonValue::as_str)
            .map(str::to_owned)),
        SliceKey::Property { from, property } => seeded_slices
            .get(from.as_str())
            .map(|parent| {
                host.load(parent)
                    .map_err(|err| format!("load {parent}: {err}"))
                    .map(|loaded| {
                        loaded
                            .values
                            .as_ref()
                            .and_then(|values| values.get(property.as_str()))
                            .and_then(JsonValue::as_str)
                            .map(str::to_owned)
                    })
            })
            .transpose()
            .map(Option::flatten),
        SliceKey::Parameter { .. }
        | SliceKey::TriggerObject
        | SliceKey::TriggerBefore
        | SliceKey::TriggerAfter
        | SliceKey::TriggerChanges
        | SliceKey::Link { .. }
        | SliceKey::Predicate { .. } => Ok(None),
    }
}

/// Bind the input to what the preconditions compare it with, once the slice
/// targets exist: `input.X == slice.S.P` takes the seeded target's value, and
/// `input.X == <literal>` the literal (a unit or currency that must match the
/// target's, a cumulative quantity that starts at zero).
fn bind_input_to_preconditions<H: PackHost>(
    admitted: &AdmittedAction,
    input: &mut JsonObject,
    seeded_slices: &BTreeMap<String, FactKey>,
    host: &H,
) -> Result<(), String> {
    for (raw_lhs, raw_rhs) in
        super::seed_precond::precondition_equalities(&admitted.root.preconditions)
    {
        let lhs = super::seed_precond::unwrap_operand(&raw_lhs);
        let rhs = super::seed_precond::unwrap_operand(&raw_rhs);
        // A precondition rooted at the input names its fields bare (`line_id == null`).
        let bare = |side: &str| {
            !side.is_empty()
                && side
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
                && super::seed_precond::literal(side).is_none()
        };
        let (field, other) = match (
            lhs.strip_prefix("input.")
                .filter(|f| super::seed_precond::is_plain_field(f)),
            rhs.strip_prefix("input.")
                .filter(|f| super::seed_precond::is_plain_field(f)),
        ) {
            (Some(field), _) => (field.to_owned(), rhs),
            (None, Some(field)) => (field.to_owned(), lhs),
            (None, None) if bare(lhs) && super::seed_precond::literal(rhs).is_some() => {
                (lhs.to_owned(), rhs)
            }
            (None, None) => continue,
        };
        let value = if let Some(rest) = other.strip_prefix("slice.") {
            let mut parts = rest.split('.');
            let (Some(slice_name), Some(prop_name)) = (parts.next(), parts.next()) else {
                continue;
            };
            let Some(target) = seeded_slices.get(slice_name) else {
                continue;
            };
            host.load(target)
                .map_err(|err| format!("load {target}: {err}"))?
                .values
                .and_then(|values| values.get(prop_name).cloned())
        } else {
            super::seed_precond::literal(other)
        };
        if let Some(value) = value {
            input.insert(field, value);
        }
    }
    Ok(())
}

fn seed_related_target_with_overrides<H: PackHost>(
    (pack, catalog): (&AdmittedPack, &TypeCatalog<'_>),
    host: &mut H,
    (target_ty_name, target_id): (&str, &str),
    desired_state: Option<&(String, String)>,
    overrides: &[(String, JsonValue)],
    seq: u64,
    visiting: &mut BTreeSet<String>,
) -> Result<(), String> {
    let existing = FactKey::new(target_ty_name, target_id);
    let loaded = host
        .load(&existing)
        .map_err(|err| format!("load {existing}: {err}"))?;
    let target_ty = pack
        .object_types
        .iter()
        .find(|ty| ty.name.as_str() == target_ty_name);
    if loaded.exists() {
        if let (Some((lc_prop, target_state)), Some(ty)) = (desired_state, target_ty) {
            super::seed_precond::walk_existing_object_to_state(
                host,
                catalog,
                ty,
                lc_prop,
                target_id,
                loaded.values.as_ref(),
                target_state,
            )?;
        }
        return Ok(());
    }
    let target_ty = target_ty
        .ok_or_else(|| format!("Cedar fixture: related type '{target_ty_name}' not in pack"))?;
    if let Some((lc_prop, target_state)) = desired_state
        && let Some(lc) = catalog
            .lifecycles(&target_ty.name)
            .into_values()
            .find(|l| l.property.as_str() == lc_prop)
        && let Some((init_state, prefix)) = bfs_paths_to_states(&lc).remove(target_state)
    {
        let guards = collect_prefix_guards(&lc, &prefix);
        let mut vals = synthesize_guard_satisfying(pack, target_ty, &lc, &guards, target_id, seq);
        vals.insert(lc_prop.clone(), JsonValue::String(init_state));
        super::seed_precond::apply_safe_overrides(pack, target_ty, &mut vals, overrides);
        return seed_and_walk_object_with_visiting(
            host,
            SeedWalkSpec {
                pack,
                catalog,
                object_type: target_ty,
                prop: lc_prop,
                id: target_id,
                values: vals,
                path: &prefix,
            },
            visiting,
        );
    }
    let mut vals = synthesize_object(pack, target_ty, target_id, seq);
    super::seed_precond::apply_safe_overrides(pack, target_ty, &mut vals, overrides);
    if let Some(created) = seed_stamped_with_visiting(
        host,
        (pack, catalog),
        target_ty,
        target_id,
        &vals,
        seq,
        visiting,
    )? {
        return created
            .result
            .map_err(|err| format!("Cedar fixture: seed {target_ty_name}: {err}"));
    }
    let mut graph = collect_required_link_graph(pack, target_ty, &existing, seq)?;
    stamp_link_targets_with_visiting(
        host,
        (pack, catalog),
        &mut graph.setup_writes,
        seq,
        visiting,
    )?;
    graph.setup_writes.push(FactWrite {
        key: existing,
        expected: FactVersion::ABSENT,
        mutation: FactMutation::Put { values: vals },
    });
    graph.setup_links.extend(graph.direct_links);
    host.commit(CellCommit {
        writes: graph.setup_writes,
        links: graph.setup_links,
        ..CellCommit::empty()
    })
    .map(|_| ())
    .map_err(|err| format!("Cedar fixture: seed related {target_ty_name}/{target_id}: {err}"))
}

/// ACTOR-STAMP-1 for required-link targets: each fixture write `writes` would
/// make directly of a type with protected creators is made by its governed
/// create instead (or skipped when the target already exists), and removed
/// from `writes`; every other write is kept for the direct fixture commit.
pub(crate) fn stamp_link_targets<H: PackHost>(
    host: &mut H,
    pack: &AdmittedPack,
    catalog: &TypeCatalog<'_>,
    writes: &mut Vec<FactWrite>,
    seq: u64,
) -> Result<(), String> {
    stamp_link_targets_with_visiting(host, (pack, catalog), writes, seq, &mut BTreeSet::new())
}

pub(crate) fn stamp_link_targets_with_visiting<H: PackHost>(
    host: &mut H,
    (pack, catalog): (&AdmittedPack, &TypeCatalog<'_>),
    writes: &mut Vec<FactWrite>,
    seq: u64,
    visiting: &mut BTreeSet<String>,
) -> Result<(), String> {
    let mut kept = Vec::new();
    for write in std::mem::take(writes) {
        let protected_type = pack.object_types.iter().find(|ty| {
            ty.name == write.key.object_type && !protected_properties(pack, ty).is_empty()
        });
        let (Some(object_type), FactMutation::Put { values }) = (protected_type, &write.mutation)
        else {
            kept.push(write);
            continue;
        };
        if host
            .load(&write.key)
            .map_err(|err| format!("load {}: {err}", write.key))?
            .exists()
        {
            continue;
        }
        let key = write.key.key.clone();
        match seed_stamped_with_visiting(
            host,
            (pack, catalog),
            object_type,
            &key,
            values,
            seq,
            visiting,
        )? {
            Some(StampedSeedOutcome {
                result: Ok(()) | Err(DecisionRefusal::ObjectExists { .. }),
                ..
            }) => {}
            Some(StampedSeedOutcome {
                result: Err(refusal),
                ..
            }) => return Err(format!("seed {}: {refusal}", write.key)),
            None => kept.push(write),
        }
    }
    *writes = kept;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::seed_precond::{parse_slice_precondition_states, precondition_equalities};
    use norn_kernel::pack_mbt_support::ZenExpression;

    #[test]
    fn precondition_equalities_handles_quotes_parens_and_inequality() {
        let exprs = [ZenExpression(
            "(slice.a.status == 'open and ready' or slice.a.status == 'draft') \
             and input.tag == 'a == b' && input.other != 'skip' \
             && (input.x == 'ok' && input.y == 'yes')"
                .to_owned(),
        )];
        let pairs = precondition_equalities(&exprs);
        assert_eq!(
            pairs,
            vec![
                ("slice.a.status".to_owned(), "'open and ready'".to_owned()),
                ("input.tag".to_owned(), "'a == b'".to_owned()),
                ("input.x".to_owned(), "'ok'".to_owned()),
                ("input.y".to_owned(), "'yes'".to_owned()),
            ]
        );
        let states = parse_slice_precondition_states(&exprs);
        assert_eq!(
            states.get("a"),
            Some(&("status".to_owned(), "open and ready".to_owned()))
        );
    }
}
