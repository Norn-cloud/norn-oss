use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ActionRoot, ArtifactEnvelope, ArtifactKind, ArtifactPayload};
use serde_json::{Value, json};

use crate::declared_lifecycles;

#[path = "feature_reachability/rank_core.rs"]
mod rank_core;

type LifecycleNode<'a> = (&'a str, bool);
type LifecycleParent<'a> = Option<(LifecycleNode<'a>, &'a str)>;
type TransitionAdjacency<'a> = BTreeMap<&'a str, Vec<&'a norn_ir::Transition>>;
type LifecycleScan<'a> = (
    BTreeSet<&'a str>,
    BTreeSet<&'a str>,
    BTreeMap<&'a str, usize>,
    Vec<Value>,
    bool,
);

pub const FORMAT: &str = "norn-checker/feature-reachability@2";
const LIFECYCLE_GAPS: &[&str] = &[
    "guards",
    "authority",
    "input_eligibility",
    "effects",
    "progress",
    "ifc",
];
const UNCOVERED_SURFACES: &[&str] = &[
    "semantic_guard_replay",
    "eligible_invocation",
    "views",
    "routes",
    "client_witnesses",
    "timer_dispatch",
    "external_effects",
    "recovery",
    "ifc_end_to_end",
];

fn exact_keys(value: &Value, expected: &[&str]) -> bool {
    value.as_object().is_some_and(|object| {
        object.len() == expected.len() && expected.iter().all(|key| object.contains_key(*key))
    })
}

fn obligations(kind: &ArtifactKind) -> &'static [&'static str] {
    match kind {
        ArtifactKind::Entity | ArtifactKind::Relation => {
            &["authority", "commit", "durable", "derived", "delivery"]
        }
        ArtifactKind::Action => &[
            "authority",
            "commit",
            "durable",
            "external",
            "derived",
            "delivery",
            "ui",
        ],
        ArtifactKind::Connector | ArtifactKind::Mapping | ArtifactKind::SourceSchema => {
            &["authority", "external", "derived", "delivery"]
        }
        ArtifactKind::Widget | ArtifactKind::Customization => &["authority", "delivery", "ui"],
        ArtifactKind::Rule | ArtifactKind::Law | ArtifactKind::Policy | ArtifactKind::Labels => {
            &["checker", "execution", "authority"]
        }
        ArtifactKind::Derived | ArtifactKind::DefinedConcept => {
            &["execution", "authority", "derived", "delivery"]
        }
        ArtifactKind::Model => &["execution", "authority", "simulation", "external"],
        ArtifactKind::Setting | ArtifactKind::BusinessPack => &["source", "checker", "evolution"],
    }
}

fn inventory(artifacts: &[ArtifactEnvelope]) -> Vec<Value> {
    artifacts
        .iter()
        .map(|envelope| {
            json!({
                "artifactId": envelope.artifact_id,
                "kind": envelope.kind(),
                "lifecycle": envelope.lifecycle,
                "namespace": envelope.namespace,
                "version": envelope.version,
                "requiredLayers": obligations(&envelope.kind()),
                "composition": "unknown",
            })
        })
        .collect()
}

fn graph_binding(declared: &crate::DeclaredLifecycle) -> Value {
    let edges: Vec<_> = declared
        .lifecycle
        .transitions
        .iter()
        .map(|t| json!({"id": t.id, "from": t.from, "to": t.to}))
        .collect();
    json!({"edges": edges, "states": declared.states})
}

pub fn analyze_feature_reachability(artifacts: &[ArtifactEnvelope]) -> Value {
    let actions: Vec<Value> = artifacts
        .iter()
        .filter(|envelope| envelope.kind() == ArtifactKind::Action)
        .map(action_feature)
        .collect();
    let features: Vec<Value> = declared_lifecycles(artifacts)
        .iter()
        .map(|declared| {
            let states: BTreeSet<&str> = declared.states.iter().map(String::as_str).collect();
            let transitions = &declared.lifecycle.transitions;
            let initial: BTreeSet<&str> = declared.lifecycle.initial.iter().map(String::as_str).collect();
            let terminal: BTreeSet<&str> = declared.lifecycle.terminal.iter().map(String::as_str).collect();
            let (reachable, positive_reachable, positive_rank, path, reaches_terminal) =
                lifecycle_scan(&initial, &terminal, transitions);
            let unreachable: Vec<&str> = states.difference(&reachable).copied().collect();
            json!({
                "featureId": format!("{}#{}", declared.artifact_id, declared.lifecycle.property.as_str()),
                "artifactId": declared.artifact_id,
                "objectType": declared.object_type.as_str(),
                "property": declared.lifecycle.property.as_str(),
                "binding": graph_binding(declared),
                "topology": {
                    "initialStates": initial,
                    "terminalStates": terminal,
                    "initialToTerminal": if reaches_terminal {"reachable_in_declared_graph"} else {"unreachable_in_declared_graph"},
                    "path": path,
                    "positiveReachableStates": positive_reachable,
                    "positiveRank": positive_rank,
                    "unreachableStates": unreachable,
                    "evidence": "exhaustive_finite_graph",
                },
                "semanticReachability": {"status": "unknown", "gaps": LIFECYCLE_GAPS},
                "eligibleInvocation": "unknown",
                "positiveClientJourney": "unknown",
                "completionAndLiveness": "unknown",
                "ifc": "unknown",
            })
        })
        .collect();
    json!({
        "format": FORMAT,
        "proofPolicy": crate::grades::proof_policy(),
        "featureCount": features.len().saturating_add(actions.len()),
        "features": features,
        "artifactInventory": inventory(artifacts),
        "actions": actions,
        "actionCount": actions.len(),
        "uncoveredSurfaces": UNCOVERED_SURFACES,
        "semanticCoverage": "unknown",
    })
}

