use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, OnceLock};

use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_core::{CoreEnv, Date, Value};
use norn_ir::v2::claims::BindingMode;
use norn_ir::v2::core::ReadSource;
use norn_ir::v2::idx::{Idx, ValueId};
use norn_ir::v2::label::{ImplicitRead, LabelSet};
use norn_ir::{JsonValue, MarkingIr, PropertyId, RefusalReason, RuntimeValue};

use crate::cell_host::{
    CellCommit, CellHost, FactExpectation, FactKey, FactMutation, FactWrite, JsonObject,
    LinkReadExpectation,
};
use crate::commit::{CanonicalKey, CommitModel, KeyScope};
use crate::decision_commit::{DecisionRefusal, FactEvent, TypeCatalog};
use crate::refusal::{Refusal, RefusalCategory};

use super::approval::{PreparedCommit, PreparedIntent, bind_approved_intent};
pub use super::types::CONFIDENTIAL_REFUSED_EFFECT;
use super::types::{
    ACTION_CALL_TYPE, ActionAuthorizer, ActionCall, ActionCallRecord, ActionOutcome, ActionRefusal,
};
use super::v2_commit::{V2Admitted, V2CommitPlan, V2Stop, WriteLaw};
use super::v2_labels::{HostSnapshot, LabelRefusal};
use vacant::Vacant;

#[path = "v2_agg_rev.rs"]
mod agg_rev;
#[path = "v2_authority.rs"]
mod authority;
#[path = "v2_change.rs"]
mod change;
#[path = "v2_confidential.rs"]
mod confidential;
#[path = "v2_effects.rs"]
pub(crate) mod effects;
#[path = "v2_mandate.rs"]
mod mandate;
#[path = "resolve.rs"]
pub mod resolve;
#[path = "review.rs"]
pub mod review;
#[path = "v2_rules.rs"]
mod rules;

#[path = "v2_inherit.rs"]
mod inherit;

#[path = "v2_beyond.rs"]
mod beyond;

#[path = "v2_bind.rs"]
mod bind;

#[path = "v2_lineage.rs"]
mod lineage;

#[path = "v2_sources.rs"]
mod sources;

#[path = "v2_owned_rows.rs"]
mod owned;

#[path = "v2_stored.rs"]
mod stored;

#[path = "v2_transitions.rs"]
mod transitions;

#[path = "v2_seen.rs"]
pub mod seen;

#[path = "v2_values.rs"]
pub(crate) mod values;

#[path = "v2_saved_input.rs"]
mod saved_input;

#[path = "v2_saved_record.rs"]
mod saved_record;

#[path = "v2_vacant.rs"]
mod vacant;

use bind::{
    Gate, claims, inputs, is_unavailable, produced_links, record, resolve_clearance, shape,
    split_input, unused_ids,
};
pub use bind::{claim_key, legacy_family_claim_keys};
use resolve::{
    Attempt, Attempted, CallSlot, Caller, Holding, LostRace, NamedRequest, Request, Resolved,
};
use rules::{
    ActionExt, LinkLog, RefusalDecl, Rule, Snapshot, View, admit, liveness_path, summarize,
};
pub use rules::{LawTable, V2NoOverlap, V2Policy, V2Setting};
pub use saved_input::{
    FilledFields, SavedInputFlow, SavedInputPolicy, SavedProtection, SavedSources,
    saved_call_protections,
};
pub use saved_record::SavedRecord;
pub use sources::{ResultSources, SourceRecord, UnreachedPath, source_markings};
use transitions::{authorized, stored_states, transitions};
use values::{decode, runtime};

pub const V2_EXTENSION: &str = "norn.v2/1.0.0";
use norn_core::fuel::V2_RULE_FUEL as FUEL_BUDGET;

#[must_use]
pub fn declares_v2(call: &ActionCall<'_>) -> bool {
    call.action.effect_program.is_none()
        && call.action.synchronous_rule.is_none()
        && call
            .action
            .extensions
            .as_ref()
            .and_then(|ext| ext.get(V2_EXTENSION))
            .is_some_and(
                |ext| matches!(ext, JsonValue::Object(decl) if decl.contains_key("action")),
            )
}

struct Bound {
    name: String,
    mode: BindingMode,
    key: FactKey,
    state: stored::Stored,
}

impl Bound {
    fn settled<'a>(
        &'a self,
        pending: &'a BTreeMap<FactKey, JsonObject>,
        property: &str,
    ) -> Option<&'a RuntimeValue> {
        self.state.settles(property);
        pending
            .get(&self.key)
            .or_else(|| self.state.carried())?
            .get(property)
    }
}

type Refused<X> = ActionRefusal<X>;

struct V2AttemptContext<'a> {
    review: Option<&'a review::Admission<'a>>,
    raw: &'a JsonValue,
    ext: &'a ActionExt,
    clauses: &'a effects::Clauses,
    policy: &'a V2Policy,
    ids: &'a BTreeMap<String, String>,
    input: &'a JsonObject,
    inputs: &'a BTreeMap<String, Value>,
    has_series: bool,
    gate: &'a Gate<'a>,
    labels: &'a LabelCatalog,
    clearance: &'a LabelSet,
    declassify_clearance: &'a LabelSet,
    outcome_label: Option<LabelSet>,
    outcome_clearance: confidential::OutcomeClearance,
    slot: &'a CallSlot,
    today: Date,
}

const V2_ACTION_CACHE_CAP: usize = 128;
const LABEL_CATALOG_CACHE_CAP: usize = 64;

struct CompiledV2Action {
    ext: ActionExt,
    clauses: effects::Clauses,
}

struct AdmittedActionRules {
    writes: Vec<Rule>,
    guards: Vec<rules::Guard>,
}

type ActionCacheEntry = (String, JsonValue, Arc<CompiledV2Action>);
type LabelCatalogEntry = (Vec<MarkingIr>, Arc<LabelCatalog>);
type AdmittedRulesEntry = (String, JsonValue, Vec<String>, Arc<AdmittedActionRules>);

fn cached_v2_action<X>(
    action_id: &str,
    raw: &JsonValue,
) -> Result<Arc<CompiledV2Action>, Refused<X>> {
    static CACHE: OnceLock<Mutex<Vec<ActionCacheEntry>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(Vec::new()));
    if let Ok(guard) = cache.lock()
        && let Some((_, _, compiled)) = guard
            .iter()
            .find(|(id, cached_raw, _)| id == action_id && cached_raw == raw)
    {
        return Ok(Arc::clone(compiled));
    }
    let ext: ActionExt = decode(raw.clone()).map_err(|e| unwired(&e))?;
    let clauses: effects::Clauses = decode(raw.clone()).map_err(|e| unwired(&e))?;
    let compiled = Arc::new(CompiledV2Action { ext, clauses });
    if let Ok(mut guard) = cache.lock()
        && !guard
            .iter()
            .any(|(id, cached_raw, _)| id == action_id && cached_raw == raw)
    {
        if guard.len() >= V2_ACTION_CACHE_CAP {
            guard.remove(0);
        }
        guard.push((action_id.to_owned(), raw.clone(), Arc::clone(&compiled)));
    }
    Ok(compiled)
}

