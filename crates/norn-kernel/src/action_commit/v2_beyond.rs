use std::collections::{BTreeMap, BTreeSet};

use norn_checker::{ComputedInputs, EffectiveObjectType};
use norn_ir::{LinkId, MarkingId, ObjectTypeName, PropertyId};

use crate::decision_commit::TypeCatalog;

use super::super::v2_labels::Beyond;
use super::rules::V2Policy;

type Fields = BTreeMap<String, BTreeSet<String>>;

fn names<'m>(ids: impl IntoIterator<Item = &'m MarkingId>) -> impl Iterator<Item = String> {
    ids.into_iter().map(|id| id.as_str().to_owned())
}

fn inputs(object: &EffectiveObjectType) -> Vec<(&str, Vec<&str>)> {
    let computed = object.properties.iter().filter_map(|property| {
        let ComputedInputs::Named(read) = property.computed_inputs()?;
        let read = read.iter().map(PropertyId::as_str).collect();
        Some((property.id.as_str(), read))
    });
    let numbered = object.keys.iter().filter_map(|key| {
        let (Some(series), [number]) = (&key.naming_series, key.components.as_slice()) else {
            return None;
        };
        let read = series.scope_fields.iter().map(PropertyId::as_str).collect();
        Some((number.as_str(), read))
    });
    computed.chain(numbered).collect()
}

fn fields(policy: &V2Policy, object: &EffectiveObjectType, named: &ObjectTypeName) -> Fields {
    let mut found = Fields::new();
    for ((_, property), markings) in policy
        .properties
        .range((named.clone(), String::new())..)
        .take_while(|((owner, _), _)| owner == named)
    {
        let held = found.entry(property.clone()).or_default();
        held.extend(names(markings));
    }
    for property in &object.properties {
        let held = found.entry(property.id.as_str().to_owned()).or_default();
        held.extend(names(&property.markings));
    }
    let inputs = inputs(object);
    for _ in &inputs {
        for (property, read) in &inputs {
            let markings: BTreeSet<String> = read
                .iter()
                .filter_map(|input| found.get(*input))
                .flatten()
                .cloned()
                .collect();
            let held = found.entry((*property).to_owned()).or_default();
            held.extend(markings);
        }
    }
    found
}

pub(super) fn beyond(
    (catalog, policy): (&TypeCatalog<'_>, &V2Policy),
    start: &ObjectTypeName,
    (hops, property): (&[LinkId], &str),
) -> Option<Beyond> {
    let mut found = Beyond::default();
    let stages = policy.stages(start, hops)?;
    for reached in &stages {
        found.field.clear();
        for at in reached {
            let object = catalog.effective_type(at)?;
            let mut held = fields(policy, object, at);
            let whole = policy.objects.get(at).into_iter().flatten();
            let whole: BTreeSet<String> = names(whole.chain(&object.markings)).collect();
            let keys = object.keys.iter().flat_map(|key| &key.components);
            let keys = keys.filter_map(|key| held.get(key.as_str())).flatten();
            found.record.extend(keys.chain(&whole).cloned());
            let every = held.values().flatten();
            found.every.extend(every.chain(&whole).cloned());
            found
                .field
                .extend(held.remove(property).unwrap_or_default());
        }
    }
    Some(found)
}
