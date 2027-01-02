use std::collections::{BTreeMap, BTreeSet};

use norn_core::Abs;
use norn_ir::v2::core::{Block, CoreProgram, Let, Literal, Op, RulePayloadV3, UnOp};
use norn_ir::v2::idx::{Idx, IdxVec, ValueId};
use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange};
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, EntityRoot, LinkId, ObjectTypeName, SliceDeclaration,
};
use serde_json::{Value, json};

use crate::obligations::prove::{
    ActionPreservation, LinearSolver, PreservationPool, Violation, certify_rule_for_action,
    law::{self, Declaration},
};
use crate::{Diagnostic, EntityArtifactSetContext};

use super::law_flow;
use super::{EXT, World, array, at, decode, payload_json};

pub const LAW_GAPS_FORMAT: &str = "norn-checker/law-gaps@1";
pub const DEFAULT_LAW_GAPS_LIMIT: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutcomeKind {
    CaughtByLaw,
    RejectedElsewhere,
    Survived,
    InvalidMutant,
    Unknown,
}

impl OutcomeKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::CaughtByLaw => "caught_by_law",
            Self::RejectedElsewhere => "rejected_elsewhere",
            Self::Survived => "survived",
            Self::InvalidMutant => "invalid_mutant",
            Self::Unknown => "unknown",
        }
    }
}

struct VariantOutcome {
    kind: OutcomeKind,
    reason: &'static str,
    law_id: Option<String>,
    law_artifact_id: Option<String>,
    counterexample: Option<BTreeMap<String, String>>,
    diagnostic_codes: Vec<String>,
}

impl VariantOutcome {
    fn simple(kind: OutcomeKind, reason: &'static str) -> Self {
        Self {
            kind,
            reason,
            law_id: None,
            law_artifact_id: None,
            counterexample: None,
            diagnostic_codes: Vec::new(),
        }
    }
}

#[derive(Clone)]
struct EffectiveLaw {
    artifact_id: String,
    law_id: String,
    owner_type: String,
    owner_artifact: Option<String>,
    rule: RulePayloadV3,
    read_properties: BTreeSet<String>,
    standalone: bool,
    universal: bool,
}

struct LawInventory {
    by_owner: BTreeMap<String, Vec<EffectiveLaw>>,
    subtypes: BTreeMap<String, BTreeSet<String>>,
    ancestors: BTreeMap<String, BTreeSet<String>>,
    incomplete_types: BTreeSet<String>,
    linked_targets: BTreeMap<String, BTreeSet<String>>,
    has_unresolved_links: bool,
    unreadable_standalone: bool,
}

#[derive(Clone)]
enum MutantVariant {
    DropPrecondition {
        index: usize,
    },
    ReplaceWriteRule {
        write_index: usize,
        mutated_rule: Value,
    },
}

struct ActionMeta<'a> {
    artifact_index: usize,
    artifact_id: &'a str,
    action_id: &'a str,
    has_non_writes_surface: bool,
}

#[derive(Clone)]
struct MutantSpec {
    artifact_index: usize,
    artifact_id: String,
    action_id: String,
    kind: &'static str,
    target: String,
    written_fields: BTreeSet<(String, String)>,
    has_non_writes_surface: bool,
    variant: MutantVariant,
}

#[derive(Default)]
struct CorpusSummary {
    skipped_actions: usize,
    unmutated_writes: usize,
}

#[derive(Default)]
struct Counts {
    caught_by_law: usize,
    rejected_elsewhere: usize,
    survived: usize,
    invalid_mutant: usize,
    unknown: usize,
}

struct BaselineState<'a> {
    artifacts: &'a [ArtifactEnvelope],
    context: &'a EntityArtifactSetContext<'a>,
    diag_keys: BTreeSet<(String, String, String, String)>,
    inventory: LawInventory,
    pool: Option<PreservationPool<'a>>,
    verdict_cache: BTreeMap<(String, String, String, String), ActionPreservation>,
}

#[must_use]
pub fn law_gaps(artifacts: &[ArtifactEnvelope], base: &[ArtifactEnvelope], limit: usize) -> Value {
    let registry = BTreeSet::new();
    let context = EntityArtifactSetContext {
        registry: &registry,
        base,
        tenant: None,
    };
    law_gaps_with_context(artifacts, &context, limit)
}

#[must_use]
pub fn law_gaps_with_context(
    artifacts: &[ArtifactEnvelope],
    context: &EntityArtifactSetContext<'_>,
    limit: usize,
) -> Value {
    let effective_limit = limit;
    let base = context.base;
    let baseline_diags = crate::check_artifact_set(artifacts, context);
    if baseline_diags.iter().any(Diagnostic::is_error) {
        return json!({
            "format": LAW_GAPS_FORMAT,
            "status": "baseline_unadmitted",
            "summary": {
                "totalMutants": 0,
                "evaluatedMutants": 0,
                "truncated": false,
                "skippedActions": 0,
                "unmutatedWrites": 0,
                "caughtByLaw": 0,
                "rejectedElsewhere": 0,
                "survived": 0,
                "invalidMutant": 0,
                "unknown": 0,
            },
            "mutants": [],
        });
    }

    let diag_keys: BTreeSet<(String, String, String, String)> =
        baseline_diags.iter().map(diagnostic_key).collect();

    let mut combined: Vec<&ArtifactEnvelope> =
        Vec::with_capacity(artifacts.len().saturating_add(base.len()));
    combined.extend(artifacts.iter());
    combined.extend(base.iter());
    let declared: Vec<(&ArtifactEnvelope, Value)> =
        combined.iter().map(|a| (*a, payload_json(a))).collect();
    let world = World::from_declared(&declared);

    let mut solver = LinearSolver;
    let inventory = build_inventory(artifacts, base, &combined, &world, &mut solver);
    let (selected, total_mutants, corpus_summary) =
        build_mutant_corpus(artifacts, &world, effective_limit);
    let truncated = total_mutants > selected.len();

    let mut baseline = BaselineState {
        artifacts,
        context,
        diag_keys,
        inventory,
        pool: PreservationPool::new(artifacts, base),
        verdict_cache: BTreeMap::new(),
    };

    let mut counts = Counts::default();
    let mut rows = Vec::with_capacity(selected.len());
    for spec in &selected {
        let outcome = evaluate_mutant(&mut baseline, spec, &mut solver);
        record_count(&mut counts, outcome.kind);
        rows.push(render_mutant_row(spec, &outcome));
    }

    json!({
        "format": LAW_GAPS_FORMAT,
        "status": "complete",
        "summary": {
            "totalMutants": total_mutants,
            "evaluatedMutants": rows.len(),
            "truncated": truncated,
            "skippedActions": corpus_summary.skipped_actions,
            "unmutatedWrites": corpus_summary.unmutated_writes,
            "caughtByLaw": counts.caught_by_law,
            "rejectedElsewhere": counts.rejected_elsewhere,
            "survived": counts.survived,
            "invalidMutant": counts.invalid_mutant,
            "unknown": counts.unknown,
        },
        "mutants": rows,
    })
}

fn record_count(counts: &mut Counts, kind: OutcomeKind) {
    match kind {
        OutcomeKind::CaughtByLaw => counts.caught_by_law = counts.caught_by_law.saturating_add(1),
        OutcomeKind::RejectedElsewhere => {
            counts.rejected_elsewhere = counts.rejected_elsewhere.saturating_add(1);
        }
        OutcomeKind::Survived => counts.survived = counts.survived.saturating_add(1),
        OutcomeKind::InvalidMutant => {
            counts.invalid_mutant = counts.invalid_mutant.saturating_add(1);
        }
        OutcomeKind::Unknown => counts.unknown = counts.unknown.saturating_add(1),
    }
}

fn render_mutant_row(spec: &MutantSpec, outcome: &VariantOutcome) -> Value {
    let fields: Vec<String> = spec
        .written_fields
        .iter()
        .map(|(ty, prop)| format!("{ty}.{prop}"))
        .collect();
    let mut row = json!({
        "artifactId": spec.artifact_id,
        "actionId": spec.action_id,
        "kind": spec.kind,
        "target": spec.target,
        "writtenFields": fields,
        "outcome": outcome.kind.as_str(),
        "reason": outcome.reason,
    });
    if let Some(map) = row.as_object_mut() {
        if let Some(law_id) = &outcome.law_id {
            map.insert("lawId".to_owned(), json!(law_id));
        }
        if let Some(law_artifact) = &outcome.law_artifact_id {
            map.insert("lawArtifactId".to_owned(), json!(law_artifact));
        }
        if let Some(counterexample) = &outcome.counterexample {
            map.insert("counterexample".to_owned(), json!(counterexample));
        }
        if !outcome.diagnostic_codes.is_empty() {
            map.insert(
                "diagnosticCodes".to_owned(),
                json!(outcome.diagnostic_codes),
            );
        }
    }
    row
}

fn diagnostic_key(diag: &Diagnostic) -> (String, String, String, String) {
    let severity = format!("{:?}", diag.severity);
    let artifact = diag.artifact_id.clone().unwrap_or_default();
    let pointer = diag
        .span
        .as_ref()
        .map_or_default(|span| span.pointer.clone());
    (severity, diag.code.as_str().to_owned(), artifact, pointer)
}

struct InventoryAcc {
    by_owner: BTreeMap<String, Vec<EffectiveLaw>>,
    links: BTreeMap<(String, String), String>,
    ancestors: BTreeMap<String, BTreeSet<String>>,
    linked_targets: BTreeMap<String, BTreeSet<String>>,
    has_unresolved_links: bool,
    unreadable_standalone: bool,
}

fn resolve_link_hop(
    links: &BTreeMap<(String, String), String>,
    ancestors: &BTreeMap<String, BTreeSet<String>>,
    owner: &str,
    hop: &str,
) -> Option<String> {
    if let Some(target) = links.get(&(owner.to_owned(), hop.to_owned())) {
        return Some(target.clone());
    }
    let mut matches: BTreeSet<&str> = BTreeSet::new();
    if let Some(ancs) = ancestors.get(owner) {
        for anc in ancs {
            if let Some(target) = links.get(&(anc.clone(), hop.to_owned())) {
                matches.insert(target.as_str());
            }
        }
    }
    if matches.len() == 1 {
        matches.into_iter().next().map(str::to_owned)
    } else {
        None
    }
}

fn record_rule_linked_reads(rule: &RulePayloadV3, acc: &mut InventoryAcc) {
    let slice_types: BTreeMap<&str, &str> = rule
        .slice
        .iter()
        .map(|entry| (entry.name.as_str(), entry.object_type.0.as_str()))
        .collect();
    rule.program.each_op(&mut |op| {
        let (Op::Read { path } | Op::Exists { path }) = op else {
            return;
        };
        if path.hops.is_empty() {
            return;
        }
        let Some(&start_ty) = slice_types.get(path.alias.as_str()) else {
            acc.has_unresolved_links = true;
            return;
        };
        let mut current = start_ty.to_owned();
        for hop in &path.hops {
            let Some(next) = resolve_link_hop(&acc.links, &acc.ancestors, &current, hop.as_str())
            else {
                acc.has_unresolved_links = true;
                return;
            };
            current = next;
        }
        acc.linked_targets
            .entry(current)
            .or_default()
            .insert(path.property.0.clone());
    });
}

