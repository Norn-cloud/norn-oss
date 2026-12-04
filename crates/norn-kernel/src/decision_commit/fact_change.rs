use std::collections::{BTreeMap, BTreeSet};

use norn_expr::TurnFuel;
use norn_ir::{FactChange, PropertyId, RuntimeValue as JsonValue, TransitionId};

use super::{
    AdmissionOrigin, CreatorStamp, DecisionRefusal, FactEvent, FactKey, FactSlice, FactVersion,
    TypeCatalog, Working, check_guards, fact_key, resolve_transition, with_initial_states,
};

fn slice_identity(
    catalog: &TypeCatalog<'_>,
    slice: &FactSlice,
    working: &BTreeMap<FactKey, Working>,
    key: FactKey,
) -> FactKey {
    if working.contains_key(&key) || slice.contains_key(&key) {
        return key;
    }
    // Only objects that exist: an absent read (an optional or missing entry)
    // is not an object a write could mean.
    let read: BTreeSet<&FactKey> = slice
        .iter()
        .filter(|(_, state)| state.values.is_some())
        .map(|(read, _)| read)
        .filter(|read| {
            read.key == key.key
                && read.object_type != key.object_type
                && catalog
                    .ancestry(&read.object_type)
                    .iter()
                    .any(|ancestor| ancestor.name == key.object_type)
        })
        .collect();
    let mut read = read.into_iter();
    match (read.next(), read.next()) {
        (Some(only), None) => only.clone(),
        _ => key,
    }
}

/// Applies one change to the working copy and returns its ledger event.
#[allow(
    clippy::too_many_arguments,
    reason = "one change is resolved atomically across the declared fact variants"
)]
pub(super) fn apply_change<X>(
    catalog: &TypeCatalog<'_>,
    slice: &FactSlice,
    working: &mut BTreeMap<FactKey, Working>,
    change: &FactChange,
    origin: AdmissionOrigin,
    source_owned_targets: &BTreeSet<FactKey>,
    stamp: Option<&CreatorStamp>,
    fuel: &mut TurnFuel,
) -> Result<FactEvent, DecisionRefusal<X>> {
    let key = match change {
        // Only a write to an object the decision read is resolved: a create
        // or delete names exactly the identity it means.
        FactChange::Set { .. } | FactChange::Transition { .. } => {
            slice_identity(catalog, slice, working, fact_key(change))
        }
        FactChange::Create { .. } | FactChange::Delete { .. } => fact_key(change),
    };
    check_target(catalog, &key, change, origin, source_owned_targets)?;
    if !working.contains_key(&key) {
        let entry = match slice.get(&key) {
            Some(state) => Working {
                expected: state.version,
                values: state.values.clone(),
                written: false,
            },
            // An object the decision never read can only be created, and
            // only if it was never written (the CAS checks that at commit).
            None if matches!(change, FactChange::Create { .. }) => Working {
                expected: FactVersion::ABSENT,
                values: None,
                written: false,
            },
            None => return Err(DecisionRefusal::NotInSlice { key }),
        };
        working.insert(key.clone(), entry);
    }
    let Some(entry) = working.get_mut(&key) else {
        return Err(DecisionRefusal::NotInSlice { key });
    };
    let effective = check_change(catalog, slice, &key, change, origin, stamp)?;
    let event = match change {
        FactChange::Create { values, .. } => {
            if entry.values.is_some() {
                return Err(DecisionRefusal::ObjectExists { key });
            }
            let mut values = values.clone();
            if origin == AdmissionOrigin::Observation {
                for lifecycle in catalog.lifecycles(&key.object_type).into_values() {
                    if let [initial] = lifecycle.initial.as_slice() {
                        values
                            .entry(lifecycle.property.as_str().to_owned())
                            .or_insert_with(|| JsonValue::String(initial.clone()));
                    }
                }
            }
            let values = with_initial_states(catalog, &key, &values)?;
            let values = catalog
                .effective_object_values(&key.object_type, &values)
                .map_err(|error| DecisionRefusal::InvalidOutput {
                    reason: format!("the effective values for {key}: {error}"),
                })?;
            entry.values = Some(values.clone());
            FactEvent::Created { key, values }
        }
        FactChange::Set {
            property, value, ..
        } => set_property(catalog, effective, key, entry, property, value, origin)?,
        FactChange::Delete { .. } => {
            if entry.values.take().is_none() {
                return Err(DecisionRefusal::ObjectMissing { key });
            }
            FactEvent::Deleted { key }
        }
        FactChange::Transition {
            lifecycle,
            transition,
            ..
        } => transition_property(catalog, key, entry, lifecycle, transition, fuel)?,
    };
    entry.written = true;
    Ok(event)
}

