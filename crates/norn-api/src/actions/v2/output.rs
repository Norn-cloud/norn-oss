use std::collections::{BTreeMap, BTreeSet};

use norn_cell::{MAIN_WORLD, Receipt, engine::SqlEngine};
use norn_ir::{RuntimeObject, RuntimeValue};
use norn_kernel::{ActionCall, action_commit::v2_exec::V2Policy};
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
    contract: norn_ir::v2::claims::ActionContractV2,
    #[serde(default)]
    writes: Vec<Write>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Write {
    binding: String,
    property: String,
}

fn ids(call: &ActionCall<'_>) -> Option<BTreeMap<String, String>> {
    let RuntimeValue::Object(ids) = call.input.get("ids")? else {
        return None;
    };
    ids.iter()
        .map(|(name, value)| Some((name.clone(), value.as_str()?.to_owned())))
        .collect()
}

/// Project committed action output from the exact authenticated versions in its receipt.
/// Values are withheld unless both the committed snapshot and current row are readable,
/// and both marking snapshots prove the property unmarked.
pub(super) fn project<E: SqlEngine>(
    host: &DevHost<E>,
    cell: &ActionCell<E>,
    call: &ActionCall<'_>,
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
    let Some(ids) = ids(call) else {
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
    let mut declared_writes: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for write in &extension.action.writes {
        declared_writes
            .entry(write.binding.clone())
            .or_default()
            .insert(write.property.clone());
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
    let mut output: BTreeMap<String, RuntimeObject> = BTreeMap::new();

    for (binding_name, properties) in declared_writes {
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
        let (historical_markings, current_markings) = if policy.markings.is_empty() {
            (BTreeMap::new(), BTreeMap::new())
        } else {
            let Ok(Some(current_markings)) =
                reader.effective_markings(MAIN_WORLD, object_type, id, None)
            else {
                continue;
            };
            let historical_markings = if historical.version == current.version {
                current_markings.clone()
            } else {
                let Ok(Some(markings)) =
                    reader.effective_markings(MAIN_WORLD, object_type, id, Some(written.version))
                else {
                    continue;
                };
                markings
            };
            (historical_markings, current_markings)
        };
        let visible = properties.into_iter().filter_map(|property| {
            let declared_property_markings = policy
                .properties
                .get(&(binding.object_type.clone(), property.clone()))
                .is_some_and(|markings| !markings.is_empty());
            if declared_property_markings {
                return None;
            }
            if historical_markings.contains_key(&property)
                || current_markings.contains_key(&property)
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
            output.insert(binding.name.clone(), projected);
        }
    }
    RuntimeValue::Object(
        output
            .into_iter()
            .map(|(binding, values)| (binding, RuntimeValue::Object(values)))
            .collect(),
    )
}