fn build_inventory(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    combined: &[&ArtifactEnvelope],
    world: &World,
    solver: &mut LinearSolver,
) -> LawInventory {
    let mut incomplete_types: BTreeSet<String> = BTreeSet::new();
    let (subtypes, ancestors) = collect_subtypes(combined);
    let (links, linked_targets, has_unresolved_links) =
        collect_linked_laws(combined, world, &ancestors);
    let mut acc = InventoryAcc {
        by_owner: BTreeMap::new(),
        links,
        ancestors,
        linked_targets,
        has_unresolved_links,
        unreadable_standalone: false,
    };

    for ((artifact_id, law_id), decl_opt) in law::declarations(artifacts) {
        let Some(decl) = decl_opt else {
            acc.unreadable_standalone = true;
            continue;
        };
        add_declaration_law(&artifact_id, &law_id, &decl, true, solver, &mut acc);
    }

    let local_ids: BTreeSet<&str> = artifacts.iter().map(|a| a.artifact_id.as_str()).collect();
    for ((artifact_id, law_id), decl_opt) in law::declarations(base) {
        if local_ids.contains(artifact_id.as_str()) {
            continue;
        }
        let Some(decl) = decl_opt else {
            acc.unreadable_standalone = true;
            continue;
        };
        add_declaration_law(&artifact_id, &law_id, &decl, false, solver, &mut acc);
    }

    collect_inherited_laws(world, solver, &mut acc, &mut incomplete_types);

    LawInventory {
        by_owner: acc.by_owner,
        subtypes,
        ancestors: acc.ancestors,
        incomplete_types,
        linked_targets: acc.linked_targets,
        has_unresolved_links: acc.has_unresolved_links,
        unreadable_standalone: acc.unreadable_standalone,
    }
}

fn add_declaration_law(
    artifact_id: &str,
    law_id: &str,
    decl: &Declaration,
    local_owner: bool,
    solver: &mut LinearSolver,
    acc: &mut InventoryAcc,
) {
    let Some(rule) = decl.rule() else {
        if decl.is_standalone() {
            acc.unreadable_standalone = true;
        }
        return;
    };
    let Some(entry) = rule.slice.first() else {
        if decl.is_standalone() {
            acc.unreadable_standalone = true;
        }
        return;
    };
    let owner_type = entry.object_type.0.clone();
    let (reads_by_type, unresolved_alias) = rule_read_properties_by_type(&rule);
    if unresolved_alias {
        acc.has_unresolved_links = true;
    }
    record_rule_linked_reads(&rule, acc);
    if rule.slice.len() > 1 {
        for (ty, props) in &reads_by_type {
            acc.linked_targets
                .entry(ty.clone())
                .or_default()
                .extend(props.iter().cloned());
        }
    }
    let read_properties = reads_by_type.get(&owner_type).cloned().unwrap_or_default();
    let universal = Declaration::certify_rule(&rule, solver);
    let effective = EffectiveLaw {
        artifact_id: artifact_id.to_owned(),
        law_id: law_id.to_owned(),
        owner_type: owner_type.clone(),
        owner_artifact: (local_owner && !decl.is_standalone()).then(|| artifact_id.to_owned()),
        rule,
        read_properties,
        standalone: decl.is_standalone(),
        universal,
    };
    let list = acc.by_owner.entry(owner_type).or_default();
    if !list.iter().any(|existing| {
        existing.artifact_id == effective.artifact_id && existing.law_id == effective.law_id
    }) {
        list.push(effective);
    }
}

fn collect_inherited_laws(
    world: &World,
    solver: &mut LinearSolver,
    acc: &mut InventoryAcc,
    incomplete_types: &mut BTreeSet<String>,
) {
    for owner in world.objects.keys() {
        let added = world.rules.added_to(&ObjectTypeName(owner.clone()));
        if !added.is_complete() {
            incomplete_types.insert(owner.clone());
        }
        for mut rule in added.rules {
            rebind_self_slice(&mut rule, owner);
            let (reads_by_type, unresolved_alias) = rule_read_properties_by_type(&rule);
            if unresolved_alias {
                acc.has_unresolved_links = true;
            }
            record_rule_linked_reads(&rule, acc);
            if rule.slice.len() > 1 {
                for (ty, props) in &reads_by_type {
                    acc.linked_targets
                        .entry(ty.clone())
                        .or_default()
                        .extend(props.iter().cloned());
                }
            }
            let read_properties = reads_by_type.get(owner).cloned().unwrap_or_default();
            let universal = Declaration::certify_rule(&rule, solver);
            let entry = EffectiveLaw {
                artifact_id: owner.clone(),
                law_id: rule.rule_id.clone(),
                owner_type: owner.clone(),
                owner_artifact: None,
                rule,
                read_properties,
                standalone: false,
                universal,
            };
            let list = acc.by_owner.entry(owner.clone()).or_default();
            if !list.iter().any(|existing| {
                existing.artifact_id == entry.artifact_id && existing.law_id == entry.law_id
            }) {
                list.push(entry);
            }
        }
    }
}

fn rebind_self_slice(rule: &mut RulePayloadV3, owner: &str) {
    if let [SliceDeclaration { object_type, .. }] = rule.slice.as_mut_slice() {
        *object_type = ObjectTypeName(owner.to_owned());
    }
}

type TypeHierarchy = (
    BTreeMap<String, BTreeSet<String>>,
    BTreeMap<String, BTreeSet<String>>,
);

fn collect_subtypes(combined: &[&ArtifactEnvelope]) -> TypeHierarchy {
    let mut parents: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut all_types: BTreeSet<String> = BTreeSet::new();
    for artifact in combined {
        if artifact.kind() != ArtifactKind::Entity {
            continue;
        }
        let Ok(root) = artifact.payload.to_json_value().decode::<EntityRoot>() else {
            continue;
        };
        match root {
            EntityRoot::V2(root) => {
                let name = root.object_type.name.0;
                all_types.insert(name.clone());
                let entry = parents.entry(name).or_default();
                if let Some(ext) = root.object_type.extends {
                    entry.push(ext.0);
                }
                for iface in root.object_type.implements {
                    entry.push(iface.0);
                }
            }
            EntityRoot::V2Interface(iface) => {
                let name = iface.interface.name.0;
                all_types.insert(name.clone());
                let entry = parents.entry(name).or_default();
                for ext in iface.interface.extends {
                    entry.push(ext.0);
                }
            }
            EntityRoot::V2Extension(_)
            | EntityRoot::V2PropertyTypes(_)
            | EntityRoot::V2Markings(_) => {}
        }
    }

    let mut subtypes: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut ancestors: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for ty in &all_types {
        let mut stack: Vec<&str> = parents
            .get(ty)
            .into_iter()
            .flatten()
            .map(String::as_str)
            .collect();
        let mut visited = BTreeSet::new();
        while let Some(anc) = stack.pop() {
            if !visited.insert(anc) {
                continue;
            }
            subtypes
                .entry(anc.to_owned())
                .or_default()
                .insert(ty.clone());
            ancestors
                .entry(ty.clone())
                .or_default()
                .insert(anc.to_owned());
            if let Some(next) = parents.get(anc) {
                stack.extend(next.iter().map(String::as_str));
            }
        }
    }
    (subtypes, ancestors)
}

type LinkedLawsResult = (
    BTreeMap<(String, String), String>,
    BTreeMap<String, BTreeSet<String>>,
    bool,
);

fn collect_linked_laws(
    combined: &[&ArtifactEnvelope],
    world: &World,
    ancestors: &BTreeMap<String, BTreeSet<String>>,
) -> LinkedLawsResult {
    let mut links: BTreeMap<(String, String), String> = BTreeMap::new();
    for artifact in combined {
        if artifact.kind() != ArtifactKind::Entity {
            continue;
        }
        let Ok(root) = artifact.payload.to_json_value().decode::<EntityRoot>() else {
            continue;
        };
        match root {
            EntityRoot::V2(r) => {
                for l in r.object_type.links {
                    links.insert((r.object_type.name.0.clone(), l.id.0), l.target.0);
                }
            }
            EntityRoot::V2Extension(r) => {
                for l in r.object_type_extension.links {
                    links.insert(
                        (r.object_type_extension.target.0.clone(), l.id.0),
                        l.target.0,
                    );
                }
            }
            EntityRoot::V2Interface(r) => {
                for l in r.interface.links {
                    links.insert((r.interface.name.0.clone(), l.id.0), l.target.0);
                }
            }
            EntityRoot::V2PropertyTypes(_) | EntityRoot::V2Markings(_) => {}
        }
    }

    let target = |owner: &ObjectTypeName, hop: &LinkId| {
        resolve_link_hop(&links, ancestors, owner.as_str(), hop.as_str()).map(ObjectTypeName)
    };
    let mut linked_targets: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut has_unresolved = false;

    for (owner, governed_laws) in &world.governed {
        for gl in governed_laws {
            let Some(payload) = gl.payload() else {
                has_unresolved = true;
                continue;
            };
            let owner = ObjectTypeName(owner.clone());
            let reads = law_flow::linked_reads(&payload.program, &owner, &world.types, &target);
            for (path, reached) in reads {
                let Some(stages) = reached else {
                    has_unresolved = true;
                    continue;
                };
                for kind in stages.into_iter().last().into_iter().flatten() {
                    linked_targets
                        .entry(kind.0)
                        .or_default()
                        .insert(path.property.0.clone());
                }
            }
        }
    }
    (links, linked_targets, has_unresolved)
}

fn rule_read_properties_by_type(
    rule: &RulePayloadV3,
) -> (BTreeMap<String, BTreeSet<String>>, bool) {
    let slice_types: BTreeMap<&str, &str> = rule
        .slice
        .iter()
        .map(|entry| (entry.name.as_str(), entry.object_type.0.as_str()))
        .collect();
    let mut by_type: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut unresolved = false;
    rule.program.each_op(&mut |op| {
        if let Op::Read { path } | Op::Exists { path } = op
            && path.hops.is_empty()
        {
            if let Some(&ty) = slice_types.get(path.alias.as_str()) {
                by_type
                    .entry(ty.to_owned())
                    .or_default()
                    .insert(path.property.0.clone());
            } else {
                unresolved = true;
            }
        }
    });
    (by_type, unresolved)
}

fn build_mutant_corpus(
    artifacts: &[ArtifactEnvelope],
    world: &World,
    limit: usize,
) -> (Vec<MutantSpec>, usize, CorpusSummary) {
    let mut action_indices: Vec<(String, String, usize, Value, Value)> = Vec::new();
    let mut summary = CorpusSummary::default();

    for (index, artifact) in artifacts.iter().enumerate() {
        if artifact.kind() != ArtifactKind::Action {
            continue;
        }
        let payload = payload_json(artifact);
        let Some(action) = at(&payload, EXT).get("action") else {
            summary.skipped_actions = summary.skipped_actions.saturating_add(1);
            continue;
        };
        let action_id = at(action, "/contract/actionId")
            .as_str()
            .unwrap_or(artifact.artifact_id.as_str())
            .to_owned();
        let action_val = action.clone();
        action_indices.push((
            artifact.artifact_id.clone(),
            action_id,
            index,
            payload,
            action_val,
        ));
    }
    action_indices.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));

    let mut per_action: Vec<Vec<MutantSpec>> = Vec::new();
    for (artifact_id, action_id, artifact_index, payload, action) in action_indices {
        let mut specs = build_action_mutants(
            artifact_index,
            &artifact_id,
            &action_id,
            &payload,
            &action,
            world,
            &mut summary,
        );
        if specs.is_empty() {
            summary.skipped_actions = summary.skipped_actions.saturating_add(1);
        } else {
            specs.sort_by(|a, b| (a.kind, &a.target).cmp(&(b.kind, &b.target)));
            per_action.push(specs);
        }
    }

    let total: usize = per_action.iter().map(Vec::len).sum();
    let selected = round_robin_select(&per_action, limit);
    (selected, total, summary)
}

