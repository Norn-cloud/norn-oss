//! ACTOR-STAMP-1 seeding: creates types with protected properties via their governed `create_only` action.

use std::collections::{BTreeMap, BTreeSet};

use norn_kernel::cell_host::{FactKey, FactMutation, FactWrite, JsonObject, JsonValue};
use norn_kernel::pack_mbt_support::{
    ActionEffectProgram, FactChange, IrJsonValue, ObjectTypeDef, PropertyId, SliceKey,
    UpsertWriteMode,
};
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionDenial, ActionOutcome, ActionReadAuthzRequest,
    ActionReadTypeAuthzRequest, ActionRefusal, DecisionRefusal, TypeCatalog, commit_action,
};

use super::driver::{LawMode, collect_prefix_guards, seed_and_walk};
use super::seed_precond::{
    PrecondOperand, apply_safe_overrides, prebind_input_literals_and_aggregates,
    precondition_equalities, seed_aggregate_members, seed_update_target_via_creator,
    should_seed_self_before_states, slice_input_overrides, update_self_slice,
    walk_existing_object_to_state,
};
pub(crate) use super::seed_precond::{encode_action_wire_input, ensure_unchanged, entity_id};
use super::synth::{collect_required_link_graph, synthesize_guard_satisfying, synthesize_object};
use super::{
    AdmittedAction, AdmittedPack, PackEnv, PackHost, action_call, bail, bfs_from, commit_facts,
    commit_graph, ensure, identity_props, is_decimal_schema_prop, load_err, mbt_scope, prop_map,
    strip_server_derived,
};

pub(crate) type Seeded<X> = Result<(), DecisionRefusal<X>>;

pub(crate) struct StampedSeedOutcome<X> {
    pub(crate) before_commit: usize,
    pub(crate) commits: usize,
    pub(crate) result: Seeded<X>,
}

const SEED_PRINCIPAL: &str = "mbt-seed-creator";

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

pub(crate) fn protected_properties(pack: &AdmittedPack, ty: &ObjectTypeDef) -> Vec<String> {
    super::object_type_ancestors(pack, ty)
        .into_iter()
        .flat_map(|d| d.properties.iter().filter(|p| p.protected))
        .map(|p| p.id.as_str().to_owned())
        .collect()
}

fn stamping_creator<'p>(
    pack: &'p AdmittedPack,
    ty: &ObjectTypeDef,
    prot: &[String],
) -> Option<&'p AdmittedAction> {
    pack.actions.iter().find(|a| {
        matches!(
            &a.root.effect_program,
            Some(ActionEffectProgram::UpsertInputObject { object_kind, write_mode: UpsertWriteMode::CreateOnly, .. })
                if object_kind == ty.name.as_str()
        ) && {
            let stamped = a.root.actor_stamped_fields();
            prot.iter().all(|p| stamped.contains(p))
        }
    })
}

pub(crate) fn seed_stamped<H: PackHost>(
    host: &mut H,
    env: PackEnv<'_>,
    ty: &ObjectTypeDef,
    id: &str,
    values: &JsonObject,
    seq: u64,
    visiting: &mut BTreeSet<String>,
) -> Result<Option<StampedSeedOutcome<H::Error>>, String> {
    let prot = protected_properties(env.pack, ty);
    if prot.is_empty() {
        return Ok(None);
    }
    let name = ty.name.as_str();
    let creator = stamping_creator(env.pack, ty, &prot).ok_or_else(|| {
        format!(
            "{name} has protected properties {prot:?}, but no create_only action stamps them all"
        )
    })?;
    let Some(ActionEffectProgram::UpsertInputObject {
        object_id_field, ..
    }) = &creator.root.effect_program
    else {
        bail!("{}: not an upsert", creator.artifact_id);
    };
    let principal = prot
        .first()
        .and_then(|p| values.get(p)?.as_str())
        .unwrap_or(SEED_PRINCIPAL)
        .to_owned();
    let mut input = values.clone();
    input.insert(object_id_field.clone(), JsonValue::String(id.to_owned()));
    fill_missing_action_input_fields(&creator.root.input_schema, &mut input, id, seq);
    seed_create_links_and_slice_targets(env, creator, &mut input, host, seq, visiting)?;
    encode_action_wire_input(&creator.root.input_schema, &mut input);
    strip_server_derived(&creator.root, &mut input);
    let before = host.ledger_len();
    let key = format!("seed-{name}-{id}-{before}");
    let call = action_call(
        creator,
        mbt_scope(),
        principal,
        input,
        (key.clone(), key),
        host.logical_now(),
    );
    let (result, commits) = match commit_action(host, env.catalog, &call, &Seeder) {
        Ok(ActionOutcome::Committed { .. }) => {
            let (res, synced) = sync_post_stamp_fields(host, env.catalog, ty, &prot, id, values)?;
            (res, if synced { 2 } else { 1 })
        }
        Ok(ActionOutcome::Replayed { .. }) => bail!("seed {name}/{id}: replayed a fresh call key"),
        Err(ActionRefusal::Decision(r)) => (Err(r), 0),
        Err(ActionRefusal::WriteModeFailed { .. }) => (
            Err(DecisionRefusal::ObjectExists {
                key: FactKey::new(name, id),
            }),
            0,
        ),
        Err(other) => bail!("seed {name}/{id} via {}: {other}", creator.artifact_id),
    };
    Ok(Some(StampedSeedOutcome {
        before_commit: before,
        commits,
        result,
    }))
}

