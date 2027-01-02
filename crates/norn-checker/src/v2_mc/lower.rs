use std::collections::{BTreeMap, BTreeSet};

use norn_ir::Keyed as _;
use norn_ir::v2::claims::{BindingMode, ResourceBinding};
use norn_ir::v2::core::{CoreProgram, Literal, Op, ReadPath};
use norn_ir::v2::idx::IdxVec;
use norn_ir::v2::ty::CoreType;
use norn_ir::{Lifecycle, ObjectTypeName, PropertyId, TransitionId};
use norn_mc::{FieldDomain, FieldValue, LifecycleModel, McProgram};
use serde_json::Value;

use super::{Act, Exact, Kind, Law, MAX_INT_VALUES, MILLIS_PER_TICK, SkipReason, SkippedLaw};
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

fn closed_program(
    mut core: CoreProgram,
    classify_read: &dyn Fn(&ReadPath) -> Result<(), SkipReason>,
) -> Result<CoreProgram, SkipReason> {
    let mut skip = None;
    core.each_op(&mut |op| {
        if skip.is_some() {
            return;
        }
        if matches!(op, Op::Param { .. }) {
            skip = Some(SkipReason::Input);
        } else if matches!(op, Op::ReadSetting { .. }) {
            skip = Some(SkipReason::Setting);
        } else if let Op::Read { path } | Op::Exists { path } = op {
            if !path.hops.is_empty() {
                skip = Some(SkipReason::LinkedRead);
            } else if let Err(reason) = classify_read(path) {
                skip = Some(reason);
            }
        }
    });
    if let Some(reason) = skip {
        return Err(reason);
    }
    core.params = IdxVec::default();
    Ok(core)
}

pub(super) fn program(
    rule: &Value,
    classify_read: &dyn Fn(&ReadPath) -> Result<(), SkipReason>,
) -> Result<CoreProgram, SkipReason> {
    let core = decode(rule)
        .map_err(|_err| SkipReason::UnsupportedRuleShape)?
        .program;
    closed_program(core, classify_read)
}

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

fn keep(exact: &mut Option<Exact>, skip: &mut Option<SkipReason>, part: Result<(), SkipReason>) {
    if let Err(reason) = part {
        *exact = None;
        if skip.is_none() {
            *skip = Some(reason);
        }
    }
}

pub(super) fn law(
    kinds: &BTreeMap<ObjectTypeName, Kind>,
    artifact: &str,
    pointer: &str,
    rule: &Value,
) -> Result<Law, SkippedLaw> {
    let rule_id = at(rule, "/ruleId").as_str().unwrap_or(artifact).to_owned();
    let skipped = |object_type: Option<ObjectTypeName>, reason: SkipReason| SkippedLaw {
        artifact: artifact.to_owned(),
        pointer: pointer.to_owned(),
        id: rule_id.clone(),
        object_type,
        reason,
    };
    let payload = decode(rule).map_err(|_err| skipped(None, SkipReason::UnsupportedRuleShape))?;
    let [entry] = payload.slice.as_slice() else {
        return Err(skipped(None, SkipReason::UnsupportedRuleShape));
    };
    let object_type = Some(entry.object_type.clone());
    if at(rule, "/slice/0/key").as_str() != Some("triggerObject") {
        return Err(skipped(object_type, SkipReason::UnsupportedRuleShape));
    }
    let Some(kind) = kinds.get(&entry.object_type) else {
        return Err(skipped(object_type, SkipReason::UnsupportedField));
    };
    let core = closed_program(payload.program, &|path| {
        if path.alias != entry.name {
            Err(SkipReason::LinkedRead)
        } else if !kind.fields.contains_key(&path.property) {
            Err(SkipReason::UnsupportedField)
        } else {
            Ok(())
        }
    })
    .map_err(|reason| skipped(object_type.clone(), reason))?;
    let admitted = McProgram::admit(core, &[entry.name.as_str()])
        .map_err(|_err| skipped(object_type, SkipReason::UnsupportedRuleShape))?;
    Ok(Law {
        artifact: artifact.to_owned(),
        pointer: pointer.to_owned(),
        id: payload.rule_id,
        object_type: entry.object_type.clone(),
        alias: entry.name.clone(),
        program: admitted,
    })
}

