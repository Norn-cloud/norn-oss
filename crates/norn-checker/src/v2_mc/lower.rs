#![doc = " Lowering v2 declarations to the modelled parts `norn-mc` explores."]

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::claims::{BindingMode, ResourceBinding};
use norn_ir::v2::core::{CoreProgram, Literal, Op, ReadPath};
use norn_ir::v2::idx::IdxVec;
use norn_ir::v2::ty::CoreType;
use norn_ir::{Lifecycle, ObjectTypeName, PropertyId, TransitionId};
use norn_mc::{FieldDomain, FieldValue, LifecycleModel, McProgram};
use serde_json::Value;

use super::{Act, Exact, Kind, Law, MAX_INT_VALUES, MILLIS_PER_TICK};
use crate::core_expr::each_op;
use crate::v2_ext::{array, at, decode};

pub(super) fn kind(artifact: &str, object: &Value, payload: &Value) -> Kind {
    let mut fields = BTreeMap::new();
    for (name, property) in at(object, "/properties").as_object().into_iter().flatten() {
        let domain = serde_json::from_value::<CoreType>(at(property, "/type").clone())
            .ok()
            .and_then(|ty| finite(&ty));
        if let Some(domain) = domain {
            fields.insert(PropertyId(name.clone()), domain);
        }
    }
    let lifecycles = array(at(payload, "/objectType/lifecycles"));
    let lifecycle = match lifecycles {
        [only] => serde_json::from_value::<Lifecycle>(only.clone())
            .ok()
            .and_then(|lifecycle| LifecycleModel::from_ir(&lifecycle, MILLIS_PER_TICK).ok())
            .filter(|lifecycle| {
                !lifecycle.initial.is_empty()
                    && matches!(fields.get(&lifecycle.property), Some(FieldDomain::Enum(_)))
            }),
        _ => None,
    };
    for declared in lifecycles {
        let property = at(declared, "/property").as_str().unwrap_or_default();
        if lifecycle
            .as_ref()
            .is_none_or(|lifecycle| lifecycle.property.0 != property)
        {
            fields.remove(&PropertyId(property.to_owned()));
        }
    }
    Kind {
        artifact: artifact.to_owned(),
        consumption: serde_json::from_value(at(object, "/consumption").clone()).unwrap_or_default(),
        lifecycle,
        fields,
    }
}

#[doc = " The finite domain of a bool, enum or small int type."]
pub(super) fn finite(ty: &CoreType) -> Option<FieldDomain> {
    match ty {
        CoreType::Bool => Some(FieldDomain::Bool),
        CoreType::Enum { values } => Some(FieldDomain::Enum(values.clone())),
        CoreType::Int(range) => range
            .hi
            .checked_sub(range.lo)
            .filter(|span| u64::try_from(*span).is_ok_and(|span| span < MAX_INT_VALUES))
            .map(|_| FieldDomain::Int {
                lo: range.lo,
                hi: range.hi,
            }),
        CoreType::Decimal(_)
        | CoreType::Quantity(_)
        | CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::Option { .. }
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => None,
    }
}

pub(super) fn values(domain: &FieldDomain) -> Vec<FieldValue> {
    match domain {
        FieldDomain::Bool => vec![FieldValue::Bool(false), FieldValue::Bool(true)],
        FieldDomain::Int { lo, hi } => (*lo..=*hi).map(FieldValue::Int).collect(),
        FieldDomain::Enum(values) => values.iter().cloned().map(FieldValue::Enum).collect(),
    }
}

#[doc = " The parameter- and setting-free program of `rule` when every path it"]
#[doc = " reads is `readable`."]
pub(super) fn program(rule: &Value, readable: &dyn Fn(&ReadPath) -> bool) -> Option<CoreProgram> {
    let mut core = decode(rule).ok()?.program;
    let mut closed = true;
    each_op(&core, &mut |op| {
        if let Op::Param { .. } | Op::ReadSetting { .. } = op {
            closed = false;
        }
        if let Op::Read { path } | Op::Exists { path } = op {
            closed &= path.hops.is_empty() && readable(path);
        }
    });
    closed.then(|| {
        core.params = IdxVec::default();
        core
    })
}

#[doc = " The constant a lifecycle write program yields."]
pub(super) fn constant(rule: &Value) -> Option<String> {
    let core = decode(rule).ok()?.program;
    let [only] = core.body.lets.as_slice() else {
        return None;
    };
    if let Op::Const {
        value: Literal::Enum(text) | Literal::Text(text),
    } = &only.op
    {
        return Some(text.clone());
    }
    None
}

#[doc = " Drop the model of an action one of whose parts is not modelled."]
pub(super) fn keep(exact: &mut Option<Exact>, part: Option<()>) {
    if part.is_none() {
        *exact = None;
    }
}

pub(super) fn law(
    kinds: &BTreeMap<ObjectTypeName, Kind>,
    artifact: &str,
    pointer: &str,
    rule: &Value,
) -> Option<Law> {
    let payload = decode(rule).ok()?;
    let [entry] = payload.slice.as_slice() else {
        return None;
    };
    if at(rule, "/slice/0/key").as_str() != Some("triggerObject") {
        return None;
    }
    let kind = kinds.get(&entry.object_type)?;
    let core = program(rule, &|path| {
        path.alias == entry.name && kind.fields.contains_key(&path.property)
    })?;
    Some(Law {
        artifact: artifact.to_owned(),
        pointer: pointer.to_owned(),
        id: payload.rule_id.clone(),
        object_type: entry.object_type.clone(),
        alias: entry.name.clone(),
        program: McProgram::admit(core, &[entry.name.as_str()]).ok()?,
    })
}

