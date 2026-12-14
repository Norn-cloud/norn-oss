use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{
    ArtifactEnvelope, ArtifactPayload, DiagnosticSeverity, EntityRoot, InterfaceDef, Invariant,
    Lifecycle, LifecycleOutcome, ObjectTypeDef, PropertyId, Transition, TransitionTrigger,
};
use serde_json::{Value, json};

use crate::entity_model::{EntityContext, EntityModel, check_entity_model};

use super::StructuralGraph;
use super::index::IndexedUnit;
use super::matching::FeatureBag;
use super::normalizer::CanonicalNormalizer;

#[derive(Debug)]
enum Definition {
    Object(Box<ObjectTypeDef>),
    Interface(Box<InterfaceDef>),
}

#[derive(Debug)]
pub(super) struct EntityContract {
    definition: Definition,
    pub(super) features: FeatureBag,
}

#[derive(Debug)]
pub(super) struct EntityShape {
    pub(super) graph: StructuralGraph,
    pub(super) contract: EntityContract,
}

pub(super) fn shapes(artifacts: &[ArtifactEnvelope]) -> BTreeMap<String, EntityShape> {
    artifacts
        .iter()
        .filter_map(|artifact| {
            let ArtifactPayload::Entity(payload) = &artifact.payload else {
                return None;
            };
            let value = serde_json::to_value(payload.to_json_value()).ok()?;
            match serde_json::from_value::<EntityRoot>(value).ok()? {
                EntityRoot::V2(root) => Some(object_shape(
                    root.object_type,
                    root.mutation_authority.as_ref(),
                )),
                EntityRoot::V2Interface(root) => Some(interface_shape(root.interface)),
                EntityRoot::V1(_)
                | EntityRoot::V2Extension(_)
                | EntityRoot::V2PropertyTypes(_)
                | EntityRoot::V2Markings(_) => None,
            }
        })
        .collect()
}

fn object_shape(
    def: ObjectTypeDef,
    mutation_authority: Option<&norn_ir::EntityMutationAuthority>,
) -> (String, EntityShape) {
    let id = def.name.as_str().to_owned();
    let mut graph = StructuralGraph::default();
    let head = shape(
        json!(def),
        &[
            "name",
            "description",
            "properties",
            "links",
            "identity",
            "lifecycles",
            "invariants",
            "immutable",
            "implements",
            "distinctFrom",
        ],
    );
    let owner = graph.add_node("objectType");
    attach_root_attrs(
        &mut graph,
        owner,
        &head,
        def.immutable,
        &def.implements,
        mutation_authority,
    );
    let lifecycle_props: BTreeSet<&PropertyId> =
        def.lifecycles.iter().map(|lc| &lc.property).collect();
    let properties = computed_members(&mut graph, owner, &def.properties, &lifecycle_props);
    attach_object_links_and_keys(&mut graph, owner, &def, &properties);
    behavior(
        &mut graph,
        owner,
        &properties,
        &def.invariants,
        &def.lifecycles,
    );
    let features = FeatureBag::contract(
        def.properties
            .iter()
            .map(|p| {
                contract_feature(
                    "property",
                    p.id.as_str(),
                    &json!(p.property_type),
                    &json!(p.constraints),
                )
            })
            .chain(def.links.iter().map(|link| {
                contract_feature(
                    "link",
                    link.id.as_str(),
                    &json!(link.target),
                    &json!(link.cardinality),
                )
            })),
    );
    (
        id,
        EntityShape {
            graph,
            contract: EntityContract {
                definition: Definition::Object(Box::new(def)),
                features,
            },
        },
    )
}

fn attach_object_links_and_keys(
    graph: &mut StructuralGraph,
    owner: usize,
    def: &ObjectTypeDef,
    properties: &BTreeMap<&PropertyId, usize>,
) {
    for link in &def.links {
        let mut data = shape(json!(link), &["id", "description", "inverse", "properties"]);
        if link.target == def.name
            && let Some(fields) = data.as_object_mut()
        {
            fields.insert("target".to_owned(), json!("$self"));
        }
        let node = attach(graph, owner, "link", &data);
        computed_members(graph, node, &link.properties, &BTreeSet::new());
    }
    for key in &def.identity {
        let mut data = shape(json!(key), &["name", "properties"]);
        if let Some(series) = data.get_mut("namingSeries").and_then(Value::as_object_mut) {
            series.remove("prefix");
            series.remove("property");
        }
        let node = attach(graph, owner, "key", &data);
        for (position, property) in key.properties.iter().enumerate() {
            member_edge(
                graph,
                node,
                properties,
                property,
                &format!("component:{position}"),
            );
        }
    }
}