pub fn validate_feature_reachability_certificate(
    artifacts: &[ArtifactEnvelope],
    report: &Value,
) -> Result<(), String> {
    let features = report
        .get("features")
        .and_then(Value::as_array)
        .ok_or("missing lifecycle records")?;
    let actions = report
        .get("actions")
        .and_then(Value::as_array)
        .ok_or("missing action records")?;
    if !exact_keys(
        report,
        &[
            "format",
            "proofPolicy",
            "featureCount",
            "features",
            "artifactInventory",
            "actions",
            "actionCount",
            "uncoveredSurfaces",
            "semanticCoverage",
        ],
    ) || report.get("format").and_then(Value::as_str) != Some(FORMAT)
        || report.get("proofPolicy") != Some(&crate::grades::proof_policy())
        || report.get("semanticCoverage").and_then(Value::as_str) != Some("unknown")
        || report.get("uncoveredSurfaces") != Some(&json!(UNCOVERED_SURFACES))
        || report.get("featureCount") != Some(&json!(actions.len().saturating_add(features.len())))
        || report.get("actionCount") != Some(&json!(actions.len()))
        || report.get("artifactInventory").and_then(Value::as_array) != Some(&inventory(artifacts))
        || actions
            != &artifacts
                .iter()
                .filter(|a| a.kind() == ArtifactKind::Action)
                .map(action_feature)
                .collect::<Vec<_>>()
    {
        return Err("unbound or incomplete feature inventory".to_owned());
    }
    let declared = declared_lifecycles(artifacts);
    if features.len() != declared.len() {
        return Err("feature lifecycle count does not match admitted artifacts".to_owned());
    }
    for (lifecycle, feature) in declared.iter().zip(features) {
        let feature_id = format!(
            "{}#{}",
            lifecycle.artifact_id,
            lifecycle.lifecycle.property.as_str()
        );
        if !exact_keys(
            feature,
            &[
                "featureId",
                "artifactId",
                "objectType",
                "property",
                "binding",
                "topology",
                "semanticReachability",
                "eligibleInvocation",
                "positiveClientJourney",
                "completionAndLiveness",
                "ifc",
            ],
        ) || feature.get("featureId").and_then(Value::as_str) != Some(&feature_id)
            || feature.get("artifactId").and_then(Value::as_str) != Some(&lifecycle.artifact_id)
            || feature.get("objectType").and_then(Value::as_str)
                != Some(lifecycle.object_type.as_str())
            || feature.get("property").and_then(Value::as_str)
                != Some(lifecycle.lifecycle.property.as_str())
            || feature.get("binding") != Some(&graph_binding(lifecycle))
            || feature.get("semanticReachability")
                != Some(&json!({"status": "unknown", "gaps": LIFECYCLE_GAPS}))
            || [
                "eligibleInvocation",
                "positiveClientJourney",
                "completionAndLiveness",
                "ifc",
            ]
            .iter()
            .any(|key| feature.get(*key).and_then(Value::as_str) != Some("unknown"))
        {
            return Err("lifecycle certificate does not match its declaration".to_owned());
        }
        validate_lifecycle_certificate(lifecycle, feature)?;
    }
    Ok(())
}