fn lower_write(
    write: &Value,
    bindings: &[ResourceBinding],
    kinds: &BTreeMap<ObjectTypeName, Kind>,
    admit: &dyn Fn(&Value) -> Result<McProgram, SkipReason>,
    moves: &mut BTreeMap<String, Option<String>>,
    exact: &mut Option<Exact>,
) -> Result<(), SkipReason> {
    let name = at(write, "/binding").as_str().unwrap_or_default();
    let property = PropertyId(
        at(write, "/property")
            .as_str()
            .unwrap_or_default()
            .to_owned(),
    );
    let rule = at(write, "/rule");
    let slot = bindings.iter().find(|binding| binding.name == name);
    let kind = slot.and_then(|binding| kinds.get(&binding.object_type));
    let lifecycle = kind
        .and_then(|kind| kind.lifecycle.as_ref())
        .filter(|lifecycle| lifecycle.property == property);
    if let Some(lifecycle) = lifecycle {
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
        let fresh = slot.is_none_or(|binding| binding.mode == BindingMode::Produce);
        if ids.is_empty() || fresh {
            return Err(SkipReason::UnsupportedRuleShape);
        }
        if let Some(exact) = exact.as_mut() {
            if exact.transition.is_some() {
                return Err(SkipReason::UnsupportedRuleShape);
            }
            exact.transition = Some((name.to_owned(), ids));
        }
        return Ok(());
    }
    let target = ReadPath {
        alias: name.to_owned(),
        hops: Vec::new(),
        property,
    };
    if kind.is_none_or(|kind| !kind.fields.contains_key(&target.property)) {
        return Err(SkipReason::UnsupportedField);
    }
    let program = admit(rule)?;
    if let Some(exact) = exact.as_mut() {
        exact.writes.push((target, program));
    }
    Ok(())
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
    let classify_read = |path: &ReadPath| {
        if linked.contains(path.alias.as_str()) {
            return Err(SkipReason::LinkedRead);
        }
        let Some(binding) = slot(&path.alias) else {
            return Err(SkipReason::UnsupportedRuleShape);
        };
        if binding.mode == BindingMode::Produce {
            return Err(SkipReason::UnsupportedRuleShape);
        }
        let Some(kind) = kinds.get(&binding.object_type) else {
            return Err(SkipReason::UnsupportedField);
        };
        if !kind.fields.contains_key(&path.property) {
            return Err(SkipReason::UnsupportedField);
        }
        Ok(())
    };
    let names: Vec<&str> = bindings
        .iter()
        .map(|binding| binding.name.as_str())
        .collect();
    let admit = |rule: &Value| {
        program(rule, &classify_read).and_then(|core| {
            McProgram::admit(core, &names).map_err(|_err| SkipReason::UnsupportedRuleShape)
        })
    };
    let mut moves = BTreeMap::new();
    let mut exact = Some(Exact::default());
    let mut skip = None;
    for precondition in array(at(action, "/preconditions")) {
        let part = admit(at(precondition, "/rule")).map(|refusal| {
            if let Some(exact) = exact.as_mut() {
                exact.refusals.push(refusal);
            }
        });
        keep(&mut exact, &mut skip, part);
    }
    for write in array(at(action, "/writes")) {
        let part = lower_write(write, &bindings, kinds, &admit, &mut moves, &mut exact);
        keep(&mut exact, &mut skip, part);
    }
    if bindings
        .iter()
        .any(|binding| !kinds.contains_key(&binding.object_type))
    {
        keep(&mut exact, &mut skip, Err(SkipReason::UnsupportedField));
    }
    Act {
        artifact: artifact.to_owned(),
        id,
        bindings,
        moves,
        exact,
        skip,
    }
}

pub(super) fn read_fields<'a>(
    kinds: &BTreeMap<ObjectTypeName, Kind>,
    acts: impl IntoIterator<Item = &'a Act>,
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
            .keyed();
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
