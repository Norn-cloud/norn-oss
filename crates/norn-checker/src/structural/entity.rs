use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{
    DiagnosticSeverity, InterfaceDef, Invariant, Lifecycle, LifecycleOutcome, ObjectTypeDef,
    PropertyId, Transition, TransitionTrigger,
};
use serde_json::{Value, json};

use crate::entity_model::{EntityContext, EntityModel, check_entity_model};

use super::index::IndexedUnit;
use super::matching::FeatureBag;
use super::normalizer::CanonicalNormalizer;
use super::{StructuralGraph, has_in};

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

fn contract_entry(kind: &str, id: &str, ty: &Value, cons: &Value) -> String {
    format!(
        "interface contract {kind} {id}:{}:{}",
        sorted_label(ty),
        sorted_label(cons)
    )
}

pub(super) fn object_shape(
    def: ObjectTypeDef,
    mutation_authority: Option<&norn_ir::EntityMutationAuthority>,
) -> EntityShape {
    let mut g = StructuralGraph::default();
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
    let owner = g.add_node("objectType");
    attach_root_attrs(
        &mut g,
        owner,
        &head,
        def.immutable,
        &def.implements,
        mutation_authority,
    );
    let lc_props: BTreeSet<&PropertyId> = def.lifecycles.iter().map(|lc| &lc.property).collect();
    let props = computed_members(&mut g, owner, &def.properties, &lc_props);
    for link in &def.links {
        let mut data = shape(json!(link), &["id", "description", "inverse", "properties"]);
        if link.target == def.name
            && let Some(f) = data.as_object_mut()
        {
            f.insert("target".to_owned(), json!("$self"));
        }
        let node = attach(&mut g, owner, "link", &data);
        computed_members(&mut g, node, &link.properties, &BTreeSet::new());
    }
    for key in &def.identity {
        let mut data = shape(json!(key), &["name", "properties"]);
        if let Some(s) = data.get_mut("namingSeries").and_then(Value::as_object_mut) {
            s.remove("prefix");
            s.remove("property");
        }
        let node = attach(&mut g, owner, "key", &data);
        for (pos, prop) in key.properties.iter().enumerate() {
            member_edge(&mut g, node, &props, prop, &format!("component:{pos}"));
        }
    }
    behavior(&mut g, owner, &props, &def.invariants, &def.lifecycles);
    let features = FeatureBag::contract(
        def.properties
            .iter()
            .map(|p| {
                contract_entry(
                    "property",
                    p.id.as_str(),
                    &json!(p.property_type),
                    &json!(p.constraints),
                )
            })
            .chain(def.links.iter().map(|l| {
                contract_entry(
                    "link",
                    l.id.as_str(),
                    &json!(l.target),
                    &json!(l.cardinality),
                )
            })),
    );
    EntityShape {
        graph: g,
        contract: EntityContract {
            definition: Definition::Object(Box::new(def)),
            features,
        },
    }
}

pub(super) fn interface_shape(def: InterfaceDef) -> EntityShape {
    let mut g = StructuralGraph::default();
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
    let owner = g.add_node("interface");
    attach_root_attrs(&mut g, owner, &head, false, &[], None);
    let lc_props: BTreeSet<&PropertyId> = def.lifecycles.iter().map(|lc| &lc.property).collect();
    let props: BTreeMap<_, _> = def
        .properties
        .iter()
        .map(|p| {
            (
                &p.id,
                attach(
                    &mut g,
                    owner,
                    "property",
                    &property_shape(json!(p), has_in(&lc_props, &&p.id)),
                ),
            )
        })
        .collect();
    for link in &def.links {
        attach(
            &mut g,
            owner,
            "link",
            &shape(json!(link), &["id", "description"]),
        );
    }
    behavior(&mut g, owner, &props, &def.invariants, &def.lifecycles);
    let features = FeatureBag::contract(
        def.properties
            .iter()
            .map(|p| {
                contract_entry(
                    "property",
                    p.id.as_str(),
                    &json!(p.property_type),
                    &json!(p.constraints),
                )
            })
            .chain(def.links.iter().map(|l| {
                contract_entry(
                    "link",
                    l.id.as_str(),
                    &json!(l.target),
                    &json!(l.cardinality),
                )
            })),
    );
    EntityShape {
        graph: g,
        contract: EntityContract {
            definition: Definition::Interface(Box::new(def)),
            features,
        },
    }
}

fn attach_root_attrs(
    g: &mut StructuralGraph,
    owner: usize,
    head: &Value,
    immutable: bool,
    implements: &[norn_ir::InterfaceName],
    authority: Option<&norn_ir::EntityMutationAuthority>,
) {
    if immutable {
        g.child(owner, "has_attr", "attr:immutable=true");
    }
    let ifaces: BTreeSet<&str> = implements
        .iter()
        .map(norn_ir::InterfaceName::as_str)
        .collect();
    for iface in ifaces {
        g.child(owner, "has_attr", format!("attr:implements={iface}"));
    }
    if let Some(auth) = authority {
        g.child(owner, "has_attr", format!("attr:authority={auth:?}"));
    }
    if let Some(fields) = head.as_object() {
        let mut keys: Vec<&str> = fields.keys().map(String::as_str).collect();
        keys.sort_unstable();
        for key in keys {
            if let Some(val) = fields.get(key)
                && !(val.is_null()
                    || val.as_bool() == Some(false)
                    || val.as_array().is_some_and(Vec::is_empty)
                    || val.as_object().is_some_and(serde_json::Map::is_empty))
            {
                g.child(
                    owner,
                    "has_attr",
                    format!("attr:{key}={}", sorted_label(val)),
                );
            }
        }
    }
}