fn validate_lifecycle_certificate(
    lifecycle: &crate::DeclaredLifecycle,
    feature: &Value,
) -> Result<(), String> {
    let topology = feature
        .get("topology")
        .ok_or_else(|| "lifecycle feature has no topology".to_owned())?;
    if !exact_keys(
        topology,
        &[
            "initialStates",
            "terminalStates",
            "initialToTerminal",
            "path",
            "positiveReachableStates",
            "positiveRank",
            "unreachableStates",
            "evidence",
        ],
    ) {
        return Err("lifecycle topology contains unsupported claims".to_owned());
    }
    let states: BTreeSet<&str> = lifecycle.states.iter().map(String::as_str).collect();
    let initial: BTreeSet<&str> = lifecycle
        .lifecycle
        .initial
        .iter()
        .map(String::as_str)
        .collect();
    let terminal: BTreeSet<&str> = lifecycle
        .lifecycle
        .terminal
        .iter()
        .map(String::as_str)
        .collect();
    if string_set(topology.get("initialStates"))? != initial
        || string_set(topology.get("terminalStates"))? != terminal
        || topology.get("evidence").and_then(Value::as_str) != Some("exhaustive_finite_graph")
    {
        return Err("lifecycle topology or evidence class differs from declaration".to_owned());
    }
    if initial.iter().any(|state| !states.contains(state))
        || terminal.iter().any(|state| !states.contains(state))
    {
        return Err("lifecycle initial or terminal state is undeclared".to_owned());
    }
    let adjacency = lifecycle_adjacency(lifecycle, &states)?;
    let positive = string_set(topology.get("positiveReachableStates"))?;
    if positive.iter().any(|state| !states.contains(state)) {
        return Err("positive-length reachable set contains an undeclared state".to_owned());
    }
    let positive_rank = rank_map(topology.get("positiveRank"))?;
    validate_positive_ranks(&positive_rank, &positive, &initial, &states, &adjacency)?;
    let unreachable = string_set(topology.get("unreachableStates"))?;
    let reached: BTreeSet<&str> = initial.union(&positive).copied().collect();
    if unreachable != states.difference(&reached).copied().collect() {
        return Err("unreachable state inventory does not match transition closure".to_owned());
    }
    let reachability = topology
        .get("initialToTerminal")
        .and_then(Value::as_str)
        .ok_or_else(|| "lifecycle topology has no reachability status".to_owned())?;
    let path = topology
        .get("path")
        .and_then(Value::as_array)
        .ok_or_else(|| "lifecycle topology has no path array".to_owned())?;
    match reachability {
        "reachable_in_declared_graph" => {
            validate_positive_path(path, &states, &initial, &terminal, &adjacency)?;
            let best = terminal
                .iter()
                .filter_map(|s| positive_rank.get(s))
                .copied()
                .min();
            if path.len().checked_sub(1) != best {
                return Err("lifecycle witness must use a shortest positive path".to_owned());
            }
        }
        "unreachable_in_declared_graph" => {
            validate_negative_path(path, &positive, &terminal)?;
        }
        _ => return Err("unknown lifecycle reachability status".to_owned()),
    }
    Ok(())
}

fn lifecycle_adjacency<'a>(
    lifecycle: &'a crate::DeclaredLifecycle,
    states: &BTreeSet<&str>,
) -> Result<TransitionAdjacency<'a>, String> {
    let mut outgoing = BTreeMap::new();
    for transition in &lifecycle.lifecycle.transitions {
        if !states.contains(transition.to.as_str())
            || transition
                .from
                .iter()
                .any(|from| !states.contains(from.as_str()))
        {
            return Err("lifecycle transition references an undeclared state".to_owned());
        }
        for from in &transition.from {
            outgoing
                .entry(from.as_str())
                .or_insert_with(Vec::new)
                .push(transition);
        }
    }
    Ok(outgoing)
}

fn validate_positive_path(
    path: &[Value],
    states: &BTreeSet<&str>,
    initial: &BTreeSet<&str>,
    terminal: &BTreeSet<&str>,
    outgoing: &TransitionAdjacency<'_>,
) -> Result<(), String> {
    if path.len() < 2 {
        return Err("positive lifecycle witness must contain a transition".to_owned());
    }
    let mut path_states = Vec::with_capacity(path.len());
    for step in path {
        if !exact_keys(step, &["state", "transition"]) {
            return Err("lifecycle witness step has unsupported fields".to_owned());
        }
        let state = step
            .get("state")
            .and_then(Value::as_str)
            .ok_or_else(|| "lifecycle witness step has no state id".to_owned())?;
        if !states.contains(state) {
            return Err("lifecycle witness names an undeclared state".to_owned());
        }
        path_states.push(state);
    }
    let first = path_states
        .first()
        .ok_or_else(|| "lifecycle witness has no start".to_owned())?;
    let last = path_states
        .last()
        .ok_or_else(|| "lifecycle witness has no end".to_owned())?;
    if !initial.contains(first) || !terminal.contains(last) {
        return Err("lifecycle witness does not connect an initial to a terminal state".to_owned());
    }
    if !path
        .first()
        .and_then(|step| step.get("transition"))
        .is_some_and(Value::is_null)
    {
        return Err("initial lifecycle witness step must not name an incoming edge".to_owned());
    }
    for pair in path.windows(2) {
        let source = pair
            .first()
            .and_then(|step| step.get("state"))
            .and_then(Value::as_str)
            .ok_or_else(|| "lifecycle witness source state is missing".to_owned())?;
        let target_step = pair
            .get(1)
            .ok_or_else(|| "lifecycle witness target step is missing".to_owned())?;
        let target = target_step
            .get("state")
            .and_then(Value::as_str)
            .ok_or_else(|| "lifecycle witness target state is missing".to_owned())?;
        let id = target_step
            .get("transition")
            .and_then(Value::as_str)
            .ok_or_else(|| "lifecycle witness transition id is missing".to_owned())?;
        if !outgoing
            .get(source)
            .into_iter()
            .flatten()
            .any(|edge| edge.id.as_str() == id && edge.to == target)
        {
            return Err("lifecycle witness transition does not connect its states".to_owned());
        }
    }
    Ok(())
}

