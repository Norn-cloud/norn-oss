use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{
    ArtifactEnvelope, ArtifactPayload, DiagnosticSeverity, EntityRoot, InterfaceDef, Invariant,
    Lifecycle, ObjectTypeDef, PropertyId,
};
use serde_json::{Value, json};

use crate::entity_model::{EntityContext, EntityModel, check_entity_model};

use super::StructuralGraph;
use super::index::IndexedUnit;
use super::matching::FeatureBag;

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
                EntityRoot::V2(root) => {
                    let def = root.object_type;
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
                        ],
                    );
                    let owner = graph.add_node(format!(
                        "objectType:immutable={}:lifecycle={}:authority={:?}:{head}",
                        def.immutable,
                        !def.lifecycles.is_empty(),
                        root.mutation_authority
                    ));
                    let properties =
                        members(&mut graph, owner, &def.properties, |p| (&p.id, json!(p)));
                    for link in &def.links {
                        let data = shape(json!(link), &["id", "description", "properties"]);
                        let node = attach(&mut graph, owner, "link", &data);
                        members(&mut graph, node, &link.properties, |p| (&p.id, json!(p)));
                    }
                    for key in &def.identity {
                        let node = attach(
                            &mut graph,
                            owner,
                            "key",
                            &shape(json!(key), &["name", "properties"]),
                        );
                        for (position, property) in key.properties.iter().enumerate() {
                            member_edge(
                                &mut graph,
                                node,
                                &properties,
                                property,
                                &format!("component:{position}"),
                            );
                        }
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
                    Some((
                        id,
                        EntityShape {
                            graph,
                            contract: EntityContract {
                                definition: Definition::Object(Box::new(def)),
                                features,
                            },
                        },
                    ))
                }
                EntityRoot::V2Interface(root) => {
                    let def = root.interface;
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
                    let owner = graph.add_node(format!(
                        "interface:lifecycle={}:{head}",
                        !def.lifecycles.is_empty()
                    ));
                    let properties =
                        members(&mut graph, owner, &def.properties, |p| (&p.id, json!(p)));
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
                    Some((
                        id,
                        EntityShape {
                            graph,
                            contract: EntityContract {
                                definition: Definition::Interface(Box::new(def)),
                                features,
                            },
                        },
                    ))
                }
                EntityRoot::V1(_)
                | EntityRoot::V2Extension(_)
                | EntityRoot::V2PropertyTypes(_)
                | EntityRoot::V2Markings(_) => None,
            }
        })
        .collect()
}

fn shape(mut value: Value, ignored: &[&str]) -> Value {
    if let Some(fields) = value.as_object_mut() {
        for key in ignored {
            fields.remove(*key);
        }
    }
    value
}

fn attach(graph: &mut StructuralGraph, owner: usize, kind: &str, data: &Value) -> usize {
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
            (
                id,
                attach(
                    graph,
                    owner,
                    "property",
                    &shape(value, &["id", "description"]),
                ),
            )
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
        attach(
            graph,
            owner,
            "invariant",
            &shape(json!(invariant), &["id", "description"]),
        );
    }
    for lifecycle in lifecycles {
        let machine = attach(
            graph,
            owner,
            "lifecycle",
            &shape(
                json!(lifecycle),
                &[
                    "property",
                    "description",
                    "initial",
                    "terminal",
                    "immutable",
                    "transitions",
                ],
            ),
        );
        member_edge(graph, machine, properties, &lifecycle.property, "governs");
        let states: BTreeMap<_, _> = lifecycle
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
                let node = graph.add_node(format!(
                    "state:initial={}:terminal={}:immutable={}",
                    lifecycle.initial.contains(state),
                    lifecycle.terminal.contains(state),
                    lifecycle.immutable.contains(state)
                ));
                graph.add_edge(machine, node, "has_state");
                (state, node)
            })
            .collect();
        let transitions: BTreeMap<_, _> = lifecycle
            .transitions
            .iter()
            .map(|transition| {
                let node = attach(
                    graph,
                    machine,
                    "transition",
                    &shape(
                        json!(transition),
                        &["id", "description", "from", "to", "compensatedBy"],
                    ),
                );
                for state in &transition.from {
                    if let Some(&source) = states.get(state) {
                        graph.add_edge(source, node, "from");
                    }
                }
                if let Some(&target) = states.get(&transition.to) {
                    graph.add_edge(node, target, "to");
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
    }
}

fn contract_feature(kind: &str, id: &str, ty: &Value, constraints: &Value) -> String {
    format!("interface contract {kind} {id}:{ty}:{constraints}")
}

pub(super) fn is_object(unit: &IndexedUnit) -> bool {
    unit.contract
        .as_ref()
        .is_some_and(|contract| matches!(contract.definition, Definition::Object(_)))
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