fn interface_shape(def: InterfaceDef) -> (String, EntityShape) {
    let id = def.name.as_str().to_owned();
    let mut graph = StructuralGraph::default();
    let head = shape(
        json!(def),
        &[
            "name",
            "description",
            "properties",
            "links",
            "lifecycles",
            "invariants",
        ],
    );
    let owner = graph.add_node("interface");
    attach_root_attrs(&mut graph, owner, &head, false, &[], None);
    let lifecycle_props: BTreeSet<&PropertyId> =
        def.lifecycles.iter().map(|lc| &lc.property).collect();
    let properties = members(&mut graph, owner, &def.properties, |p| {
        (
            &p.id,
            property_shape(json!(p), lifecycle_props.contains(&p.id)),
        )
    });
    for link in &def.links {
        attach(
            &mut graph,
            owner,
            "link",
            &shape(json!(link), &["id", "description"]),
        );
    }
    behavior(
        &mut graph,
        owner,
        &properties,
        &def.invariants,
        &def.lifecycles,
    );
    let features = FeatureBag::contract(
        def.properties
            .iter()
            .map(|p| {
                contract_feature(
                    "property",
                    p.id.as_str(),
                    &json!(p.property_type),
                    &json!(p.constraints),
                )
            })
            .chain(def.links.iter().map(|link| {
                contract_feature(
                    "link",
                    link.id.as_str(),
                    &json!(link.target),
                    &json!(link.cardinality),
                )
            })),
    );
    (
        id,
        EntityShape {
            graph,
            contract: EntityContract {
                definition: Definition::Interface(Box::new(def)),
                features,
            },
        },
    )
}

fn attach_root_attrs(
    graph: &mut StructuralGraph,
    owner: usize,
    head: &Value,
    immutable: bool,
    implements: &[norn_ir::InterfaceName],
    mutation_authority: Option<&norn_ir::EntityMutationAuthority>,
) {
    if immutable {
        let node = graph.add_node("attr:immutable=true");
        graph.add_edge(owner, node, "has_attr");
    }
    let mut sorted_ifaces: Vec<&str> = implements
        .iter()
        .map(norn_ir::InterfaceName::as_str)
        .collect();
    sorted_ifaces.sort_unstable();
    sorted_ifaces.dedup();
    for iface in sorted_ifaces {
        let node = graph.add_node(format!("attr:implements={iface}"));
        graph.add_edge(owner, node, "has_attr");
    }
    if let Some(authority) = mutation_authority {
        let node = graph.add_node(format!("attr:authority={authority:?}"));
        graph.add_edge(owner, node, "has_attr");
    }
    if let Some(fields) = head.as_object() {
        let mut keys: Vec<&str> = fields.keys().map(String::as_str).collect();
        keys.sort_unstable();
        for key in keys {
            if let Some(val) = fields.get(key) {
                let empty = val.is_null()
                    || val.as_bool() == Some(false)
                    || val.as_array().is_some_and(Vec::is_empty)
                    || val.as_object().is_some_and(serde_json::Map::is_empty);
                if !empty {
                    let val = sorted_label(val);
                    let node = graph.add_node(format!("attr:{key}={val}"));
                    graph.add_edge(owner, node, "has_attr");
                }
            }
        }
    }
}

