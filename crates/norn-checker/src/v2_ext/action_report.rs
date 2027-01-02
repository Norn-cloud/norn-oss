use std::collections::{BTreeMap, BTreeSet, VecDeque};

use norn_core::{CoreEnv, EvalExit, ValidatedInputs, Value as CoreValue, eval as eval_core};
use norn_ir::access::GenericActionSelector;
use norn_ir::v2::core::{Block, Op, RulePayloadV3};
use norn_ir::{ArtifactEnvelope, ArtifactKind, EntityRoot, PolicyRoot, SliceKey};
use serde_json::{Value, json};

use crate::declared_lifecycles;
use crate::ifc::v2::admission::ProgramFacts;

use super::made_links::made_links;
use super::{
    ACTION_KEYS, EXT, SLOT, admit_rule_cached, aliases, array, at, decode, extensions, snapshot_env,
};

pub const ACTION_REPORT_FORMAT: &str = "norn-checker/action-report@1";
pub const MAX_DEFINITION_REQUEST_BYTES: u64 = 8_388_608;
const DEFAULT_RULE_BUDGET: u64 = 10_000;
const TOP_SIZE_LIMIT: usize = 10;

type WriterMap = BTreeMap<String, BTreeMap<(String, String), BTreeSet<&'static str>>>;
type EntityLinks = BTreeMap<String, Vec<(String, String)>>;

#[derive(Default)]
struct ByteBreakdown {
    total: u64,
    actions: u64,
    entities: u64,
    policies: u64,
    labels: u64,
    other: u64,
    per_artifact: BTreeMap<String, u64>,
}

#[derive(Default)]
struct ReportTotals {
    caller_pins: usize,
    link_pins: usize,
    type_only_link_pins: usize,
    auto_made_links: usize,
    untied_pin_warnings: usize,
    proved_impossible: usize,
    unknown_enablement: usize,
    over_budget_rules: usize,
}

#[derive(Default)]
struct PinCounts {
    caller: usize,
    link: usize,
    type_only_link: usize,
    untied_warnings: usize,
}

struct PolicyGrants {
    has_policy: bool,
    grants_all: bool,
    granted: BTreeSet<String>,
}

struct ReportContext {
    links_by_type: EntityLinks,
    series_types: BTreeSet<String>,
    grants: PolicyGrants,
    reachable_lifecycle_states: BTreeMap<(String, String), BTreeSet<String>>,
    bytes: ByteBreakdown,
}

#[must_use]
pub fn action_report(artifacts: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> Value {
    let mut combined: Vec<&ArtifactEnvelope> =
        Vec::with_capacity(artifacts.len().saturating_add(base.len()));
    combined.extend(artifacts.iter());
    combined.extend(base.iter());

    let (links_by_type, series_types) = collect_entity_metadata(&combined);
    let ctx = ReportContext {
        links_by_type,
        series_types,
        grants: collect_granted_actions(&combined),
        reachable_lifecycle_states: collect_reachable_lifecycle_states(&combined),
        bytes: measure_artifact_bytes(artifacts),
    };

    let mut declared = extensions(artifacts);
    declared.sort_by(|(a, _), (b, _)| a.artifact_id.cmp(&b.artifact_id));

    let mut actions = Vec::new();
    let mut field_writers: WriterMap = BTreeMap::new();
    let mut unknown_writer_actions: Vec<Value> = Vec::new();
    let mut totals = ReportTotals::default();

    for (artifact, payload) in declared {
        let Some(action) = at(&payload, EXT).get("action") else {
            continue;
        };
        let entry = build_action_entry(
            artifact,
            action,
            &ctx,
            &mut field_writers,
            &mut unknown_writer_actions,
            &mut totals,
        );
        actions.push(entry);
    }

    sort_actions(&mut actions);
    let top_actions_by_size = top_by_size(&actions);
    let writers_json = render_writers(&field_writers);
    let framing_bytes = if artifacts.is_empty() {
        16_u64
    } else {
        15_u64.saturating_add(u64::try_from(artifacts.len()).unwrap_or(u64::MAX))
    };
    let request_bytes = ctx.bytes.total.saturating_add(framing_bytes);
    let headroom =
        i128::from(MAX_DEFINITION_REQUEST_BYTES).saturating_sub(i128::from(request_bytes));
    let headroom_i64 = i64::try_from(headroom).unwrap_or(i64::MIN);

    json!({
        "format": ACTION_REPORT_FORMAT,
        "summary": {
            "totalBytes": ctx.bytes.total,
            "maxRequestBytes": MAX_DEFINITION_REQUEST_BYTES,
            "headroomBytes": headroom_i64,
            "actionBytes": ctx.bytes.actions,
            "entityBytes": ctx.bytes.entities,
            "policyBytes": ctx.bytes.policies,
            "labelBytes": ctx.bytes.labels,
            "otherBytes": ctx.bytes.other,
            "actionCount": actions.len(),
            "callerPins": totals.caller_pins,
            "linkPins": totals.link_pins,
            "typeOnlyLinkPins": totals.type_only_link_pins,
            "autoMadeLinks": totals.auto_made_links,
            "untiedPinWarnings": totals.untied_pin_warnings,
            "provedImpossibleActions": totals.proved_impossible,
            "unknownEnablementActions": totals.unknown_enablement,
            "writtenFields": field_writers.len(),
            "unknownWriterActions": unknown_writer_actions.len(),
            "overBudgetRules": totals.over_budget_rules,
        },
        "topActionsBySize": top_actions_by_size,
        "actions": actions,
        "fieldWriters": Value::Object(writers_json),
        "unknownWriterActions": unknown_writer_actions,
    })
}

fn build_action_entry(
    artifact: &ArtifactEnvelope,
    action: &Value,
    ctx: &ReportContext,
    field_writers: &mut WriterMap,
    unknown_writer_actions: &mut Vec<Value>,
    totals: &mut ReportTotals,
) -> Value {
    let action_id = at(action, "/contract/actionId")
        .as_str()
        .unwrap_or(artifact.artifact_id.as_str())
        .to_owned();
    let envelope_size = ctx
        .bytes
        .per_artifact
        .get(artifact.artifact_id.as_str())
        .copied()
        .unwrap_or(0);

    let unknown_keys = unknown_action_keys(action);
    if !unknown_keys.is_empty() {
        unknown_writer_actions.push(json!({
            "artifactId": artifact.artifact_id,
            "actionId": action_id,
            "unknownKeys": unknown_keys,
        }));
    }

    let scope = snapshot_env(aliases(action).into_keys());
    let (rule_count, max_cost, budget, total_cost_est, over_count, always_refuses) =
        analyze_action_rules(action, &scope);
    totals.over_budget_rules = totals.over_budget_rules.saturating_add(over_count);

    let (pin_rows, auto_link_rows, counts) = analyze_pins_and_links(
        action,
        &ctx.links_by_type,
        &ctx.series_types,
        field_writers,
        (&action_id, &artifact.artifact_id),
    );
    totals.caller_pins = totals.caller_pins.saturating_add(counts.caller);
    totals.link_pins = totals.link_pins.saturating_add(counts.link);
    totals.type_only_link_pins = totals
        .type_only_link_pins
        .saturating_add(counts.type_only_link);
    totals.auto_made_links = totals.auto_made_links.saturating_add(auto_link_rows.len());
    totals.untied_pin_warnings = totals
        .untied_pin_warnings
        .saturating_add(counts.untied_warnings);

    collect_action_field_writers(action, &action_id, &artifact.artifact_id, field_writers);

    let reasons = enablement_reasons(
        &action_id,
        action,
        &scope,
        &ctx.grants,
        &ctx.reachable_lifecycle_states,
        always_refuses,
    );
    let status = if reasons.is_empty() {
        totals.unknown_enablement = totals.unknown_enablement.saturating_add(1);
        "unknown"
    } else {
        totals.proved_impossible = totals.proved_impossible.saturating_add(1);
        "proved_impossible"
    };

    json!({
        "artifactId": artifact.artifact_id,
        "actionId": action_id,
        "bytes": envelope_size,
        "ruleCount": rule_count,
        "maxRuleCostBound": max_cost,
        "ruleBudget": budget,
        "totalRuleCostBoundEstimate": total_cost_est,
        "overBudgetRuleCount": over_count,
        "pins": pin_rows,
        "autoLinks": auto_link_rows,
        "enablement": {
            "status": status,
            "reasons": reasons,
        },
    })
}

fn constant_written_state(raw: &Value, scope: &CoreEnv) -> Option<String> {
    let Ok((rule, facts)) = admit_rule_cached(raw, scope) else {
        return None;
    };
    if !rule.program.params.is_empty() || program_has_dynamic_op(&rule.program) {
        return None;
    }
    let inputs = ValidatedInputs::new(facts.admitted(), Vec::new(), BTreeMap::new()).ok()?;
    let report = eval_core(facts.admitted(), &inputs).ok()?;
    match report.exit {
        EvalExit::Value(CoreValue::Text(state)) => Some(state),
        EvalExit::Value(
            CoreValue::Bool(_)
            | CoreValue::Int(_)
            | CoreValue::Dec(_)
            | CoreValue::Instant(_)
            | CoreValue::Date(_)
            | CoreValue::Duration(_)
            | CoreValue::None
            | CoreValue::Some(_)
            | CoreValue::List(_)
            | CoreValue::Record(_)
            | CoreValue::Json(_),
        )
        | EvalExit::Trap(_)
        | EvalExit::OutOfFuel => None,
    }
}

fn enablement_reasons(
    action_id: &str,
    action: &Value,
    scope: &CoreEnv,
    grants: &PolicyGrants,
    reachable_lifecycle_states: &BTreeMap<(String, String), BTreeSet<String>>,
    always_refuses: bool,
) -> Vec<&'static str> {
    let mut reasons = Vec::new();
    if grants.has_policy && !grants.grants_all && !grants.granted.contains(action_id) {
        reasons.push("no_role_grants_action");
    }
    let binding_types: BTreeMap<&str, &str> = array(at(action, "/contract/bindings"))
        .iter()
        .filter_map(|b| Some((at(b, "/name").as_str()?, at(b, "/objectType").as_str()?)))
        .collect();
    let hits_unreachable = array(at(action, "/writes")).iter().any(|w| {
        let Some(property) = at(w, "/property").as_str() else {
            return false;
        };
        let Some(object_type) = at(w, "/objectType").as_str().or_else(|| {
            at(w, "/binding")
                .as_str()
                .and_then(|name| binding_types.get(name).copied())
        }) else {
            return false;
        };
        let Some(reachable) =
            reachable_lifecycle_states.get(&(object_type.to_owned(), property.to_owned()))
        else {
            return false;
        };
        constant_written_state(at(w, "/rule"), scope)
            .is_some_and(|target| !reachable.contains(target.as_str()))
    });
    if hits_unreachable {
        reasons.push("unreachable_lifecycle_state");
    }
    if always_refuses {
        reasons.push("guard_always_refuses");
    }
    reasons
}