fn sync_post_stamp_fields<H: PackHost>(
    host: &mut H,
    catalog: &TypeCatalog<'_>,
    ty: &ObjectTypeDef,
    protected: &[String],
    id: &str,
    values: &JsonObject,
) -> Result<(Seeded<H::Error>, bool), String> {
    if ty.immutable {
        return Ok((Ok(()), false));
    }
    let name = ty.name.as_str();
    let key = FactKey::new(name, id);
    let state = load_err(host, &key)?;
    let Some(stored) = state.values.as_ref() else {
        return Ok((Ok(()), false));
    };
    let imm = ty.lifecycles.iter().any(|lc| {
        stored
            .get(lc.property.as_str())
            .and_then(JsonValue::as_str)
            .is_some_and(|cur| lc.immutable.iter().any(|s| s == cur))
    });
    if imm {
        return Ok((Ok(()), false));
    }
    let skip: BTreeSet<&str> = protected
        .iter()
        .map(String::as_str)
        .chain(ty.lifecycles.iter().map(|lc| lc.property.as_str()))
        .chain(identity_props(ty))
        .collect();
    let changes: Vec<_> = values
        .iter()
        .filter(|(p, v)| {
            !skip.contains(p.as_str()) && stored.get(p.as_str()).unwrap_or(&JsonValue::Null) != *v
        })
        .map(|(p, v)| FactChange::Set {
            object_type: ty.name.clone(),
            key: id.into(),
            property: PropertyId(p.clone()),
            value: v.clone(),
        })
        .collect();
    if changes.is_empty() {
        return Ok((Ok(()), false));
    }
    let res = commit_facts(
        host,
        catalog,
        key,
        changes,
        format!("seed-sync-{name}-{id}-{}", host.ledger_len()),
    );
    let ok = res.is_ok();
    Ok((res, ok))
}

pub(crate) fn try_fire_receipt_transition_action<H: PackHost>(
    host: &mut H,
    env: PackEnv<'_>,
    ty: &ObjectTypeDef,
    (prop, id, tr_id): (&str, &str, &str),
    turn_nonce: u64,
) -> Result<Option<usize>, String> {
    let ty_name = ty.name.as_str();
    let Some((admitted, id_field, binding)) = env.pack.actions.iter().find_map(|a| {
        let Some(ActionEffectProgram::FireTransition {
            object_id_field,
            object_kind,
            lifecycle,
            transition,
            accept_receipt: Some(b),
            ..
        }) = &a.root.effect_program
        else {
            return None;
        };
        (object_kind == ty_name && lifecycle.as_str() == prop && transition.as_str() == tr_id)
            .then_some((a, object_id_field.as_str(), b))
    }) else {
        return Ok(None);
    };
    let stored = load_err(host, &FactKey::new(ty_name, id))?.values;
    let synth = synthesize_object(env.pack, ty, id, turn_nonce);
    let summary = binding
        .result_bindings
        .iter()
        .filter_map(|(tp, m)| {
            let v = stored
                .as_ref()
                .and_then(|vals| vals.get(tp.as_str()))
                .filter(|v| !matches!(v, JsonValue::Null))
                .cloned()
                .or_else(|| synth.get(tp.as_str()).cloned())?;
            Some((m.as_str().to_owned(), v))
        })
        .collect();
    let Some(digest) = host.seed_accepted_receipt(id, binding.manifest_digest.as_str(), summary)?
    else {
        return Ok(None);
    };
    let before = host.ledger_len();
    let key = format!("mbt-receipt-tr-{id}-{tr_id}-{turn_nonce}-{before}");
    let input = JsonObject::from([
        (id_field.to_owned(), JsonValue::String(id.into())),
        (binding.reference_field.clone(), JsonValue::String(digest)),
    ]);
    let call = action_call(
        admitted,
        mbt_scope(),
        "mbt-receipt-actor".into(),
        input,
        (key.clone(), key),
        host.logical_now(),
    );
    match commit_action(host, env.catalog, &call, &Seeder) {
        Ok(ActionOutcome::Committed { .. }) => Ok(Some(before)),
        Ok(ActionOutcome::Replayed { .. }) => {
            bail!("{ty_name}.{prop}.{tr_id}: receipt transition replayed a fresh key")
        }
        Err(err) => bail!(
            "{ty_name}.{prop}.{tr_id} via {}: {err}",
            admitted.artifact_id
        ),
    }
}