pub(super) fn act(
    kinds: &BTreeMap<ObjectTypeName, Kind>,
    artifact: &str,
    id: String,
    action: &Value,
) -> Act {
    let bindings: Vec<ResourceBinding> =
        serde_json::from_value(at(action, "/contract/bindings").clone()).unwrap_or_default();
    let linked: BTreeSet<&str> = array(at(action, "/slice"))
        .iter()
        .filter(|entry| !at(entry, "/key").is_string())
        .filter_map(|entry| at(entry, "/name").as_str())
        .collect();
    let slot = |name: &str| bindings.iter().find(|binding| binding.name == name);
    let kind_of = |name: &str| slot(name).and_then(|binding| kinds.get(&binding.object_type));
    let readable = |path: &ReadPath| {
        !linked.contains(path.alias.as_str())
            && slot(&path.alias).is_some_and(|binding| binding.mode != BindingMode::Produce)
            && kind_of(&path.alias).is_some_and(|kind| kind.fields.contains_key(&path.property))
    };
    let names: Vec<&str> = bindings
        .iter()
        .map(|binding| binding.name.as_str())
        .collect();
    let admit = |rule: &Value| {
        program(rule, &readable).and_then(|core| McProgram::admit(core, &names).ok())
    };
    let mut moves = BTreeMap::new();
    let mut exact = Some(Exact::default());
    for precondition in array(at(action, "/preconditions")) {
        let refusal = admit(at(precondition, "/rule"));
        let part =
            refusal.and_then(|refusal| exact.as_mut().map(|exact| exact.refusals.push(refusal)));
        keep(&mut exact, part);
    }
    for write in array(at(action, "/writes")) {
        let name = at(write, "/binding").as_str().unwrap_or_default();
        let property = PropertyId(
            at(write, "/property")
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        );
        let rule = at(write, "/rule");
        let kind = kind_of(name);
        let lifecycle = kind
            .and_then(|kind| kind.lifecycle.as_ref())
            .filter(|lifecycle| lifecycle.property == property);
        let part = if let Some(lifecycle) = lifecycle {
            let target = constant(rule);
            moves.insert(name.to_owned(), target.clone());
            let ids: Vec<TransitionId> = lifecycle
                .transitions
                .iter()
                .filter(|transition| {
                    target.as_ref() == Some(&transition.to) && transition.timer_ticks.is_none()
                })
                .map(|transition| transition.id.clone())
                .collect();
            let fresh = slot(name).is_none_or(|binding| binding.mode == BindingMode::Produce);
            exact
                .as_mut()
                .filter(|exact| !ids.is_empty() && !fresh && exact.transition.is_none())
                .map(|exact| exact.transition = Some((name.to_owned(), ids)))
        } else {
            let target = ReadPath {
                alias: name.to_owned(),
                hops: Vec::new(),
                property,
            };
            kind.filter(|kind| kind.fields.contains_key(&target.property))
                .and_then(|_| admit(rule))
                .and_then(|program| {
                    exact
                        .as_mut()
                        .map(|exact| exact.writes.push((target, program)))
                })
        };
        keep(&mut exact, part);
    }
    if bindings
        .iter()
        .any(|binding| !kinds.contains_key(&binding.object_type))
    {
        exact = None;
    }
    Act {
        artifact: artifact.to_owned(),
        id,
        bindings,
        moves,
        exact,
    }
}

#[doc = " Every modelled property a modelled program reads, by object type."]
pub(super) fn read_fields(
    kinds: &BTreeMap<ObjectTypeName, Kind>,
    acts: &[Act],
    laws: &[Law],
) -> BTreeSet<(ObjectTypeName, PropertyId)> {
    let mut read = BTreeSet::new();
    for act in acts {
        let Some(exact) = &act.exact else {
            continue;
        };
        let programs = exact
            .refusals
            .iter()
            .chain(exact.writes.iter().map(|(_, program)| program));
        let types: BTreeMap<&str, &ObjectTypeName> = act
            .bindings
            .iter()
            .map(|binding| (binding.name.as_str(), &binding.object_type))
            .collect();
        for path in programs.flat_map(|program| program.reads().iter()) {
            if let Some(object_type) = types.get(path.alias.as_str()) {
                read.insert(((*object_type).clone(), path.property.clone()));
            }
        }
    }
    for law in laws {
        for path in law.program.reads() {
            read.insert((law.object_type.clone(), path.property.clone()));
        }
    }
    read.retain(|(object_type, _)| kinds.contains_key(object_type));
    read
}

#[doc = " Whether `act` writes every read property of each object it produces, and"]
#[doc = " each such object has one initial lifecycle state."]
pub(super) fn covers(
    kinds: &BTreeMap<ObjectTypeName, Kind>,
    act: &Act,
    read: &BTreeSet<(ObjectTypeName, PropertyId)>,
) -> bool {
    let Some(exact) = &act.exact else {
        return false;
    };
    act.bindings
        .iter()
        .filter(|binding| binding.mode == BindingMode::Produce)
        .all(|binding| {
            let lifecycle = kinds
                .get(&binding.object_type)
                .and_then(|kind| kind.lifecycle.as_ref());
            let single = lifecycle.is_none_or(|lifecycle| lifecycle.initial.len() == 1);
            single
                && read
                    .iter()
                    .filter(|(object_type, property)| {
                        object_type == &binding.object_type
                            && lifecycle.is_none_or(|lifecycle| &lifecycle.property != property)
                    })
                    .all(|(_, property)| {
                        exact.writes.iter().any(|(target, _)| {
                            target.alias == binding.name && &target.property == property
                        })
                    })
        })
}
