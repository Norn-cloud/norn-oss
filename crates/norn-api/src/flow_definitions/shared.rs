//! A retained flow may share entire Core bindings across decision table cells.
//! References are zero-based integers in outer let slots only. Dictionary
//! entries are ordinary, self-contained lets, never other references.
use std::collections::BTreeMap;

use norn_ir::RuntimeValue as V;

use crate::definition_routes::MAX_PAYLOAD_BYTES;

const TABLE: &str = "sharedLetsV1";

fn field<'a>(item: &'a mut V, key: &str) -> Option<&'a mut V> {
    let V::Object(obj) = item else { return None };
    obj.get_mut(key)
}

fn slots(root: &mut V, mut visit: impl FnMut(&mut V) -> Result<(), String>) -> Result<(), String> {
    let Some(V::Array(artifacts)) = field(root, "artifacts") else {
        return Err("missing flow artifacts".into());
    };
    for artifact in artifacts {
        let Some(V::Array(nodes)) = field(artifact, "payload")
            .and_then(|v| field(v, "graph"))
            .and_then(|v| field(v, "nodes"))
        else {
            continue;
        };
        for node in nodes {
            if node.get("type").and_then(V::as_str) != Some("decisionTableNode") {
                continue;
            }
            let Some(V::Array(rows)) = field(node, "content").and_then(|v| field(v, "rules"))
            else {
                continue;
            };
            for row in rows {
                let V::Object(cells) = row else { continue };
                for cell in cells.values_mut() {
                    if let Some(V::Array(lets)) = field(cell, "body").and_then(|v| field(v, "lets"))
                    {
                        for binding in lets {
                            visit(binding)?;
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

fn bytes(value: &V) -> Result<Vec<u8>, String> {
    value.canonical_json().map_err(|err| err.to_string())
}

/// Produce a canonical retained flow payload from the ordinary compiler output
/// wrapped in `{flow, artifacts, layout?}`. Small definitions stay inline.
/// The returned bytes can be submitted to both admission and installation.
///
/// # Errors
/// Invalid input, a non-lossless round trip or either byte limit being exceeded.
pub fn pack_flow_payload(payload: &str) -> Result<String, String> {
    let original = V::from_json_text(payload).map_err(|err| err.to_string())?;
    if original.get(TABLE).is_some() {
        return Err("expected inline flow bindings".into());
    }
    let raw = bytes(&original)?;
    if raw.len() <= MAX_PAYLOAD_BYTES {
        return String::from_utf8(raw).map_err(|err| err.to_string());
    }
    if raw.len() > MAX_PAYLOAD_BYTES.saturating_mul(2) {
        return Err("expanded flow exceeds its byte limit".into());
    }
    let mut packed = original.clone();
    let mut counts = BTreeMap::<Vec<u8>, usize>::new();
    slots(&mut packed, |binding| {
        let count = counts.entry(bytes(binding)?).or_default();
        *count = count.saturating_add(1);
        Ok(())
    })?;
    let mut ids = BTreeMap::new();
    let mut table = Vec::new();
    slots(&mut packed, |binding| {
        let key = bytes(binding)?;
        if counts.get(&key).is_some_and(|count| *count > 1) {
            let next = i64::try_from(table.len()).map_err(|e| e.to_string())?;
            let id = *ids.entry(key).or_insert(next);
            if id == next {
                table.push(std::mem::take(binding));
            }
            *binding = V::from(id);
        }
        Ok(())
    })?;
    let V::Object(obj) = &mut packed else {
        return Err("invalid flow".into());
    };
    obj.insert(TABLE.into(), V::Array(table));
    let encoded = bytes(&packed)?;
    if encoded.len() > MAX_PAYLOAD_BYTES {
        return Err("packed flow exceeds its byte limit".into());
    }
    let text = String::from_utf8(encoded).map_err(|err| err.to_string())?;
    if bytes(&expand(&text)?)? != raw {
        return Err("flow binding expansion changed the definition".into());
    }
    Ok(text)
}

pub(super) fn expanded_json(canonical: &str) -> Result<serde_json::Value, String> {
    serde_json::from_slice(&bytes(&expand(canonical)?)?).map_err(|err| err.to_string())
}

/// Charge copies before allocating them. Each first occurrence moves the
/// cost of its dictionary entry into the program. Further copies together
/// may consume at most one more retained payload's worth of bytes.
pub(super) fn expand(canonical: &str) -> Result<V, String> {
    let mut root = V::from_json_text(canonical).map_err(|err| err.to_string())?;
    let V::Object(obj) = &mut root else {
        return Err("expected a flow object".into());
    };
    let Some(shared) = obj.remove(TABLE) else {
        return Ok(root);
    };
    let V::Array(table) = shared else {
        return Err("expected a binding array".into());
    };
    if table.is_empty() || canonical.len() > MAX_PAYLOAD_BYTES {
        return Err("invalid shared binding table size".into());
    }
    let mut budget = MAX_PAYLOAD_BYTES;
    let mut uses = table
        .iter()
        .map(|entry| {
            norn_ir::runtime::decode::<norn_ir::v2::core::Let>(entry)?;
            Ok((0_usize, bytes(entry)?.len()))
        })
        .collect::<Result<Vec<_>, String>>()?;
    slots(&mut root, |binding| {
        if let V::Number(_) = binding {
            let index = binding
                .as_i64()
                .and_then(|n| usize::try_from(n).ok())
                .ok_or("invalid binding index")?;
            let (count, size) = uses.get_mut(index).ok_or("unknown binding index")?;
            if *count > 0 {
                budget = budget
                    .checked_sub(*size)
                    .ok_or("flow binding expansion exceeds its budget")?;
            }
            *count = count.saturating_add(1);
            *binding = table.get(index).ok_or("unknown binding index")?.clone();
        }
        Ok(())
    })?;
    if uses.iter().any(|(count, _)| *count < 2) {
        return Err("every shared binding must be reused".into());
    }
    Ok(root)
}