pub(crate) fn fill_missing_action_input_fields(
    schema: &BTreeMap<String, IrJsonValue>,
    values: &mut JsonObject,
    obj_id: &str,
    seq: u64,
) {
    let Some(props) = prop_map(schema) else {
        return;
    };
    for (name, ps) in props {
        if values.contains_key(name) {
            continue;
        }
        let synth = if is_decimal_schema_prop(ps) {
            JsonValue::String("10.00".into())
        } else {
            match ps.as_object().and_then(|o| o.get("type")?.as_string()) {
                Some("boolean") => JsonValue::Bool(true),
                Some("integer") => JsonValue::from(10_i64),
                Some("number") => JsonValue::String("10.00".into()),
                Some(_) | None => JsonValue::String(format!("{name}-{obj_id}-{seq}")),
            }
        };
        values.insert(name.clone(), synth);
    }
}

pub(crate) fn seed_create_links_and_slice_targets<H: PackHost>(
    env: PackEnv<'_>,
    admitted: &AdmittedAction,
    input: &mut JsonObject,
    host: &mut H,
    seq: u64,
    visiting: &mut BTreeSet<String>,
) -> Result<(), String> {
    let key = admitted.artifact_id.clone();
    ensure!(
        visiting.insert(key.clone()),
        "cyclic creator seeding dependency involving action '{key}'"
    );
    let res = seed_action_deps(env, admitted, input, host, seq, visiting);
    visiting.remove(&key);
    res
}

struct SeedState<'a> {
    env: PackEnv<'a>,
    admitted: &'a AdmittedAction,
    desired: BTreeMap<String, (String, String)>,
    overrides: BTreeMap<String, Vec<(String, JsonValue)>>,
    seeded_keys: BTreeSet<(String, String)>,
    seeded_slices: BTreeMap<String, FactKey>,
    seq: u64,
}

fn seed_action_deps<H: PackHost>(
    env: PackEnv<'_>,
    admitted: &AdmittedAction,
    input: &mut JsonObject,
    host: &mut H,
    seq: u64,
    visiting: &mut BTreeSet<String>,
) -> Result<(), String> {
    prebind_input_literals_and_aggregates(admitted, input);
    let desired =
        super::seed_precond::parse_slice_precondition_states(&admitted.root.preconditions);
    let overrides = slice_input_overrides(&admitted.root.preconditions, input);
    let self_slice = update_self_slice(admitted);
    let self_first =
        should_seed_self_before_states(env.pack, admitted, self_slice, input, &desired);
    let deferred = self_slice.and_then(|(idx, defer)| (defer && !self_first).then_some(idx));
    let mut st = SeedState {
        env,
        admitted,
        desired,
        overrides,
        seeded_keys: BTreeSet::new(),
        seeded_slices: BTreeMap::new(),
        seq,
    };
    if self_first && let Some((idx, _)) = self_slice {
        seed_self_via_creator_first(&mut st, idx, input, host, visiting)?;
    }
    for idx in 0..admitted.root.slice.len() {
        if deferred == Some(idx) || (self_first && self_slice.is_some_and(|(s, _)| s == idx)) {
            continue;
        }
        seed_slice_entry(&mut st, idx, host, input, visiting)?;
    }
    for link in &admitted.root.create_links {
        if let Some(JsonValue::String(tid)) = input.get(&link.target_id_field) {
            let tty = link.target_type.as_str();
            if st.seeded_keys.insert((tty.to_owned(), tid.clone())) {
                seed_related_target(env, host, (tty, tid), None, &[], seq, visiting)?;
            }
        }
    }
    bind_input_to_preconditions(admitted, input, &st.seeded_slices, host)?;
    if let Some(idx) = deferred {
        seed_slice_entry(&mut st, idx, host, input, visiting)?;
        bind_input_to_preconditions(admitted, input, &st.seeded_slices, host)?;
    }
    seed_aggregate_members(env, admitted, input, host, seq, visiting)
}