fn validate_negative_path(
    path: &[Value],
    positive: &BTreeSet<&str>,
    terminal: &BTreeSet<&str>,
) -> Result<(), String> {
    if !path.is_empty() {
        return Err("negative lifecycle certificate must not carry a positive path".to_owned());
    }
    if positive.iter().any(|state| terminal.contains(state)) {
        return Err("negative lifecycle reachable set contains a terminal state".to_owned());
    }
    Ok(())
}

fn rank_map(value: Option<&Value>) -> Result<BTreeMap<&str, usize>, String> {
    let ranks = value
        .and_then(Value::as_object)
        .ok_or_else(|| "positive lifecycle ranks are absent".to_owned())?;
    let mut out = BTreeMap::new();
    for (state, rank) in ranks {
        let rank = rank
            .as_u64()
            .and_then(|value| usize::try_from(value).ok())
            .filter(|value| *value > 0)
            .ok_or_else(|| "positive lifecycle rank must be a positive integer".to_owned())?;
        out.insert(state.as_str(), rank);
    }
    Ok(out)
}

fn validate_positive_ranks(
    ranks: &BTreeMap<&str, usize>,
    positive: &BTreeSet<&str>,
    initial: &BTreeSet<&str>,
    states: &BTreeSet<&str>,
    outgoing: &TransitionAdjacency<'_>,
) -> Result<(), String> {
    if ranks.keys().copied().collect::<BTreeSet<_>>() != *positive {
        return Err("positive lifecycle ranks must cover exactly the reachable set".to_owned());
    }
    let indices: BTreeMap<&str, usize> = states
        .iter()
        .enumerate()
        .map(|(index, state)| (*state, index))
        .collect();
    let mut incoming = vec![Vec::<Option<usize>>::new(); states.len()];
    for (source, edges) in outgoing {
        if !states.contains(source) {
            return Err("lifecycle graph source is undeclared".to_owned());
        }
        let source_rank = if initial.contains(source) {
            Some(0)
        } else {
            ranks.get(source).copied()
        };
        for edge in edges {
            let target_index = *indices
                .get(edge.to.as_str())
                .ok_or_else(|| "lifecycle graph target is undeclared".to_owned())?;
            incoming
                .get_mut(target_index)
                .ok_or_else(|| "lifecycle graph target is undeclared".to_owned())?
                .push(source_rank);
        }
    }
    let targets: Vec<rank_core::TargetRank> = states
        .iter()
        .zip(incoming)
        .map(|(state, predecessors)| rank_core::TargetRank {
            rank: ranks.get(state).copied(),
            predecessors,
        })
        .collect();
    if rank_core::validate_targets(&targets) {
        return Ok(());
    }
    match validate_positive_ranks_diagnostic(ranks, positive, initial, outgoing) {
        Err(error) => Err(error),
        Ok(()) => Err("positive lifecycle rank proof check failed".to_owned()),
    }
}

fn validate_positive_ranks_diagnostic(
    ranks: &BTreeMap<&str, usize>,
    positive: &BTreeSet<&str>,
    initial: &BTreeSet<&str>,
    outgoing: &TransitionAdjacency<'_>,
) -> Result<(), String> {
    let mut predecessors = BTreeSet::new();
    for (source, source_rank) in initial
        .iter()
        .map(|state| (*state, 0usize))
        .chain(ranks.iter().map(|(state, rank)| (*state, *rank)))
    {
        let Some(next_rank) = source_rank.checked_add(1) else {
            return Err("positive lifecycle rank overflows".to_owned());
        };
        for edge in outgoing.get(source).into_iter().flatten() {
            let Some(target_rank) = ranks.get(edge.to.as_str()).copied() else {
                return Err(
                    "positive lifecycle set is not closed under declared transitions".to_owned(),
                );
            };
            if target_rank > next_rank {
                return Err("positive lifecycle rank exceeds an edge distance".to_owned());
            }
            if target_rank == next_rank {
                predecessors.insert(edge.to.as_str());
            }
        }
    }
    if predecessors != *positive {
        return Err(
            "positive lifecycle rank has no predecessor at the preceding distance".to_owned(),
        );
    }
    Ok(())
}

fn string_set(value: Option<&Value>) -> Result<BTreeSet<&str>, String> {
    let values = value
        .and_then(Value::as_array)
        .ok_or_else(|| "lifecycle positive reachable set is absent".to_owned())?;
    let mut out = BTreeSet::new();
    for value in values {
        let state = value
            .as_str()
            .ok_or_else(|| "lifecycle reachable state is not a string".to_owned())?;
        if !out.insert(state) {
            return Err("lifecycle reachable set repeats a state".to_owned());
        }
    }
    Ok(out)
}