fn round_robin_select(buckets: &[Vec<MutantSpec>], limit: usize) -> Vec<MutantSpec> {
    let mut selected = Vec::new();
    let max_len = buckets.iter().map(Vec::len).max().unwrap_or(0);
    for round in 0..max_len {
        for bucket in buckets {
            if selected.len() >= limit {
                return selected;
            }
            if let Some(spec) = bucket.get(round) {
                selected.push(spec.clone());
            }
        }
    }
    selected
}

fn build_action_mutants(
    artifact_index: usize,
    artifact_id: &str,
    action_id: &str,
    payload: &Value,
    action: &Value,
    world: &World,
    summary: &mut CorpusSummary,
) -> Vec<MutantSpec> {
    let mut binding_types: BTreeMap<&str, &str> = BTreeMap::new();
    for b in array(at(action, "/contract/bindings")) {
        if let (Some(name), Some(ty)) = (at(b, "/name").as_str(), at(b, "/objectType").as_str()) {
            binding_types.insert(name, ty);
        }
    }

    let has_non_writes_surface = !array(at(action, "/ownedRows")).is_empty()
        || !at(action, "/acceptReceipt").is_null()
        || !array(at(action, "/transfers")).is_empty()
        || !array(at(action, "/commands")).is_empty()
        || !array(at(action, "/linkWrites")).is_empty()
        || !at(payload, "/effectProgram").is_null()
        || !at(payload, "/synchronousRule").is_null();

    let mut written_fields: BTreeSet<(String, String)> = BTreeSet::new();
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
            written_fields.insert((object_type.to_owned(), property.to_owned()));
        }
    }

    let meta = ActionMeta {
        artifact_index,
        artifact_id,
        action_id,
        has_non_writes_surface,
    };

    let mut specs = Vec::new();
    if !written_fields.is_empty() || has_non_writes_surface {
        for (i, guard) in array(at(action, "/preconditions")).iter().enumerate() {
            let refusal = at(guard, "/refusal").as_str().unwrap_or("guard");
            specs.push(MutantSpec {
                artifact_index: meta.artifact_index,
                artifact_id: meta.artifact_id.to_owned(),
                action_id: meta.action_id.to_owned(),
                kind: "drop_precondition",
                target: format!("preconditions[{i}]:{refusal}"),
                written_fields: written_fields.clone(),
                has_non_writes_surface: meta.has_non_writes_surface,
                variant: MutantVariant::DropPrecondition { index: i },
            });
        }
    }

    collect_write_mutants(
        &meta,
        array(at(action, "/writes")),
        &binding_types,
        world,
        summary,
        &mut specs,
    );
    specs
}

fn collect_write_mutants(
    meta: &ActionMeta<'_>,
    writes: &[Value],
    binding_types: &BTreeMap<&str, &str>,
    world: &World,
    summary: &mut CorpusSummary,
    specs: &mut Vec<MutantSpec>,
) {
    for (i, write) in writes.iter().enumerate() {
        let binding = at(write, "/binding").as_str().unwrap_or_default();
        let object_type = at(write, "/objectType")
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| binding_types.get(binding).copied())
            .unwrap_or_default();
        let Some(property) = at(write, "/property").as_str() else {
            summary.unmutated_writes = summary.unmutated_writes.saturating_add(1);
            continue;
        };
        if object_type.is_empty() {
            summary.unmutated_writes = summary.unmutated_writes.saturating_add(1);
            continue;
        }
        let Ok(rule) = decode(at(write, "/rule")) else {
            summary.unmutated_writes = summary.unmutated_writes.saturating_add(1);
            continue;
        };
        let field_ty = world
            .forms
            .get(object_type)
            .and_then(|props| props.get(property));
        let single_field = BTreeSet::from([(object_type.to_owned(), property.to_owned())]);
        let (kind, variants): (&'static str, Vec<(String, MutantVariant)>) = match &rule.output {
            CoreType::Bool => (
                "invert_bool_write",
                build_invert_bool_rule(&rule).map_or_default(|mutated_rule| {
                    vec![(
                        format!("{object_type}.{property}"),
                        MutantVariant::ReplaceWriteRule {
                            write_index: i,
                            mutated_rule,
                        },
                    )]
                }),
            ),
            CoreType::Int(range) => (
                "boundary_numeric_write",
                build_int_boundary_variants(&rule, *range, field_ty, i)
                    .into_iter()
                    .map(|(label, variant)| (format!("{object_type}.{property}[{label}]"), variant))
                    .collect(),
            ),
            CoreType::Decimal(spec) => (
                "boundary_numeric_write",
                build_decimal_boundary_variants(&rule, spec, field_ty, i)
                    .into_iter()
                    .map(|(label, variant)| (format!("{object_type}.{property}[{label}]"), variant))
                    .collect(),
            ),
            CoreType::Quantity(_)
            | CoreType::Currency
            | CoreType::Text { .. }
            | CoreType::Enum { .. }
            | CoreType::Instant
            | CoreType::Date
            | CoreType::Duration
            | CoreType::Option { .. }
            | CoreType::List { .. }
            | CoreType::Record { .. }
            | CoreType::JsonExt => ("", Vec::new()),
        };
        if variants.is_empty() {
            summary.unmutated_writes = summary.unmutated_writes.saturating_add(1);
        } else {
            for (target, variant) in variants {
                specs.push(MutantSpec {
                    artifact_index: meta.artifact_index,
                    artifact_id: meta.artifact_id.to_owned(),
                    action_id: meta.action_id.to_owned(),
                    kind,
                    target,
                    written_fields: single_field.clone(),
                    has_non_writes_surface: meta.has_non_writes_surface,
                    variant,
                });
            }
        }
    }
}

