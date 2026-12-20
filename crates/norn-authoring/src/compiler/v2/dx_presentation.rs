use std::collections::BTreeMap;

use norn_ir::v2::presentation::{FieldPresentation, Presentation, ValuePresentation};
use norn_ir::v2::ty::CoreType;
use tsrs_ast::Node;
use tsrs_core::P;

use super::syntax::{Record, Scope};
use crate::compiler::types::CompileError;

fn invalid(node: P<Node>, message: impl Into<String>) -> CompileError {
    CompileError::new("NORN-V2-LITERAL", message, node)
}

fn values(
    scope: &Scope,
    node: P<Node>,
) -> Result<BTreeMap<String, ValuePresentation>, CompileError> {
    let mut values = BTreeMap::new();
    for (name, value, _) in scope.entries(node)? {
        let entry = scope.record(value, &["label", "tone"], &["label"])?;
        let tone = entry
            .get("tone")
            .map(|at| {
                serde_json::from_value(serde_json::Value::from(scope.string(at)?)).map_err(
                    |_error| invalid(at, "expected neutral, info, positive, warning or critical"),
                )
            })
            .transpose()?;
        values.insert(
            name.to_owned(),
            ValuePresentation {
                label: scope.string(entry.require("label")?)?.to_owned(),
                tone,
            },
        );
    }
    if values.is_empty() {
        return Err(invalid(node, "specify at least one enum label"));
    }
    Ok(values)
}

fn fields(
    scope: &Scope,
    node: P<Node>,
) -> Result<BTreeMap<String, FieldPresentation>, CompileError> {
    let mut fields = BTreeMap::new();
    for (name, value, _) in scope.entries(node)? {
        let field = scope.record(value, &["label", "technical", "hidden", "values"], &[])?;
        let flag = |key| field.get(key).map(|at| scope.boolean(at)).transpose();
        fields.insert(
            name.to_owned(),
            FieldPresentation {
                label: field
                    .get("label")
                    .map(|at| scope.string(at).map(str::to_owned))
                    .transpose()?,
                hidden: flag("hidden")?.unwrap_or_default(),
                technical: flag("technical")?.unwrap_or_default(),
                values: field
                    .get("values")
                    .map(|at| values(scope, at))
                    .transpose()?
                    .unwrap_or_default(),
            },
        );
    }
    if fields.is_empty() {
        return Err(invalid(node, "specify at least one display field"));
    }
    Ok(fields)
}

pub(super) fn lower<'a>(
    scope: &Scope,
    record: &Record,
    spec: P<Node>,
    columns: impl IntoIterator<Item = (&'a str, &'a CoreType)>,
) -> Result<Option<Presentation>, CompileError> {
    let string = |key| {
        record
            .get(key)
            .map(|at| scope.string(at).map(str::to_owned))
            .transpose()
    };
    let summary_columns = record
        .get("summaryColumns")
        .map(|node| {
            scope
                .list(node)?
                .into_iter()
                .map(|value| scope.string(value).map(str::to_owned))
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?;
    let presentation = Presentation {
        title: string("title")?,
        description: string("description")?,
        title_property: string("titleProperty")?,
        summary_columns,
        fields: record
            .get("fields")
            .map(|node| fields(scope, node))
            .transpose()?
            .unwrap_or_default(),
    };
    if presentation == Presentation::default() {
        return Ok(None);
    }
    presentation
        .validate(columns)
        .map_err(|error| invalid(spec, error))?;
    Ok(Some(presentation))
}