/// Replace local read names with slots in program order. Keep the typed
/// operations intact and connect each slot to its actual property node.
fn computed_members<'a>(
    graph: &mut StructuralGraph,
    owner: usize,
    props: &'a [norn_ir::Property],
    lifecycle: &BTreeSet<&PropertyId>,
) -> BTreeMap<&'a PropertyId, usize> {
    let mut reads = Vec::new();
    let mut properties = BTreeMap::new();
    let fields = props.iter().map(|p| (p, lifecycle.contains(&p.id)));
    for (property, governs_state) in fields {
        let mut shape = property_shape(json!(property), governs_state);
        let mut slots = Vec::new();
        if let Some(program) = &property.computed
            && program.is_snapshot_program()
            && let Some(fields) = shape.as_object_mut()
        {
            let mut normalized = program.clone();
            read_slots(&mut normalized.body, &mut slots);
            for table in normalized.tables.iter_mut() {
                for arm in table.arms.iter_mut() {
                    if let Some(guard) = &mut arm.guard {
                        read_slots(guard, &mut slots);
                    }
                    read_slots(&mut arm.body, &mut slots);
                }
            }
            fields.insert("computed".to_owned(), json!(normalized));
        }
        let node = attach(graph, owner, "property", &shape);
        properties.insert(&property.id, node);
        reads.extend(
            slots
                .into_iter()
                .enumerate()
                .map(|(slot, id)| (node, slot, id)),
        );
    }
    for (node, slot, id) in reads {
        member_edge(graph, node, &properties, &id, &format!("read:{slot}"));
    }
    properties
}

fn read_slots(block: &mut norn_ir::v2::core::Block, slots: &mut Vec<PropertyId>) {
    use norn_ir::v2::core::Op;
    for binding in &mut block.lets {
        if let Op::Read { path } = &mut binding.op {
            let slot = PropertyId(format!("slot{}", slots.len()));
            slots.push(std::mem::replace(&mut path.property, slot));
        } else if let Op::If {
            then, otherwise, ..
        } = &mut binding.op
        {
            read_slots(then, slots);
            read_slots(otherwise, slots);
        } else if let Op::Fold { step, .. } = &mut binding.op {
            read_slots(step, slots);
        }
    }
}

fn property_shape(raw: Value, is_lifecycle_prop: bool) -> Value {
    let mut val = shape(raw, &["id", "description"]);
    if is_lifecycle_prop && let Some(fields) = val.as_object_mut() {
        if let Some(ty) = fields.get_mut("type").and_then(Value::as_object_mut)
            && ty.get("kind").and_then(Value::as_str) == Some("enum")
            && let Some(count) = ty.get("values").and_then(Value::as_array).map(Vec::len)
        {
            ty.insert("values".to_owned(), json!({"arity": count}));
        }
        if fields.contains_key("default") {
            fields.insert("default".to_owned(), json!(true));
        }
    }
    val
}

fn shape(mut value: Value, ignored: &[&str]) -> Value {
    if let Some(fields) = value.as_object_mut() {
        for key in ignored {
            fields.remove(*key);
        }
    }
    value
}

fn sorted_label(value: &Value) -> Value {
    let mut label = value.clone();
    label.sort_all_objects();
    label
}

fn attach(graph: &mut StructuralGraph, owner: usize, kind: &str, data: &Value) -> usize {
    let data = sorted_label(data);
    let node = graph.add_node(format!("{kind}:{data}"));
    graph.add_edge(owner, node, format!("has_{kind}"));
    node
}

fn members<'a, P>(
    graph: &mut StructuralGraph,
    owner: usize,
    props: &'a [P],
    describe: impl Fn(&'a P) -> (&'a PropertyId, Value),
) -> BTreeMap<&'a PropertyId, usize> {
    props
        .iter()
        .map(|property| {
            let (id, value) = describe(property);
            (id, attach(graph, owner, "property", &value))
        })
        .collect()
}

fn member_edge(
    graph: &mut StructuralGraph,
    source: usize,
    properties: &BTreeMap<&PropertyId, usize>,
    property: &PropertyId,
    role: &str,
) {
    let target = properties
        .get(property)
        .copied()
        .unwrap_or_else(|| graph.add_node(format!("external_property:{}", property.as_str())));
    graph.add_edge(source, target, role);
}