fn computed_members<'a>(
    g: &mut StructuralGraph,
    owner: usize,
    props: &'a [norn_ir::Property],
    lifecycle: &BTreeSet<&PropertyId>,
) -> BTreeMap<&'a PropertyId, usize> {
    let (mut reads, mut map) = (Vec::new(), BTreeMap::new());
    for prop in props {
        let mut s = property_shape(json!(prop), has_in(lifecycle, &&prop.id));
        let mut slots = Vec::new();
        if let Some(prog) = &prop.computed
            && prog.is_snapshot_program()
            && let Some(fields) = s.as_object_mut()
        {
            let mut norm = prog.clone();
            read_slots(&mut norm.body, &mut slots);
            for table in norm.tables.iter_mut() {
                for arm in table.arms.iter_mut() {
                    if let Some(guard) = &mut arm.guard {
                        read_slots(guard, &mut slots);
                    }
                    read_slots(&mut arm.body, &mut slots);
                }
            }
            fields.insert("computed".to_owned(), json!(norm));
        }
        let node = attach(g, owner, "property", &s);
        map.insert(&prop.id, node);
        reads.extend(slots.into_iter().enumerate().map(|(i, id)| (node, i, id)));
    }
    for (node, slot, id) in reads {
        member_edge(g, node, &map, &id, &format!("read:{slot}"));
    }
    map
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

