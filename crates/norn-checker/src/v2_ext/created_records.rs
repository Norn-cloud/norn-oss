use std::collections::{BTreeMap, BTreeSet};

use norn_ir::Keyed as _;
use norn_ir::v2::claims::{ActionContractV2, BindingMode, ResourceBinding};
use serde_json::Value;

use super::made_links::made_links;
use super::{EXT, EXTENSION_KEY, World, array, at, programs};

const PAYLOAD_PARTS: [&str; 11] = [
    "access",
    "actionId",
    "description",
    "extensions",
    "idempotent",
    "inputSchema",
    "ledgered",
    "outputSchema",
    "scopeRequired",
    "title",
    "writes",
];
const FORM_PARTS: [&str; 2] = ["action", "refusals"];
const ACTION_PARTS: [&str; 11] = [
    "access",
    "contract",
    "inputSchema",
    "outputSchema",
    "preconditions",
    "refusals",
    "scope",
    "slice",
    "systemParams",
    "timezone",
    "writes",
];

fn has_only(value: &Value, parts: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|held| held.keys().all(|part| parts.contains(&part.as_str())))
}

fn reads_bound_records_only(action: &Value) -> bool {
    let rules = programs(action);
    let slices = rules.iter().map(|program| at(program.rule, "/slice"));
    slices.chain([at(action, "/slice")]).all(|slice| {
        let bound = |entry: &Value| at(entry, "/key").as_str() == Some("triggerObject");
        slice.is_null() || slice.as_array().is_some_and(|held| held.iter().all(bound))
    })
}

fn may_link_a_new_record(world: &World, bindings: &[ResourceBinding]) -> bool {
    let created = bindings
        .iter()
        .filter(|binding| binding.mode == BindingMode::Produce);
    let stated: Option<BTreeMap<_, _>> = created
        .map(|binding| {
            let links = world.rules.links_in_lineage(&binding.object_type)?;
            Some((binding.object_type.as_str(), links))
        })
        .collect();
    stated.is_none_or(|stated| {
        let links_of = |owner: &str| stated.get(owner).cloned().unwrap_or_default();
        let made = made_links(
            bindings,
            |binding| {
                let created = binding.mode == BindingMode::Produce;
                (created, binding.object_type.as_str())
            },
            links_of,
        );
        !made.is_empty()
    })
}

pub(super) fn covered(world: &World, payload: &Value, action: &Value) -> BTreeSet<String> {
    let known = has_only(payload, &PAYLOAD_PARTS)
        && has_only(at(payload, "/extensions"), &[EXTENSION_KEY])
        && has_only(at(payload, EXT), &FORM_PARTS)
        && has_only(action, &ACTION_PARTS)
        && reads_bound_records_only(action);
    if !known {
        return BTreeSet::new();
    }
    let contract = serde_json::from_value::<ActionContractV2>(at(action, "/contract").clone());
    contract.map_or_else(
        |_| BTreeSet::new(),
        |contract| covered_by(world, &contract, array(at(action, "/writes"))),
    )
}

fn covered_by(world: &World, contract: &ActionContractV2, writes: &[Value]) -> BTreeSet<String> {
    let bindings = &contract.bindings;
    let types: BTreeMap<&str, &str> = bindings
        .iter()
        .map(|binding| (binding.name.as_str(), binding.object_type.as_str()))
        .keyed();
    let written = writes.iter().map(|write| {
        let binding = at(write, "/binding").as_str()?;
        let object_type = at(write, "/objectType").as_str()?;
        let stated = types.get(binding) == Some(&object_type);
        let property = at(write, "/property").as_str().filter(|_| stated)?;
        world.sink(object_type, property).ok()
    });
    let written: Option<Vec<_>> = written.collect();
    let bound: Option<Vec<_>> = bindings
        .iter()
        .map(|binding| {
            let row = world.row(binding.object_type.as_str()).ok()?;
            Some((binding.mode, row))
        })
        .collect();
    let Some((written, bound)) = written.zip(bound) else {
        return BTreeSet::new();
    };
    let decided = bound.iter().all(|(_, row)| {
        let mut fields = written.iter();
        fields.all(|field| world.catalog.flows_to(row, field))
    });
    if !decided || types.len() != bindings.len() || may_link_a_new_record(world, bindings) {
        return BTreeSet::new();
    }
    let created = bindings
        .iter()
        .filter(|binding| binding.mode == BindingMode::Produce);
    created
        .filter(|binding| {
            world.row(binding.object_type.as_str()).is_ok_and(|row| {
                let mut changed = bound.iter().filter(|(mode, _)| *mode != BindingMode::Pin);
                changed.all(|(_, label)| world.catalog.flows_to(&row, label))
            })
        })
        .map(|binding| binding.name.clone())
        .collect()
}