fn measure_artifact_bytes(artifacts: &[ArtifactEnvelope]) -> ByteBreakdown {
    let mut out = ByteBreakdown::default();
    for artifact in artifacts {
        let size = canonical_byte_len(artifact);
        out.total = out.total.saturating_add(size);
        out.per_artifact.insert(artifact.artifact_id.clone(), size);
        match artifact.kind() {
            ArtifactKind::Action => out.actions = out.actions.saturating_add(size),
            ArtifactKind::Entity | ArtifactKind::Relation => {
                out.entities = out.entities.saturating_add(size);
            }
            ArtifactKind::Policy | ArtifactKind::Membership => {
                out.policies = out.policies.saturating_add(size);
            }
            ArtifactKind::Labels => out.labels = out.labels.saturating_add(size),
            ArtifactKind::Rule
            | ArtifactKind::Connector
            | ArtifactKind::Widget
            | ArtifactKind::Customization
            | ArtifactKind::Setting
            | ArtifactKind::BusinessPack
            | ArtifactKind::Derived
            | ArtifactKind::SourceSchema
            | ArtifactKind::Mapping
            | ArtifactKind::Law
            | ArtifactKind::DefinedConcept
            | ArtifactKind::Model => out.other = out.other.saturating_add(size),
        }
    }
    out
}

fn sort_actions(actions: &mut [Value]) {
    actions.sort_by(|a, b| {
        let a_key = (
            a.get("artifactId")
                .and_then(Value::as_str)
                .unwrap_or_default(),
            a.get("actionId")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        );
        let b_key = (
            b.get("artifactId")
                .and_then(Value::as_str)
                .unwrap_or_default(),
            b.get("actionId")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        );
        a_key.cmp(&b_key)
    });
}