fn property_shape(raw: Value, is_lc: bool) -> Value {
    let mut val = shape(raw, &["id", "description"]);
    if is_lc && let Some(fields) = val.as_object_mut() {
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

fn attach(g: &mut StructuralGraph, owner: usize, kind: &str, data: &Value) -> usize {
    g.child(
        owner,
        &format!("has_{kind}"),
        format!("{kind}:{}", sorted_label(data)),
    )
}

fn member_edge(
    g: &mut StructuralGraph,
    src: usize,
    props: &BTreeMap<&PropertyId, usize>,
    prop: &PropertyId,
    role: &str,
) {
    let dst = props
        .get(prop)
        .copied()
        .unwrap_or_else(|| g.add_node(format!("external_property:{}", prop.as_str())));
    g.add_edge(src, dst, role);
}

fn behavior(
    g: &mut StructuralGraph,
    owner: usize,
    props: &BTreeMap<&PropertyId, usize>,
    invariants: &[Invariant],
    lifecycles: &[Lifecycle],
) {
    for inv in invariants {
        let norm = CanonicalNormalizer::program(&inv.rule.program);
        let rule = if inv.rule.on_unknown.is_implicit() {
            json!({"program": norm.digest})
        } else {
            json!({"program": norm.digest, "onUnknown": inv.rule.on_unknown.effective()})
        };
        let node = attach(
            g,
            owner,
            "invariant",
            &json!({"classification": inv.classification, "rule": rule}),
        );
        for (path, slot) in &norm.var_map {
            let name = path
                .strip_prefix("self.")
                .unwrap_or(path)
                .split('.')
                .next()
                .unwrap_or(path);
            if let Some(&target) = props.get(&PropertyId(name.to_owned())) {
                g.add_edge(node, target, format!("ref:{slot}"));
            }
        }
    }
    for lc in lifecycles {
        attach_lifecycle(g, owner, props, lc);
    }
}

fn transition_shape(tr: &Transition) -> Value {
    let mut data = shape(
        json!(tr),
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
    if let Some(fields) = data.as_object_mut() {
        if matches!(tr.trigger, Some(TransitionTrigger::Event { .. })) {
            fields.insert("trigger".to_owned(), json!({"kind": "event"}));
        }
        if !tr.guards.is_empty() {
            let mut digests: Vec<_> = tr
                .guards
                .iter()
                .map(|g| CanonicalNormalizer::program(g).source)
                .collect();
            digests.sort_unstable();
            fields.insert("guards".to_owned(), json!(digests));
        }
    }
    data
}

fn attach_lifecycle(
    g: &mut StructuralGraph,
    owner: usize,
    props: &BTreeMap<&PropertyId, usize>,
    lc: &Lifecycle,
) {
    fn str_set(list: &[String]) -> BTreeSet<&str> {
        list.iter().map(String::as_str).collect()
    }
    let machine = g.child(owner, "has_lifecycle", "lifecycle");
    member_edge(g, machine, props, &lc.property, "governs");
    let (init_s, term_s, imm_s) = (
        str_set(&lc.initial),
        str_set(&lc.terminal),
        str_set(&lc.immutable),
    );
    let endings: BTreeMap<&str, &LifecycleOutcome> = lc
        .endings
        .iter()
        .map(|e| (e.state.as_str(), &e.outcome))
        .collect();
    let all: BTreeSet<&String> = lc
        .initial
        .iter()
        .chain(&lc.terminal)
        .chain(&lc.immutable)
        .chain(
            lc.transitions
                .iter()
                .flat_map(|t| t.from.iter().chain(std::iter::once(&t.to))),
        )
        .collect();
    let states: BTreeMap<&String, usize> = all
        .into_iter()
        .map(|st| {
            let s = st.as_str();
            let end = endings
                .get(s)
                .map_or_else(String::new, |o| format!(":ending={o:?}"));
            let lbl = format!(
                "state:initial={}:terminal={}:immutable={}{end}",
                has_in(&init_s, s),
                has_in(&term_s, s),
                has_in(&imm_s, s)
            );
            (st, g.child(machine, "has_state", lbl))
        })
        .collect();
    let events: BTreeMap<&str, usize> = lc
        .events
        .iter()
        .map(|ev| {
            let node = g.child(machine, "has_event", "lifecycle_event");
            for st in ev.ignored_in.iter().flat_map(|ig| &ig.states) {
                if let Some(&dst) = states.get(st) {
                    g.add_edge(node, dst, "ignored_in");
                }
            }
            (ev.id.as_str(), node)
        })
        .collect();
    let trs: BTreeMap<_, _> = lc
        .transitions
        .iter()
        .map(|tr| {
            let node = attach(g, machine, "transition", &transition_shape(tr));
            for st in &tr.from {
                if let Some(&src) = states.get(st) {
                    g.add_edge(src, node, "from");
                }
            }
            if let Some(&dst) = states.get(&tr.to) {
                g.add_edge(node, dst, "to");
            }
            if let Some(TransitionTrigger::Event { event }) = &tr.trigger
                && let Some(&ev) = events.get(event.as_str())
            {
                g.add_edge(node, ev, "triggered_by");
            }
            (&tr.id, node)
        })
        .collect();
    for tr in &lc.transitions {
        if let Some(other) = &tr.compensated_by
            && let (Some(&s), Some(&d)) = (trs.get(&tr.id), trs.get(other))
        {
            g.add_edge(s, d, "compensated_by");
        }
    }
    for pp in &lc.path_properties {
        if let (Some(&v), Some(&t)) = (states.get(&pp.via), states.get(&pp.target)) {
            g.add_edge(v, t, "must_precede");
        }
    }
}

pub(super) fn is_object(unit: &IndexedUnit) -> bool {
    unit.contract
        .as_ref()
        .is_some_and(|c| matches!(c.definition, Definition::Object(_)))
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
        .is_some_and(|c| matches!(c.definition, Definition::Interface(_)))
}

pub(super) fn suggestion(base: &IndexedUnit, candidate: &IndexedUnit, base_id: &str) -> String {
    if let (Some(b), Some(c)) = (&base.contract, &candidate.contract)
        && let Definition::Object(object) = &c.definition
        && let Some(rel) = checked_relation(&b.definition, object)
    {
        return format!("Consider `{rel}` with `{base_id}`");
    }
    format!("Structurally overlaps --base unit `{base_id}`")
}

fn checked_relation(target: &Definition, cand: &ObjectTypeDef) -> Option<&'static str> {
    let mut proposed = cand.clone();
    let (base, rel) = match target {
        Definition::Interface(iface)
            if iface.status.is_active()
                && iface.name.as_str() != cand.name.as_str()
                && iface.role.is_none_or(|r| Some(r) == cand.role)
                && !cand.implements.contains(&iface.name) =>
        {
            proposed.implements.push(iface.name.clone());
            (
                EntityModel {
                    interfaces: std::slice::from_ref(iface.as_ref()),
                    ..EntityModel::EMPTY
                },
                "implements",
            )
        }
        Definition::Object(parent)
            if parent.status.is_active()
                && parent.name != cand.name
                && cand.extends.is_none()
                && parent.immutable == cand.immutable
                && parent.role.is_none_or(|r| Some(r) == cand.role) =>
        {
            let cp: BTreeSet<_> = cand.properties.iter().map(|p| &p.id).collect();
            let cl: BTreeSet<_> = cand.links.iter().map(|l| &l.id).collect();
            if !parent.properties.iter().all(|m| has_in(&cp, &&m.id))
                || !parent.links.iter().all(|m| has_in(&cl, &&m.id))
            {
                return None;
            }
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
    let ctx = EntityContext {
        catalog: &[],
        registry: &BTreeSet::new(),
        base,
        tenant: None,
    };
    let local = EntityModel {
        object_types: std::slice::from_ref(&proposed),
        ..EntityModel::EMPTY
    };
    check_entity_model(&local, &ctx)
        .iter()
        .all(|d| d.severity != DiagnosticSeverity::Error)
        .then_some(rel)
}