fn behavior(
    graph: &mut StructuralGraph,
    owner: usize,
    properties: &BTreeMap<&PropertyId, usize>,
    invariants: &[Invariant],
    lifecycles: &[Lifecycle],
) {
    for invariant in invariants {
        let norm = CanonicalNormalizer::program(&invariant.rule.program);
        let policy = invariant.rule.on_unknown;
        let rule = if policy.is_implicit() {
            json!({"program":norm.digest})
        } else {
            json!({"program":norm.digest,"onUnknown":policy.effective()})
        };
        let data = json!({"classification":invariant.classification,"rule":rule});
        let inv_node = attach(graph, owner, "invariant", &data);
        for (path, slot) in &norm.var_map {
            let prop_name = path
                .strip_prefix("self.")
                .unwrap_or(path)
                .split('.')
                .next()
                .unwrap_or(path);
            if let Some(&target) = properties.get(&PropertyId(prop_name.to_owned())) {
                graph.add_edge(inv_node, target, format!("ref:{slot}"));
            }
        }
    }
    for lifecycle in lifecycles {
        attach_lifecycle(graph, owner, properties, lifecycle);
    }
}

fn transition_shape(transition: &Transition) -> Value {
    let mut data = shape(
        json!(transition),
        &[
            "id",
            "description",
            "from",
            "to",
            "compensatedBy",
            "guardRefusalCode",
            "guards",
        ],
    );
    if matches!(transition.trigger, Some(TransitionTrigger::Event { .. }))
        && let Some(fields) = data.as_object_mut()
    {
        fields.insert("trigger".to_owned(), json!({"kind": "event"}));
    }
    if !transition.guards.is_empty()
        && let Some(fields) = data.as_object_mut()
    {
        let mut digests: Vec<String> = transition
            .guards
            .iter()
            .map(|g| CanonicalNormalizer::program(g).source)
            .collect();
        digests.sort_unstable();
        fields.insert("guards".to_owned(), json!(digests));
    }
    data
}

fn attach_lifecycle_states<'a>(
    graph: &mut StructuralGraph,
    machine: usize,
    lifecycle: &'a Lifecycle,
) -> BTreeMap<&'a String, usize> {
    let endings: BTreeMap<&str, &LifecycleOutcome> = lifecycle
        .endings
        .iter()
        .map(|ending| (ending.state.as_str(), &ending.outcome))
        .collect();
    lifecycle
        .initial
        .iter()
        .chain(&lifecycle.terminal)
        .chain(&lifecycle.immutable)
        .chain(
            lifecycle
                .transitions
                .iter()
                .flat_map(|t| t.from.iter().chain(std::iter::once(&t.to))),
        )
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(|state| {
            let label = match endings.get(state.as_str()) {
                Some(outcome) => format!(
                    "state:initial={}:terminal={}:immutable={}:ending={outcome:?}",
                    lifecycle.initial.contains(state),
                    lifecycle.terminal.contains(state),
                    lifecycle.immutable.contains(state),
                ),
                None => format!(
                    "state:initial={}:terminal={}:immutable={}",
                    lifecycle.initial.contains(state),
                    lifecycle.terminal.contains(state),
                    lifecycle.immutable.contains(state),
                ),
            };
            let node = graph.add_node(label);
            graph.add_edge(machine, node, "has_state");
            (state, node)
        })
        .collect()
}

fn attach_lifecycle(
    graph: &mut StructuralGraph,
    owner: usize,
    properties: &BTreeMap<&PropertyId, usize>,
    lifecycle: &Lifecycle,
) {
    let machine = graph.add_node("lifecycle");
    graph.add_edge(owner, machine, "has_lifecycle");
    member_edge(graph, machine, properties, &lifecycle.property, "governs");
    let states = attach_lifecycle_states(graph, machine, lifecycle);
    let events: BTreeMap<&str, usize> = lifecycle
        .events
        .iter()
        .map(|event| {
            let node = graph.add_node("lifecycle_event");
            graph.add_edge(machine, node, "has_event");
            for ignored in &event.ignored_in {
                for state in &ignored.states {
                    if let Some(&target) = states.get(state) {
                        graph.add_edge(node, target, "ignored_in");
                    }
                }
            }
            (event.id.as_str(), node)
        })
        .collect();
    let transitions: BTreeMap<_, _> = lifecycle
        .transitions
        .iter()
        .map(|transition| {
            let data = transition_shape(transition);
            let node = attach(graph, machine, "transition", &data);
            for state in &transition.from {
                if let Some(&source) = states.get(state) {
                    graph.add_edge(source, node, "from");
                }
            }
            if let Some(&target) = states.get(&transition.to) {
                graph.add_edge(node, target, "to");
            }
            if let Some(TransitionTrigger::Event { event }) = &transition.trigger
                && let Some(&ev_node) = events.get(event.as_str())
            {
                graph.add_edge(node, ev_node, "triggered_by");
            }
            (&transition.id, node)
        })
        .collect();
    for transition in &lifecycle.transitions {
        if let Some(other) = &transition.compensated_by
            && let (Some(&source), Some(&target)) =
                (transitions.get(&transition.id), transitions.get(other))
        {
            graph.add_edge(source, target, "compensated_by");
        }
    }
    for path_prop in &lifecycle.path_properties {
        if let (Some(&via), Some(&target)) =
            (states.get(&path_prop.via), states.get(&path_prop.target))
        {
            graph.add_edge(via, target, "must_precede");
        }
    }
}