fn action_feature(envelope: &ArtifactEnvelope) -> Value {
    let ArtifactPayload::Action(payload) = &envelope.payload else {
        return unsupported_action(envelope, "unsupported_payload");
    };
    let Ok(raw) = serde_json::to_value(payload.to_json_value()) else {
        return unsupported_action(envelope, "unsupported_action_schema");
    };
    let Ok(action) = serde_json::from_value::<ActionRoot>(raw) else {
        return unsupported_action(envelope, "unsupported_action_schema");
    };
    let Ok(payload_canonical) = norn_canonical::canonical_json_of(&action) else {
        return unsupported_action(envelope, "unsupported_action_schema");
    };
    let payload_sha256 =
        norn_ir::canonical::HashProfile::Norn1.hash_canonical_bytes(&payload_canonical);
    let (spec, v2_surfaces, v2_bindings) = match action_spec(&action) {
        Ok(result) => result,
        Err(error) => {
            return json!({
                "featureId": envelope.artifact_id,
                "status": "unsupported_execution_spec",
                "specificationError": error,
                "semanticStatus": "unknown",
            });
        }
    };
    let declared = action_surfaces(&action, v2_surfaces);
    let obligations: Vec<Value> = declared
        .iter()
        .map(|surface| {
            json!({
                "id": format!("action:{}:{}", envelope.artifact_id, surface),
                "surface": surface,
                "status": "unknown",
                "evidence": "structural_declaration_only",
            })
        })
        .collect();
    json!({
        "featureId": envelope.artifact_id,
        "artifactId": envelope.artifact_id,
        "inputBinding": {"profile": "norn1", "typedPayloadSha256": payload_sha256},
        "executionSpec": spec,
        "v2Bindings": v2_bindings,
        "idempotent": action.idempotent,
        "ledgered": action.ledgered.appends_event(),
        "declaredSurfaces": declared,
        "obligations": obligations,
        "effectSemantics": "unknown_until_execution_witness",
        "eligibility": "unknown",
        "positiveExecutionWitness": "unknown",
        "recoveryAndReplay": "unknown",
        "ownershipAndConcurrency": "unknown",
        "timersAndScheduling": "unknown",
        "viewsAndClientJourney": "unknown",
        "ifc": "unknown",
    })
}

fn unsupported_action(envelope: &ArtifactEnvelope, status: &str) -> Value {
    json!({"featureId": envelope.artifact_id, "status": status, "semanticStatus": "unknown"})
}

fn action_spec(action: &ActionRoot) -> Result<(&'static str, Vec<String>, Vec<Value>), String> {
    let mut surfaces = Vec::new();
    let mut bindings = Vec::new();
    let spec = match action.decode_spec().map_err(|error| error.to_string())? {
        norn_ir::ActionSpec::V1Synchronous(_) => "v1_synchronous",
        norn_ir::ActionSpec::V1Effect(_) => "v1_effect",
        norn_ir::ActionSpec::Declarative => "declarative",
        norn_ir::ActionSpec::V2(envelope) => {
            if let Some(contract) = envelope.action().get("contract")
                && let Ok(contract) = serde_json::to_value(contract)
                && let Ok(contract) =
                    serde_json::from_value::<norn_ir::v2::claims::ActionContractV2>(contract)
            {
                bindings = contract
                    .bindings
                    .iter()
                    .map(|binding| {
                        json!({
                            "name": binding.name,
                            "objectType": binding.object_type.as_str(),
                            "mode": binding.mode,
                            "objectIdField": binding.object_id_field,
                        })
                    })
                    .collect();
            }
            surfaces.extend(envelope.action().keys().map(|field| format!("v2.{field}")));
            "v2"
        }
    };
    Ok((spec, surfaces, bindings))
}

fn action_surfaces(action: &ActionRoot, mut surfaces: Vec<String>) -> Vec<String> {
    let fields = [
        ("scopeRequired", !action.scope_required.is_empty()),
        ("inputSchema", !action.input_schema.is_empty()),
        ("outputSchema", !action.output_schema.is_empty()),
        ("preconditions", !action.preconditions.is_empty()),
        ("slice", !action.slice.is_empty()),
        ("aggregates", !action.aggregates.is_empty()),
        ("derive", !action.derive.is_empty()),
        ("commands", !action.commands.is_empty()),
        ("synchronousRule", action.synchronous_rule.is_some()),
        ("effectProgram", action.effect_program.is_some()),
        ("quantityEffect", action.quantity_effect.is_some()),
        ("createLinks", !action.create_links.is_empty()),
        ("writes", !action.writes.is_empty()),
        ("compensation", action.compensation.is_some()),
        ("access", action.access.is_some()),
        ("sliceReadPolicy", true),
        ("independentOf", !action.independent_of.is_empty()),
        ("uiEffects", action.ui_effects.is_some()),
        ("interval", action.interval.is_some()),
        ("extensions", action.extensions.is_some()),
    ];
    surfaces.extend(
        fields
            .iter()
            .filter_map(|(name, present)| present.then_some((*name).to_owned())),
    );
    surfaces.sort();
    surfaces.dedup();
    surfaces
}

