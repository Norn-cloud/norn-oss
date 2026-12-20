use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{
    Lifecycle, LifecycleOutcome, ObjectTypeDef, Transition, TransitionMode, TransitionTrigger,
};
use serde_json::{Value, json};

use super::Graph;

pub(super) fn attach(
    graph: &mut Graph,
    law: &Lifecycle,
    property: usize,
    object: &ObjectTypeDef,
) -> Result<(), String> {
    let machine = child(graph, property, "lifecycle", json!({"kind": "lifecycle"}))?;
    let states = attach_states(graph, machine, law)?;
    let mut events: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for event in &law.events {
        let node = child(graph, machine, "event", json!({"kind": "lifecycle_event"}))?;
        let ignored: BTreeSet<&str> = event
            .ignored_in
            .iter()
            .flat_map(|ig| ig.states.iter().map(String::as_str))
            .collect();
        for state in ignored {
            graph.edge(node, state_node(&states, state)?, "ignored_in")?;
        }
        events.entry(event.id.as_str()).or_default().push(node);
    }
    let mut transitions: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    let mut nodes = Vec::with_capacity(law.transitions.len());
    let mut ext_events = BTreeMap::new();
    for tr in &law.transitions {
        let node = child(graph, machine, "transition", transition_label(tr))?;
        for state in str_set(&tr.from) {
            graph.edge(state_node(&states, state)?, node, "from")?;
        }
        graph.edge(node, state_node(&states, tr.to.as_str())?, "to")?;
        if let Some(TransitionTrigger::Event { event }) = &tr.trigger {
            let kind = ("triggered_by", "external_lifecycle_event");
            attach_ref(graph, node, event.as_str(), kind, &events, &mut ext_events)?;
        }
        for guard in &tr.guards {
            let guard_node = child(graph, node, "guard", json!({"kind": "lifecycle_guard"}))?;
            let mut value = serde_json::to_value(guard).map_err(|err| err.to_string())?;
            super::shape::program(graph, object, &mut value, guard_node)?;
            let label = json!({"kind": "lifecycle_guard", "program": value});
            graph.replace(guard_node, label)?;
        }
        transitions.entry(tr.id.as_str()).or_default().push(node);
        nodes.push((tr, node));
    }
    let mut ext_transitions = BTreeMap::new();
    for (tr, src) in nodes {
        if let Some(other) = &tr.compensated_by {
            let kind = ("compensated_by", "external_lifecycle_transition");
            attach_ref(
                graph,
                src,
                other.as_str(),
                kind,
                &transitions,
                &mut ext_transitions,
            )?;
        }
    }
    let paths: BTreeSet<_> = law
        .path_properties
        .iter()
        .map(|p| (p.via.as_str(), p.target.as_str()))
        .collect();
    for (via, target) in paths {
        graph.edge(
            state_node(&states, via)?,
            state_node(&states, target)?,
            "must_precede",
        )?;
    }
    Ok(())
}

fn attach_states<'a>(
    graph: &mut Graph,
    machine: usize,
    law: &'a Lifecycle,
) -> Result<BTreeMap<&'a str, usize>, String> {
    let (initial, terminal, immutable) = (
        str_set(&law.initial),
        str_set(&law.terminal),
        str_set(&law.immutable),
    );
    let mut endings: BTreeMap<&'a str, BTreeSet<LifecycleOutcome>> = BTreeMap::new();
    for ending in &law.endings {
        endings
            .entry(ending.state.as_str())
            .or_default()
            .insert(ending.outcome);
    }
    let mut all: BTreeSet<&'a str> = initial
        .iter()
        .chain(&terminal)
        .chain(&immutable)
        .chain(endings.keys())
        .copied()
        .collect();
    all.extend(
        law.transitions
            .iter()
            .flat_map(|t| t.from.iter().map(String::as_str).chain([t.to.as_str()])),
    );
    all.extend(law.events.iter().flat_map(|e| {
        e.ignored_in
            .iter()
            .flat_map(|i| i.states.iter().map(String::as_str))
    }));
    all.extend(
        law.path_properties
            .iter()
            .flat_map(|p| [p.via.as_str(), p.target.as_str()]),
    );
    let empty = BTreeSet::new();
    let mut nodes = BTreeMap::new();
    for state in all {
        let label = json!({
            "kind": "lifecycle_state",
            "initial": initial.contains(state),
            "terminal": terminal.contains(state),
            "immutable": immutable.contains(state),
            "outcomes": endings.get(state).unwrap_or(&empty),
        });
        nodes.insert(state, child(graph, machine, "state", label)?);
    }
    Ok(nodes)
}

fn attach_ref<'a>(
    graph: &mut Graph,
    from: usize,
    id: &'a str,
    edge_kind: (&str, &str),
    declared: &BTreeMap<&str, Vec<usize>>,
    external: &mut BTreeMap<&'a str, usize>,
) -> Result<(), String> {
    let (role, external_kind) = edge_kind;
    if let Some(targets) = declared.get(id) {
        for &target in targets {
            graph.edge(from, target, role)?;
        }
        return Ok(());
    }
    let target = *external
        .entry(id)
        .or_insert_with(|| graph.node(json!({"kind": external_kind, "id": id})));
    graph.edge(from, target, role)
}

fn transition_label(tr: &Transition) -> Value {
    let mode = match tr.mode {
        Some(TransitionMode::Fact) => "fact",
        Some(TransitionMode::Request) if tr.trigger.is_some() => "request_on_trigger",
        Some(TransitionMode::Request) => "request",
        None if tr.trigger.is_some() => "fact",
        None => "request",
    };
    let trigger = match &tr.trigger {
        None => json!({"kind": "action"}),
        Some(TransitionTrigger::Timer { millis }) => json!({"kind": "timer", "millis": millis}),
        Some(TransitionTrigger::Event { .. }) => json!({"kind": "event"}),
    };
    json!({"kind": "lifecycle_transition", "mode": mode, "trigger": trigger})
}

fn str_set(list: &[String]) -> BTreeSet<&str> {
    list.iter().map(String::as_str).collect()
}

fn child(graph: &mut Graph, owner: usize, role: &str, label: Value) -> Result<usize, String> {
    let node = graph.node(label);
    graph.edge(owner, node, role)?;
    Ok(node)
}

fn state_node(states: &BTreeMap<&str, usize>, state: &str) -> Result<usize, String> {
    states
        .get(state)
        .copied()
        .ok_or_else(|| format!("missing lifecycle state `{state}`"))
}