fn contract_feature(kind: &str, id: &str, ty: &Value, constraints: &Value) -> String {
    let ty = sorted_label(ty);
    let constraints = sorted_label(constraints);
    format!("interface contract {kind} {id}:{ty}:{constraints}")
}

pub(super) fn is_object(unit: &IndexedUnit) -> bool {
    unit.contract
        .as_ref()
        .is_some_and(|contract| matches!(contract.definition, Definition::Object(_)))
}

pub(super) fn object_def(unit: &IndexedUnit) -> Option<&ObjectTypeDef> {
    match &unit.contract.as_ref()?.definition {
        Definition::Object(def) => Some(def.as_ref()),
        Definition::Interface(_) => None,
    }
}

pub(super) fn is_interface(unit: &IndexedUnit) -> bool {
    unit.contract
        .as_ref()
        .is_some_and(|contract| matches!(contract.definition, Definition::Interface(_)))
}

pub(super) fn suggestion(base: &IndexedUnit, candidate: &IndexedUnit, base_id: &str) -> String {
    if let (Some(base), Some(candidate)) = (&base.contract, &candidate.contract)
        && let Definition::Object(object) = &candidate.definition
        && let Some(relation) = checked_relation(&base.definition, object)
    {
        return format!("Consider `{relation}` with `{base_id}`");
    }
    format!("Structurally overlaps --base unit `{base_id}`")
}

fn checked_relation(target: &Definition, candidate: &ObjectTypeDef) -> Option<&'static str> {
    let mut proposed = candidate.clone();
    let (model, relation) = match target {
        Definition::Interface(interface)
            if interface.status.is_active()
                && interface.name.as_str() != candidate.name.as_str()
                && interface
                    .role
                    .is_none_or(|role| Some(role) == candidate.role)
                && !candidate.implements.contains(&interface.name) =>
        {
            proposed.implements.push(interface.name.clone());
            (
                EntityModel {
                    interfaces: std::slice::from_ref(interface.as_ref()),
                    ..EntityModel::EMPTY
                },
                "implements",
            )
        }
        Definition::Object(parent)
            if parent.status.is_active()
                && parent.name != candidate.name
                && candidate.extends.is_none()
                && parent.immutable == candidate.immutable
                && parent.role.is_none_or(|role| Some(role) == candidate.role)
                && parent
                    .properties
                    .iter()
                    .all(|member| candidate.properties.iter().any(|p| p.id == member.id))
                && parent
                    .links
                    .iter()
                    .all(|member| candidate.links.iter().any(|link| link.id == member.id)) =>
        {
            proposed.extends = Some(parent.name.clone());
            (
                EntityModel {
                    object_types: std::slice::from_ref(parent.as_ref()),
                    ..EntityModel::EMPTY
                },
                "extends",
            )
        }
        Definition::Interface(_) | Definition::Object(_) => return None,
    };
    let context = EntityContext {
        catalog: &[],
        registry: &BTreeSet::new(),
        base: model,
        tenant: None,
    };
    let local = EntityModel {
        object_types: std::slice::from_ref(&proposed),
        ..EntityModel::EMPTY
    };
    check_entity_model(&local, &context)
        .iter()
        .all(|d| d.severity != DiagnosticSeverity::Error)
        .then_some(relation)
}