fn cached_label_catalog(markings: &[MarkingIr]) -> Arc<LabelCatalog> {
    static CACHE: OnceLock<Mutex<Vec<LabelCatalogEntry>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(Vec::new()));
    if let Ok(guard) = cache.lock()
        && let Some((_, cat)) = guard.iter().find(|(m, _)| m.as_slice() == markings)
    {
        return Arc::clone(cat);
    }
    let cat = Arc::new(LabelCatalog::new(markings));
    if let Ok(mut guard) = cache.lock()
        && !guard.iter().any(|(m, _)| m.as_slice() == markings)
    {
        if guard.len() >= LABEL_CATALOG_CACHE_CAP {
            guard.remove(0);
        }
        guard.push((markings.to_vec(), Arc::clone(&cat)));
    }
    cat
}

fn cached_admitted_rules<X>(
    action_id: &str,
    raw: &JsonValue,
    ext: &ActionExt,
    env: &CoreEnv,
    alias_key: &[String],
) -> Result<Arc<AdmittedActionRules>, Refused<X>> {
    static CACHE: OnceLock<Mutex<Vec<AdmittedRulesEntry>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(Vec::new()));
    if let Ok(guard) = cache.lock()
        && let Some((_, _, _, admitted)) = guard
            .iter()
            .find(|(id, r, ak, _)| id == action_id && r == raw && ak.as_slice() == alias_key)
    {
        return Ok(Arc::clone(admitted));
    }
    let decl = &ext.action;
    let writes = decl
        .writes
        .iter()
        .map(|write| admit(&write.rule, env))
        .collect::<Result<Vec<_>, _>>()?;
    let guards = decl
        .preconditions
        .iter()
        .map(|guard| {
            let payload = guard
                .payload
                .iter()
                .map(|(name, rule)| admit(rule, env).map(|rule| (name.clone(), rule)))
                .collect::<Result<Vec<_>, _>>()?;
            admit(&guard.rule, env).map(|rule| (guard.refusal.clone(), rule, payload))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let admitted = Arc::new(AdmittedActionRules { writes, guards });
    if let Ok(mut guard) = cache.lock()
        && !guard
            .iter()
            .any(|(id, r, ak, _)| id == action_id && r == raw && ak.as_slice() == alias_key)
    {
        if guard.len() >= V2_ACTION_CACHE_CAP {
            guard.remove(0);
        }
        guard.push((
            action_id.to_owned(),
            raw.clone(),
            alias_key.to_vec(),
            Arc::clone(&admitted),
        ));
    }
    Ok(admitted)
}

pub fn replay_action<H>(
    host: &mut H,
    catalog: &TypeCatalog<'_>,
    call: &ActionCall<'_>,
    authorizer: &dyn ActionAuthorizer,
) -> Result<ActionOutcome, ActionRefusal<H::Error>>
where
    H: CellHost + ?Sized,
    H::Event: From<FactEvent>,
    H::Command: From<JsonObject>,
    H::Input: From<JsonObject>,
{
    let mut captured = None;
    commit_v2_action(host, catalog, call, authorizer, Some(&mut captured), None)
}

pub(super) fn commit_v2_action<H>(
    host: &mut H,
    catalog: &TypeCatalog<'_>,
    call: &ActionCall<'_>,
    authorizer: &dyn ActionAuthorizer,
    mut capture: Option<&mut Option<PreparedIntent>>,
    review: Option<&review::Admission<'_>>,
) -> Result<ActionOutcome, Refused<H::Error>>
where
    H: CellHost + ?Sized,
    H::Event: From<FactEvent>,
    H::Command: From<JsonObject>,
    H::Input: From<JsonObject>,
{
    let raw = call
        .action
        .extensions
        .as_ref()
        .and_then(|ext| ext.get(V2_EXTENSION))
        .ok_or_else(|| unwired("the action declares no v2 extension"))?;
    let compiled = cached_v2_action(&call.action.action_id, raw)?;
    let ext = &compiled.ext;
    let clauses = &compiled.clauses;
    let policy = authorizer
        .v2_policy()
        .ok_or_else(|| unwired("the host supplies no v2 definitions"))?;
    let decl = &ext.action;
    if decl.contract.preflight_only && capture.is_none() {
        return Err(denied(
            "this action is preflight-only and cannot commit".to_owned(),
        ));
    }
    if decl.review.is_some() && review.is_none() {
        return Err(invalid("review"));
    }
    let (ids, input) = split_input(call)?;
    effects::Clauses::refuse_spoofed(&input)?;
    let mut inputs = inputs(decl, &input)?;
    clauses.bind_system(
        call,
        &decl.input_schema,
        &mut inputs,
        (decl.decision_basis.is_some(), decl.authority.is_some()),
    )?;
    let written_props: BTreeSet<(&str, &PropertyId)> = decl
        .writes
        .iter()
        .map(|write| (write.binding.as_str(), &write.property))
        .collect();
    let has_series = super::series::validate_v2_series_bindings(
        catalog,
        &decl.contract.bindings,
        &written_props,
        &ids,
    )?;
    if has_series && decl.decision_basis.is_some() {
        return Err(invalid("decisionBasis"));
    }
    authority::validate(decl, has_series)?;
    let gate = Gate::new(call, authorizer, decl);
    let labels = cached_label_catalog(&policy.markings);
    let clearance = resolve_clearance(call, authorizer, &labels, policy, false)?;
    let declassify_clearance = resolve_clearance(call, authorizer, &labels, policy, true)?;
    let outcome_label =
        confidential::resolve_outcome_label(&labels, decl.confidential_outcome.as_ref())?;
    let outcome_clearance = if outcome_label
        .as_ref()
        .is_none_or(|l_out| authorizer.opens_outcome() && labels.flows_to(l_out, &clearance))
    {
        confidential::OutcomeClearance::Cleared
    } else {
        confidential::OutcomeClearance::Uncleared
    };
    let slot = CallSlot::of(&call.action.action_id, &call.idempotency_key);
    let today = clauses.today(call.turn.now.as_millis())?;
    let ctx = V2AttemptContext {
        review,
        raw,
        ext,
        clauses,
        policy,
        ids: &ids,
        input: &input,
        inputs: &inputs,
        has_series,
        gate: &gate,
        labels: &labels,
        clearance: &clearance,
        declassify_clearance: &declassify_clearance,
        outcome_label,
        outcome_clearance,
        slot: &slot,
        today,
    };
    let max_attempts = if has_series {
        super::series::MAX_NAMING_SERIES_RETRIES
    } else if decl.authority.is_some() {
        2
    } else {
        1
    };
    for _attempt in 0..max_attempts {
        let attempt = resolve::attempt(|attempt| {
            let capture = capture.as_deref_mut();
            commit_v2_attempt(attempt, host, catalog, (call, authorizer), &ctx, capture)
        });
        let attempt = match attempt {
            Err(unavailable) if is_unavailable(&unavailable) => {
                let keys = decl.contract.bindings.iter().filter_map(|binding| {
                    let id = (binding.mode == BindingMode::Produce)
                        .then(|| ids.get(&binding.name))
                        .flatten()?;
                    Some(FactKey::new(binding.object_type.as_str(), id.clone()))
                });
                let mut vacant = Vacant::new(&*host, catalog, keys);
                let mut captured = None;
                let wanted = capture.is_some().then_some(&mut captured);
                let found = resolve::attempt(|attempt| {
                    let host = &mut vacant;
                    commit_v2_attempt(attempt, host, catalog, (call, authorizer), &ctx, wanted)
                });
                match found {
                    Ok(Some(_)) | Err(_) if !vacant.reached() && captured.is_none() => found,
                    Ok(_) | Err(_) => Err(unavailable),
                }
            }
            Ok(_) | Err(_) => attempt,
        }
        .map_err(|error| authority::ended(&*host, decl, call, slot.key(), error))?;
        if let Some(outcome) = attempt {
            return Ok(outcome);
        }
    }
    Err(ActionRefusal::Decision(DecisionRefusal::InvalidOutput {
        reason: "naming-series allocation exceeded its 128 compare-and-swap retries".to_owned(),
    }))
}

fn commit_v2_attempt<H>(
    attempt: Attempt<'_>,
    host: &mut H,
    catalog: &TypeCatalog<'_>,
    (call, authorizer): (&ActionCall<'_>, &dyn ActionAuthorizer),
    ctx: &V2AttemptContext<'_>,
    capture: Option<&mut Option<PreparedIntent>>,
) -> Result<Option<ActionOutcome>, Refused<H::Error>>
where
    H: CellHost + ?Sized,
    H::Event: From<FactEvent>,
    H::Command: From<JsonObject>,
    H::Input: From<JsonObject>,
{
    let V2AttemptContext {
        review,
        raw,
        ext,
        clauses,
        policy,
        ids,
        input,
        inputs,
        has_series,
        gate,
        labels,
        clearance,
        declassify_clearance,
        ref outcome_label,
        outcome_clearance,
        slot,
        today,
    } = *ctx;
    let outcome_label = outcome_label.as_ref();
    let opening = confidential::Opening {
        asked: outcome_clearance,
        labels,
        clearance,
        authorizer,
    };
    let decl = &ext.action;
    let caller = Caller {
        slot,
        call,
        authorizer,
        decl,
        opening,
        refusals: &ext.refusals,
    };
    let log = LinkLog::default();
    let (bound, contradicted, allocations, opened) = match bind::bind_attempt(
        attempt,
        &*host,
        catalog,
        has_series,
        (caller, gate),
        (ids, inputs, today),
        (&log, (policy, labels, clearance)),
    )? {
        bind::SeriesBind::Repeat(repeat) => return repeat.release(&*host).map(Some),
        bind::SeriesBind::Bound {
            bound,
            deferred,
            allocations,
            opened,
        } => (bound, deferred, allocations, opened),
    };
    if let Err(refusal) = mandate::decides_on_unmarked(decl, policy, labels)
        && !resolve::holds_the_same_request(
            &host.load(slot.key()).map_err(super::host_failure)?,
            call,
        )
    {
        return Err(refusal);
    }
    if let Some(admission) = review {
        admission.check_bound(&bound)?;
    }
    if bound.iter().any(|row| {
        row.mode != BindingMode::Produce
            && !policy.evidence_fields.is_empty()
            && catalog
                .lineage(&row.key.object_type)
                .iter()
                .any(|ty| policy.evidence_fields.contains_key(ty))
    }) && (bound.len() != 1
        || bound.iter().any(|row| row.mode != BindingMode::Pin)
        || clauses.has_confidential_disallowed_effects()
        || outcome_label.is_some())
    {
        return Err(invalid("review.evidence"));
    }
    let alias_key: Vec<String> = bound
        .iter()
        .filter(|row| row.mode != BindingMode::Produce)
        .map(|row| row.name.clone())
        .collect();
    let aliases = alias_key
        .iter()
        .map(|name| (name.clone(), ReadSource::Snapshot))
        .collect();
    let env = CoreEnv {
        aliases,
        budget: FUEL_BUDGET,
    };
    let admitted_rules = cached_admitted_rules(&call.action.action_id, raw, ext, &env, &alias_key)?;
    let writes: &[Rule] = &admitted_rules.writes;
    let guards: &[rules::Guard] = &admitted_rules.guards;
    let admitted_clauses = clauses.admit(&env)?;
    let trigger = BindingMode::PRIMARY_ORDER
        .into_iter()
        .find_map(|mode| bound.iter().position(|row| row.mode == mode))
        .ok_or_else(|| invalid("$ids"))?;
    let (delta, claim_reads) = claims(&*host, catalog, &bound)?;
    let mut record = record(call, &bound, trigger, decl, writes, inputs, &delta)?;
    if let Some(admission) = review {
        admission.bind_turn(&mut record.turn);
    }
    let trigger_row = bound.get(trigger).ok_or_else(|| invalid("$ids"))?;
    record.effective_input =
        bind::resolved_series_input(&call.input, &allocations, &trigger_row.name);
    let trigger_generated = allocations
        .iter()
        .any(|alloc| alloc.binding == trigger_row.name);
    let fixed_trigger = (!trigger_generated).then(|| trigger_row.key.clone());
    if let Some(basis) = decl.decision_basis {
        if clauses.has_confidential_disallowed_effects() && !basis.is_count() {
            return Err(invalid("decisionBasis"));
        }
        if basis.is_count() {
            if !clauses.count_effects_are_bounded(basis, decl) {
                return Err(denied(String::new()));
            }
            record.principal_inputs = Some(
                mandate::count(basis, decl, call, &bound).ok_or_else(|| denied(String::new()))?,
            );
        } else {
            if decl.count_binding.is_some() {
                return Err(invalid("countBinding"));
            }
            record.principal_inputs = Some(
                mandate::evidence(basis, decl, call, &bound, today)
                    .ok_or_else(|| denied(String::new()))?,
            );
        }
    } else if decl.count_binding.is_some() {
        return Err(invalid("countBinding"));
    }
    let request = Request { gate, trigger_row };
    let authorize = |record: &ActionCallRecord| caller.authorize_request(&request, record);
    let vacant = match opened {
        bind::Opened::Vacant(vacant) => vacant,
        bind::Opened::Unread(attempt) => {
            if trigger_row.mode == BindingMode::Produce {
                gate.admit_creator(&trigger_row.key)?;
            }
            let named = NamedRequest {
                request,
                bound: &bound,
                record: &record,
                delta: &delta,
                holding: Holding {
                    guards,
                    inputs,
                    today,
                    policy,
                    labels,
                    clearance,
                },
            };
            match resolve::resolve_named(attempt, &*host, caller, named)? {
                Resolved::Vacant(vacant) => vacant,
                Resolved::Repeat(repeat) => return repeat.release(&*host).map(Some),
            }
        }
    };
    unused_ids(&bound, &claim_reads)?;
    if let Some(basis) = decl.decision_basis.filter(|basis| basis.is_count())
        && mandate::count_status(basis, decl, &bound).is_none()
    {
        return Err(denied(String::new()));
    }
    mandate::decides_on_unmarked(decl, policy, labels)?;
    if call.seen != seen::SeenRecords::NotGiven || review.is_some() {
        authorize(&record).map_err(denied)?;
        let action_rules = writes
            .iter()
            .chain(guards.iter().flat_map(|(_, rule, payload)| {
                std::iter::once(rule).chain(payload.iter().map(|(_, rule)| rule))
            }))
            .chain(admitted_clauses.rules());
        let effect_paths = admitted_clauses.snapshot_paths(&decl.slice, &bound);
        let written_fields = decl
            .writes
            .iter()
            .map(|write| (write.binding.as_str(), write.property.as_str()));
        let counted = seen::Counted::new(
            written_fields.chain(admitted_clauses.counted_fields()),
            action_rules
                .flat_map(|rule| rule.reads.keys())
                .chain(&effect_paths),
        );
        if let Some(admission) = review {
            admission.relied_on.replace(counted.values(&bound));
        }
        seen::unchanged(&call.seen, ids, &bound, &counted)?;
    }
    let named: BTreeMap<&str, &Bound> = bound.iter().map(|row| (row.name.as_str(), row)).collect();
    let writers: BTreeMap<&str, usize> = decl
        .writes
        .iter()
        .enumerate()
        .map(|(at, write)| (write.binding.as_str(), at))
        .collect();
    let receipt_binding = admitted_clauses.receipt_binding();
    let writes_fact = |row: &Bound| {
        row.mode != BindingMode::Pin
            || writers.contains_key(row.name.as_str())
            || receipt_binding == Some(row.name.as_str())
    };
    let written: Vec<_> = bound.iter().filter(|row| writes_fact(row)).collect();
    let mut link_writes = produced_links(&*host, catalog, policy, &bound)?;
    let view = View {
        host: &*host,
        policy,
        aliases: bound
            .iter()
            .filter(|row| row.mode != BindingMode::Produce)
            .map(|row| (row.name.as_str(), &row.key))
            .collect(),
        types: bound
            .iter()
            .map(|row| (row.name.as_str(), &row.key.object_type))
            .collect(),
        pending: BTreeMap::new(),
        links: &[],
        log: &log,
        today,
    };
    let produced = View {
        host: &*host,
        policy,
        aliases: bound
            .iter()
            .map(|row| (row.name.as_str(), &row.key))
            .collect(),
        types: view.types.clone(),
        pending: BTreeMap::new(),
        links: &link_writes,
        log: &log,
        today,
    };
    let mut action_writes = norn_checker::v2_ext::law_flow::Writes::new();
    for (write, rule) in decl.writes.iter().zip(writes) {
        let key = (write.binding.clone(), write.property.as_str().to_owned());
        action_writes
            .entry(key)
            .and_modify(|slot| {
                slot.program = None;
                slot.output = None;
            })
            .or_insert_with(|| norn_checker::v2_ext::law_flow::Written {
                label: LabelSet::default(),
                program: Some(rule.facts.admitted().program().clone()),
                output: Some(rule.output.clone()),
            });
    }
    admitted_clauses.register_receipt_writes(&mut action_writes);
    let link_sources = admitted_clauses.link_sources();
    agg_rev::check_catalog_consistency(catalog, policy)?;
    let kernel_effects = agg_rev::register_kernel_writes(
        catalog,
        policy,
        labels,
        decl.reverses.as_ref(),
        &bound,
        &link_sources,
        &mut action_writes,
    );
    let links = shape(raw, &bound, catalog, policy)?;
    let flow = (&action_writes, &links);
    let row_owners = owned::parents(raw);
    let governed: Vec<_> = bound
        .iter()
        .filter(|row| {
            let name = row.name.as_str();
            writes_fact(row)
                || BTreeSet::contains(&link_sources, name)
                || BTreeSet::contains(&row_owners, name)
                || kernel_effects.governed_bindings.contains(name)
        })
        .collect();
    let (governing, framed, mut compared) = produced.governing_paths(catalog, &governed, flow)?;
    let mut snapshot = Snapshot::default();
    let rules = || {
        let guards = guards.iter().flat_map(|(_, rule, payload)| {
            std::iter::once(rule).chain(payload.iter().map(|(_, rule)| rule))
        });
        writes.iter().chain(guards).chain(admitted_clauses.rules())
    };
    let extra_paths = admitted_clauses.snapshot_paths(&decl.slice, &bound);
    let asked = || {
        rules()
            .flat_map(|rule| rule.reads.keys())
            .chain(extra_paths.iter())
            .chain(allocations.iter().flat_map(|a| a.scope_paths.iter()))
    };
    view.snapshot(catalog, asked(), &mut snapshot)?;
    let judged = || {
        let paths = governing.iter();
        paths.filter(|path| path.hops.is_empty() || link_sources.is_empty())
    };
    produced.snapshot(catalog, judged().chain(&compared), &mut snapshot)?;
    let kept = asked().flat_map(rules::write_laws::passed).collect();
    produced.name_reached(judged(), &kept, &mut snapshot)?;
    for row in bound.iter().filter(|row| row.state.exists()) {
        snapshot.0.insert(
            liveness_path(&row.name),
            (row.key.clone(), row.state.version),
        );
    }
    let (mut owned, deferred) = owned::Owned::load(
        raw,
        (catalog, call),
        (&view, gate, (policy, labels, clearance)),
        (&bound, inputs),
        &mut snapshot,
    )?;
    let may_relink: Vec<&Bound> = bound
        .iter()
        .filter(|row| row.state.exists())
        .filter(|row| {
            BTreeSet::contains(&link_sources, row.name.as_str())
                || owned.owns_rows(&row.name)
                || !catalog
                    .reversals_for_parent(&row.key.object_type)
                    .is_empty()
        })
        .collect();
    let mut deciding = Vec::new();
    for row in &may_relink {
        deciding.extend(change::read_by_links(&*host, catalog, row)?);
    }
    produced.snapshot(catalog, deciding.iter(), &mut snapshot)?;
    compared.extend(deciding);
    if owned.rows.iter().any(|row| {
        !row.state.exists()
            && crate::naming_series::type_series(catalog, &row.key.object_type).is_some()
    }) {
        return Err(invalid("$owned_rows"));
    }
    if owned
        .others()
        .iter()
        .any(|row| catalog.is_kernel_active_type(&row.key.object_type))
    {
        return Err(invalid("$owned_rows"));
    }
    if decl
        .decision_basis
        .is_some_and(norn_ir::v2::decision::DecisionBasis::is_count)
        && (!owned.rows.is_empty() || kernel_effects.active)
    {
        return Err(denied(String::new()));
    }
    if let Some(l_out) = outcome_label {
        if kernel_effects.active {
            return Err(denied(String::new()));
        }
        confidential::check_runtime_effects(
            (decl, raw),
            clauses,
            (catalog, policy),
            labels,
            l_out,
            (has_series, &view.types, &owned.rows),
        )?;
        confidential::check_alias_write_conflicts(decl, &written)?;
    }
    change::same_versions(bound.iter().chain(owned.others()), &snapshot)?;
    let contradicted = contradicted.or(deferred);
    let mut states = Vec::new();
    for row in &bound {
        let is_written =
            |state: &str| action_writes.contains_key(&(row.name.clone(), state.to_owned()));
        states.extend(stored_states(
            (catalog, policy, labels),
            row,
            is_written,
            &mut snapshot,
        )?);
    }
    let mut summaries = summarize(
        call,
        decl,
        (catalog, labels, outcome_label),
        &view,
        writes,
        guards,
        (&governing, &compared, &snapshot, &delta, &bound),
    )?;
    states.extend(view.misread((catalog, labels), rules(), &snapshot));
    summaries.main.implicit_reads.extend(states);
    let mut sinks: BTreeMap<_, _> = decl
        .writes
        .iter()
        .filter_map(|write| {
            let object_type = view.types.get(write.binding.as_str())?;
            let label = policy.label(labels, object_type, write.property.as_str());
            Some((((*object_type).clone(), write.property.clone()), label))
        })
        .collect();
    super::series::summarize_v2_series(
        &allocations,
        |object_type, prop| policy.label(labels, object_type, prop),
        &snapshot.0,
        &snapshot.1,
        &snapshot.2,
        &mut sinks,
        &mut summaries.main,
    );
    let constrained: Vec<&Bound> = written.iter().copied().chain(&owned.rows).collect();
    admitted_clauses.summarize_into(
        &mut summaries.main,
        &mut sinks,
        labels,
        (&view, &snapshot),
        &constrained,
    )?;
    owned.summarize((catalog, policy), &mut summaries.main, &mut sinks, labels)?;
    let rows = owned.others().into_iter().map(|row| &row.key.object_type);
    let whole: BTreeSet<_> = rows.collect();
    let touched = governed.iter().map(|row| &row.key.object_type);
    let touched = touched.chain(owned.replaced());
    let listed = policy.lists_touched(labels, touched.chain(whole.iter().copied()))?;
    let stored = |name: &str| {
        let mut rows = bound.iter().filter(|row| row.state.exists());
        rows.find(|row| row.name == name)
            .map(|row| &row.key.object_type)
    };
    let implied = link_writes
        .iter()
        .map(|link| (&link.key.source.object_type, link.key.link.as_str()));
    let by_kernel = bound
        .iter()
        .filter(|row| kernel_effects.governed_bindings.contains(row.name.as_str()))
        .flat_map(|row| {
            let held = &row.key.object_type;
            agg_rev::kernel_links(catalog, held).map(move |link| (held, link))
        });
    let touched = rules::far_laws::Touched {
        whole,
        fields: action_writes
            .keys()
            .filter_map(|(binding, field)| Some((stored(binding)?, field.as_str())))
            .collect(),
        links: admitted_clauses
            .linked()
            .filter_map(|(binding, link)| Some((stored(binding)?, link)))
            .chain(implied)
            .chain(by_kernel)
            .chain(owned.lists.iter().map(|(held, list)| (held, list.as_str())))
            .collect(),
    };
    let started = bound.iter().chain(&owned.rows);
    let started: BTreeMap<_, _> = started
        .map(|row| (row.name.as_str(), &row.key.object_type))
        .collect();
    for path in &governing {
        let from = started.get(path.alias.as_str());
        let reached = from.and_then(|from| policy.stages(from, &path.hops));
        gate.consults(reached.iter().flatten().flatten())?;
    }
    let of_owners = governing
        .iter()
        .filter(|path| BTreeSet::contains(&row_owners, path.alias.as_str()));
    for path in of_owners.chain(&owned.through) {
        let from = started.get(path.alias.as_str());
        let Some((label, types)) = from.and_then(|from| policy.reachable(labels, from, path))
        else {
            continue;
        };
        gate.consults(&types)?;
        let guard = ValueId::from_raw(0);
        let read = ImplicitRead { guard, label };
        summaries.main.implicit_reads.push(read);
    }
    let far = policy.far_laws_touched(labels, &touched);
    for (label, types) in listed.into_iter().chain(far) {
        if outcome_label.is_some() {
            return Err(unwired(
                "a confidential outcome can't be decided by a law over linked records",
            ));
        }
        gate.consults(types)?;
        let guard = ValueId::from_raw(0);
        let read = ImplicitRead { guard, label };
        summaries.main.implicit_reads.push(read);
    }
    let kernel_targets = agg_rev::summarize_kernel_writes(
        &kernel_effects,
        policy,
        labels,
        &mut summaries.main,
        &mut sinks,
    );
    if let Some(admission) = review {
        admission.attach(&mut snapshot, &mut summaries.main, labels)?;
    }
    let at = HostSnapshot {
        host: &*host,
        rows: &snapshot.0,
        links: &snapshot.1,
        traced: &snapshot.2,
    };
    if let Some(admission) = review {
        let mut unmarked = BTreeSet::new();
        let mut marked = BTreeSet::new();
        for (write, rule) in decl.writes.iter().zip(writes) {
            let field = (write.binding.clone(), write.property.as_str().to_owned());
            if view
                .reads_unmarked(labels, rule, &at)
                .map_err(super::host_failure)?
            {
                unmarked.insert(field);
            } else {
                marked.insert(field);
            }
        }
        unmarked.retain(|field| !marked.contains(field));
        admission.unmarked.replace(unmarked);
    }
    let now_ms = call.turn.now.as_millis();
    let plan = |laws: &[WriteLaw],
                snapshot: &Snapshot,
                summary: &norn_ir::v2::label::IfcSummary|
     -> Result<V2Admitted, Refused<H::Error>> {
        super::v2_commit::check_v2_commit_with_outcome(
            &V2CommitPlan {
                host: &*host,
                slot: &vacant,
                record: &record,
                authorize: &authorize,
                summary,
                catalog: labels,
                clearance,
                sinks: &sinks,
                rows: &snapshot.0,
                links: &snapshot.1,
                traced: &snapshot.2,
                delta: &delta,
                claim_reads: &claim_reads,
                laws,
                now_ms,
                types: KeyScope::Catalog(catalog),
            },
            declassify_clearance,
            outcome_label,
        )
        .map_err(stopped)
    };
    let pre_admitted = plan(&[], &snapshot, &summaries.main)?;
    super::v2_labels::clear_with_outcome(
        &summaries.refusals,
        &at,
        labels,
        clearance,
        declassify_clearance,
        outcome_label,
        &summaries.refusal_sinks,
    )
    .map_err(|refused| stopped(V2Stop::Labels(Box::new(refused))))?;
    admitted_clauses.check_egress(
        (&decl.slice, &bound),
        &summaries.main,
        (&view, &at, &snapshot),
        (labels, clearance, declassify_clearance),
    )?;
    if let Some(refusal) = contradicted {
        return Err(refusal);
    }
    if let Some(outcome) = outcome_label {
        confidential::check_beyond(labels, outcome, &snapshot, &summaries.main)?;
    }
    let reach = outcome_label
        .map(|_| confidential::reach(&view, catalog, (decl, &bound, &governed), &snapshot))
        .transpose()?;
    if let Some(reach) = &reach {
        change::still_current(&*host, &bound, &snapshot)?;
        opening.check(reach)?;
    }
    let staged_turn = (|| -> Result<_, Refused<H::Error>> {
        clauses.check_makers(&call.actor, &bound)?;
        let subject = format!(
            "{}/{}",
            trigger_row.key.object_type.as_str(),
            trigger_row.key.key
        );
        for (code, rule, payload) in guards {
            if view.evaluate(rule, inputs)? == Value::Bool(true) {
                let mut values = BTreeMap::new();
                for (name, rule) in payload {
                    let value = view.evaluate(rule, inputs)?;
                    values.insert(name.clone(), runtime(&value, &rule.output)?);
                }
                return Err(domain(&ext.refusals, code, &rule.id, subject, values));
            }
        }
        let accepted = admitted_clauses.accept(&*host, &call.action.action_id, input, &bound)?;
        let mut changed: BTreeMap<String, JsonObject> = BTreeMap::new();
        for (write, rule) in decl.writes.iter().zip(writes) {
            let value = runtime(&view.evaluate(rule, inputs)?, &rule.output)?;
            changed
                .entry(write.binding.clone())
                .or_default()
                .insert(write.property.as_str().to_owned(), value);
        }
        if let Some(basis) = decl.decision_basis.filter(|basis| basis.is_count()) {
            mandate::count_writes(basis, decl, &changed, &call.actor)
                .ok_or_else(|| denied(String::new()))?;
        }
        if let Some(receipt) = &accepted {
            let row = changed.entry(receipt.binding.clone()).or_default();
            if receipt
                .values
                .keys()
                .any(|property| row.contains_key(property))
            {
                return Err(unwired("a receipt property is also written by the action"));
            }
            row.extend(receipt.values.clone());
        }
        super::series::apply_v2_series_writes(&allocations, &mut changed)?;
        let mut fact_writes: Vec<FactWrite> = Vec::new();
        let mut events = Vec::new();
        let mut pending: BTreeMap<FactKey, JsonObject> = BTreeMap::new();
        let mut written_props: BTreeMap<FactKey, BTreeSet<String>> = BTreeMap::new();
        let mut grouped: Vec<(FactKey, Vec<&Bound>)> = Vec::new();
        let mut group_index: BTreeMap<FactKey, usize> = BTreeMap::new();
        for row in written.iter().copied() {
            let delta_props = changed.remove(&row.name).unwrap_or_default();
            let props = written_props.entry(row.key.clone()).or_default();
            if delta_props.keys().any(|key| !props.insert(key.clone())) {
                return Err(invalid("$ids"));
            }
            let after = pending
                .entry(row.key.clone())
                .or_insert_with(|| row.state.carried().cloned().unwrap_or_default());
            after.extend(delta_props);
            if let Some(rows) = group_index
                .get(&row.key)
                .copied()
                .and_then(|idx| grouped.get_mut(idx))
            {
                rows.1.push(row);
            } else {
                group_index.insert(row.key.clone(), grouped.len());
                grouped.push((row.key.clone(), vec![row]));
            }
        }
        agg_rev::seed_produced_kernel_fields(
            catalog,
            decl.reverses.as_ref(),
            &bound,
            &mut pending,
            &mut written_props,
        )?;
        for (key, rows) in grouped {
            let Some(first) = rows.first().copied() else {
                continue;
            };
            let Some(after) = pending.get_mut(&key) else {
                continue;
            };
            let written = written_props.get(&key);
            review::check_correction(catalog, &policy.evidence_fields, first, (&*after, written))?;
            if let Some(written) = written {
                change::check_named(catalog, first, written)?;
            }
            let moved = transitions(catalog, call, first, (&mut *after, written))?;
            for row in rows {
                gate.judged(row);
                gate.check(&row.name, &row.key, Some(&authorized(row, after, &moved)))?;
            }
            events.extend(moved);
            fact_writes.push(FactWrite {
                key,
                expected: first.state.version,
                mutation: FactMutation::Put {
                    values: after.clone(),
                },
            });
        }
        let access = effects::TargetGate {
            gate,
            clearance: (policy, labels, clearance),
        };
        let mut staged =
            admitted_clauses.stage(call, (&view, &access), (&bound, &pending), inputs)?;
        let replaced: BTreeSet<(&FactKey, &str)> = staged
            .links
            .iter()
            .map(|explicit| (&explicit.key.source, explicit.key.link.as_str()))
            .collect();
        link_writes.retain(|implicit| {
            !replaced.contains(&(&implicit.key.source, implicit.key.link.as_str()))
        });
        link_writes.extend(std::mem::take(&mut staged.links));
        if let Some(basis) = decl.decision_basis.filter(|basis| basis.is_count())
            && mandate::count_links(basis, decl, &bound, &link_writes).is_none()
        {
            return Err(denied(String::new()));
        }
        owned.stage(
            catalog,
            (policy, call, gate),
            &mut pending,
            (&mut fact_writes, &mut events, &mut link_writes),
        )?;
        let mut touched_rows: BTreeSet<FactKey> = BTreeSet::new();
        let staged_kernel_links = {
            let mut stage_state = agg_rev::StageState {
                pending: &mut pending,
                written_props: &mut written_props,
                fact_writes: &mut fact_writes,
                link_writes: &mut link_writes,
                touched_rows: &mut touched_rows,
            };
            let staged_links = agg_rev::stage_reversals(
                &*host,
                catalog,
                policy,
                decl.reverses.as_ref(),
                &bound,
                &log,
                &mut stage_state,
            )?;
            agg_rev::stage_derived_aggregates(
                &*host,
                catalog,
                policy,
                &bound,
                &log,
                &mut stage_state,
            )?;
            staged_links
        };
        for row in &may_relink {
            if owned.owns_rows(&row.name)
                || link_writes.iter().any(|link| link.key.source == row.key)
            {
                change::check_relinked(catalog, row)?;
            }
        }
        for row_key in &touched_rows {
            if let Some(after_vals) = pending.get(row_key) {
                for row in bound.iter().filter(|b| policy.may_be_one(&b.key, row_key)) {
                    gate.judged(row);
                    gate.check(
                        &row.name,
                        &row.key,
                        Some(&authorized(row, after_vals, &events)),
                    )?;
                }
            }
        }
        let mut framed = framed;
        framed.retain(|(key, _)| {
            let mut touched = touched_rows.iter();
            !touched.any(|row| policy.may_be_one(row, key))
        });
        policy.check_fields(catalog, &pending, |key, id, value| {
            let unwritten = !owned.rows.iter().any(|row| row.key == *key)
                && written_props
                    .get(key)
                    .is_some_and(|props| !props.contains(id));
            let stored = || {
                let row = bound.iter().find(|row| row.key == *key)?;
                row.state.carried()
            };
            unwritten && stored().is_some_and(|stored| stored.get(id) == value)
        })?;
        let deleted: BTreeSet<FactKey> = fact_writes
            .iter()
            .filter(|write| matches!(write.mutation, FactMutation::Delete))
            .map(|write| write.key.clone())
            .collect();
        let predicate_reads = clauses.check_constraints(
            &*host,
            (catalog, policy),
            (&bound, &owned.rows),
            (&pending, &deleted),
        )?;
        let action_call = format!("{}/{}", call.action.action_id, call.idempotency_key);
        super::append_command_events(&mut events, &staged.effects, &action_call);
        let commit_model = CommitModel::new(catalog);
        for claim in &delta.consume {
            let canonical = commit_model
                .try_canonical_claim(claim)
                .ok_or_else(|| invalid("claim.type"))?;
            let key = claim_key(&canonical);
            let expected = host.load(&key).map_err(super::host_failure)?.version;
            fact_writes.push(FactWrite {
                key,
                expected,
                mutation: FactMutation::Put {
                    values: record.to_values(),
                },
            });
        }
        let after = View {
            pending,
            links: &link_writes,
            ..view
        };
        if !link_sources.is_empty() || staged_kernel_links {
            let read = (bound.as_slice(), governing.as_slice());
            after.post_link_reads(catalog, read, &mut snapshot, &mut summaries.main)?;
            plan(&[], &snapshot, &summaries.main)?;
        }
        if !owned.through.is_empty() {
            let read = (owned.rows.as_slice(), owned.through.as_slice());
            after.post_link_reads(catalog, read, &mut snapshot, &mut summaries.main)?;
            plan(&[], &snapshot, &summaries.main)?;
        }
        let sink = (&mut snapshot, &mut summaries.main);
        let lists = after.read_lists(catalog, &deleted, sink)?;
        if !lists.is_empty() {
            if outcome_label.is_some() {
                return Err(unwired(
                    "a confidential outcome can't be decided by a law over linked records",
                ));
            }
            plan(&[], &snapshot, &summaries.main)?;
        }
        let (listed, edges) = after.list_laws(lists, now_ms)?;
        let others = owned.others();
        let judged = bound.iter().filter(|row| {
            governed.iter().any(|held| held.name == row.name)
                || !others.iter().any(|other| other.key == row.key)
        });
        let mut laws = after.laws(judged, &framed, now_ms)?;
        laws.extend(listed);
        laws.extend(after.laws(&owned.rows, &rules::Framed::new(), now_ms)?);
        let admitted = plan(&laws, &snapshot, &summaries.main)?;
        for (key, values) in &after.pending {
            let carried = |row: &&Bound| row.key == *key && row.state.exists();
            let kept = written_props.get(key).filter(|_| {
                written.iter().any(carried) && !owned.rows.iter().any(|row| row.key == *key)
            });
            catalog
                .check_written_values(&key.object_type, values, |id| {
                    kept.is_none_or(|props| props.contains(id))
                })
                .map_err(|error| {
                    ActionRefusal::Decision(DecisionRefusal::from_commit(
                        crate::cell_host::CommitError::<H::Error>::EffectiveValues {
                            key: key.clone(),
                            reason: error.to_string(),
                        },
                    ))
                })?;
        }
        Ok((
            accepted,
            fact_writes,
            events,
            staged,
            (predicate_reads, edges),
            admitted,
        ))
    })();
    let (accepted, mut fact_writes, mut events, staged, (predicate_reads, edges), mut admitted) =
        match staged_turn {
            Ok(ready) => ready,
            Err(error) => {
                if let Some(reach) = &reach {
                    let refusal_ctx = confidential::RefusalCommit {
                        decl,
                        bound: &bound,
                        written: &written,
                        trigger_row,
                        slot: &vacant,
                        delta: &delta,
                        record: &record,
                        snapshot: &snapshot,
                        log: &log,
                        summary: &summaries.main,
                        reach,
                    };
                    return confidential::handle_staged_refusal(
                        (host, catalog, caller),
                        &refusal_ctx,
                        pre_admitted,
                        capture,
                        error,
                    );
                }
                return Err(error);
            }
        };
    let commit_model = CommitModel::new(catalog);
    let written_keys: BTreeSet<CanonicalKey> = fact_writes
        .iter()
        .map(|write| commit_model.canonical_key(&write.key))
        .collect();
    admitted.drop_written_pin_fences(commit_model, &written_keys);
    let (skipped_reads, series_conflict_keys, series_targets) =
        super::series::stage_v2_series_commit(allocations, &mut events, &mut fact_writes);
    fact_writes.extend(staged.function_commands);
    fact_writes.push(vacant.first_write(&record));
    let mut commit = CellCommit::empty();
    commit.events = events.into_iter().map(H::Event::from).collect();
    commit.writes = fact_writes;
    commit.links = link_writes;
    lineage::fence(&mut commit, commit_model, &snapshot, &bound, &log);
    let id = |read: &LinkReadExpectation| {
        let source = commit_model.canonical_key(&read.source);
        (source, read.link.clone(), read.held_by.clone())
    };
    let mut known: BTreeSet<_> = commit.link_reads.iter().map(id).collect();
    for edge in edges {
        if known.insert(id(&edge)) {
            commit.link_reads.push(edge);
        }
    }
    let written_now = commit.writes.iter().map(|write| &write.key);
    let reads = commit.reads.iter().map(|read| &read.key);
    let mut held: BTreeSet<CanonicalKey> = written_now
        .chain(reads)
        .map(|key| commit_model.canonical_key(key))
        .collect();
    for read in staged.reads.into_iter().chain(skipped_reads) {
        if held.insert(commit_model.canonical_key(&read.key)) {
            commit.reads.push(read);
        }
    }
    commit.predicate_reads = predicate_reads;
    commit.consumes.clone_from(&call.turn.consumes);
    if let Some(receipt) = &accepted {
        let consumed = super::receipt::consume_receipt::<H::Error>(
            catalog,
            commit.consumes.is_some(),
            &receipt.acceptance,
            &commit.writes,
            &mut commit.reads,
        )?;
        commit.consumes = Some(consumed);
    }
    if review.is_some()
        && (!staged.effects.is_empty()
            || staged.quantity.is_some()
            || !commit.links.is_empty()
            || commit.consumes.is_some()
            || !owned.rows.is_empty()
            || has_series)
    {
        return Err(invalid("review"));
    }
    commit.effects = staged
        .effects
        .iter()
        .cloned()
        .map(crate::decision_commit::widen_effect)
        .collect();
    let mut targets: Vec<FactKey> = decl
        .writes
        .iter()
        .filter_map(|write| named.get(write.binding.as_str()))
        .map(|row| row.key.clone())
        .collect();
    targets.extend(series_targets);
    targets.extend(kernel_targets);
    let proof = if commit.consumes.is_some() {
        None
    } else {
        let stated = decl.writes.iter().zip(writes).map(|(write, rule)| {
            let field = (write.binding.as_str(), write.property.as_str());
            (field.0, field.1, rule)
        });
        let open = lineage::open_forms((catalog, policy), &snapshot.0, &named, stated);
        for row in &written {
            let fields = summaries.main.writes.iter().zip(&targets);
            let fields = fields
                .filter(|(_, target)| **target == row.key)
                .map(|(write, _)| write.property.as_str())
                .collect();
            lineage::note_computed(catalog, policy, row, &fields);
        }
        let decided = lineage::Deciding {
            bound: &bound,
            owned: owned.others(),
            judged: &staged.judged,
            open,
        };
        let labels = (&snapshot.0, &summaries.main);
        lineage::proof(catalog, &commit, labels, &targets, &decided)
    };
    let missing = outcome_label.is_none()
        && !lineage::beyond_empty(&snapshot.2, &summaries.main, proof.is_none()).is_empty();
    if missing && commit.links.is_empty() {
        return Err(unproven());
    }
    let mut intent_reads = commit.reads.clone();
    intent_reads.extend(admitted.fences().iter().map(|fence| FactExpectation {
        key: FactKey::new(
            fence.claim.object_type.as_str(),
            fence.claim.object_id.clone(),
        ),
        expected: crate::FactVersion(fence.expected_version),
    }));
    bind_approved_intent::<H::Error>(
        call,
        &PreparedCommit {
            target: &trigger_row.key,
            effective_input: &call.input,
            record: vacant.key(),
            parameter_pins: &[],
            consumes: commit.consumes.as_ref(),
            reads: &intent_reads,
            link_reads: &commit.link_reads,
            predicate_reads: &commit.predicate_reads,
            writes: &commit.writes,
            links: &commit.links,
            effects: &staged.effects,
            quantity: staged.quantity.as_ref().map(|(request, _)| request),
        },
        capture,
    )?;
    if missing {
        let refusal = crate::cell_host::CommitError::ClassifiedLinkMutation;
        return Err(ActionRefusal::Decision(DecisionRefusal::from_commit(
            refusal,
        )));
    }
    let quantity = staged
        .quantity
        .as_ref()
        .map(|(request, key)| (request, key.as_str(), crate::QuantityFenceMode::AutoResolve));
    let proof = confidential::attach_outcome_markings(reach.as_ref(), proof)?;
    let proof = if let Some(admission) = review {
        Some(
            proof
                .ok_or_else(|| invalid("review.lineage"))?
                .with_action_call_markings(
                    admission
                        .markings
                        .iter()
                        .map(|m| m.as_str().to_owned())
                        .collect(),
                ),
        )
    } else {
        proof
    };
    let target = commit_model.canonical_key(&trigger_row.key);
    match owned.commit(host, catalog, commit, &admitted, (proof, quantity))? {
        Ok(receipt) => {
            let target_version = receipt
                .written
                .iter()
                .find(|written| commit_model.canonical_key(&written.key) == target)
                .map_or(trigger_row.state.version, |written| written.version);
            Ok(Some(ActionOutcome::Committed {
                receipt,
                record,
                target_version,
            }))
        }
        Err(error) => match resolve::after_refused_commit(
            &*host,
            caller,
            &Attempted {
                slot: &vacant,
                record: &record,
                delta: &delta,
                trigger_type: &trigger_row.key.object_type,
                fixed_trigger: fixed_trigger.as_ref(),
                series_conflict_keys: &series_conflict_keys,
            },
            &error,
        )? {
            LostRace::Repeat(_) if decl.authority.is_some() => Ok(None),
            LostRace::Repeat(repeat) => repeat.release(&*host).map(Some),
            LostRace::Retry => Ok(None),
            LostRace::Refuse => {
                let Some(reach) = &reach else {
                    return Err(change::store_refusal(error));
                };
                let refusal_ctx = confidential::RefusalCommit {
                    decl,
                    bound: &bound,
                    written: &written,
                    trigger_row,
                    slot: &vacant,
                    delta: &delta,
                    record: &record,
                    snapshot: &snapshot,
                    log: &log,
                    summary: &summaries.main,
                    reach,
                };
                confidential::handle_store_refusal(
                    (host, catalog, caller),
                    &refusal_ctx,
                    pre_admitted,
                    error,
                )
            }
        },
    }
}

fn domain<X>(
    declared: &[RefusalDecl],
    code: &str,
    law: &str,
    subject: String,
    values: BTreeMap<String, RuntimeValue>,
) -> Refused<X> {
    let decl = declared.iter().find(|refusal| refusal.code == code);
    let category = decl.map_or(RefusalCategory::Precondition, |refusal| refusal.category);
    let authored = decl.and_then(|refusal| refusal.message.as_deref());
    let summary = authored.map_or_else(|| format!("{code} refused the action"), str::to_owned);
    let mut refusal = Refusal::new(code, category, summary).with_authored_message(authored);
    refusal.reason = Some(RefusalReason {
        law: law.to_owned(),
        subject,
        values,
        pin: None,
    });
    ActionRefusal::V2Domain {
        category,
        refusal: Box::new(refusal),
    }
}

fn rule_refusal<X>(rule: &Rule, code: &str) -> Refused<X> {
    typed(
        code,
        RefusalCategory::Precondition,
        &format!("{} cannot be evaluated", rule.id),
    )
}

fn typed<X>(code: &str, category: RefusalCategory, message: &str) -> Refused<X> {
    ActionRefusal::V2Domain {
        category,
        refusal: Box::new(Refusal::new(code, category, message)),
    }
}

fn stopped<X>(stop: V2Stop<X>) -> Refused<X> {
    match stop {
        V2Stop::Labels(refusal) => {
            let code = refusal.code();
            if let LabelRefusal::Host(error) = *refusal {
                return super::host_failure(error);
            }
            typed(
                code,
                RefusalCategory::Permission,
                "the caller's clearance does not cover the data this action reads",
            )
        }
        V2Stop::Unauthorized(reason) => denied(reason),
        V2Stop::Claims(refusal) => {
            let code = match refusal {
                norn_ir::v2::claims::ClaimRefusal::AlreadyConsumed { .. } => {
                    "claim.already_consumed"
                }
                norn_ir::v2::claims::ClaimRefusal::Missing { .. } => "claim.missing",
                norn_ir::v2::claims::ClaimRefusal::AlreadyProduced { .. } => {
                    "claim.already_produced"
                }
                norn_ir::v2::claims::ClaimRefusal::PinnedElsewhere { .. } => {
                    "claim.pinned_elsewhere"
                }
            };
            typed(
                code,
                RefusalCategory::Conflict,
                "a claimed object is no longer available",
            )
        }
        V2Stop::Law {
            admission:
                super::v2_lcwa::LawAdmission::EvidenceMissing(_)
                | super::v2_lcwa::LawAdmission::NeedsApproval(_),
            ..
        } => ActionRefusal::V2Domain {
            category: RefusalCategory::Precondition,
            refusal: Box::new(crate::refusal::Refusable::refusal(&stop)),
        },
        V2Stop::Law { law, .. } => typed(
            &law,
            RefusalCategory::Precondition,
            "a write law does not hold",
        ),
        V2Stop::Unwired
        | V2Stop::Replayed
        | V2Stop::ReplayMismatch
        | V2Stop::DeltaDigestUnbound
        | V2Stop::Host(_)
        | V2Stop::StaleRead { .. } => super::v2_live::refusal(stop),
    }
}

fn unproven<X>() -> Refused<X> {
    typed(
        "ifc.v2.lineage_unavailable",
        RefusalCategory::Permission,
        "the caller's clearance does not cover the data this action reads",
    )
}

fn denied<X>(reason: String) -> Refused<X> {
    if reason.is_empty() {
        ActionRefusal::TargetNotFound
    } else {
        ActionRefusal::PermissionDenied { reason }
    }
}

fn invalid<X>(field: &str) -> Refused<X> {
    ActionRefusal::InvalidInput {
        field: field.to_owned(),
    }
}

fn unwired<X>(reason: &str) -> Refused<X> {
    ActionRefusal::V2Refused {
        reason: reason.to_owned(),
    }
}

#[cfg(test)]
pub(super) fn observed_laws(
    policy: &V2Policy,
    bands: &[Option<&str>],
) -> Result<Vec<WriteLaw>, Box<Refused<std::fmt::Error>>> {
    let rows: Vec<_> = (0..bands.len())
        .map(|i| Bound {
            key: FactKey::new("treasury.CashCount", i.to_string()),
            name: "count".into(),
            mode: BindingMode::Pin,
            state: crate::cell_host::FactState::default().into(),
        })
        .collect();
    let pending = rows
        .iter()
        .zip(bands)
        .map(|(row, band)| {
            let values = band
                .map(|v| ("band".to_owned(), RuntimeValue::String(v.into())))
                .into_iter()
                .chain([("counted".into(), RuntimeValue::from(1_i64))])
                .collect();
            (row.key.clone(), values)
        })
        .collect();
    let view = View {
        host: &super::stub::NULL,
        policy,
        aliases: BTreeMap::new(),
        types: BTreeMap::new(),
        pending,
        links: &[],
        log: &LinkLog::default(),
        today: effects::today(100)?,
    };
    view.laws(&rows, &rules::Framed::new(), 100)
        .map_err(Box::new)
}