fn seed_self_via_creator_first<H: PackHost>(
    st: &mut SeedState<'_>,
    idx: usize,
    input: &JsonObject,
    host: &mut H,
    visiting: &mut BTreeSet<String>,
) -> Result<(), String> {
    let Some(spec) = st.admitted.root.slice.get(idx) else {
        return Ok(());
    };
    let Some(tid) = resolve_slice_target_id(&spec.key, input, &st.seeded_slices, host)? else {
        return Ok(());
    };
    let ty = spec.object_type.as_str();
    if seed_update_target_via_creator(st.env, host, (ty, &tid), input, st.seq, visiting)? {
        st.seeded_keys.insert((ty.to_owned(), tid.clone()));
        st.seeded_slices
            .insert(spec.name.clone(), FactKey::new(ty, &tid));
    }
    Ok(())
}

fn seed_slice_entry<H: PackHost>(
    st: &mut SeedState<'_>,
    idx: usize,
    host: &mut H,
    input: &JsonObject,
    visiting: &mut BTreeSet<String>,
) -> Result<(), String> {
    let Some(spec) = st.admitted.root.slice.get(idx) else {
        return Ok(());
    };
    let Some(tid) = resolve_slice_target_id(&spec.key, input, &st.seeded_slices, host)? else {
        return Ok(());
    };
    let ty = spec.object_type.as_str();
    if st.seeded_keys.insert((ty.to_owned(), tid.clone())) {
        let ovs = st.overrides.get(&spec.name).map_or(&[][..], Vec::as_slice);
        let desired = st.desired.get(&spec.name);
        if let Err(err) =
            seed_related_target(st.env, host, (ty, &tid), desired, ovs, st.seq, visiting)
        {
            if !seed_update_target_via_creator(st.env, host, (ty, &tid), input, st.seq, visiting)? {
                return Err(err);
            }
            if let Some((lc_prop, state)) = desired
                && let Some(tty) = st.env.pack.object_type(ty)
            {
                let loaded = load_err(host, &FactKey::new(ty, &tid))?;
                walk_existing_object_to_state(
                    host,
                    st.env.catalog,
                    tty,
                    (lc_prop, &tid, state),
                    loaded.values.as_ref(),
                )?;
            }
        }
    }
    st.seeded_slices
        .insert(spec.name.clone(), FactKey::new(ty, &tid));
    Ok(())
}

fn resolve_slice_target_id<H: PackHost>(
    key: &SliceKey,
    input: &JsonObject,
    seeded: &BTreeMap<String, FactKey>,
    host: &H,
) -> Result<Option<String>, String> {
    let SliceKey::Property { from, property } = key else {
        return Ok(None);
    };
    if from == "input" {
        return Ok(input
            .get(property.as_str())
            .and_then(JsonValue::as_str)
            .map(str::to_owned));
    }
    let Some(parent) = seeded.get(from.as_str()) else {
        return Ok(None);
    };
    let loaded = load_err(host, parent)?;
    Ok(loaded
        .values
        .as_ref()
        .and_then(|v| v.get(property.as_str())?.as_str())
        .map(str::to_owned))
}