fn check_target<X>(
    catalog: &TypeCatalog<'_>,
    key: &FactKey,
    change: &FactChange,
    origin: AdmissionOrigin,
    source_owned_targets: &BTreeSet<FactKey>,
) -> Result<(), DecisionRefusal<X>> {
    if source_owned_targets.iter().any(|source_owned| {
        source_owned.key == key.key
            && (source_owned.object_type == key.object_type
                || catalog
                    .ancestry(&source_owned.object_type)
                    .iter()
                    .any(|ancestor| ancestor.name == key.object_type)
                || catalog
                    .ancestry(&key.object_type)
                    .iter()
                    .any(|ancestor| ancestor.name == source_owned.object_type))
    }) {
        return Err(DecisionRefusal::SourceOwnedTarget { key: key.clone() });
    }
    if !catalog.contains(&key.object_type) {
        return Err(DecisionRefusal::UnknownType {
            object_type: key.object_type.as_str().to_owned(),
        });
    }
    let protected_action_call = key.object_type.as_str() == crate::action_commit::ACTION_CALL_TYPE;
    let protected_manifest = key.object_type.as_str() == crate::action_commit::OWNED_ROWS_TYPE;
    let protected_child = catalog.is_owned_child_type(&key.object_type);
    let protected_parent_delete = matches!(change, FactChange::Delete { .. })
        && !catalog.owned_collections(&key.object_type).is_empty();
    if protected_action_call
        || protected_manifest
        || (origin != AdmissionOrigin::OwnedRows && protected_child)
        || (origin != AdmissionOrigin::OwnedRows && protected_parent_delete)
    {
        return Err(DecisionRefusal::InvalidOutput {
            reason: format!(
                "{key} belongs to a protected owned-row transaction and cannot be changed by this path"
            ),
        });
    }
    Ok(())
}

fn check_change<'a, X>(
    catalog: &'a TypeCatalog<'_>,
    slice: &FactSlice,
    key: &FactKey,
    change: &FactChange,
    origin: AdmissionOrigin,
    stamp: Option<&CreatorStamp>,
) -> Result<&'a norn_checker::EffectiveObjectType, DecisionRefusal<X>> {
    // A type with no effective view cannot prove which properties are
    // protected, so every change to its rows (create, set, transition and
    // delete) is refused. A type the catalog does not declare was already
    // refused above as unknown, so here this is a declared type whose
    // effective view is refused.
    let Some(effective) = catalog.effective_type(&key.object_type) else {
        return Err(DecisionRefusal::InvalidOutput {
            reason: format!(
                "{key} has no effective type view, so its protected properties cannot be checked"
            ),
        });
    };
    let protected = |property: &str| {
        effective
            .property(property)
            .is_some_and(norn_checker::EffectiveProperty::protected)
    };
    let stamped = |property: &str, value: &JsonValue| {
        origin == AdmissionOrigin::Command
            && stamp.is_some_and(|stamp| stamp.permits(key, property, value))
    };
    let forbidden = match change {
        FactChange::Create { values, .. } => {
            origin != AdmissionOrigin::OwnedRows
                && values.iter().any(|(property, value)| {
                    protected(property.as_str()) && !stamped(property.as_str(), value)
                })
        }
        FactChange::Set { property, .. } => protected(property.as_str()),
        FactChange::Transition { lifecycle, .. } => protected(lifecycle.as_str()),
        FactChange::Delete { .. } => effective
            .properties
            .iter()
            .any(norn_checker::EffectiveProperty::protected),
    };
    if forbidden {
        return Err(DecisionRefusal::InvalidOutput {
            reason: format!("{key} has protected properties writable only by rules"),
        });
    }
    if slice.get(key).is_some_and(|state| state.values.is_some())
        && catalog.immutable(&key.object_type)
        && !matches!(change, FactChange::Create { .. })
    {
        if let Some(observer) = catalog.observer {
            observer.immutable_refusal(key.object_type.as_str(), None);
        }
        return Err(DecisionRefusal::InvalidOutput {
            reason: format!("{key} is immutable"),
        });
    }
    if !matches!(change, FactChange::Delete { .. })
        && let Some(missing) = catalog.missing_interface(&key.object_type)
    {
        return Err(DecisionRefusal::InvalidOutput {
            reason: format!("{key} references missing interface {}", missing.as_str()),
        });
    }
    Ok(effective)
}