fn lifecycle_scan<'a>(
    initial: &BTreeSet<&'a str>,
    terminal: &BTreeSet<&'a str>,
    transitions: &'a [norn_ir::Transition],
) -> LifecycleScan<'a> {
    let mut outgoing: BTreeMap<&str, Vec<&norn_ir::Transition>> = BTreeMap::new();
    for transition in transitions {
        for from in &transition.from {
            outgoing.entry(from).or_default().push(transition);
        }
    }
    let mut queue: std::collections::VecDeque<(&str, bool, usize)> =
        initial.iter().map(|state| (*state, false, 0)).collect();
    let mut previous: BTreeMap<LifecycleNode<'a>, LifecycleParent<'a>> = BTreeMap::new();
    let mut positive_rank = BTreeMap::new();
    let mut reachable = initial.clone();
    let mut positive_reachable = BTreeSet::new();
    for state in initial {
        previous.insert((*state, false), None);
    }
    let mut end = None;
    while let Some((state, positive_length, distance)) = queue.pop_front() {
        if end.is_none() && positive_length && terminal.contains(state) {
            end = Some((state, positive_length));
        }
        for transition in outgoing.get(state).into_iter().flatten() {
            let next = (transition.to.as_str(), true);
            reachable.insert(next.0);
            positive_reachable.insert(next.0);
            if let std::collections::btree_map::Entry::Vacant(entry) = previous.entry(next) {
                let Some(rank) = distance.checked_add(1) else {
                    return (
                        reachable,
                        positive_reachable,
                        positive_rank,
                        Vec::new(),
                        false,
                    );
                };
                positive_rank.entry(next.0).or_insert(rank);
                entry.insert(Some(((state, positive_length), transition.id.as_str())));
                queue.push_back((next.0, next.1, rank));
            }
        }
    }
    let Some(end) = end else {
        return (
            reachable,
            positive_reachable,
            positive_rank,
            Vec::new(),
            false,
        );
    };
    let mut path = Vec::new();
    let mut at = end;
    while let Some(parent) = previous.get(&at).copied().flatten() {
        path.push(json!({"state": at.0, "transition": parent.1}));
        at = parent.0;
    }
    path.push(json!({"state": at.0, "transition": Value::Null}));
    path.reverse();
    (reachable, positive_reachable, positive_rank, path, true)
}

#[cfg(test)]
mod tests {
    use super::{
        action_feature, analyze_feature_reachability, lifecycle_scan,
        validate_feature_reachability_certificate, validate_lifecycle_certificate,
    };
    use crate::DeclaredLifecycle;
    use norn_ir::{ArtifactEnvelope, ObjectTypeName, Transition};
    use serde_json::{Value, json};
    use std::collections::{BTreeMap, BTreeSet};

    fn action(payload: &Value) -> ArtifactEnvelope {
        serde_json::from_value(json!({
            "irVersion": "0.1",
            "artifactId": "test.action",
            "kind": "action",
            "namespace": "test",
            "name": "action",
            "version": "1.0.0",
            "lifecycle": "draft",
            "scope": {"orgId": "org", "environmentId": "dev"},
            "dependencies": [],
            "provenance": {"source": "authoring_sdk"},
            "payload": payload
        }))
        .unwrap()
    }

    fn minimal_action(extra: &Value) -> Value {
        let mut payload = json!({
            "actionId": "test.action",
            "scopeRequired": [],
            "idempotent": false,
            "ledgered": false,
            "inputSchema": {},
            "outputSchema": {}
        });
        payload
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        payload
    }

    #[test]
    fn action_without_lifecycle_has_feature_obligations() {
        let payload =
            minimal_action(&json!({"writes": [{"entityKind": "test.Row", "change": "modified"}]}));
        let artifact = action(&payload);
        let report = analyze_feature_reachability(&[artifact]);
        assert_eq!(report["features"].as_array().unwrap().len(), 0);
        assert_eq!(report["actions"].as_array().unwrap().len(), 1);
        assert!(
            report["actions"][0]["declaredSurfaces"]
                .as_array()
                .unwrap()
                .iter()
                .any(|field| field == "writes")
        );
    }

    #[test]
    fn compiled_v2_treasury_source_contains_lifecycle_features() {
        let artifacts: Vec<ArtifactEnvelope> =
            serde_json::from_str(include_str!("../tests/fixtures/v2/treasury.json")).unwrap();
        let report = analyze_feature_reachability(&artifacts);
        assert!(validate_feature_reachability_certificate(&artifacts, &report).is_ok());
        let features = report["features"].as_array().unwrap();
        assert!(features.iter().any(|feature| {
            feature["artifactId"] == "treasury.CashShift.entity"
                && feature["property"] == "status"
                && feature["topology"]["initialToTerminal"] == "reachable_in_declared_graph"
        }));
    }

    #[test]
    fn distinct_action_payloads_have_distinct_bindings() {
        let first_payload = minimal_action(&json!({"writes": []}));
        let second_payload =
            minimal_action(&json!({"writes": [{"entityKind": "test.Row", "change": "modified"}]}));
        let first_action = action(&first_payload);
        let second_action = action(&second_payload);
        let first = action_feature(&first_action);
        let second = action_feature(&second_action);
        assert_ne!(
            first["inputBinding"]["typedPayloadSha256"],
            second["inputBinding"]["typedPayloadSha256"]
        );
    }