fn top_by_size(actions: &[Value]) -> Vec<Value> {
    let mut by_size: Vec<&Value> = actions.iter().collect();
    by_size.sort_by(|a, b| {
        let a_bytes = a.get("bytes").and_then(Value::as_u64).unwrap_or(0);
        let b_bytes = b.get("bytes").and_then(Value::as_u64).unwrap_or(0);
        b_bytes.cmp(&a_bytes).then_with(|| {
            let a_id = a
                .get("actionId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let b_id = b
                .get("actionId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            a_id.cmp(b_id)
        })
    });
    by_size
        .into_iter()
        .take(TOP_SIZE_LIMIT)
        .map(|entry| {
            json!({
                "artifactId": entry.get("artifactId").cloned().unwrap_or(Value::Null),
                "actionId": entry.get("actionId").cloned().unwrap_or(Value::Null),
                "bytes": entry.get("bytes").cloned().unwrap_or_else(|| json!(0)),
                "ruleCount": entry.get("ruleCount").cloned().unwrap_or_else(|| json!(0)),
                "maxRuleCostBound": entry.get("maxRuleCostBound").cloned().unwrap_or_else(|| json!(0)),
            })
        })
        .collect()
}

fn render_writers(field_writers: &WriterMap) -> serde_json::Map<String, Value> {
    field_writers
        .iter()
        .map(|(field, entries)| {
            let list: Vec<Value> = entries
                .iter()
                .map(|((action_id, artifact_id), kinds)| {
                    json!({
                        "actionId": action_id,
                        "artifactId": artifact_id,
                        "kinds": kinds.iter().copied().collect::<Vec<_>>(),
                    })
                })
                .collect();
            (field.clone(), Value::Array(list))
        })
        .collect()
}

fn canonical_byte_len(artifact: &ArtifactEnvelope) -> u64 {
    norn_canonical::canonical_json_exact_of(artifact)
        .ok()
        .and_then(|bytes| u64::try_from(bytes.len()).ok())
        .unwrap_or(0)
}

fn unknown_action_keys(action: &Value) -> Vec<String> {
    let mut keys: Vec<String> = action
        .as_object()
        .into_iter()
        .flat_map(|map| map.keys())
        .filter(|key| !ACTION_KEYS.contains(&key.as_str()))
        .cloned()
        .collect();
    keys.sort();
    keys
}

fn resolve_lineage_links(
    ty: &str,
    parents: &BTreeMap<String, String>,
    out: &EntityLinks,
    direct_series: &BTreeSet<String>,
    sealed_links: &BTreeSet<(String, String)>,
) -> (Vec<(String, String)>, bool) {
    let mut lineage = Vec::new();
    let mut cursor = Some(ty);
    let mut visited = BTreeSet::new();
    while let Some(name) = cursor {
        if !visited.insert(name) {
            break;
        }
        lineage.push(name);
        cursor = parents.get(name).map(String::as_str);
    }
    let sealed_for_ty: BTreeSet<&str> = lineage
        .iter()
        .flat_map(|owner| {
            sealed_links
                .iter()
                .filter(move |(sealed_owner, _)| sealed_owner.as_str() == *owner)
                .map(|(_, link_id)| link_id.as_str())
        })
        .collect();
    let mut seen_link_ids: BTreeSet<String> = BTreeSet::new();
    let mut collected: Vec<(String, String)> = Vec::new();
    let mut is_series = false;
    for name in lineage {
        if direct_series.contains(name) {
            is_series = true;
        }
        if let Some(links) = out.get(name) {
            for (link_id, target) in links {
                if !sealed_for_ty.contains(link_id.as_str())
                    && seen_link_ids.insert(link_id.clone())
                {
                    collected.push((link_id.clone(), target.clone()));
                }
            }
        }
    }
    collected.sort();
    collected.dedup();
    (collected, is_series)
}

fn collect_entity_metadata(artifacts: &[&ArtifactEnvelope]) -> (EntityLinks, BTreeSet<String>) {
    let mut out: EntityLinks = BTreeMap::new();
    let mut direct_series: BTreeSet<String> = BTreeSet::new();
    let mut parents: BTreeMap<String, String> = BTreeMap::new();
    let mut all_types: BTreeSet<String> = BTreeSet::new();
    let mut sealed_links: BTreeSet<(String, String)> = BTreeSet::new();
    for artifact in artifacts {
        if artifact.kind() != ArtifactKind::Entity {
            continue;
        }
        if let Some(rev) = at(&super::payload_json(artifact), EXT).get("reversal")
            && let Ok(spec) = serde_json::from_value::<norn_ir::v2::ReversalSpec>(rev.clone())
        {
            sealed_links.insert((spec.event.0.clone(), spec.link.0));
            if let Some(chain) = spec.chain {
                sealed_links.insert((spec.event.0, chain.previous_link.0));
                sealed_links.insert((chain.parent.0, chain.latest_link.0));
            }
        }
        let Ok(root) = artifact.payload.to_json_value().decode::<EntityRoot>() else {
            continue;
        };
        match root {
            EntityRoot::V2(root) => {
                let def = root.object_type;
                all_types.insert(def.name.0.clone());
                if let Some(parent) = def.extends {
                    parents.insert(def.name.0.clone(), parent.0);
                }
                if def.identity.iter().any(|key| key.naming_series.is_some()) {
                    direct_series.insert(def.name.0.clone());
                }
                let entry = out.entry(def.name.0).or_default();
                for link in def.links {
                    let pair = (link.id.0, link.target.0);
                    if !entry.contains(&pair) {
                        entry.push(pair);
                    }
                }
            }
            EntityRoot::V2Extension(root) => {
                let ext = root.object_type_extension;
                let entry = out.entry(ext.target.0).or_default();
                for link in ext.links {
                    let pair = (link.id.0, link.target.0);
                    if !entry.contains(&pair) {
                        entry.push(pair);
                    }
                }
            }
            EntityRoot::V2Interface(_)
            | EntityRoot::V2PropertyTypes(_)
            | EntityRoot::V2Markings(_) => {}
        }
    }
    for links in out.values_mut() {
        links.sort();
        links.dedup();
    }
    let mut resolved_links: EntityLinks = BTreeMap::new();
    let mut series_types = BTreeSet::new();
    for ty in &all_types {
        let (collected, is_series) =
            resolve_lineage_links(ty, &parents, &out, &direct_series, &sealed_links);
        if is_series {
            series_types.insert(ty.clone());
        }
        resolved_links.insert(ty.clone(), collected);
    }
    for (ty, links) in out {
        resolved_links.entry(ty).or_insert(links);
    }
    (resolved_links, series_types)
}

fn collect_granted_actions(artifacts: &[&ArtifactEnvelope]) -> PolicyGrants {
    let mut has_policy = false;
    let mut grants_all = false;
    let mut granted = BTreeSet::new();
    for artifact in artifacts {
        if artifact.kind() != ArtifactKind::Policy {
            continue;
        }
        let Ok(PolicyRoot::Access(access)) =
            artifact.payload.to_json_value().decode::<PolicyRoot>()
        else {
            continue;
        };
        has_policy = true;
        if access
            .generic_rules
            .iter()
            .any(|rule| matches!(rule.actions, GenericActionSelector::AllAdmittedActions))
        {
            grants_all = true;
        }
        for rule in access.rules {
            for action in rule.actions {
                if action == "*" {
                    grants_all = true;
                } else {
                    granted.insert(action);
                }
            }
        }
    }
    PolicyGrants {
        has_policy,
        grants_all,
        granted,
    }
}

fn collect_reachable_lifecycle_states(
    artifacts: &[&ArtifactEnvelope],
) -> BTreeMap<(String, String), BTreeSet<String>> {
    let owned: Vec<ArtifactEnvelope> = artifacts.iter().map(|&a| a.clone()).collect();
    let mut out: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
    for declared in declared_lifecycles(&owned) {
        let mut reachable: BTreeSet<String> = BTreeSet::new();
        let mut queue: VecDeque<String> = VecDeque::new();
        for state in &declared.lifecycle.initial {
            if reachable.insert(state.clone()) {
                queue.push_back(state.clone());
            }
        }
        while let Some(state) = queue.pop_front() {
            for transition in &declared.lifecycle.transitions {
                if transition.from.iter().any(|from| from == &state)
                    && reachable.insert(transition.to.clone())
                {
                    queue.push_back(transition.to.clone());
                }
            }
        }
        let key = (
            declared.object_type.0.clone(),
            declared.lifecycle.property.as_str().to_owned(),
        );
        out.entry(key).or_default().extend(reachable);
    }
    out
}

fn each_rule<'v>(held: &'v Value, place: &str, found: &mut Vec<(String, &'v Value)>) {
    if held.get("program").is_some() && held.get("ruleId").is_some() {
        found.push((place.to_owned(), held));
        return;
    }
    for (name, part) in held.as_object().into_iter().flatten() {
        each_rule(part, &format!("{place}/{name}"), found);
    }
    for (index, part) in array(held).iter().enumerate() {
        each_rule(part, &format!("{place}/{index}"), found);
    }
}

fn block_has_dynamic_op(block: &Block) -> bool {
    block.lets.iter().any(|entry| match &entry.op {
        Op::Param { .. }
        | Op::Read { .. }
        | Op::Exists { .. }
        | Op::ReadSetting { .. }
        | Op::Tally { .. } => true,
        Op::If {
            then, otherwise, ..
        } => block_has_dynamic_op(then) || block_has_dynamic_op(otherwise),
        Op::Fold { step, .. } | Op::AgreeBy { step, .. } => block_has_dynamic_op(step),
        Op::Const { .. }
        | Op::Un { .. }
        | Op::Bin { .. }
        | Op::Div { .. }
        | Op::DateAddMonths { .. }
        | Op::IntervalsOverlap { .. }
        | Op::StartsWith { .. }
        | Op::Take { .. }
        | Op::Tokens { .. }
        | Op::DaysBetween { .. }
        | Op::SecondsBetween { .. }
        | Op::AddDays { .. }
        | Op::AddSeconds { .. }
        | Op::ResolveLocalTimestamp { .. }
        | Op::ListConcat { .. }
        | Op::ScaledBinary { .. }
        | Op::ListQuery { .. }
        | Op::Match { .. }
        | Op::Unwrap { .. }
        | Op::Record { .. }
        | Op::List { .. }
        | Op::Field { .. }
        | Op::Declassify { .. }
        | Op::Endorse { .. } => false,
    })
}

fn program_has_dynamic_op(program: &norn_ir::v2::core::CoreProgram) -> bool {
    block_has_dynamic_op(&program.body)
        || program.tables.iter().any(|table| {
            table.arms.iter().any(|arm| {
                arm.guard.as_ref().is_some_and(block_has_dynamic_op)
                    || block_has_dynamic_op(&arm.body)
            })
        })
}

fn is_constant_true_facts(rule: &RulePayloadV3, facts: &ProgramFacts) -> bool {
    if !rule.program.params.is_empty() || program_has_dynamic_op(&rule.program) {
        return false;
    }
    let Ok(inputs) = ValidatedInputs::new(facts.admitted(), Vec::new(), BTreeMap::new()) else {
        return false;
    };
    matches!(
        eval_core(facts.admitted(), &inputs),
        Ok(report) if matches!(report.exit, EvalExit::Value(CoreValue::Bool(true)))
    )
}

fn is_direct_precondition_rule(place: &str, pre_prefix: &str) -> bool {
    place
        .strip_prefix(pre_prefix)
        .and_then(|rest| rest.strip_suffix("/rule"))
        .is_some_and(|index| !index.is_empty() && index.bytes().all(|b| b.is_ascii_digit()))
}

fn analyze_action_rules(action: &Value, scope: &CoreEnv) -> (usize, u64, u64, u64, usize, bool) {
    let mut rules = Vec::new();
    each_rule(action, &format!("{SLOT}/action"), &mut rules);
    let pre_prefix = format!("{SLOT}/action/preconditions/");
    let mut rule_count: usize = 0;
    let mut max_cost: u64 = 0;
    let mut budget: u64 = DEFAULT_RULE_BUDGET;
    let mut total_cost: u64 = 0;
    let mut over_count: usize = 0;
    let mut always_refuses = false;

    for (place, raw) in rules {
        if let Ok((rule, facts)) = admit_rule_cached(raw, scope) {
            rule_count = rule_count.saturating_add(1);
            let report = facts.totality_report();
            let rule_budget = facts.admitted().budget();
            budget = rule_budget;
            max_cost = max_cost.max(report.cost_bound);
            total_cost = total_cost.saturating_add(report.cost_bound);
            if facts.over_budget() {
                over_count = over_count.saturating_add(1);
            }
            if is_direct_precondition_rule(&place, &pre_prefix)
                && is_constant_true_facts(&rule, &facts)
            {
                always_refuses = true;
            }
        }
    }
    (
        rule_count,
        max_cost,
        budget,
        total_cost,
        over_count,
        always_refuses,
    )
}

fn rule_reads_info(raw: &Value, system_params: &BTreeSet<&str>) -> (BTreeSet<String>, bool) {
    let Ok(rule) = decode(raw) else {
        return (BTreeSet::new(), false);
    };
    let mut read_aliases = BTreeSet::new();
    rule.program.each_op(&mut |op| {
        if let Op::Read { path } | Op::Exists { path } = op {
            read_aliases.insert(path.alias.clone());
        }
    });
    let reads_system = rule
        .program
        .used_params()
        .iter()
        .any(|param| system_params.contains(param));
    (read_aliases, reads_system)
}

fn collect_tied_and_written(action: &Value, tied: &mut BTreeSet<String>) -> BTreeSet<String> {
    let system_params: BTreeSet<&str> = at(action, "/systemParams")
        .as_object()
        .into_iter()
        .flat_map(|map| map.keys().map(String::as_str))
        .collect();
    let mut write_dependent: BTreeSet<String> = BTreeSet::new();
    for lw in array(at(action, "/linkWrites")) {
        if let Some(target) = at(lw, "/targetBinding").as_str() {
            tied.insert(target.to_owned());
        }
        if let Some(source) = at(lw, "/alias")
            .as_str()
            .or_else(|| at(lw, "/binding").as_str())
        {
            write_dependent.insert(source.to_owned());
        }
        for key in ["/targetId", "/rule", "/when"] {
            let (read_aliases, _) = rule_reads_info(at(lw, key), &system_params);
            write_dependent.extend(read_aliases);
        }
    }
    for guard in array(at(action, "/preconditions")) {
        let (read_aliases, reads_system) = rule_reads_info(at(guard, "/rule"), &system_params);
        if read_aliases.len() > 1 || reads_system {
            tied.extend(read_aliases);
        }
    }

    for write in array(at(action, "/writes")) {
        if let Some(binding) = at(write, "/binding").as_str() {
            write_dependent.insert(binding.to_owned());
        }
        let (read_aliases, _) = rule_reads_info(at(write, "/rule"), &system_params);
        write_dependent.extend(read_aliases);
    }
    for transfer in array(at(action, "/transfers")) {
        for key in ["/from", "/to"] {
            if let Some(binding) = at(transfer, key).as_str() {
                write_dependent.insert(binding.to_owned());
            }
        }
        let (read_aliases, _) = rule_reads_info(at(transfer, "/amount"), &system_params);
        write_dependent.extend(read_aliases);
    }
    if let Some(binding) = at(action, "/acceptReceipt/binding").as_str() {
        write_dependent.insert(binding.to_owned());
    }
    for rows in array(at(action, "/ownedRows")) {
        if let Some(binding) = at(rows, "/binding").as_str() {
            write_dependent.insert(binding.to_owned());
        }
    }
    write_dependent
}

fn analyze_pins_and_links(
    action: &Value,
    links_by_type: &EntityLinks,
    series_types: &BTreeSet<String>,
    field_writers: &mut WriterMap,
    (action_id, artifact_id): (&str, &str),
) -> (Vec<Value>, Vec<Value>, PinCounts) {
    let bindings = array(at(action, "/contract/bindings"));
    let trigger_name = bindings
        .iter()
        .find(|b| at(b, "/mode").as_str() == Some("consume"))
        .or_else(|| {
            bindings
                .iter()
                .find(|b| at(b, "/mode").as_str() == Some("pin"))
        })
        .and_then(|b| at(b, "/name").as_str());

    let mut slice_map: BTreeMap<String, SliceKey> = BTreeMap::new();
    for entry in array(at(action, "/slice")) {
        if let Some(name) = at(entry, "/name").as_str()
            && let Ok(key) = serde_json::from_value::<SliceKey>(at(entry, "/key").clone())
        {
            slice_map.insert(name.to_owned(), key);
        }
    }

    let bound_list: Vec<(String, String, bool)> = bindings
        .iter()
        .filter_map(|b| {
            let name = at(b, "/name").as_str()?.to_owned();
            let object_type = at(b, "/objectType").as_str()?.to_owned();
            let created = at(b, "/mode").as_str() == Some("produce");
            Some((name, object_type, created))
        })
        .collect();

    let created_links = made_links(
        &bound_list,
        |item| (item.2, item.1.as_str()),
        |owner| {
            links_by_type.get(owner).map_or_default(|pairs| {
                pairs
                    .iter()
                    .map(|(link, target)| (link.as_str(), target.as_str()))
                    .collect()
            })
        },
    );

    let mut tied: BTreeSet<String> = BTreeSet::new();
    let mut auto_links_json = Vec::new();
    for item in &created_links {
        tied.insert(item.target.0.clone());
        auto_links_json.push(json!({
            "source": item.source.0,
            "sourceType": item.source.1,
            "link": item.link,
            "target": item.target.0,
            "targetType": item.target.1,
        }));
        record_writer(
            field_writers,
            format!("{}.@link.{}", item.source.1, item.link),
            action_id,
            artifact_id,
            "auto_link",
        );
    }

    let write_dependent = collect_tied_and_written(action, &mut tied);
    let (pin_rows, counts) = classify_pins(
        bindings,
        trigger_name,
        &slice_map,
        series_types,
        &tied,
        &write_dependent,
    );
    (pin_rows, auto_links_json, counts)
}

fn classify_pins(
    bindings: &[Value],
    trigger_name: Option<&str>,
    slice_map: &BTreeMap<String, SliceKey>,
    series_types: &BTreeSet<String>,
    tied: &BTreeSet<String>,
    write_dependent: &BTreeSet<String>,
) -> (Vec<Value>, PinCounts) {
    let mut pin_rows = Vec::new();
    let mut counts = PinCounts::default();

    for binding in bindings {
        let Some(name) = at(binding, "/name").as_str() else {
            continue;
        };
        let object_type = at(binding, "/objectType").as_str().unwrap_or_default();
        let binding_mode = at(binding, "/mode").as_str().unwrap_or_default();

        let (filled_by, from, link, requires_caller_id) = if binding_mode == "produce" {
            ("created", None, None, !series_types.contains(object_type))
        } else if Some(name) == trigger_name {
            ("trigger", None, None, true)
        } else if let Some(SliceKey::Link { from, link }) = slice_map.get(name) {
            if link == name {
                counts.link = counts.link.saturating_add(1);
                ("link", Some(from.as_str()), Some(link.as_str()), false)
            } else {
                counts.type_only_link = counts.type_only_link.saturating_add(1);
                (
                    "typeOnlyLink",
                    Some(from.as_str()),
                    Some(link.as_str()),
                    false,
                )
            }
        } else {
            counts.caller = counts.caller.saturating_add(1);
            ("caller", None, None, true)
        };

        let untied_warning =
            filled_by == "caller" && !tied.contains(name) && write_dependent.contains(name);
        if untied_warning {
            counts.untied_warnings = counts.untied_warnings.saturating_add(1);
        }

        let mut row = json!({
            "name": name,
            "objectType": object_type,
            "mode": binding_mode,
            "filledBy": filled_by,
            "requiresCallerId": requires_caller_id,
            "untiedWarning": untied_warning,
        });
        if let (Some(map), Some(from_val), Some(link_val)) = (row.as_object_mut(), from, link) {
            map.insert("from".to_owned(), json!(from_val));
            map.insert("link".to_owned(), json!(link_val));
        }
        pin_rows.push(row);
    }

    (pin_rows, counts)
}

fn record_writer(
    field_writers: &mut WriterMap,
    field: String,
    action_id: &str,
    artifact_id: &str,
    kind: &'static str,
) {
    field_writers
        .entry(field)
        .or_default()
        .entry((action_id.to_owned(), artifact_id.to_owned()))
        .or_default()
        .insert(kind);
}

fn collect_action_field_writers(
    action: &Value,
    action_id: &str,
    artifact_id: &str,
    field_writers: &mut WriterMap,
) {
    let mut binding_types: BTreeMap<&str, &str> = BTreeMap::new();
    for b in array(at(action, "/contract/bindings")) {
        if let (Some(name), Some(ty)) = (at(b, "/name").as_str(), at(b, "/objectType").as_str()) {
            binding_types.insert(name, ty);
        }
    }

    for write in array(at(action, "/writes")) {
        let binding = at(write, "/binding").as_str().unwrap_or_default();
        let object_type = at(write, "/objectType")
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| binding_types.get(binding).copied())
            .unwrap_or_default();
        if let Some(property) = at(write, "/property").as_str()
            && !object_type.is_empty()
        {
            record_writer(
                field_writers,
                format!("{object_type}.{property}"),
                action_id,
                artifact_id,
                "write",
            );
        }
    }

    collect_receipt_and_transfer_writers(
        action,
        &binding_types,
        action_id,
        artifact_id,
        field_writers,
    );
    collect_link_and_row_writers(
        action,
        &binding_types,
        action_id,
        artifact_id,
        field_writers,
    );
}

fn collect_receipt_and_transfer_writers(
    action: &Value,
    binding_types: &BTreeMap<&str, &str>,
    action_id: &str,
    artifact_id: &str,
    field_writers: &mut WriterMap,
) {
    let receipt = at(action, "/acceptReceipt");
    if let Some(binding) = at(receipt, "/binding").as_str()
        && let Some(object_type) = binding_types.get(binding).copied()
    {
        if let Some(digest) = at(receipt, "/digestProperty").as_str() {
            record_writer(
                field_writers,
                format!("{object_type}.{digest}"),
                action_id,
                artifact_id,
                "receipt",
            );
        }
        for (property, _) in at(receipt, "/resultBindings")
            .as_object()
            .into_iter()
            .flatten()
        {
            record_writer(
                field_writers,
                format!("{object_type}.{property}"),
                action_id,
                artifact_id,
                "receipt",
            );
        }
    }

    for transfer in array(at(action, "/transfers")) {
        if let Some(property) = at(transfer, "/property").as_str() {
            for key in ["/from", "/to"] {
                if let Some(binding) = at(transfer, key).as_str()
                    && let Some(object_type) = binding_types.get(binding).copied()
                {
                    record_writer(
                        field_writers,
                        format!("{object_type}.{property}"),
                        action_id,
                        artifact_id,
                        "transfer",
                    );
                }
            }
        }
    }
}

fn collect_link_and_row_writers(
    action: &Value,
    binding_types: &BTreeMap<&str, &str>,
    action_id: &str,
    artifact_id: &str,
    field_writers: &mut WriterMap,
) {
    for lw in array(at(action, "/linkWrites")) {
        let alias = at(lw, "/alias").as_str().unwrap_or_default();
        let object_type = at(lw, "/objectType")
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| binding_types.get(alias).copied())
            .unwrap_or_default();
        if let Some(link) = at(lw, "/link").as_str()
            && !object_type.is_empty()
        {
            record_writer(
                field_writers,
                format!("{object_type}.@link.{link}"),
                action_id,
                artifact_id,
                "link",
            );
        }
    }

    for rows in array(at(action, "/ownedRows")) {
        let binding = at(rows, "/binding").as_str().unwrap_or_default();
        let object_type = binding_types.get(binding).copied().unwrap_or_default();
        let collection = at(rows, "/collection")
            .as_str()
            .or_else(|| at(rows, "/childType").as_str())
            .unwrap_or_default();
        if !object_type.is_empty() && !collection.is_empty() {
            record_writer(
                field_writers,
                format!("{object_type}.@owned.{collection}"),
                action_id,
                artifact_id,
                "owned_rows",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use norn_ir::v2::closure::LawPolicy;
    use norn_ir::v2::core::{
        Block, CoreProgram, Let, Literal, Op, ReadPath, RulePayloadV3, RuleVersionV3,
    };
    use norn_ir::v2::idx::{Idx, IdxVec, ValueId};
    use norn_ir::v2::ty::CoreType;
    use norn_ir::{
        ArtifactLifecycle, ArtifactPayload, ArtifactProvenance, PropertyId, ProvenanceSource,
        ScopeRef, SliceDeclaration,
    };

    fn const_bool_rule(rule_id: &str, flag: bool) -> Value {
        let result = ValueId::from_raw(0);
        let payload = RulePayloadV3 {
            rule_version: RuleVersionV3::V3,
            rule_id: rule_id.to_owned(),
            params: BTreeMap::new(),
            output: CoreType::Bool,
            slice: Vec::<SliceDeclaration>::new(),
            program: CoreProgram {
                params: IdxVec::new(),
                tables: IdxVec::new(),
                body: Block {
                    lets: vec![Let {
                        id: result,
                        ty: CoreType::Bool,
                        op: Op::Const {
                            value: Literal::Bool(flag),
                        },
                    }],
                    result,
                },
            },
            bound: None,
            on_unknown: LawPolicy::default(),
        };
        serde_json::to_value(payload).unwrap_or(Value::Null)
    }

    fn read_bool_rule(rule_id: &str, alias: &str, property: &str) -> Value {
        let result = ValueId::from_raw(0);
        let payload = RulePayloadV3 {
            rule_version: RuleVersionV3::V3,
            rule_id: rule_id.to_owned(),
            params: BTreeMap::new(),
            output: CoreType::Bool,
            slice: Vec::<SliceDeclaration>::new(),
            program: CoreProgram {
                params: IdxVec::new(),
                tables: IdxVec::new(),
                body: Block {
                    lets: vec![Let {
                        id: result,
                        ty: CoreType::Bool,
                        op: Op::Read {
                            path: ReadPath {
                                alias: alias.to_owned(),
                                hops: Vec::new(),
                                property: PropertyId(property.to_owned()),
                            },
                        },
                    }],
                    result,
                },
            },
            bound: None,
            on_unknown: LawPolicy::default(),
        };
        serde_json::to_value(payload).unwrap_or(Value::Null)
    }

    fn envelope(
        kind: &ArtifactKind,
        artifact_id: &str,
        name: &str,
        payload: Value,
    ) -> ArtifactEnvelope {
        let json_payload: norn_ir::JsonValue =
            serde_json::from_value(payload).unwrap_or(norn_ir::JsonValue::Null);
        let artifact_payload = ArtifactPayload::from_kind_json(kind, json_payload)
            .unwrap_or_else(|_| ArtifactPayload::from_kind_object(kind, BTreeMap::new()));
        ArtifactEnvelope {
            ir_version: norn_ir::SUPPORTED_IR_VERSION.to_owned(),
            artifact_id: artifact_id.to_owned(),
            namespace: "acme".to_owned(),
            name: name.to_owned(),
            version: "1.0.0".to_owned(),
            lifecycle: ArtifactLifecycle::Active,
            scope: ScopeRef::default(),
            dependencies: Vec::new(),
            provenance: ArtifactProvenance {
                source: ProvenanceSource::AuthoringSdk,
                source_path: None,
                actor_id: None,
                created_at: None,
            },
            payload: artifact_payload,
        }
    }

    fn action_envelope(action_id: &str, action_body: &Value) -> ArtifactEnvelope {
        let mut extensions = serde_json::Map::new();
        extensions.insert("norn.v2/1.0.0".to_owned(), json!({ "action": action_body }));
        envelope(
            &ArtifactKind::Action,
            &format!("acme.{action_id}"),
            action_id,
            json!({
                "actionVersion": "0.1.0",
                "actionId": action_id,
                "extensions": extensions,
            }),
        )
    }

    #[test]
    fn reports_pins_writers_size_and_always_refusing_guard() {
        norn_testkit::finite::check_property([false, true], |refuse_const| {
            let guard_rule = const_bool_rule("acme.dead.guard", refuse_const);
            let write_rule = const_bool_rule("acme.dead.write", false);
            let action = action_envelope(
                "dead_action",
                &json!({
                    "contract": {
                        "actionId": "dead_action",
                        "bindings": [
                            {"name": "voucher", "objectType": "Voucher", "mode": "pin"},
                            {"name": "buyer", "objectType": "Party", "mode": "pin"},
                            {"name": "extra", "objectType": "Depot", "mode": "pin"}
                        ]
                    },
                    "slice": [
                        {"name": "voucher", "objectType": "Voucher", "key": "triggerObject", "optional": false},
                        {"name": "buyer", "objectType": "Party", "key": {"link": {"from": "voucher", "link": "counterparty"}}, "optional": false},
                        {"name": "extra", "objectType": "Depot", "key": "triggerObject", "optional": false}
                    ],
                    "preconditions": [
                        {"refusal": "always", "rule": guard_rule}
                    ],
                    "writes": [
                        {"binding": "extra", "objectType": "Depot", "property": "active", "rule": write_rule}
                    ]
                }),
            );

            let report = action_report(&[action], &[]);
            assert_eq!(report["format"], ACTION_REPORT_FORMAT);
            assert_eq!(report["summary"]["actionCount"], 1);
            assert_eq!(report["summary"]["typeOnlyLinkPins"], 1);
            assert_eq!(report["summary"]["callerPins"], 1);
            assert_eq!(report["summary"]["untiedPinWarnings"], 1);
            assert_eq!(
                report["summary"]["provedImpossibleActions"],
                usize::from(refuse_const)
            );
            assert_eq!(
                report["actions"][0]["enablement"]["status"],
                if refuse_const {
                    "proved_impossible"
                } else {
                    "unknown"
                }
            );
            assert_eq!(
                report["fieldWriters"]["Depot.active"][0]["actionId"],
                "dead_action"
            );
            assert!(report["actions"][0]["bytes"].as_u64().unwrap_or(0) > 0);
        });
    }

    fn read_two_aliases_rule(
        rule_id: &str,
        alias_a: &str,
        prop_a: &str,
        alias_b: &str,
        prop_b: &str,
    ) -> Value {
        let a = ValueId::from_raw(0);
        let b = ValueId::from_raw(1);
        let result = ValueId::from_raw(2);
        let payload = RulePayloadV3 {
            rule_version: RuleVersionV3::V3,
            rule_id: rule_id.to_owned(),
            params: BTreeMap::new(),
            output: CoreType::Bool,
            slice: Vec::<SliceDeclaration>::new(),
            program: CoreProgram {
                params: IdxVec::new(),
                tables: IdxVec::new(),
                body: Block {
                    lets: vec![
                        Let {
                            id: a,
                            ty: CoreType::Bool,
                            op: Op::Read {
                                path: ReadPath {
                                    alias: alias_a.to_owned(),
                                    hops: Vec::new(),
                                    property: PropertyId(prop_a.to_owned()),
                                },
                            },
                        },
                        Let {
                            id: b,
                            ty: CoreType::Bool,
                            op: Op::Read {
                                path: ReadPath {
                                    alias: alias_b.to_owned(),
                                    hops: Vec::new(),
                                    property: PropertyId(prop_b.to_owned()),
                                },
                            },
                        },
                        Let {
                            id: result,
                            ty: CoreType::Bool,
                            op: Op::Bin {
                                fun: norn_ir::v2::core::BinOp::And,
                                lhs: a,
                                rhs: b,
                            },
                        },
                    ],
                    result,
                },
            },
            bound: None,
            on_unknown: LawPolicy::default(),
        };
        serde_json::to_value(payload).unwrap_or(Value::Null)
    }

    #[test]
    fn tied_caller_pin_suppresses_untied_warning_and_flags_unknown_keys() {
        norn_testkit::finite::check_property([0_u8, 1, 2], |guard_kind| {
            let guard_rule = match guard_kind {
                0 => const_bool_rule("acme.ok.guard", false),
                1 => read_bool_rule("acme.ok.guard", "extra", "ready"),
                _ => read_two_aliases_rule("acme.ok.guard", "extra", "ready", "voucher", "ready"),
            };
            let write_rule = const_bool_rule("acme.ok.write", true);
            let action = action_envelope(
                "tied_action",
                &json!({
                    "contract": {
                        "actionId": "tied_action",
                        "bindings": [
                            {"name": "voucher", "objectType": "Voucher", "mode": "pin"},
                            {"name": "counterparty", "objectType": "Party", "mode": "pin"},
                            {"name": "extra", "objectType": "Depot", "mode": "pin"}
                        ]
                    },
                    "slice": [
                        {"name": "voucher", "objectType": "Voucher", "key": "triggerObject", "optional": false},
                        {"name": "counterparty", "objectType": "Party", "key": {"link": {"from": "voucher", "link": "counterparty"}}, "optional": false},
                        {"name": "extra", "objectType": "Depot", "key": "triggerObject", "optional": false}
                    ],
                    "preconditions": [
                        {
                            "refusal": "not_ready",
                            "rule": guard_rule,
                            "payload": {"rule": const_bool_rule("acme.ok.payload", true)}
                        }
                    ],
                    "writes": [
                        {"binding": "extra", "objectType": "Depot", "property": "active", "rule": write_rule}
                    ],
                    "futureEffect": []
                }),
            );

            let report = action_report(&[action], &[]);
            assert_eq!(report["summary"]["linkPins"], 1);
            assert_eq!(report["summary"]["callerPins"], 1);
            assert_eq!(
                report["summary"]["untiedPinWarnings"],
                usize::from(guard_kind != 2)
            );
            assert_eq!(report["summary"]["provedImpossibleActions"], 0);
            assert_eq!(report["summary"]["unknownEnablementActions"], 1);
            assert_eq!(report["summary"]["unknownWriterActions"], 1);
            assert_eq!(
                report["unknownWriterActions"][0]["unknownKeys"],
                json!(["futureEffect"])
            );
        });
    }

    fn lifecycle_doc_entity(has_series: bool) -> ArtifactEnvelope {
        let identity = if has_series {
            json!([{
                "name": "primary",
                "properties": ["code"],
                "namingSeries": {
                    "pattern": "DOC-{####}",
                    "timezone": "UTC",
                    "resetPolicy": "never",
                    "gapPolicy": "gapless_within_commit"
                }
            }])
        } else {
            json!([{"name": "primary", "properties": ["code"]}])
        };
        let entity = envelope(
            &ArtifactKind::Entity,
            "acme.Doc.entity",
            "Doc",
            json!({
                "entityVersion": "2.0",
                "objectType": {
                    "name": "acme.Doc",
                    "properties": [
                        {"id": "code", "type": {"kind": "text"}},
                        {"id": "status", "type": {"kind": "enum", "values": [
                            {"value": "draft"}, {"value": "active"},
                            {"value": "archived"}, {"value": "purged"}
                        ]}}
                    ],
                    "identity": identity,
                    "lifecycles": [{
                        "property": "status",
                        "initial": ["draft"],
                        "terminal": ["purged"],
                        "transitions": [
                            {"id": "activate", "from": ["draft"], "to": "active"},
                            {"id": "purge", "from": ["archived"], "to": "purged"}
                        ]
                    }]
                }
            }),
        );
        assert!(
            entity
                .payload
                .to_json_value()
                .decode::<EntityRoot>()
                .is_ok()
        );
        entity
    }

    fn const_enum_rule(rule_id: &str, value: &str, variants: &[&str]) -> Value {
        let result = ValueId::from_raw(0);
        let enum_ty = CoreType::Enum {
            values: variants.iter().copied().map(str::to_owned).collect(),
        };
        let payload = RulePayloadV3 {
            rule_version: RuleVersionV3::V3,
            rule_id: rule_id.to_owned(),
            params: BTreeMap::new(),
            output: enum_ty.clone(),
            slice: Vec::<SliceDeclaration>::new(),
            program: CoreProgram {
                params: IdxVec::new(),
                tables: IdxVec::new(),
                body: Block {
                    lets: vec![Let {
                        id: result,
                        ty: enum_ty,
                        op: Op::Const {
                            value: Literal::Enum(value.to_owned()),
                        },
                    }],
                    result,
                },
            },
            bound: None,
            on_unknown: LawPolicy::default(),
        };
        serde_json::to_value(payload).unwrap_or(Value::Null)
    }

    #[test]
    fn qualified_action_matches_scoped_unreachable_lifecycle_and_produce_series_caller_id() {
        norn_testkit::finite::check_property([false, true], |has_series| {
            let entity = lifecycle_doc_entity(has_series);
            let states = ["draft", "active", "archived", "purged"];
            let activate = action_envelope(
                "acme.activate",
                &json!({
                    "contract": {
                        "actionId": "acme.activate",
                        "bindings": [{"name": "doc", "objectType": "acme.Doc", "mode": "pin"}]
                    },
                    "slice": [
                        {"name": "doc", "objectType": "acme.Doc", "key": "triggerObject", "optional": false}
                    ]
                }),
            );
            let purged_write = const_enum_rule("acme.purge.status", "purged", &states);
            let purge = action_envelope(
                "acme.purge",
                &json!({
                    "contract": {
                        "actionId": "acme.purge",
                        "bindings": [{"name": "doc", "objectType": "acme.Doc", "mode": "pin"}]
                    },
                    "slice": [
                        {"name": "doc", "objectType": "acme.Doc", "key": "triggerObject", "optional": false}
                    ],
                    "writes": [
                        {"binding": "doc", "objectType": "acme.Doc", "property": "status", "rule": purged_write}
                    ]
                }),
            );
            let active_write = const_enum_rule("other.purge.status", "active", &states);
            let reachable_named_purge = action_envelope(
                "other.purge",
                &json!({
                    "contract": {
                        "actionId": "other.purge",
                        "bindings": [{"name": "doc", "objectType": "acme.Doc", "mode": "pin"}]
                    },
                    "slice": [
                        {"name": "doc", "objectType": "acme.Doc", "key": "triggerObject", "optional": false}
                    ],
                    "writes": [
                        {"binding": "doc", "objectType": "acme.Doc", "property": "status", "rule": active_write}
                    ]
                }),
            );
            let create = action_envelope(
                "acme.create",
                &json!({
                    "contract": {
                        "actionId": "acme.create",
                        "bindings": [{"name": "doc", "objectType": "acme.Doc", "mode": "produce"}]
                    },
                    "slice": []
                }),
            );

            let report = action_report(
                &[entity, activate, purge, reachable_named_purge, create],
                &[],
            );
            let find = |id: &str| {
                report["actions"]
                    .as_array()
                    .and_then(|arr| arr.iter().find(|a| a["actionId"] == id))
                    .cloned()
                    .unwrap_or(Value::Null)
            };
            assert_eq!(find("acme.activate")["enablement"]["status"], "unknown");
            assert_eq!(find("other.purge")["enablement"]["status"], "unknown");
            assert_eq!(
                find("acme.purge")["enablement"]["status"],
                "proved_impossible"
            );
            assert_eq!(
                find("acme.purge")["enablement"]["reasons"],
                json!(["unreachable_lifecycle_state"])
            );
            assert_eq!(
                find("acme.create")["pins"][0]["requiresCallerId"],
                json!(!has_series)
            );
        });
    }

    #[test]
    fn reports_ungranted_policy_and_wildcard_policy() {
        norn_testkit::finite::check_property([false, true], |wildcard| {
            let write_rule = const_bool_rule("acme.p.write", true);
            let allowed = action_envelope(
                "allowed_action",
                &json!({
                    "contract": {
                        "actionId": "allowed_action",
                        "bindings": [{"name": "doc", "objectType": "Doc", "mode": "pin"}]
                    },
                    "slice": [
                        {"name": "doc", "objectType": "Doc", "key": "triggerObject", "optional": false}
                    ],
                    "writes": [
                        {"binding": "doc", "objectType": "Doc", "property": "flag", "rule": write_rule}
                    ]
                }),
            );
            let orphan = action_envelope(
                "orphan_action",
                &json!({
                    "contract": {
                        "actionId": "orphan_action",
                        "bindings": [{"name": "doc", "objectType": "Doc", "mode": "pin"}]
                    },
                    "slice": [
                        {"name": "doc", "objectType": "Doc", "key": "triggerObject", "optional": false}
                    ]
                }),
            );
            let granted = if wildcard { "*" } else { "allowed_action" };
            let policy = envelope(
                &ArtifactKind::Policy,
                "acme.access.policy",
                "policy",
                json!({
                    "accessVersion": "0.1",
                    "policyId": "acme.access",
                    "rules": [{
                        "ruleId": "grant_clerk",
                        "actions": [granted],
                        "resourceType": "acme.Doc",
                        "scope": {"dimensions": ["org"]},
                        "allOf": [{"role": {"anyOf": ["clerk"]}}]
                    }]
                }),
            );
            assert!(matches!(
                policy.payload.to_json_value().decode::<PolicyRoot>(),
                Ok(PolicyRoot::Access(_))
            ));
            let report = action_report(&[allowed, orphan, policy], &[]);
            assert_eq!(
                report["summary"]["provedImpossibleActions"],
                usize::from(!wildcard)
            );
            let orphan_entry = report["actions"]
                .as_array()
                .and_then(|arr| arr.iter().find(|a| a["actionId"] == "orphan_action"))
                .cloned()
                .unwrap_or(Value::Null);
            if wildcard {
                assert_eq!(orphan_entry["enablement"]["status"], "unknown");
            } else {
                assert_eq!(orphan_entry["enablement"]["status"], "proved_impossible");
                assert_eq!(
                    orphan_entry["enablement"]["reasons"],
                    json!(["no_role_grants_action"])
                );
            }
        });
    }

    #[test]
    fn reports_receipt_transfer_link_and_owned_row_writers() {
        norn_testkit::finite::check_property(["balance", "credit"], |transfer_prop| {
            let action = action_envelope(
                "settle",
                &json!({
                    "contract": {
                        "actionId": "settle",
                        "bindings": [
                            {"name": "src", "objectType": "Wallet", "mode": "pin"},
                            {"name": "dst", "objectType": "Wallet", "mode": "pin"},
                            {"name": "doc", "objectType": "Voucher", "mode": "pin"}
                        ]
                    },
                    "slice": [
                        {"name": "src", "objectType": "Wallet", "key": "triggerObject", "optional": false},
                        {"name": "dst", "objectType": "Wallet", "key": "triggerObject", "optional": false},
                        {"name": "doc", "objectType": "Voucher", "key": "triggerObject", "optional": false}
                    ],
                    "acceptReceipt": {
                        "binding": "doc",
                        "digestProperty": "receipt_sha",
                        "resultBindings": {"settled_amount": "amount"}
                    },
                    "transfers": [
                        {"from": "src", "to": "dst", "property": transfer_prop}
                    ],
                    "linkWrites": [
                        {"alias": "doc", "link": "wallet"}
                    ],
                    "ownedRows": [
                        {"binding": "doc", "collection": "lines"}
                    ]
                }),
            );

            let report = action_report(&[action], &[]);
            let writers = &report["fieldWriters"];
            assert_eq!(
                writers["Voucher.receipt_sha"][0]["kinds"],
                json!(["receipt"])
            );
            assert_eq!(
                writers["Voucher.settled_amount"][0]["kinds"],
                json!(["receipt"])
            );
            assert_eq!(
                writers[format!("Wallet.{transfer_prop}")][0]["kinds"],
                json!(["transfer"])
            );
            assert_eq!(writers["Voucher.@link.wallet"][0]["kinds"], json!(["link"]));
            assert_eq!(
                writers["Voucher.@owned.lines"][0]["kinds"],
                json!(["owned_rows"])
            );
        });
    }
}
