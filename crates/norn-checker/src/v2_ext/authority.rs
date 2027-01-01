use norn_ir::v2::claims::{ActionContractV2, BindingMode};
use norn_ir::v2::core::ReadPath;
use norn_ir::v2::decision::AUTHORITY_CAPABILITY;
use norn_ir::v2::label::{ConfidentialOutcome, ConfidentialOutcomeParse};
use serde_json::{Value, json};

use super::confidential_outcome::has_naming_series;
use super::{World, array, at, declassifications, decode};

pub(super) fn check(world: &World, action: &Value) -> Result<(), String> {
    let capability = at(action, "/systemParams").get(AUTHORITY_CAPABILITY);
    let Some(declared) = action.get("authority") else {
        return if capability.is_none() {
            Ok(())
        } else {
            Err("invalid authority capability".into())
        };
    };
    if capability != Some(&json!({"kind":"bool"})) {
        return Err("invalid authority capability".into());
    }
    let name = declared.as_str().ok_or("authority must name a binding")?;
    let contract: ActionContractV2 =
        serde_json::from_value(at(action, "/contract").clone()).map_err(|e| e.to_string())?;
    let mode = contract
        .bindings
        .iter()
        .find(|binding| binding.name == name)
        .map(|binding| binding.mode);
    if mode.is_none_or(|mode| mode == BindingMode::Produce) {
        return Err(format!(
            "authority {name} is not a consumed or pinned binding"
        ));
    }
    if action.get("review").is_some() {
        return Err("authority excludes review".into());
    }
    if !matches!(
        ConfidentialOutcome::parse_serde_value(action.get("confidentialOutcome")),
        ConfidentialOutcomeParse::Absent
    ) {
        return Err("authority excludes confidentialOutcome".into());
    }
    if contract.bindings.iter().any(|binding| {
        binding.mode == BindingMode::Produce
            && has_naming_series(world, binding.object_type.as_str())
    }) {
        return Err("authority excludes a generated record name".into());
    }
    let mut checked = false;
    for guard in array(at(action, "/preconditions")) {
        let program = decode(at(guard, "/rule"))?.program;
        let paths = program.read_paths();
        if !paths.iter().any(|path| path.alias == name) {
            continue;
        }
        if !declassifications(&program).is_empty() {
            return Err(format!(
                "a check of authority {name} releases a marked value"
            ));
        }
        if let Some(path) = paths.iter().find(|path| changes(action, &contract, path)) {
            return Err(format!(
                "a check of authority {name} reads {}.{}, which the action can change",
                path.alias,
                path.property.as_str()
            ));
        }
        checked = true;
    }
    if checked {
        Ok(())
    } else {
        Err(format!("no refusal checks authority {name}"))
    }
}

fn changes(action: &Value, contract: &ActionContractV2, path: &ReadPath) -> bool {
    let binding = |name: Option<&str>| {
        contract
            .bindings
            .iter()
            .find(|binding| Some(binding.name.as_str()) == name)
    };
    let existing = |name: Option<&str>| {
        binding(name).is_none_or(|binding| binding.mode != BindingMode::Produce)
    };
    let writes = array(at(action, "/writes"));
    let transfers = array(at(action, "/transfers"));
    let receipt = at(action, "/acceptReceipt");
    if !path.hops.is_empty() {
        return !transfers.is_empty()
            || !receipt.is_null()
            || !array(at(action, "/linkWrites")).is_empty()
            || !array(at(action, "/ownedRows")).is_empty()
            || writes
                .iter()
                .any(|write| existing(at(write, "/binding").as_str()));
    }
    let read = binding(Some(path.alias.as_str())).map(|binding| &binding.object_type);
    let same = |name: Option<&str>| {
        existing(name)
            && (read.is_none() || binding(name).is_none_or(|row| Some(&row.object_type) == read))
    };
    let property = Some(path.property.as_str());
    writes.iter().any(|write| {
        at(write, "/property").as_str() == property && same(at(write, "/binding").as_str())
    }) || transfers.iter().any(|transfer| {
        at(transfer, "/property").as_str() == property
            && (same(at(transfer, "/from").as_str()) || same(at(transfer, "/to").as_str()))
    }) || (!receipt.is_null() && same(at(receipt, "/binding").as_str()))
}
