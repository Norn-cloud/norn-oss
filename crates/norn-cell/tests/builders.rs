use std::collections::BTreeMap;

use norn_cell::{
    CommitBatch, FactWriteRow, InstalledDefinitionInput, LinkChange, MAIN_WORLD, Model,
};
use norn_ir::RuntimeValue;
use serde_json::{Value, from_value, json};

pub(crate) fn put_row(
    object_type: impl Into<String>,
    key: impl Into<String>,
    values: BTreeMap<String, RuntimeValue>,
) -> FactWriteRow {
    FactWriteRow::Put {
        object_type: object_type.into(),
        key: key.into(),
        values,
    }
}

pub(crate) fn delete_row(object_type: impl Into<String>, key: impl Into<String>) -> FactWriteRow {
    FactWriteRow::Delete {
        object_type: object_type.into(),
        key: key.into(),
    }
}

pub(crate) fn add_link(
    object_type: impl Into<String>,
    link: impl Into<String>,
    source: impl Into<String>,
    target: impl Into<String>,
) -> LinkChange {
    LinkChange::Add {
        object_type: object_type.into(),
        link: link.into(),
        source: source.into(),
        target: target.into(),
        values: BTreeMap::new(),
        target_type: None,
    }
}

pub(crate) fn writes_batch(
    scope: impl Into<String>,
    logical_time: u64,
    writes: Vec<FactWriteRow>,
) -> CommitBatch {
    CommitBatch {
        world: MAIN_WORLD.to_owned(),
        scope: scope.into(),
        logical_time,
        writes,
        ..CommitBatch::default()
    }
}

pub(crate) fn world_writes_batch(
    world: impl Into<String>,
    scope: impl Into<String>,
    logical_time: u64,
    writes: Vec<FactWriteRow>,
) -> CommitBatch {
    CommitBatch {
        world: world.into(),
        scope: scope.into(),
        logical_time,
        writes,
        ..CommitBatch::default()
    }
}

pub(crate) fn links_batch(
    scope: impl Into<String>,
    logical_time: u64,
    links: Vec<LinkChange>,
) -> CommitBatch {
    CommitBatch {
        world: MAIN_WORLD.to_owned(),
        scope: scope.into(),
        logical_time,
        links,
        ..CommitBatch::default()
    }
}

pub(crate) fn writes_links_batch(
    scope: impl Into<String>,
    logical_time: u64,
    writes: Vec<FactWriteRow>,
    links: Vec<LinkChange>,
) -> CommitBatch {
    CommitBatch {
        world: MAIN_WORLD.to_owned(),
        scope: scope.into(),
        logical_time,
        writes,
        links,
        ..CommitBatch::default()
    }
}

pub(crate) fn install_input(
    canonical_set: String,
    receipt_sha256: String,
    diff: Value,
    installed_at: u64,
) -> InstalledDefinitionInput {
    InstalledDefinitionInput {
        canonical_set,
        registry: Vec::new(),
        receipt_sha256,
        admission_receipt: None,
        readmission: None,
        diff,
        installed_at,
        layout: None,
    }
}

fn part(doc: &Value, at: &str) -> Result<Value, String> {
    doc.pointer(at).cloned().ok_or_else(|| at.to_owned())
}

fn replace(doc: &mut Value, at: &str, value: Value) -> Result<(), String> {
    *doc.pointer_mut(at).ok_or_else(|| at.to_owned())? = value;
    Ok(())
}

pub(crate) type Bundle = (Model, InstalledDefinitionInput);

pub(crate) fn stock_entities() -> Result<(Value, Value), Box<dyn std::error::Error>> {
    let text = include_str!("../../norn-checker/tests/fixtures/v2/stock.json");
    let mut entities: Vec<Value> = serde_json::from_str(text)?;
    entities.retain(|doc| doc.get("kind").and_then(Value::as_str) == Some("entity"));
    for doc in &mut entities {
        replace(doc, "/scope", json!({}))?;
    }
    let [bin, location] = entities.as_mut_slice() else {
        return Err("expected stock.Bin and inventory.Location".into());
    };
    replace(bin, "/payload/objectType/invariants", json!([]))?;
    Ok((bin.take(), location.take()))
}

pub(crate) fn stock_bundle(
    bin: &Value,
    location: &Value,
    action: Option<&Value>,
    at: u64,
) -> Result<Bundle, Box<dyn std::error::Error>> {
    let mut defs = norn_cell::kernel_record_types_recording_claim_deltas();
    defs.push(from_value(part(bin, "/payload/objectType")?)?);
    let interface = from_value(part(location, "/payload/interface")?)?;
    let model = Model::from_definitions_with_interfaces(&defs, &[], &[interface])?;
    let documents: Vec<&Value> = [bin, location].into_iter().chain(action).collect();
    let canonical = RuntimeValue::from_json(json!(documents))?.canonical_json()?;
    let canonical = String::from_utf8(canonical)?;
    Ok((
        model,
        install_input(canonical, format!("stored-fit-{at}"), json!({}), at),
    ))
}

pub(crate) fn limit_reserved(
    bin: &mut Value,
    limit: u64,
    refined_only: bool,
) -> Result<(), String> {
    let refined = "/payload/extensions/norn.v2~11.0.0/object/properties/reserved/type/hi";
    replace(bin, refined, json!(limit))?;
    if refined_only {
        return Ok(());
    }
    let core = "/payload/objectType/properties/2/constraints/max";
    replace(bin, core, json!(limit.to_string()))
}

pub(crate) fn stock_action(writes: [bool; 2]) -> Result<Value, Box<dyn std::error::Error>> {
    let text = include_str!("../../norn-checker/tests/fixtures/v2/stock.json");
    let documents: Vec<Value> = serde_json::from_str(text)?;
    let mut action = documents
        .into_iter()
        .find(|doc| doc.get("kind").and_then(Value::as_str) == Some("action"))
        .ok_or("no action in the stock fixture")?;
    replace(&mut action, "/scope", json!({}))?;
    let declared: Vec<Value> = ["created", "modified"]
        .iter()
        .zip(writes)
        .filter(|(_, declared)| *declared)
        .map(|(change, _)| json!({"entityKind": "stock.Bin", "change": change}))
        .collect();
    action
        .get_mut("payload")
        .and_then(Value::as_object_mut)
        .ok_or("no action payload")?
        .insert("writes".to_owned(), json!(declared));
    Ok(action)
}
