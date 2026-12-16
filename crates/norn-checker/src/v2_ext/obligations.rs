#![doc = " Project the owning snapshot and explicitly declared laws for every checker consumer."]
use super::{EXT, SLOT, array, at};
use serde_json::Value;

#[doc = " Every v2 invariant, law and ledger law of one extension, with its pointer."]
pub(crate) fn laws(payload: &Value) -> Vec<(String, Value)> {
    let ext = at(payload, EXT);
    let invariants = at(payload, "/objectType/invariants");
    let mut out = Vec::new();
    for (index, invariant) in array(invariants).iter().enumerate() {
        if at(invariant, "/classification").as_str() == Some("integrity") {
            let mut rule = at(invariant, "/rule").clone();
            if let Some(owner) = at(payload, "/objectType/name").as_str()
                && let Some(fields) = rule.as_object_mut()
            {
                if let Some(id) = at(invariant, "/id").as_str()
                    && fields.get("ruleId").and_then(Value::as_str) == Some(id)
                {
                    fields.insert(
                        "ruleId".to_owned(),
                        Value::String(norn_ir::Invariant::law_id(owner, id)),
                    );
                }
                if fields
                    .get("slice")
                    .is_none_or(|value| value.as_array().is_some_and(Vec::is_empty))
                {
                    let snapshot =
                        norn_ir::Invariant::snapshot(norn_ir::ObjectTypeName(owner.to_owned()));
                    fields.insert("slice".to_owned(), serde_json::json!([snapshot]));
                }
            }
            out.push((format!("/payload/objectType/invariants/{index}/rule"), rule));
        }
    }
    for (index, rule) in array(at(ext, "/laws")).iter().enumerate() {
        out.push((format!("{SLOT}/laws/{index}"), rule.clone()));
    }
    for (index, ledger) in array(at(ext, "/ledgers")).iter().enumerate() {
        if at(ledger, "/law").is_object() {
            out.push((
                format!("{SLOT}/ledgers/{index}/law"),
                at(ledger, "/law").clone(),
            ));
        }
    }
    out
}