fn max_value_id(block: &Block) -> u32 {
    let mut max_id = block.result.raw();
    for entry in &block.lets {
        max_id = max_id.max(entry.id.raw());
        match &entry.op {
            Op::If {
                then, otherwise, ..
            } => {
                max_id = max_id.max(max_value_id(then)).max(max_value_id(otherwise));
            }
            Op::Fold { step, .. } | Op::AgreeBy { step, .. } => {
                max_id = max_id.max(max_value_id(step));
            }
            Op::Const { .. }
            | Op::Param { .. }
            | Op::Read { .. }
            | Op::Exists { .. }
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
            | Op::Tally { .. }
            | Op::Match { .. }
            | Op::Unwrap { .. }
            | Op::Record { .. }
            | Op::List { .. }
            | Op::Field { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::ReadSetting { .. } => {}
        }
    }
    max_id
}

fn build_invert_bool_rule(rule: &RulePayloadV3) -> Option<Value> {
    let result_let = rule
        .program
        .body
        .lets
        .iter()
        .find(|entry| entry.id == rule.program.body.result)?;
    if result_let.ty != CoreType::Bool {
        return None;
    }
    let next_raw = max_value_id(&rule.program.body).checked_add(1)?;
    let next_id = ValueId::from_raw(next_raw);
    let mut mutated = rule.clone();
    let old_result = mutated.program.body.result;
    mutated.program.body.lets.push(Let {
        id: next_id,
        ty: CoreType::Bool,
        op: Op::Un {
            fun: UnOp::Not,
            arg: old_result,
        },
    });
    mutated.program.body.result = next_id;
    serde_json::to_value(mutated).ok()
}

fn build_int_boundary_variants(
    rule: &RulePayloadV3,
    output_range: IntRange,
    field_ty: Option<&CoreType>,
    write_index: usize,
) -> Vec<(String, MutantVariant)> {
    let (mut lo, mut hi) = (output_range.lo, output_range.hi);
    if let Some(CoreType::Int(field_range)) = field_ty {
        lo = lo.max(field_range.lo);
        hi = hi.min(field_range.hi);
    }
    if lo >= hi {
        return Vec::new();
    }
    let original_json = serde_json::to_value(rule).ok();
    let mut variants = Vec::new();
    for (edge, bound_val) in [("lo", lo), ("hi", hi)] {
        let mut mutated = rule.clone();
        mutated.program = CoreProgram {
            params: IdxVec::new(),
            tables: IdxVec::new(),
            body: Block {
                lets: vec![Let {
                    id: ValueId::from_raw(0),
                    ty: CoreType::Int(IntRange {
                        lo: bound_val,
                        hi: bound_val,
                    }),
                    op: Op::Const {
                        value: Literal::Int(bound_val),
                    },
                }],
                result: ValueId::from_raw(0),
            },
        };
        mutated.params.clear();
        mutated.slice.clear();
        if let Ok(val) = serde_json::to_value(&mutated)
            && original_json.as_ref() != Some(&val)
        {
            variants.push((
                format!("{edge}={bound_val}"),
                MutantVariant::ReplaceWriteRule {
                    write_index,
                    mutated_rule: val,
                },
            ));
        }
    }
    variants
}

fn build_decimal_boundary_variants(
    rule: &RulePayloadV3,
    output_spec: &DecimalTy,
    field_ty: Option<&CoreType>,
    write_index: usize,
) -> Vec<(String, MutantVariant)> {
    let Ok(Abs::Dec {
        scale,
        mut lo,
        mut hi,
        ..
    }) = Abs::of(&CoreType::Decimal(Box::new(output_spec.clone())))
    else {
        return Vec::new();
    };
    let mut lo_str = output_spec.lo.0.clone();
    let mut hi_str = output_spec.hi.0.clone();
    if let Some(CoreType::Decimal(field_spec)) = field_ty
        && field_spec.scale == scale
        && let Ok(Abs::Dec {
            lo: f_lo, hi: f_hi, ..
        }) = Abs::of(&CoreType::Decimal(field_spec.clone()))
    {
        if f_lo > lo {
            lo = f_lo;
            lo_str.clone_from(&field_spec.lo.0);
        }
        if f_hi < hi {
            hi = f_hi;
            hi_str.clone_from(&field_spec.hi.0);
        }
    }
    if lo >= hi {
        return Vec::new();
    }
    let original_json = serde_json::to_value(rule).ok();
    let mut variants = Vec::new();
    for (edge, bound_str) in [("lo", lo_str), ("hi", hi_str)] {
        let mut mutated = rule.clone();
        let bound_ty = DecimalTy {
            scale: output_spec.scale,
            lo: norn_ir::DecimalLiteral(bound_str.clone()),
            hi: norn_ir::DecimalLiteral(bound_str.clone()),
            rounding: output_spec.rounding,
        };
        let label = format!("{edge}={bound_str}");
        mutated.program = CoreProgram {
            params: IdxVec::new(),
            tables: IdxVec::new(),
            body: Block {
                lets: vec![Let {
                    id: ValueId::from_raw(0),
                    ty: CoreType::Decimal(Box::new(bound_ty)),
                    op: Op::Const {
                        value: Literal::Decimal(norn_ir::DecimalLiteral(bound_str)),
                    },
                }],
                result: ValueId::from_raw(0),
            },
        };
        mutated.params.clear();
        mutated.slice.clear();
        if let Ok(val) = serde_json::to_value(&mutated)
            && original_json.as_ref() != Some(&val)
        {
            variants.push((
                label,
                MutantVariant::ReplaceWriteRule {
                    write_index,
                    mutated_rule: val,
                },
            ));
        }
    }
    variants
}

fn apply_variant(
    artifacts: &[ArtifactEnvelope],
    artifact_index: usize,
    variant: &MutantVariant,
) -> Option<Vec<ArtifactEnvelope>> {
    let original = artifacts.get(artifact_index)?;
    let mut payload = payload_json(original);
    let action = payload.pointer_mut(&format!("{EXT}/action"))?;
    match variant {
        MutantVariant::DropPrecondition { index } => {
            let list = action.get_mut("preconditions")?.as_array_mut()?;
            if *index >= list.len() {
                return None;
            }
            list.remove(*index);
        }
        MutantVariant::ReplaceWriteRule {
            write_index,
            mutated_rule,
        } => {
            let write = action
                .get_mut("writes")?
                .as_array_mut()?
                .get_mut(*write_index)?;
            write
                .as_object_mut()?
                .insert("rule".to_owned(), mutated_rule.clone());
        }
    }
    let json_payload: norn_ir::JsonValue = serde_json::from_value(payload).ok()?;
    let new_payload =
        norn_ir::ArtifactPayload::from_kind_json(&original.kind(), json_payload).ok()?;
    let mut mutated = artifacts.to_vec();
    if let Some(slot) = mutated.get_mut(artifact_index) {
        slot.payload = new_payload;
    }
    Some(mutated)
}

fn evaluate_mutant(
    baseline: &mut BaselineState<'_>,
    spec: &MutantSpec,
    solver: &mut LinearSolver,
) -> VariantOutcome {
    evaluate_variant(baseline, spec, &spec.variant, solver)
}

fn evaluate_variant(
    baseline: &mut BaselineState<'_>,
    spec: &MutantSpec,
    variant: &MutantVariant,
    solver: &mut LinearSolver,
) -> VariantOutcome {
    let Some(mutated) = apply_variant(baseline.artifacts, spec.artifact_index, variant) else {
        return VariantOutcome::simple(OutcomeKind::InvalidMutant, "failed_to_apply_mutation");
    };
    let diags = crate::check_artifact_set(&mutated, baseline.context);
    let new_errors: Vec<&Diagnostic> = diags
        .iter()
        .filter(|d| d.is_error() && !baseline.diag_keys.contains(&diagnostic_key(d)))
        .collect();
    if let Some(mc_law) = new_errors
        .iter()
        .find(|d| d.code.as_str() == "v2.mc.law_violation")
    {
        return VariantOutcome {
            kind: OutcomeKind::CaughtByLaw,
            reason: "bounded_model",
            law_id: None,
            law_artifact_id: mc_law.artifact_id.clone(),
            counterexample: None,
            diagnostic_codes: vec![mc_law.code.as_str().to_owned()],
        };
    }
    if !new_errors.is_empty() {
        let mut codes: Vec<String> = new_errors
            .iter()
            .map(|d| d.code.as_str().to_owned())
            .collect();
        codes.sort();
        codes.dedup();
        return VariantOutcome {
            kind: OutcomeKind::RejectedElsewhere,
            reason: "rejected_by_non_law_check",
            law_id: None,
            law_artifact_id: None,
            counterexample: None,
            diagnostic_codes: codes,
        };
    }

    evaluate_laws_for_mutated(baseline, spec, &mutated, solver)
}

fn collect_relevant_laws(
    inventory: &LawInventory,
    written_fields: &BTreeSet<(String, String)>,
) -> (Vec<EffectiveLaw>, Option<&'static str>) {
    let mut relevant_laws: Vec<EffectiveLaw> = Vec::new();
    let mut saw_unknown_reason: Option<&'static str> = None;

    if inventory.has_unresolved_links {
        saw_unknown_reason = Some("unresolved_linked_law");
    }
    if inventory.unreadable_standalone {
        saw_unknown_reason = saw_unknown_reason.or(Some("unreadable_standalone_law"));
    }

    for (object_type, property) in written_fields {
        if inventory.incomplete_types.contains(object_type) {
            saw_unknown_reason = saw_unknown_reason.or(Some("incomplete_law_inventory"));
        }
        let mut target_types = BTreeSet::from([object_type.clone()]);
        if let Some(subs) = inventory.subtypes.get(object_type) {
            for sub in subs {
                if inventory.incomplete_types.contains(sub) {
                    saw_unknown_reason =
                        saw_unknown_reason.or(Some("incomplete_subtype_inventory"));
                }
                target_types.insert(sub.clone());
            }
        }
        let linked_hit = target_types
            .iter()
            .chain(inventory.ancestors.get(object_type).into_iter().flatten())
            .any(|ty| {
                inventory
                    .linked_targets
                    .get(ty)
                    .is_some_and(|props| props.contains(property))
            });
        if linked_hit {
            saw_unknown_reason = saw_unknown_reason.or(Some("linked_law"));
        }
        for ty in target_types {
            for law_item in inventory.by_owner.get(&ty).into_iter().flatten() {
                if law_item.read_properties.contains(property)
                    && !relevant_laws.iter().any(|existing| {
                        existing.artifact_id == law_item.artifact_id
                            && existing.law_id == law_item.law_id
                            && existing.owner_type == law_item.owner_type
                    })
                {
                    relevant_laws.push(law_item.clone());
                }
            }
        }
    }
    (relevant_laws, saw_unknown_reason)
}

fn evaluate_laws_for_mutated(
    baseline: &mut BaselineState<'_>,
    spec: &MutantSpec,
    mutated: &[ArtifactEnvelope],
    solver: &mut LinearSolver,
) -> VariantOutcome {
    let (relevant_laws, mut saw_unknown_reason) =
        collect_relevant_laws(&baseline.inventory, &spec.written_fields);

    let mutated_pool = PreservationPool::new(mutated, baseline.context.base);
    let mut any_universal = false;

    for law_item in &relevant_laws {
        if law_item.universal {
            any_universal = true;
            continue;
        }
        if law_item.standalone {
            saw_unknown_reason = saw_unknown_reason.or(Some("standalone_law_not_enforced"));
            continue;
        }
        let base_verdict = baseline_action_verdict(baseline, law_item, &spec.action_id, solver);
        match base_verdict {
            ActionPreservation::Violated(_) => {
                saw_unknown_reason = saw_unknown_reason.or(Some("baseline_violated"));
            }
            ActionPreservation::Unknown | ActionPreservation::NoStep => {
                saw_unknown_reason = saw_unknown_reason.or(Some("baseline_unknown"));
            }
            ActionPreservation::Preserved => {
                let mut_verdict = mutated_pool
                    .as_ref()
                    .zip(Declaration::site_for_rule(&law_item.rule))
                    .map_or(ActionPreservation::Unknown, |(pool, site)| {
                        certify_rule_for_action(
                            law_item.rule.clone(),
                            site,
                            law_item.owner_artifact.as_deref(),
                            &spec.action_id,
                            pool,
                            solver,
                        )
                    });
                match mut_verdict {
                    ActionPreservation::Violated(Violation { assignment, .. }) => {
                        return VariantOutcome {
                            kind: OutcomeKind::CaughtByLaw,
                            reason: "preservation_refuted",
                            law_id: Some(law_item.law_id.clone()),
                            law_artifact_id: Some(law_item.artifact_id.clone()),
                            counterexample: Some(assignment),
                            diagnostic_codes: Vec::new(),
                        };
                    }
                    ActionPreservation::Preserved => {}
                    ActionPreservation::NoStep => {
                        saw_unknown_reason = saw_unknown_reason.or(Some("no_proof_step"));
                    }
                    ActionPreservation::Unknown => {
                        saw_unknown_reason = saw_unknown_reason.or(Some("prover_inconclusive"));
                    }
                }
            }
        }
    }

    if spec.has_non_writes_surface {
        saw_unknown_reason = saw_unknown_reason.or(Some("non_writes_effect_surface"));
    }
    if let Some(reason) = saw_unknown_reason {
        return VariantOutcome::simple(OutcomeKind::Unknown, reason);
    }
    if relevant_laws.is_empty() {
        return VariantOutcome::simple(OutcomeKind::Survived, "no_law_reads_written_field");
    }
    let reason = if any_universal && relevant_laws.iter().all(|l| l.universal) {
        "law_holds_for_every_value"
    } else if spec.kind == "drop_precondition" {
        "no_declared_law_depends_on_precondition"
    } else {
        "laws_still_preserved"
    };
    VariantOutcome::simple(OutcomeKind::Survived, reason)
}

fn baseline_action_verdict(
    baseline: &mut BaselineState<'_>,
    law_item: &EffectiveLaw,
    action_id: &str,
    solver: &mut LinearSolver,
) -> ActionPreservation {
    let key = (
        law_item.artifact_id.clone(),
        law_item.law_id.clone(),
        law_item.owner_type.clone(),
        action_id.to_owned(),
    );
    if let Some(cached) = baseline.verdict_cache.get(&key) {
        return cached.clone();
    }
    let verdict = baseline
        .pool
        .as_ref()
        .zip(Declaration::site_for_rule(&law_item.rule))
        .map_or(ActionPreservation::Unknown, |(pool, site)| {
            certify_rule_for_action(
                law_item.rule.clone(),
                site,
                law_item.owner_artifact.as_deref(),
                action_id,
                pool,
                solver,
            )
        });
    baseline.verdict_cache.insert(key, verdict.clone());
    verdict
}

#[cfg(test)]
mod tests {
    use super::*;
    use norn_ir::v2::closure::LawPolicy;
    use norn_ir::v2::core::{BinOp, ReadPath, RuleVersionV3};
    use norn_ir::{
        ArtifactLifecycle, ArtifactPayload, ArtifactProvenance, PropertyId, ProvenanceSource,
        ScopeRef, SliceKey,
    };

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
            lifecycle: ArtifactLifecycle::Draft,
            scope: ScopeRef {
                org_id: Some("acme".to_owned()),
                environment_id: Some("dev".to_owned()),
                ..ScopeRef::default()
            },
            dependencies: Vec::new(),
            provenance: ArtifactProvenance {
                source: ProvenanceSource::AuthoringSdk,
                source_path: Some("fixture.ts".to_owned()),
                actor_id: None,
                created_at: None,
            },
            payload: artifact_payload,
        }
    }

    fn access_policy(
        entity: &str,
        actions: &[&str],
        with_negative_refusal: bool,
    ) -> ArtifactEnvelope {
        let mut rules: Vec<Value> = actions
            .iter()
            .map(|action| {
                let rule_id = action.split('.').nth(1).unwrap_or(action);
                json!({
                    "ruleId": rule_id,
                    "resourceType": entity,
                    "actions": [action],
                    "allOf": [{"role": {"anyOf": ["operator"]}}],
                    "scope": {"dimensions": ["org", "environment"]}
                })
            })
            .collect();
        let read_id = format!("read_{}", entity.split('.').nth(1).unwrap_or(entity));
        rules.push(json!({
            "ruleId": read_id,
            "resourceType": entity,
            "actions": ["norn.read"],
            "allOf": [{"role": {"anyOf": ["operator"]}}],
            "scope": {"dimensions": ["org", "environment"]}
        }));
        let mut ext = serde_json::Map::new();
        ext.insert(
            "access".to_owned(),
            json!({"policyId": "acme.read", "roles": ["operator"], "version": "1.0.0"}),
        );
        ext.insert("declared".to_owned(), json!(true));
        ext.insert(
            "domain".to_owned(),
            json!({
                "access": "acme.read",
                "namespace": "acme",
                "scope": ["org", "environment"],
                "timezone": "UTC",
                "version": "1.0.0"
            }),
        );
        if with_negative_refusal {
            ext.insert(
                "refusals".to_owned(),
                json!([{"category": "invalid", "code": "acme.negative"}]),
            );
        }
        envelope(
            &ArtifactKind::Policy,
            "acme.read.policy",
            "read",
            json!({
                "accessVersion": "0.1",
                "policyId": "acme.read",
                "extensions": { "norn.v2/1.0.0": ext },
                "rules": rules
            }),
        )
    }

    fn int_ty(lo: i64, hi: i64) -> CoreType {
        CoreType::Int(IntRange { lo, hi })
    }

    fn single_param(
        param: norn_ir::v2::core::Param,
    ) -> IdxVec<norn_ir::v2::idx::ParamId, norn_ir::v2::core::Param> {
        let mut params = IdxVec::new();
        assert!(params.push(param).is_ok());
        params
    }

    fn meter_entity(with_law: bool) -> ArtifactEnvelope {
        let self_slice = vec![SliceDeclaration {
            name: "self".to_owned(),
            object_type: ObjectTypeName("acme.Meter".to_owned()),
            key: SliceKey::TriggerObject,
            optional: false,
        }];
        let inv_rule = RulePayloadV3 {
            rule_id: "acme.meter.nonneg".to_owned(),
            rule_version: RuleVersionV3::V3,
            params: BTreeMap::new(),
            output: CoreType::Bool,
            slice: self_slice,
            program: CoreProgram {
                params: IdxVec::new(),
                tables: IdxVec::new(),
                body: Block {
                    lets: vec![
                        Let {
                            id: ValueId::from_raw(0),
                            ty: int_ty(-100, 100),
                            op: Op::Read {
                                path: ReadPath {
                                    alias: "self".to_owned(),
                                    hops: Vec::new(),
                                    property: PropertyId("level".to_owned()),
                                },
                            },
                        },
                        Let {
                            id: ValueId::from_raw(1),
                            ty: int_ty(0, 0),
                            op: Op::Const {
                                value: Literal::Int(0),
                            },
                        },
                        Let {
                            id: ValueId::from_raw(2),
                            ty: CoreType::Bool,
                            op: Op::Bin {
                                fun: BinOp::Ge,
                                lhs: ValueId::from_raw(0),
                                rhs: ValueId::from_raw(1),
                            },
                        },
                    ],
                    result: ValueId::from_raw(2),
                },
            },
            bound: None,
            on_unknown: LawPolicy::default(),
        };
        let invariants = if with_law {
            json!([{
                "id": "acme.meter.nonneg",
                "message": "level must stay non-negative",
                "classification": "integrity",
                "rule": inv_rule
            }])
        } else {
            json!([])
        };
        envelope(
            &ArtifactKind::Entity,
            "acme.Meter.entity",
            "Meter",
            json!({
                "entityVersion": "2.0",
                "objectType": {
                    "name": "acme.Meter",
                    "properties": [
                        {"id": "level", "type": {"kind": "integer"}, "constraints": {"min": "-100", "max": "100"}}
                    ],
                    "invariants": invariants
                },
                "extensions": {
                    "norn.v2/1.0.0": {
                        "object": {
                            "name": "acme.Meter",
                            "version": "1.0.0",
                            "scope": ["org", "environment"],
                            "timezone": "UTC",
                            "properties": {
                                "level": {"type": {"kind": "int", "lo": -100, "hi": 100}}
                            }
                        }
                    }
                }
            }),
        )
    }

    fn meter_set_rules() -> (RulePayloadV3, RulePayloadV3) {
        let mut set_params = BTreeMap::new();
        set_params.insert("next".to_owned(), int_ty(-100, 100));
        let set_param = norn_ir::v2::core::Param {
            name: "next".to_owned(),
            ty: int_ty(-100, 100),
        };
        let target_slice = vec![SliceDeclaration {
            name: "m".to_owned(),
            object_type: ObjectTypeName("acme.Meter".to_owned()),
            key: SliceKey::TriggerObject,
            optional: false,
        }];
        let guard_rule = RulePayloadV3 {
            rule_id: "acme.set.guard".to_owned(),
            rule_version: RuleVersionV3::V3,
            params: set_params.clone(),
            output: CoreType::Bool,
            slice: target_slice.clone(),
            program: CoreProgram {
                params: single_param(set_param.clone()),
                tables: IdxVec::new(),
                body: Block {
                    lets: vec![
                        Let {
                            id: ValueId::from_raw(0),
                            ty: int_ty(-100, 100),
                            op: Op::Param {
                                param: norn_ir::v2::idx::ParamId::from_raw(0),
                            },
                        },
                        Let {
                            id: ValueId::from_raw(1),
                            ty: int_ty(0, 0),
                            op: Op::Const {
                                value: Literal::Int(0),
                            },
                        },
                        Let {
                            id: ValueId::from_raw(2),
                            ty: CoreType::Bool,
                            op: Op::Bin {
                                fun: BinOp::Lt,
                                lhs: ValueId::from_raw(0),
                                rhs: ValueId::from_raw(1),
                            },
                        },
                    ],
                    result: ValueId::from_raw(2),
                },
            },
            bound: None,
            on_unknown: LawPolicy::default(),
        };
        let write_rule = RulePayloadV3 {
            rule_id: "acme.set.level".to_owned(),
            rule_version: RuleVersionV3::V3,
            params: set_params,
            output: int_ty(-100, 100),
            slice: target_slice,
            program: CoreProgram {
                params: single_param(set_param),
                tables: IdxVec::new(),
                body: Block {
                    lets: vec![Let {
                        id: ValueId::from_raw(0),
                        ty: int_ty(-100, 100),
                        op: Op::Param {
                            param: norn_ir::v2::idx::ParamId::from_raw(0),
                        },
                    }],
                    result: ValueId::from_raw(0),
                },
            },
            bound: None,
            on_unknown: LawPolicy::default(),
        };
        (guard_rule, write_rule)
    }

    fn meter_set_action(with_guard: bool) -> ArtifactEnvelope {
        let (guard_rule, write_rule) = meter_set_rules();
        let preconditions = if with_guard {
            json!([{"refusal": "acme.negative", "rule": guard_rule}])
        } else {
            json!([])
        };
        let mut action_body = serde_json::Map::new();
        action_body.insert("access".to_owned(), json!("acme.read"));
        action_body.insert(
            "contract".to_owned(),
            json!({
                "actionId": "acme.set",
                "actionVersion": "2",
                "bindings": [{"name": "m", "objectType": "acme.Meter", "mode": "pin"}]
            }),
        );
        action_body.insert(
            "slice".to_owned(),
            json!([{"name": "m", "objectType": "acme.Meter", "key": "triggerObject"}]),
        );
        action_body.insert(
            "inputSchema".to_owned(),
            json!({"next": {"kind": "int", "lo": -100, "hi": 100}}),
        );
        action_body.insert("preconditions".to_owned(), preconditions);
        if with_guard {
            action_body.insert("refusals".to_owned(), json!(["acme.negative"]));
        }
        action_body.insert("scope".to_owned(), json!(["org", "environment"]));
        action_body.insert("timezone".to_owned(), json!("UTC"));
        action_body.insert(
            "writes".to_owned(),
            json!([{"binding": "m", "objectType": "acme.Meter", "property": "level", "rule": write_rule}]),
        );
        let mut v2_ext = serde_json::Map::new();
        v2_ext.insert("action".to_owned(), Value::Object(action_body));
        if with_guard {
            v2_ext.insert(
                "refusals".to_owned(),
                json!([{"category": "invalid", "code": "acme.negative"}]),
            );
        }
        envelope(
            &ArtifactKind::Action,
            "acme.set.action",
            "set",
            json!({
                "access": {"artifactId": "acme.read.policy", "version": "1.0.0"},
                "actionId": "acme.set",
                "idempotent": false,
                "ledgered": true,
                "scopeRequired": ["orgId", "environmentId"],
                "inputSchema": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["ids", "input"],
                    "properties": {
                        "ids": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["m"],
                            "properties": {"m": {"type": "string"}}
                        },
                        "input": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["next"],
                            "properties": {"next": {"type": "integer"}}
                        }
                    }
                },
                "outputSchema": {"type": "object", "additionalProperties": false, "properties": {}},
                "writes": [{"change": "modified", "entityKind": "acme.Meter"}],
                "extensions": {"norn.v2/1.0.0": v2_ext}
            }),
        )
    }

    fn meter_model(with_law: bool, with_guard: bool) -> Vec<ArtifactEnvelope> {
        let zero_rule = RulePayloadV3 {
            rule_id: "acme.create.level".to_owned(),
            rule_version: RuleVersionV3::V3,
            params: BTreeMap::new(),
            output: int_ty(0, 0),
            slice: Vec::new(),
            program: CoreProgram {
                params: IdxVec::new(),
                tables: IdxVec::new(),
                body: Block {
                    lets: vec![Let {
                        id: ValueId::from_raw(0),
                        ty: int_ty(0, 0),
                        op: Op::Const {
                            value: Literal::Int(0),
                        },
                    }],
                    result: ValueId::from_raw(0),
                },
            },
            bound: None,
            on_unknown: LawPolicy::default(),
        };
        let create = envelope(
            &ArtifactKind::Action,
            "acme.create.action",
            "create",
            json!({
                "access": {"artifactId": "acme.read.policy", "version": "1.0.0"},
                "actionId": "acme.create",
                "idempotent": false,
                "ledgered": true,
                "scopeRequired": ["orgId", "environmentId"],
                "inputSchema": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["ids"],
                    "properties": {
                        "ids": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["m"],
                            "properties": {"m": {"type": "string"}}
                        },
                        "input": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": [],
                            "properties": {}
                        }
                    }
                },
                "outputSchema": {"type": "object", "additionalProperties": false, "properties": {}},
                "writes": [{"change": "created", "entityKind": "acme.Meter"}],
                "extensions": {
                    "norn.v2/1.0.0": {
                        "action": {
                            "access": "acme.read",
                            "contract": {
                                "actionId": "acme.create",
                                "actionVersion": "2",
                                "bindings": [{"name": "m", "objectType": "acme.Meter", "mode": "produce"}]
                            },
                            "scope": ["org", "environment"],
                            "timezone": "UTC",
                            "writes": [
                                {"binding": "m", "objectType": "acme.Meter", "property": "level", "rule": zero_rule}
                            ]
                        }
                    }
                }
            }),
        );
        let access = access_policy("acme.Meter", &["acme.create", "acme.set"], with_guard);
        vec![
            meter_entity(with_law),
            create,
            meter_set_action(with_guard),
            access,
        ]
    }

    #[test]
    fn catches_dropped_guard_when_law_present_and_flags_survivor_when_missing() {
        norn_testkit::finite::check_property([false, true], |with_law| {
            let artifacts = meter_model(with_law, true);
            let report = law_gaps(&artifacts, &[], DEFAULT_LAW_GAPS_LIMIT);
            assert_eq!(report["format"], LAW_GAPS_FORMAT);
            assert_eq!(report["status"], "complete");
            let rows = report["mutants"].as_array().cloned().unwrap_or_default();
            let drop_row = rows
                .iter()
                .find(|r| r["kind"] == "drop_precondition")
                .cloned()
                .unwrap_or(Value::Null);
            let lo_row = rows
                .iter()
                .find(|r| r["target"] == "acme.Meter.level[lo=-100]")
                .cloned()
                .unwrap_or(Value::Null);
            let hi_row = rows
                .iter()
                .find(|r| r["target"] == "acme.Meter.level[hi=100]")
                .cloned()
                .unwrap_or(Value::Null);
            let expected_law_id = norn_ir::Invariant::law_id("acme.Meter", "acme.meter.nonneg");
            if with_law {
                assert_eq!(drop_row["outcome"], "caught_by_law", "{drop_row}");
                assert_eq!(drop_row["lawId"], expected_law_id, "{drop_row}");
                assert_eq!(lo_row["outcome"], "caught_by_law", "{lo_row}");
                assert_eq!(lo_row["lawId"], expected_law_id, "{lo_row}");
                assert_eq!(hi_row["outcome"], "survived", "{hi_row}");
                assert_eq!(hi_row["reason"], "laws_still_preserved", "{hi_row}");
            } else {
                assert_eq!(drop_row["outcome"], "survived");
                assert_eq!(drop_row["reason"], "no_law_reads_written_field");
                assert_eq!(lo_row["outcome"], "survived", "{lo_row}");
                assert_eq!(hi_row["outcome"], "survived", "{hi_row}");
            }
            let total = report["summary"]["evaluatedMutants"].as_u64().unwrap_or(0);
            let sum = report["summary"]["caughtByLaw"].as_u64().unwrap_or(0)
                + report["summary"]["rejectedElsewhere"].as_u64().unwrap_or(0)
                + report["summary"]["survived"].as_u64().unwrap_or(0)
                + report["summary"]["invalidMutant"].as_u64().unwrap_or(0)
                + report["summary"]["unknown"].as_u64().unwrap_or(0);
            assert_eq!(total, sum);
        });
    }

    #[test]
    fn baseline_violated_law_never_reports_caught_or_survived() {
        norn_testkit::finite::check_property([false, true], |shuffle| {
            let mut artifacts = meter_model(true, false);
            if shuffle {
                artifacts.reverse();
            }
            let report = law_gaps(&artifacts, &[], DEFAULT_LAW_GAPS_LIMIT);
            assert_eq!(report["status"], "complete");
            let boundary = report["mutants"]
                .as_array()
                .and_then(|rows| rows.iter().find(|r| r["kind"] == "boundary_numeric_write"))
                .cloned()
                .unwrap_or(Value::Null);
            assert_eq!(boundary["outcome"], "unknown");
            assert_eq!(boundary["reason"], "baseline_violated");
        });
    }

    #[test]
    fn artifact_order_permutation_produces_identical_output() {
        norn_testkit::finite::check_property([0_usize, 1, 2, 3], |rot| {
            let base = meter_model(true, true);
            let expected = law_gaps(&base, &[], DEFAULT_LAW_GAPS_LIMIT);
            let mut rotated = base;
            rotated.rotate_left(rot);
            let actual = law_gaps(&rotated, &[], DEFAULT_LAW_GAPS_LIMIT);
            assert_eq!(actual, expected);
        });
    }

    fn gauge_law_rules() -> (RulePayloadV3, RulePayloadV3) {
        let self_slice = vec![SliceDeclaration {
            name: "self".to_owned(),
            object_type: ObjectTypeName("acme.Gauge".to_owned()),
            key: SliceKey::TriggerObject,
            optional: false,
        }];
        let flag_law = RulePayloadV3 {
            rule_id: "acme.gauge.flag_active".to_owned(),
            rule_version: RuleVersionV3::V3,
            params: BTreeMap::new(),
            output: CoreType::Bool,
            slice: self_slice.clone(),
            program: CoreProgram {
                params: IdxVec::new(),
                tables: IdxVec::new(),
                body: Block {
                    lets: vec![Let {
                        id: ValueId::from_raw(0),
                        ty: CoreType::Bool,
                        op: Op::Read {
                            path: ReadPath {
                                alias: "self".to_owned(),
                                hops: Vec::new(),
                                property: PropertyId("active".to_owned()),
                            },
                        },
                    }],
                    result: ValueId::from_raw(0),
                },
            },
            bound: None,
            on_unknown: LawPolicy::default(),
        };
        let reading_universal = RulePayloadV3 {
            rule_id: "acme.gauge.reading_nonneg".to_owned(),
            rule_version: RuleVersionV3::V3,
            params: BTreeMap::new(),
            output: CoreType::Bool,
            slice: self_slice,
            program: CoreProgram {
                params: IdxVec::new(),
                tables: IdxVec::new(),
                body: Block {
                    lets: vec![
                        Let {
                            id: ValueId::from_raw(0),
                            ty: int_ty(0, 10),
                            op: Op::Read {
                                path: ReadPath {
                                    alias: "self".to_owned(),
                                    hops: Vec::new(),
                                    property: PropertyId("reading".to_owned()),
                                },
                            },
                        },
                        Let {
                            id: ValueId::from_raw(1),
                            ty: int_ty(0, 0),
                            op: Op::Const {
                                value: Literal::Int(0),
                            },
                        },
                        Let {
                            id: ValueId::from_raw(2),
                            ty: CoreType::Bool,
                            op: Op::Bin {
                                fun: BinOp::Ge,
                                lhs: ValueId::from_raw(0),
                                rhs: ValueId::from_raw(1),
                            },
                        },
                    ],
                    result: ValueId::from_raw(2),
                },
            },
            bound: None,
            on_unknown: LawPolicy::default(),
        };
        (flag_law, reading_universal)
    }

    fn gauge_entity(with_laws: bool) -> ArtifactEnvelope {
        let (flag_law, reading_universal) = gauge_law_rules();
        let invariants = if with_laws {
            json!([
                {
                    "id": "acme.gauge.flag_active",
                    "message": "gauge must stay active",
                    "classification": "integrity",
                    "rule": flag_law
                },
                {
                    "id": "acme.gauge.reading_nonneg",
                    "message": "reading stays non-negative",
                    "classification": "integrity",
                    "rule": reading_universal
                }
            ])
        } else {
            json!([])
        };
        envelope(
            &ArtifactKind::Entity,
            "acme.Gauge.entity",
            "Gauge",
            json!({
                "entityVersion": "2.0",
                "objectType": {
                    "name": "acme.Gauge",
                    "properties": [
                        {"id": "active", "type": {"kind": "boolean"}},
                        {"id": "reading", "type": {"kind": "integer"}, "constraints": {"min": "0", "max": "10"}},
                        {"id": "fixed", "type": {"kind": "integer"}, "constraints": {"min": "5", "max": "5"}}
                    ],
                    "invariants": invariants
                },
                "extensions": {
                    "norn.v2/1.0.0": {
                        "object": {
                            "name": "acme.Gauge",
                            "version": "1.0.0",
                            "scope": ["org", "environment"],
                            "timezone": "UTC",
                            "properties": {
                                "active": {"type": {"kind": "bool"}},
                                "reading": {"type": {"kind": "int", "lo": 0, "hi": 10}},
                                "fixed": {"type": {"kind": "int", "lo": 5, "hi": 5}}
                            }
                        }
                    }
                }
            }),
        )
    }

    fn gauge_const_rules() -> (RulePayloadV3, RulePayloadV3) {
        let const_true = RulePayloadV3 {
            rule_id: "acme.gauge.const_true".to_owned(),
            rule_version: RuleVersionV3::V3,
            params: BTreeMap::new(),
            output: CoreType::Bool,
            slice: Vec::new(),
            program: CoreProgram {
                params: IdxVec::new(),
                tables: IdxVec::new(),
                body: Block {
                    lets: vec![Let {
                        id: ValueId::from_raw(0),
                        ty: CoreType::Bool,
                        op: Op::Const {
                            value: Literal::Bool(true),
                        },
                    }],
                    result: ValueId::from_raw(0),
                },
            },
            bound: None,
            on_unknown: LawPolicy::default(),
        };
        let const_five = RulePayloadV3 {
            rule_id: "acme.gauge.const_five".to_owned(),
            rule_version: RuleVersionV3::V3,
            params: BTreeMap::new(),
            output: int_ty(5, 5),
            slice: Vec::new(),
            program: CoreProgram {
                params: IdxVec::new(),
                tables: IdxVec::new(),
                body: Block {
                    lets: vec![Let {
                        id: ValueId::from_raw(0),
                        ty: int_ty(5, 5),
                        op: Op::Const {
                            value: Literal::Int(5),
                        },
                    }],
                    result: ValueId::from_raw(0),
                },
            },
            bound: None,
            on_unknown: LawPolicy::default(),
        };
        (const_true, const_five)
    }

    fn gauge_create_action() -> ArtifactEnvelope {
        let (const_true, const_five) = gauge_const_rules();
        envelope(
            &ArtifactKind::Action,
            "acme.create_gauge.action",
            "create_gauge",
            json!({
                "access": {"artifactId": "acme.read.policy", "version": "1.0.0"},
                "actionId": "acme.create_gauge",
                "idempotent": false,
                "ledgered": true,
                "scopeRequired": ["orgId", "environmentId"],
                "inputSchema": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["ids"],
                    "properties": {
                        "ids": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["g"],
                            "properties": {"g": {"type": "string"}}
                        },
                        "input": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": [],
                            "properties": {}
                        }
                    }
                },
                "outputSchema": {"type": "object", "additionalProperties": false, "properties": {}},
                "writes": [{"change": "created", "entityKind": "acme.Gauge"}],
                "extensions": {
                    "norn.v2/1.0.0": {
                        "action": {
                            "access": "acme.read",
                            "contract": {
                                "actionId": "acme.create_gauge",
                                "actionVersion": "2",
                                "bindings": [{"name": "g", "objectType": "acme.Gauge", "mode": "produce"}]
                            },
                            "scope": ["org", "environment"],
                            "timezone": "UTC",
                            "writes": [
                                {"binding": "g", "objectType": "acme.Gauge", "property": "active", "rule": const_true},
                                {"binding": "g", "objectType": "acme.Gauge", "property": "reading", "rule": const_five},
                                {"binding": "g", "objectType": "acme.Gauge", "property": "fixed", "rule": const_five}
                            ]
                        }
                    }
                }
            }),
        )
    }

    fn gauge_update_action() -> ArtifactEnvelope {
        let (const_true, const_five) = gauge_const_rules();
        let mut p_map = BTreeMap::new();
        p_map.insert("val".to_owned(), int_ty(0, 10));
        let p_def = norn_ir::v2::core::Param {
            name: "val".to_owned(),
            ty: int_ty(0, 10),
        };
        let read_param = RulePayloadV3 {
            rule_id: "acme.update_gauge.reading".to_owned(),
            rule_version: RuleVersionV3::V3,
            params: p_map,
            output: int_ty(0, 10),
            slice: vec![SliceDeclaration {
                name: "g".to_owned(),
                object_type: ObjectTypeName("acme.Gauge".to_owned()),
                key: SliceKey::TriggerObject,
                optional: false,
            }],
            program: CoreProgram {
                params: single_param(p_def),
                tables: IdxVec::new(),
                body: Block {
                    lets: vec![Let {
                        id: ValueId::from_raw(0),
                        ty: int_ty(0, 10),
                        op: Op::Param {
                            param: norn_ir::v2::idx::ParamId::from_raw(0),
                        },
                    }],
                    result: ValueId::from_raw(0),
                },
            },
            bound: None,
            on_unknown: LawPolicy::default(),
        };
        envelope(
            &ArtifactKind::Action,
            "acme.update_gauge.action",
            "update_gauge",
            json!({
                "access": {"artifactId": "acme.read.policy", "version": "1.0.0"},
                "actionId": "acme.update_gauge",
                "idempotent": false,
                "ledgered": true,
                "scopeRequired": ["orgId", "environmentId"],
                "inputSchema": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["ids", "input"],
                    "properties": {
                        "ids": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["g"],
                            "properties": {"g": {"type": "string"}}
                        },
                        "input": {
                            "type": "object",
                            "additionalProperties": false,
                            "required": ["val"],
                            "properties": {"val": {"type": "integer"}}
                        }
                    }
                },
                "outputSchema": {"type": "object", "additionalProperties": false, "properties": {}},
                "writes": [{"change": "modified", "entityKind": "acme.Gauge"}],
                "extensions": {
                    "norn.v2/1.0.0": {
                        "action": {
                            "access": "acme.read",
                            "contract": {
                                "actionId": "acme.update_gauge",
                                "actionVersion": "2",
                                "bindings": [{"name": "g", "objectType": "acme.Gauge", "mode": "pin"}]
                            },
                            "slice": [
                                {"name": "g", "objectType": "acme.Gauge", "key": "triggerObject"}
                            ],
                            "inputSchema": {
                                "val": {"kind": "int", "lo": 0, "hi": 10}
                            },
                            "scope": ["org", "environment"],
                            "timezone": "UTC",
                            "writes": [
                                {"binding": "g", "objectType": "acme.Gauge", "property": "active", "rule": const_true},
                                {"binding": "g", "objectType": "acme.Gauge", "property": "reading", "rule": read_param},
                                {"binding": "g", "objectType": "acme.Gauge", "property": "fixed", "rule": const_five}
                            ]
                        }
                    }
                }
            }),
        )
    }

    fn gauge_model(with_laws: bool) -> Vec<ArtifactEnvelope> {
        let access = access_policy(
            "acme.Gauge",
            &["acme.create_gauge", "acme.update_gauge"],
            false,
        );
        vec![
            gauge_entity(with_laws),
            gauge_create_action(),
            gauge_update_action(),
            access,
        ]
    }

    #[test]
    fn invert_bool_and_boundary_numeric_mutants_and_universal_laws() {
        norn_testkit::finite::check_property([false, true], |with_laws| {
            let artifacts = gauge_model(with_laws);
            let report = law_gaps(&artifacts, &[], DEFAULT_LAW_GAPS_LIMIT);
            assert_eq!(report["status"], "complete");
            assert!(
                report["summary"]["unmutatedWrites"].as_u64().unwrap_or(0) >= 2,
                "{report}"
            );
            let rows = report["mutants"].as_array().cloned().unwrap_or_default();
            let bool_row = rows
                .iter()
                .find(|r| r["actionId"] == "acme.update_gauge" && r["kind"] == "invert_bool_write")
                .cloned()
                .unwrap_or(Value::Null);
            let num_rows: Vec<_> = rows
                .iter()
                .filter(|r| {
                    r["actionId"] == "acme.update_gauge" && r["kind"] == "boundary_numeric_write"
                })
                .cloned()
                .collect();
            assert_eq!(num_rows.len(), 2, "{num_rows:?}");
            let expected_law_id =
                norn_ir::Invariant::law_id("acme.Gauge", "acme.gauge.flag_active");
            if with_laws {
                assert_eq!(bool_row["outcome"], "caught_by_law", "{bool_row}");
                assert_eq!(bool_row["lawId"], expected_law_id, "{bool_row}");
                for num_row in &num_rows {
                    assert_eq!(num_row["outcome"], "survived", "{num_row}");
                    assert_eq!(num_row["reason"], "law_holds_for_every_value", "{num_row}");
                }
            } else {
                assert_eq!(bool_row["outcome"], "survived", "{bool_row}");
                assert_eq!(bool_row["reason"], "no_law_reads_written_field");
                for num_row in &num_rows {
                    assert_eq!(num_row["outcome"], "survived", "{num_row}");
                    assert_eq!(num_row["reason"], "no_law_reads_written_field");
                }
            }
        });
    }

    #[test]
    fn external_origin_laws_never_report_no_law_reads_written_field() {
        norn_testkit::finite::check_property([0_u8, 1], |origin| {
            if origin == 0 {
                let mut all = meter_model(true, true);
                let entity = all.remove(0);
                let report = law_gaps(&all, &[entity], DEFAULT_LAW_GAPS_LIMIT);
                assert_eq!(report["status"], "complete", "{report}");
                let drop_row = report["mutants"]
                    .as_array()
                    .and_then(|rows| rows.iter().find(|r| r["kind"] == "drop_precondition"))
                    .cloned()
                    .unwrap_or(Value::Null);
                assert_ne!(
                    drop_row["reason"], "no_law_reads_written_field",
                    "{drop_row}"
                );
                assert_eq!(drop_row["outcome"], "caught_by_law", "{drop_row}");
            } else {
                let mut artifacts = meter_model(false, true);
                let standalone_prog = CoreProgram {
                    params: IdxVec::new(),
                    tables: IdxVec::new(),
                    body: Block {
                        lets: vec![
                            Let {
                                id: ValueId::from_raw(0),
                                ty: int_ty(-100, 100),
                                op: Op::Read {
                                    path: ReadPath {
                                        alias: "self".to_owned(),
                                        hops: Vec::new(),
                                        property: PropertyId("level".to_owned()),
                                    },
                                },
                            },
                            Let {
                                id: ValueId::from_raw(1),
                                ty: int_ty(0, 0),
                                op: Op::Const {
                                    value: Literal::Int(0),
                                },
                            },
                            Let {
                                id: ValueId::from_raw(2),
                                ty: CoreType::Bool,
                                op: Op::Bin {
                                    fun: BinOp::Ge,
                                    lhs: ValueId::from_raw(0),
                                    rhs: ValueId::from_raw(1),
                                },
                            },
                        ],
                        result: ValueId::from_raw(2),
                    },
                };
                let standalone = envelope(
                    &ArtifactKind::Law,
                    "acme.standalone.law",
                    "standalone",
                    json!({
                        "id": "acme.standalone.nonneg",
                        "lawVersion": "0.1",
                        "modality": {"kind": "always"},
                        "owner": "acme",
                        "provenance": {"source": "authoring_sdk", "sourcePath": "fixture.ts"},
                        "rationale": "level must stay non-negative",
                        "response": {"kind": "predicate", "expression": standalone_prog},
                        "scope": {
                            "objectTypes": ["acme.Meter"],
                            "root": {"id": "acme.Meter", "kind": "entity"}
                        },
                        "severity": "error",
                        "subject": "acme.Meter"
                    }),
                );
                artifacts.push(standalone);
                let report = law_gaps(&artifacts, &[], DEFAULT_LAW_GAPS_LIMIT);
                assert_eq!(report["status"], "baseline_unadmitted", "{report}");
                assert_eq!(report["mutants"], json!([]), "{report}");
            }
        });
    }

    #[test]
    fn no_creator_action_and_round_robin_limit_truncation() {
        norn_testkit::finite::check_property([false, true], |has_creator| {
            let mut artifacts = meter_model(true, true);
            if has_creator {
                let report = law_gaps(&artifacts, &[], 1);
                assert_eq!(report["status"], "complete");
                assert_eq!(report["summary"]["truncated"], true);
                assert_eq!(report["summary"]["evaluatedMutants"], 1);
                assert!(
                    report["summary"]["totalMutants"].as_u64().unwrap_or(0) >= 2,
                    "{report}"
                );
            } else {
                artifacts.retain(|a| {
                    a.artifact_id != "acme.create.action" && a.artifact_id != "acme.read.policy"
                });
                artifacts.push(access_policy("acme.Meter", &["acme.set"], true));
                let report = law_gaps(&artifacts, &[], DEFAULT_LAW_GAPS_LIMIT);
                assert_eq!(report["status"], "complete", "{report}");
                let drop_row = report["mutants"]
                    .as_array()
                    .and_then(|rows| rows.iter().find(|r| r["kind"] == "drop_precondition"))
                    .cloned()
                    .unwrap_or(Value::Null);
                assert_eq!(drop_row["outcome"], "unknown", "{drop_row}");
                assert_eq!(drop_row["reason"], "baseline_unknown", "{drop_row}");
            }
        });
    }

    #[test]
    fn zero_limit_and_multi_alias_law_fail_closed() {
        norn_testkit::finite::check_property([false, true], |use_zero_limit| {
            if use_zero_limit {
                let artifacts = meter_model(true, true);
                let report = law_gaps(&artifacts, &[], 0);
                assert_eq!(report["status"], "complete", "{report}");
                assert_eq!(report["summary"]["evaluatedMutants"], 0);
                assert_eq!(report["summary"]["truncated"], true);
                assert!(
                    report["summary"]["totalMutants"].as_u64().unwrap_or(0) >= 2,
                    "{report}"
                );
            } else {
                let mut artifacts = meter_model(false, true);
                let multi_slice_law = RulePayloadV3 {
                    rule_id: "acme.pair_bound".to_owned(),
                    rule_version: RuleVersionV3::V3,
                    params: BTreeMap::new(),
                    output: CoreType::Bool,
                    slice: vec![
                        SliceDeclaration {
                            name: "self".to_owned(),
                            object_type: ObjectTypeName("acme.Holder".to_owned()),
                            key: SliceKey::TriggerObject,
                            optional: false,
                        },
                        SliceDeclaration {
                            name: "other".to_owned(),
                            object_type: ObjectTypeName("acme.Meter".to_owned()),
                            key: SliceKey::TriggerObject,
                            optional: false,
                        },
                    ],
                    program: CoreProgram {
                        params: IdxVec::new(),
                        tables: IdxVec::new(),
                        body: Block {
                            lets: vec![
                                Let {
                                    id: ValueId::from_raw(0),
                                    ty: int_ty(-100, 100),
                                    op: Op::Read {
                                        path: ReadPath {
                                            alias: "other".to_owned(),
                                            hops: Vec::new(),
                                            property: PropertyId("level".to_owned()),
                                        },
                                    },
                                },
                                Let {
                                    id: ValueId::from_raw(1),
                                    ty: int_ty(0, 0),
                                    op: Op::Const {
                                        value: Literal::Int(0),
                                    },
                                },
                                Let {
                                    id: ValueId::from_raw(2),
                                    ty: CoreType::Bool,
                                    op: Op::Bin {
                                        fun: BinOp::Ge,
                                        lhs: ValueId::from_raw(0),
                                        rhs: ValueId::from_raw(1),
                                    },
                                },
                            ],
                            result: ValueId::from_raw(2),
                        },
                    },
                    bound: None,
                    on_unknown: LawPolicy::default(),
                };
                let holder = envelope(
                    &ArtifactKind::Entity,
                    "acme.Holder.entity",
                    "Holder",
                    json!({
                        "entityVersion": "2.0",
                        "objectType": {
                            "name": "acme.Holder",
                            "properties": [{"id": "tag", "type": {"kind": "integer"}, "constraints": {"min": "0", "max": "10"}}]
                        },
                        "extensions": {
                            "norn.v2/1.0.0": {
                                "object": {
                                    "name": "acme.Holder",
                                    "version": "1.0.0",
                                    "scope": ["org", "environment"],
                                    "timezone": "UTC",
                                    "properties": {"tag": {"type": {"kind": "int", "lo": 0, "hi": 10}}}
                                },
                                "laws": [multi_slice_law]
                            }
                        }
                    }),
                );
                artifacts.push(holder);
                let report = law_gaps(&artifacts, &[], DEFAULT_LAW_GAPS_LIMIT);
                assert_eq!(report["status"], "complete", "{report}");
                let drop_row = report["mutants"]
                    .as_array()
                    .and_then(|rows| rows.iter().find(|r| r["kind"] == "drop_precondition"))
                    .cloned()
                    .unwrap_or(Value::Null);
                assert_ne!(
                    drop_row["reason"], "no_law_reads_written_field",
                    "{drop_row}"
                );
                assert_eq!(drop_row["outcome"], "unknown", "{drop_row}");
            }
        });
    }

    fn linked_meter_program() -> CoreProgram {
        CoreProgram {
            params: IdxVec::new(),
            tables: IdxVec::new(),
            body: Block {
                lets: vec![
                    Let {
                        id: ValueId::from_raw(0),
                        ty: int_ty(-100, 100),
                        op: Op::Read {
                            path: ReadPath {
                                alias: "self".to_owned(),
                                hops: vec![norn_ir::LinkId("meter".to_owned())],
                                property: PropertyId("level".to_owned()),
                            },
                        },
                    },
                    Let {
                        id: ValueId::from_raw(1),
                        ty: int_ty(0, 0),
                        op: Op::Const {
                            value: Literal::Int(0),
                        },
                    },
                    Let {
                        id: ValueId::from_raw(2),
                        ty: CoreType::Bool,
                        op: Op::Bin {
                            fun: BinOp::Ge,
                            lhs: ValueId::from_raw(0),
                            rhs: ValueId::from_raw(1),
                        },
                    },
                ],
                result: ValueId::from_raw(2),
            },
        }
    }

    fn watcher_entity(with_inline_law: bool) -> ArtifactEnvelope {
        let mut obj = json!({
            "name": "acme.Watcher",
            "properties": [{"id": "tag", "type": {"kind": "integer"}, "constraints": {"min": "0", "max": "10"}}],
            "links": [{
                "id": "meter",
                "target": "acme.Meter",
                "cardinality": {"to": "one", "from": "many", "required": true}
            }]
        });
        if with_inline_law {
            let rule = RulePayloadV3 {
                rule_id: "acme.watcher.meter_nonneg".to_owned(),
                rule_version: RuleVersionV3::V3,
                params: BTreeMap::new(),
                output: CoreType::Bool,
                slice: vec![SliceDeclaration {
                    name: "self".to_owned(),
                    object_type: ObjectTypeName("acme.Watcher".to_owned()),
                    key: SliceKey::TriggerObject,
                    optional: false,
                }],
                program: linked_meter_program(),
                bound: None,
                on_unknown: LawPolicy::default(),
            };
            obj["invariants"] = json!([{
                "id": "acme.watcher.meter_nonneg",
                "message": "linked meter stays non-negative",
                "classification": "integrity",
                "rule": rule
            }]);
        }
        envelope(
            &ArtifactKind::Entity,
            "acme.Watcher.entity",
            "Watcher",
            json!({
                "entityVersion": "2.0",
                "objectType": obj,
                "extensions": {
                    "norn.v2/1.0.0": {
                        "object": {
                            "name": "acme.Watcher",
                            "version": "1.0.0",
                            "scope": ["org", "environment"],
                            "timezone": "UTC",
                            "properties": {"tag": {"type": {"kind": "int", "lo": 0, "hi": 10}}},
                            "links": {
                                "meter": {
                                    "target": "acme.Meter",
                                    "cardinality": {"to": "one", "from": "many", "required": true}
                                }
                            }
                        }
                    }
                }
            }),
        )
    }

    fn subtype_linked_model() -> Vec<ArtifactEnvelope> {
        let special = envelope(
            &ArtifactKind::Entity,
            "acme.SpecialMeter.entity",
            "SpecialMeter",
            json!({
                "entityVersion": "2.0",
                "objectType": {
                    "name": "acme.SpecialMeter",
                    "extends": "acme.Meter",
                    "properties": []
                },
                "extensions": {
                    "norn.v2/1.0.0": {
                        "object": {
                            "name": "acme.SpecialMeter",
                            "extends": "acme.Meter",
                            "version": "1.0.0",
                            "scope": ["org", "environment"],
                            "timezone": "UTC",
                            "properties": {
                                "level": {"type": {"kind": "int", "lo": -100, "hi": 100}}
                            }
                        }
                    }
                }
            }),
        );
        let mut set_special = meter_set_action(true);
        let mut p = payload_json(&set_special);
        p["writes"] = json!([{"change": "modified", "entityKind": "acme.SpecialMeter"}]);
        if let Some(b) = p.pointer_mut(&format!("{EXT}/action/contract/bindings/0")) {
            b["objectType"] = json!("acme.SpecialMeter");
        }
        if let Some(s) = p.pointer_mut(&format!("{EXT}/action/slice/0")) {
            s["objectType"] = json!("acme.SpecialMeter");
        }
        if let Some(w) = p.pointer_mut(&format!("{EXT}/action/writes/0")) {
            w["objectType"] = json!("acme.SpecialMeter");
            if let Some(rs) = w.pointer_mut("/rule/slice/0") {
                rs["objectType"] = json!("acme.SpecialMeter");
            }
        }
        if let Some(gs) = p.pointer_mut(&format!("{EXT}/action/preconditions/0/rule/slice/0")) {
            gs["objectType"] = json!("acme.SpecialMeter");
        }
        let jp: norn_ir::JsonValue = serde_json::from_value(p).unwrap_or(norn_ir::JsonValue::Null);
        set_special.payload = ArtifactPayload::from_kind_json(&ArtifactKind::Action, jp)
            .unwrap_or_else(|_| {
                ArtifactPayload::from_kind_object(&ArtifactKind::Action, BTreeMap::new())
            });
        let mut policy = access_policy("acme.SpecialMeter", &["acme.set"], true);
        let mut pp = payload_json(&policy);
        if let Some(rules) = pp["rules"].as_array_mut() {
            for ty in ["acme.Meter", "acme.Watcher"] {
                rules.push(json!({
                    "ruleId": format!("read_{}", ty.split('.').nth(1).unwrap_or(ty)),
                    "resourceType": ty,
                    "actions": ["norn.read"],
                    "allOf": [{"role": {"anyOf": ["operator"]}}],
                    "scope": {"dimensions": ["org", "environment"]}
                }));
            }
        }
        let pjp: norn_ir::JsonValue =
            serde_json::from_value(pp).unwrap_or(norn_ir::JsonValue::Null);
        policy.payload = ArtifactPayload::from_kind_json(&ArtifactKind::Policy, pjp)
            .unwrap_or_else(|_| {
                ArtifactPayload::from_kind_object(&ArtifactKind::Policy, BTreeMap::new())
            });
        vec![
            meter_entity(false),
            special,
            watcher_entity(true),
            set_special,
            policy,
        ]
    }

    #[test]
    fn standalone_linked_law_and_subtype_link_target_fail_closed() {
        norn_testkit::finite::check_property([false, true], |test_subtype| {
            let artifacts = if test_subtype {
                subtype_linked_model()
            } else {
                let mut artifacts = meter_model(false, true);
                if let Some(policy) = artifacts
                    .iter_mut()
                    .find(|a| a.kind() == ArtifactKind::Policy)
                {
                    let mut pp = payload_json(policy);
                    if let Some(rules) = pp["rules"].as_array_mut() {
                        rules.push(json!({
                            "ruleId": "read_Watcher",
                            "resourceType": "acme.Watcher",
                            "actions": ["norn.read"],
                            "allOf": [{"role": {"anyOf": ["operator"]}}],
                            "scope": {"dimensions": ["org", "environment"]}
                        }));
                    }
                    let pjp: norn_ir::JsonValue =
                        serde_json::from_value(pp).unwrap_or(norn_ir::JsonValue::Null);
                    policy.payload = ArtifactPayload::from_kind_json(&ArtifactKind::Policy, pjp)
                        .unwrap_or_else(|_| {
                            ArtifactPayload::from_kind_object(
                                &ArtifactKind::Policy,
                                BTreeMap::new(),
                            )
                        });
                }
                artifacts.push(watcher_entity(false));
                artifacts.push(envelope(
                    &ArtifactKind::Law,
                    "acme.watcher.linked.law",
                    "linked",
                    json!({
                        "id": "acme.watcher.linked_nonneg",
                        "lawVersion": "0.1",
                        "modality": {"kind": "always"},
                        "owner": "acme",
                        "provenance": {"source": "authoring_sdk", "sourcePath": "fixture.ts"},
                        "rationale": "linked meter must stay non-negative",
                        "response": {"kind": "predicate", "expression": linked_meter_program()},
                        "scope": {"objectTypes": ["acme.Watcher"], "root": {"id": "acme.Watcher", "kind": "entity"}},
                        "severity": "error",
                        "subject": "acme.Watcher"
                    }),
                ));
                artifacts
            };
            let reg = BTreeSet::new();
            let base_diags = crate::check_artifact_set(
                &artifacts,
                &EntityArtifactSetContext {
                    registry: &reg,
                    base: &[],
                    tenant: None,
                },
            );
            let report = law_gaps(&artifacts, &[], DEFAULT_LAW_GAPS_LIMIT);
            if !test_subtype {
                let errors = base_diags.iter().filter(|finding| finding.is_error());
                let errors: Vec<_> = errors.map(|finding| finding.code.as_str()).collect();
                assert_eq!(
                    errors,
                    [super::super::codes::LAW_NOT_APPLIED],
                    "{base_diags:?}"
                );
                assert_eq!(report["status"], "baseline_unadmitted", "{report}");
                assert_eq!(report["mutants"], json!([]), "{report}");
                return;
            }
            assert_eq!(
                report["status"], "complete",
                "subtype={test_subtype} report={report} diags={base_diags:?}"
            );
            let drop_row = report["mutants"]
                .as_array()
                .and_then(|rows| rows.iter().find(|r| r["kind"] == "drop_precondition"))
                .cloned()
                .unwrap_or(Value::Null);
            assert_eq!(drop_row["outcome"], "unknown", "{drop_row}");
            assert_eq!(drop_row["reason"], "linked_law", "{drop_row}");
        });
    }
}
