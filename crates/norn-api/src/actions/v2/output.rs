use std::collections::{BTreeMap, BTreeSet};

use norn_cell::{MAIN_WORLD, Receipt, engine::SqlEngine};
use norn_ir::v2::claims::{ActionContractV2, BindingMode};
use norn_ir::{RuntimeObject, RuntimeValue};
use norn_kernel::{ActionCall, ActionCallRecord, action_commit::v2_exec::V2Policy};
use serde::Deserialize;

use crate::{
    host::{ActionCell, DevHost},
    object_routes::row_readable,
    policy::PolicyObjectAccess,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Extension {
    action: Declaration,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Declaration {
    contract: ActionContractV2,
    #[serde(default)]
    writes: Vec<Write>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Write {
    binding: String,
    property: String,
}

#[doc = " Older series records identify only the primary binding. Never infer"]
#[doc = " secondary bindings by type or receipt position."]
fn ids(record: &ActionCallRecord, contract: &ActionContractV2) -> Option<BTreeMap<String, String>> {
    let input = record.effective_input.as_ref().unwrap_or(&record.input);
    let RuntimeValue::Object(ids) = input.get("ids")? else {
        return None;
    };
    let mut resolved = ids
        .iter()
        .map(|(name, value)| Some((name.clone(), value.as_str()?.to_owned())))
        .collect::<Option<BTreeMap<_, _>>>()?;
    let primary = BindingMode::PRIMARY_ORDER.into_iter().find_map(|mode| {
        contract
            .bindings
            .iter()
            .find(|binding| binding.mode == mode)
    })?;
    if primary.object_type != record.object.object_type {
        return None;
    }
    resolved.insert(primary.name.clone(), record.object.key.clone());
    Some(resolved)
}

type Markings = BTreeMap<String, Vec<String>>;

fn labels<E: SqlEngine>(
    reader: &norn_cell::HostReader<'_, E>,
    object_type: &str,
    id: &str,
    version: Option<u64>,
) -> Option<Markings> {
    let occurrence = reader
        .fact_occurrence_markings(MAIN_WORLD, object_type, id, version)
        .ok()??;
    if !occurrence.is_empty() {
        return None;
    }
    reader
        .effective_markings(MAIN_WORLD, object_type, id, version)
        .ok()?
}

fn unmarked(property: &str, historical: &Markings, current: &Markings) -> bool {
    [historical, current]
        .into_iter()
        .all(|snapshot| snapshot.get(property).is_some_and(Vec::is_empty))
}

fn write_properties(declaration: &Declaration) -> BTreeMap<String, BTreeSet<String>> {
    let mut properties = BTreeMap::<String, BTreeSet<String>>::new();
    for write in &declaration.writes {
        properties
            .entry(write.binding.clone())
            .or_default()
            .insert(write.property.clone());
    }
    properties
}

#[doc = " Project committed action output from the exact authenticated versions in its receipt."]
#[doc = " Values are withheld unless both the committed snapshot and current row are readable,"]
#[doc = " and both marking snapshots prove the property unmarked."]
pub(super) fn project<E: SqlEngine>(
    host: &DevHost<E>,
    cell: &ActionCell<E>,
    call: &ActionCall<'_>,
    record: &ActionCallRecord,
    receipt: &Receipt,
    policy: &V2Policy,
) -> RuntimeValue {
    let Some(extension) = call
        .action
        .extensions
        .as_ref()
        .and_then(|extensions| extensions.get(norn_kernel::action_commit::v2_exec::V2_EXTENSION))
        .and_then(|value| value.decode::<Extension>().ok())
    else {
        return RuntimeValue::Object(BTreeMap::new());
    };
    let Some(ids) = ids(record, &extension.action.contract) else {
        return RuntimeValue::Object(BTreeMap::new());
    };
    let access = PolicyObjectAccess;
    if receipt.body.world != MAIN_WORLD {
        return RuntimeValue::Object(BTreeMap::new());
    }
    let reader = cell.owner().read();
    let mut bindings = BTreeMap::new();
    for binding in &extension.action.contract.bindings {
        bindings.insert(binding.name.as_str(), binding);
    }
    let mut receipt_rows = BTreeMap::new();
    let mut ambiguous_rows = BTreeSet::new();
    for row in &receipt.body.written {
        if row.fork_world.is_some() {
            continue;
        }
        let key = (row.object_type.clone(), row.key.clone());
        if receipt_rows.insert(key.clone(), row).is_some() {
            ambiguous_rows.insert(key);
        }
    }
    let mut output = RuntimeObject::new();

    for (binding_name, properties) in write_properties(&extension.action) {
        let Some(binding) = bindings.get(binding_name.as_str()) else {
            continue;
        };
        let Some(id) = ids.get(&binding.name) else {
            continue;
        };
        let object_type = binding.object_type.as_str();
        let declared_object_markings = policy
            .objects
            .get(&binding.object_type)
            .is_some_and(|markings| !markings.is_empty());
        if declared_object_markings {
            continue;
        }
        let row_key = (object_type.to_owned(), id.clone());
        if ambiguous_rows.contains(&row_key) {
            continue;
        }
        let Some(written) = receipt_rows.get(&row_key) else {
            continue;
        };
        let Ok(Some(historical)) =
            reader.object_at_version(MAIN_WORLD, object_type, id, written.version)
        else {
            continue;
        };
        let Ok(Some(current)) = reader.object(MAIN_WORLD, object_type, id) else {
            continue;
        };
        if !row_readable(host, &access, &call.actor, &historical)
            || !row_readable(host, &access, &call.actor, &current)
        {
            continue;
        }
        let Some(historical_markings) = labels(&reader, object_type, id, Some(written.version))
        else {
            continue;
        };
        let Some(current_markings) = labels(&reader, object_type, id, None) else {
            continue;
        };
        let visible = properties.into_iter().filter_map(|property| {
            let declared_property_markings = policy
                .properties
                .get(&(binding.object_type.clone(), property.clone()))
                .is_some_and(|markings| !markings.is_empty());
            if declared_property_markings
                || !unmarked(&property, &historical_markings, &current_markings)
            {
                return None;
            }
            historical
                .values
                .get(&property)
                .map(|value| (property, value.clone()))
        });
        let projected: RuntimeObject = visible.collect();
        if !projected.is_empty() {
            output.insert(binding.name.clone(), RuntimeValue::Object(projected));
        }
    }
    RuntimeValue::Object(output)
}

#[cfg(test)]
mod tests {
    use super::{Markings, unmarked};

    #[test]
    fn only_explicitly_unmarked_properties_survive_both_snapshots() {
        let public = Markings::from([("amount".to_owned(), Vec::new())]);
        let unknown =
            Markings::from([("amount".to_owned(), vec!["norn.unknown-lineage".to_owned()])]);
        assert!(unmarked("amount", &public, &public));
        for unsafe_snapshot in [Markings::new(), unknown] {
            assert!(!unmarked("amount", &unsafe_snapshot, &public));
            assert!(!unmarked("amount", &public, &unsafe_snapshot));
        }
    }
}