fn bind_input_to_preconditions<H: PackHost>(
    admitted: &AdmittedAction,
    input: &mut JsonObject,
    seeded: &BTreeMap<String, FactKey>,
    host: &H,
) -> Result<(), String> {
    for (lhs, rhs) in precondition_equalities(&admitted.root.preconditions) {
        let ((PrecondOperand::InputField(f), other) | (other, PrecondOperand::InputField(f))) =
            (lhs, rhs)
        else {
            continue;
        };
        let value = match other {
            PrecondOperand::SliceProp { slice, prop } => {
                let Some(target) = seeded.get(&slice) else {
                    continue;
                };
                load_err(host, target)?
                    .values
                    .and_then(|v| v.get(&prop).cloned())
            }
            PrecondOperand::Literal(lit) => Some(lit),
            PrecondOperand::InputField(_)
            | PrecondOperand::Aggregate(_)
            | PrecondOperand::MulInput(_) => None,
        };
        if let Some(v) = value {
            input.insert(f, v);
        }
    }
    Ok(())
}

fn seed_related_target<H: PackHost>(
    env: PackEnv<'_>,
    host: &mut H,
    (ty_name, tid): (&str, &str),
    desired: Option<&(String, String)>,
    overrides: &[(String, JsonValue)],
    seq: u64,
    visiting: &mut BTreeSet<String>,
) -> Result<(), String> {
    let existing = FactKey::new(ty_name, tid);
    let loaded = load_err(host, &existing)?;
    let target_ty = env.pack.object_type(ty_name);
    if loaded.exists() {
        if let (Some((lc_prop, state)), Some(ty)) = (desired, target_ty) {
            walk_existing_object_to_state(
                host,
                env.catalog,
                ty,
                (lc_prop, tid, state),
                loaded.values.as_ref(),
            )?;
        }
        return Ok(());
    }
    let ty =
        target_ty.ok_or_else(|| format!("Cedar fixture: related type '{ty_name}' not in pack"))?;
    if let Some((lc_prop, state)) = desired
        && let Some(lc) = env
            .catalog
            .lifecycles(&ty.name)
            .into_values()
            .find(|l| l.property.as_str() == lc_prop)
        && let Some((init, prefix)) = bfs_from(&lc, &lc.initial).remove(state)
    {
        let guards = collect_prefix_guards(&lc, &prefix);
        let mut vals = synthesize_guard_satisfying(env.pack, ty, &lc, &guards, tid, seq);
        vals.insert(lc_prop.clone(), JsonValue::String(init));
        apply_safe_overrides(env.pack, ty, &mut vals, overrides);
        seed_and_walk(
            host,
            env,
            (ty, lc_prop, tid),
            vals,
            &prefix,
            LawMode::Strict,
            visiting,
        )?;
        return Ok(());
    }
    let mut vals = synthesize_object(env.pack, ty, tid, seq);
    apply_safe_overrides(env.pack, ty, &mut vals, overrides);
    if let Some(created) = seed_stamped(host, env, ty, tid, &vals, seq, visiting)? {
        return created
            .result
            .map_err(|e| format!("Cedar fixture: seed {ty_name}: {e}"));
    }
    let mut graph = collect_required_link_graph(env.pack, ty, &existing, seq)?;
    stamp_link_targets(host, env, &mut graph.setup_writes, seq, visiting)?;
    commit_graph(host, graph, existing, vals, Vec::new())
        .map(|_| ())
        .map_err(|e| format!("Cedar fixture: seed related {ty_name}/{tid}: {e}"))
}

pub(crate) fn stamp_link_targets<H: PackHost>(
    host: &mut H,
    env: PackEnv<'_>,
    writes: &mut Vec<FactWrite>,
    seq: u64,
    visiting: &mut BTreeSet<String>,
) -> Result<(), String> {
    let mut kept = Vec::new();
    for write in std::mem::take(writes) {
        let prot_ty = env.pack.object_types.iter().find(|t| {
            t.name == write.key.object_type && !protected_properties(env.pack, t).is_empty()
        });
        let (Some(ty), FactMutation::Put { values }) = (prot_ty, &write.mutation) else {
            kept.push(write);
            continue;
        };
        if load_err(host, &write.key)?.exists() {
            continue;
        }
        let key = write.key.key.clone();
        match seed_stamped(host, env, ty, &key, values, seq, visiting)? {
            Some(StampedSeedOutcome {
                result: Ok(()) | Err(DecisionRefusal::ObjectExists { .. }),
                ..
            }) => {}
            Some(StampedSeedOutcome { result: Err(r), .. }) => bail!("seed {}: {r}", write.key),
            None => kept.push(write),
        }
    }
    *writes = kept;
    Ok(())
}