    #[test]
    fn unsupported_action_schema_stays_unknown() {
        let report = action_feature(&action(&json!({"actionId": "test.action"})));
        assert_eq!(report["status"], "unsupported_action_schema");
        assert_eq!(report["semanticStatus"], "unknown");
    }

    #[test]
    fn cycle_without_terminal_has_no_graph_witness() {
        let transitions: Vec<Transition> = serde_json::from_value(json!([
            {"id": "to_b", "from": ["a"], "to": "b"},
            {"id": "to_a", "from": ["b"], "to": "a"}
        ]))
        .unwrap();
        let initial = BTreeSet::from(["a"]);
        let terminal = BTreeSet::from(["done"]);
        let (_, _, ranks, path, reaches_terminal) =
            lifecycle_scan(&initial, &terminal, &transitions);
        assert_eq!(ranks, BTreeMap::from([("a", 2), ("b", 1)]));
        assert!(!reaches_terminal);
        assert_eq!(path, Vec::<Value>::new());
        let overlap = BTreeSet::from(["a"]);
        let (reachable, positive, ranks, path, reaches_terminal) =
            lifecycle_scan(&overlap, &overlap, &[]);
        assert!(reachable.contains("a"));
        assert!(positive.is_empty());
        assert!(ranks.is_empty());
        assert!(!reaches_terminal);
        assert_eq!(path, Vec::<Value>::new());
    }

    fn declared_lifecycle() -> DeclaredLifecycle {
        let lifecycle = serde_json::from_value(json!({
            "property": "status",
            "initial": ["a"],
            "terminal": ["b"],
            "transitions": [{"id": "advance", "from": ["a"], "to": "b"}]
        }))
        .unwrap();
        DeclaredLifecycle {
            artifact_id: "test.entity".to_owned(),
            object_type: serde_json::from_value::<ObjectTypeName>(json!("test.Entity")).unwrap(),
            states: vec!["a".to_owned(), "b".to_owned()],
            lifecycle,
        }
    }

    fn positive_feature(to: &str, transition: &str) -> Value {
        json!({
            "featureId": "test.entity#status",
            "topology": {
                "initialStates": ["a"],
                "terminalStates": ["b"],
                "evidence": "exhaustive_finite_graph",
                "initialToTerminal": "reachable_in_declared_graph",
                "path": [
                    {"state": "a", "transition": null},
                    {"state": to, "transition": transition}
                ],
                "positiveReachableStates": ["b"],
                "positiveRank": {"b": 1},
                "unreachableStates": []
            }
        })
    }

    #[test]
    fn validator_accepts_only_complete_and_bound_certificates() {
        let artifacts = [action(&minimal_action(&json!({})))];
        let mut report = analyze_feature_reachability(&artifacts);
        assert!(validate_feature_reachability_certificate(&artifacts, &report).is_ok());
        let mut downgraded = report.clone();
        downgraded["proofPolicy"]["minimum"] = json!("exhaustive-finite");
        assert!(validate_feature_reachability_certificate(&artifacts, &downgraded).is_err());
        report["actions"][0]["inputBinding"]["typedPayloadSha256"] = json!("stale");
        assert!(validate_feature_reachability_certificate(&artifacts, &report).is_err());
        let mut lifecycle = declared_lifecycle();
        let mut feature = positive_feature("b", "advance");
        assert!(validate_lifecycle_certificate(&lifecycle, &feature).is_ok());
        lifecycle.states.push("end".to_owned());
        lifecycle.lifecycle.terminal = vec!["end".to_owned()];
        feature["topology"]["terminalStates"] = json!(["end"]);
        feature["topology"]["initialToTerminal"] = json!("unreachable_in_declared_graph");
        feature["topology"]["unreachableStates"] = json!(["end"]);
        feature["topology"]["path"] = json!([]);
        assert!(validate_lifecycle_certificate(&lifecycle, &feature).is_ok());
        feature["topology"]["positiveReachableStates"] = json!([]);
        assert!(validate_lifecycle_certificate(&lifecycle, &feature).is_err());
    }

