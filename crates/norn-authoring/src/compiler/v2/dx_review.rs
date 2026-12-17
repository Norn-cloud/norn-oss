use std::collections::BTreeMap;

use norn_ir::PropertyId;
use norn_ir::v2::review::{Confirmation, KeySource, ReviewMapping};
use norn_ir::v2::ty::CoreType;

use super::dx::{Registry, object_ref};
use super::model::ActionDecl;
use super::syntax::{Record, Scope};
use crate::compiler::types::CompileError;

pub(super) fn review(
    scope: &Scope,
    registry: &Registry,
    record: &Record,
    action: &ActionDecl,
) -> Result<Option<ReviewMapping>, CompileError> {
    let Some(node) = record.get("review") else {
        return Ok(None);
    };
    let spec = scope.record(
        node,
        &[
            "subjectType",
            "graphProperty",
            "keys",
            "inputs",
            "confirmations",
        ],
        &["subjectType", "graphProperty", "keys", "inputs"],
    )?;
    let subject_type = object_ref(scope, registry, spec.require("subjectType")?)?;
    let graph_property = PropertyId(scope.string(spec.require("graphProperty")?)?.to_owned());
    let mut keys = BTreeMap::new();
    for (name, value, _) in scope.entries(spec.require("keys")?)? {
        let source = match scope.string(value)? {
            "$subject" => KeySource::Subject,
            id => KeySource::Predicate(PropertyId(id.to_owned())),
        };
        keys.insert(name.to_owned(), source);
    }
    let mut inputs = BTreeMap::new();
    for (name, value, _) in scope.entries(spec.require("inputs")?)? {
        inputs.insert(name.to_owned(), PropertyId(scope.string(value)?.to_owned()));
    }
    let mut confirmations = BTreeMap::new();
    if let Some(items) = spec.get("confirmations") {
        for (name, value, _) in scope.entries(items)? {
            let fields = ["binding", "digestProperty"];
            let item = scope.record(value, &fields, &fields)?;
            confirmations.insert(
                PropertyId(name.to_owned()),
                Confirmation {
                    binding: scope.string(item.require("binding")?)?.to_owned(),
                    digest_property: PropertyId(
                        scope.string(item.require("digestProperty")?)?.to_owned(),
                    ),
                },
            );
        }
    }
    let mapping = ReviewMapping {
        subject_type,
        graph_property,
        keys,
        inputs,
        confirmations,
    };
    let shape = serde_json::to_value(action)
        .map_err(|error| CompileError::new("NORN-V2-LITERAL", error.to_string(), node))?;
    for &name in norn_ir::v2::review::EXCLUDED_REVIEW_EFFECTS {
        if shape.get(name).is_some() {
            return Err(CompileError::new(
                "NORN-V2-LITERAL",
                format!("review does not support {name}"),
                node,
            ));
        }
    }
    mapping
        .validate(&action.contract, action.input_schema.keys(), |ty, prop| {
            registry
                .object(ty.as_str())
                .and_then(|object| object.properties.get(prop.as_str()))
                .is_some_and(|field| matches!(field.ty, CoreType::Text { .. }))
        })
        .map_err(|why| CompileError::new("NORN-V2-LITERAL", why, node))?;
    Ok(Some(mapping))
}