fn set_property<X>(
    catalog: &TypeCatalog<'_>,
    effective: &norn_checker::EffectiveObjectType,
    key: FactKey,
    entry: &mut Working,
    property: &PropertyId,
    value: &JsonValue,
    origin: AdmissionOrigin,
) -> Result<FactEvent, DecisionRefusal<X>> {
    let Some(values) = entry.values.as_mut() else {
        return Err(DecisionRefusal::ObjectMissing { key });
    };
    if catalog
        .lifecycle_properties(&key.object_type)
        .contains(property)
        || catalog.lifecycle(&key.object_type, property).is_some()
    {
        return Err(DecisionRefusal::LifecyclePropertySet {
            key,
            property: property.as_str().to_owned(),
        });
    }
    if origin != AdmissionOrigin::Observation
        && effective
            .property(property.as_str())
            .is_some_and(norn_checker::EffectiveProperty::immutable_after_create)
    {
        let canonical_next =
            catalog.canonicalize_working_temporal_value(&key.object_type, property.as_str(), value);
        if values.get(property.as_str()) != Some(&canonical_next) {
            return Err(DecisionRefusal::InvalidOutput {
                reason: format!(
                    "ORIGIN-DATAFLOW-1: immutableAfterCreate property '{}' of {key} cannot be modified after creation",
                    property.as_str()
                ),
            });
        }
    }
    if origin != AdmissionOrigin::Observation
        && let Some((lifecycle, state)) = catalog.immutable_state(&key.object_type, values)
    {
        if let Some(observer) = catalog.observer {
            observer
                .immutable_refusal(key.object_type.as_str(), Some((lifecycle.as_str(), &state)));
        }
        return Err(DecisionRefusal::ImmutableStateWrite {
            key,
            lifecycle: lifecycle.as_str().to_owned(),
            state,
        });
    }
    let value =
        catalog.canonicalize_working_temporal_value(&key.object_type, property.as_str(), value);
    values.insert(property.as_str().to_owned(), value.clone());
    Ok(FactEvent::Set {
        key,
        property: property.clone(),
        value,
    })
}

fn transition_property<X>(
    catalog: &TypeCatalog<'_>,
    key: FactKey,
    entry: &mut Working,
    lifecycle: &PropertyId,
    transition: &TransitionId,
    fuel: &mut TurnFuel,
) -> Result<FactEvent, DecisionRefusal<X>> {
    let Some(values) = entry.values.as_mut() else {
        return Err(DecisionRefusal::ObjectMissing { key });
    };
    let resolved = resolve_transition(catalog, &key, values, lifecycle, transition);
    let checked = resolved
        .as_ref()
        .ok()
        .map(|(declared, _)| check_guards(&key, values, declared, fuel));
    if let Some(observer) = catalog.observer {
        observer.lifecycle(crate::action_commit::trace::LifecycleTrace {
            object_type: key.object_type.as_str().to_owned(),
            key: key.key.clone(),
            lifecycle: lifecycle.as_str().to_owned(),
            from_state: values
                .get(lifecycle.as_str())
                .and_then(JsonValue::as_str)
                .map(str::to_owned),
            to_state: catalog
                .lifecycle(&key.object_type, lifecycle)
                .and_then(|declaration| {
                    declaration
                        .transitions
                        .into_iter()
                        .find(|candidate| candidate.id == *transition)
                })
                .map(|declared| declared.to),
            transition_id: transition.as_str().to_owned(),
            immutable_checked: true,
            permitted: checked.as_ref().is_some_and(Result::is_ok),
        });
    }
    let (declared, from) = resolved?;
    if let Some(checked) = checked {
        checked?;
    }
    values.insert(
        lifecycle.as_str().to_owned(),
        JsonValue::String(declared.to.clone()),
    );
    Ok(FactEvent::Transitioned {
        key,
        lifecycle: lifecycle.clone(),
        transition: transition.clone(),
        from,
        to: declared.to,
    })
}