    #[test]
    fn rank_certificate_requires_shortest_positive_distances() {
        let lifecycle = declared_lifecycle();
        let mut feature = positive_feature("b", "advance");
        assert!(validate_lifecycle_certificate(&lifecycle, &feature).is_ok());

        feature["topology"]["positiveRank"]["b"] = json!(0);
        assert!(validate_lifecycle_certificate(&lifecycle, &feature).is_err());
        feature["topology"]["positiveRank"]["b"] = json!(2);
        assert!(validate_lifecycle_certificate(&lifecycle, &feature).is_err());
        feature["topology"]["positiveRank"] = json!({});
        assert!(validate_lifecycle_certificate(&lifecycle, &feature).is_err());

        let mut cycle = declared_lifecycle();
        cycle.states = vec!["a".to_owned(), "b".to_owned()];
        cycle.lifecycle.terminal = vec!["a".to_owned()];
        cycle.lifecycle.transitions = serde_json::from_value(json!([
            {"id": "to_b", "from": ["a"], "to": "b"},
            {"id": "to_a", "from": ["b"], "to": "a"}
        ]))
        .unwrap();
        let states = BTreeSet::from(["a", "b"]);
        let initial = BTreeSet::from(["a"]);
        let terminal = BTreeSet::from(["a"]);
        let (reachable, positive, ranks, path, found) =
            lifecycle_scan(&initial, &terminal, &cycle.lifecycle.transitions);
        assert!(found);
        assert!(reachable.contains("a"));
        assert!(positive.contains("a"));
        assert_eq!(ranks.get("a"), Some(&2));
        assert_eq!(path.len(), 3);
        let feature = json!({
            "topology": {
                "initialStates": ["a"],
                "terminalStates": ["a"],
                "initialToTerminal": "reachable_in_declared_graph",
                "path": path,
                "positiveReachableStates": positive,
                "positiveRank": ranks,
                "unreachableStates": states.difference(&reachable).copied().collect::<Vec<_>>(),
                "evidence": "exhaustive_finite_graph"
            }
        });
        assert!(validate_lifecycle_certificate(&cycle, &feature).is_ok());
    }

    #[test]
    fn validator_rejects_longer_paths_and_unrooted_cycles() {
        let mut lifecycle = declared_lifecycle();
        lifecycle.states.extend(["c".to_owned(), "d".to_owned()]);
        lifecycle.lifecycle.transitions = serde_json::from_value(json!([
            {"id":"advance", "from":["a"], "to":"b"},
            {"id":"wait", "from":["b"], "to":"b"},
            {"id":"loop", "from":["c"], "to":"d"},
            {"id":"back", "from":["d"], "to":"c"}
        ]))
        .unwrap();
        let mut feature = positive_feature("b", "advance");
        feature["topology"]["unreachableStates"] = json!(["c", "d"]);
        assert!(validate_lifecycle_certificate(&lifecycle, &feature).is_ok());
        let mut longer = feature.clone();
        longer["topology"]["path"] = json!([
            {"state":"a","transition":null},
            {"state":"b","transition":"advance"},
            {"state":"b","transition":"wait"}
        ]);
        assert!(validate_lifecycle_certificate(&lifecycle, &longer).is_err());
        feature["topology"]["positiveReachableStates"] = json!(["b", "c", "d"]);
        feature["topology"]["positiveRank"] = json!({"b":1,"c":1,"d":2});
        feature["topology"]["unreachableStates"] = json!([]);
        assert!(validate_lifecycle_certificate(&lifecycle, &feature).is_err());
    }

    #[test]
    fn validator_preserves_every_declared_unknown_gap() {
        let artifacts: Vec<ArtifactEnvelope> =
            serde_json::from_str(include_str!("../tests/fixtures/v2/treasury.json")).unwrap();
        let mut report = analyze_feature_reachability(&artifacts);
        assert!(validate_feature_reachability_certificate(&artifacts, &report).is_ok());

        let mut erased_root_gap = report.clone();
        erased_root_gap["uncoveredSurfaces"] = json!([]);
        assert!(validate_feature_reachability_certificate(&artifacts, &erased_root_gap).is_err());

        report["features"][0]["semanticReachability"]["gaps"] = json!([]);
        assert!(validate_feature_reachability_certificate(&artifacts, &report).is_err());

        let mut promoted = analyze_feature_reachability(&artifacts);
        promoted["features"][0]["semanticReachability"]["status"] = json!("proved");
        assert!(validate_feature_reachability_certificate(&artifacts, &promoted).is_err());
    }

    #[test]
    fn validator_rejects_unsupported_positive_fields() {
        let artifacts: Vec<ArtifactEnvelope> =
            serde_json::from_str(include_str!("../tests/fixtures/v2/treasury.json")).unwrap();
        let mut report = analyze_feature_reachability(&artifacts);
        report["features"][0]["endToEndProved"] = json!(true);
        assert!(validate_feature_reachability_certificate(&artifacts, &report).is_err());
        let mut report = analyze_feature_reachability(&artifacts);
        report["features"][0]["topology"]["executionSemantics"] = json!("proved");
        assert!(validate_feature_reachability_certificate(&artifacts, &report).is_err());
        let mut report = analyze_feature_reachability(&artifacts);
        report["verification"] = json!("complete");
        assert!(validate_feature_reachability_certificate(&artifacts, &report).is_err());
    }

    #[test]
    fn validator_refuses_tampered_lifecycle_edge() {
        assert!(
            validate_lifecycle_certificate(&declared_lifecycle(), &positive_feature("b", "forged"))
                .is_err()
        );
    }

    #[test]
    fn validator_refuses_empty_positive_path() {
        let mut feature = positive_feature("b", "advance");
        feature["topology"]["path"] = json!([]);
        assert!(validate_lifecycle_certificate(&declared_lifecycle(), &feature).is_err());
    }

    #[test]
    fn validator_refuses_missing_state_in_positive_path() {
        assert!(
            validate_lifecycle_certificate(
                &declared_lifecycle(),
                &positive_feature("ghost", "advance")
            )
            .is_err()
        );
    }
}
