use std::collections::BTreeMap;

use norn_ir::v2::intent::{Intent, numeric_metric};
use norn_ir::v2::ty::CoreType;
use norn_ir::v2::view::ViewValue;
use serde::de::DeserializeOwned;
use tsrs_ast::{Kind, Node};
use tsrs_core::P;

use super::dx::{Declared, local_id};
use super::model::DomainDecl;
use super::syntax::Scope;
use super::{DefinitionKind, Payload};
use crate::compiler::types::CompileError;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Form {
    Goal,
    Constraint,
    Objective,
}

#[derive(Default)]
pub(super) struct References {
    goals: BTreeMap<String, String>,
    laws: BTreeMap<String, String>,
    views: BTreeMap<String, Metrics>,
}

struct Metrics {
    id: String,
    columns: BTreeMap<String, CoreType>,
}

impl References {
    pub(super) fn insert(&mut self, binding: &str, declared: &Declared) {
        if let Payload::Rule(rule) = &declared.payload
            && declared.kind == DefinitionKind::Law
            && rule.slice.len() == 1
        {
            self.laws.insert(binding.to_owned(), declared.id.clone());
        } else if let Payload::Intent(intent) = &declared.payload
            && matches!(intent.as_ref(), Intent::Goal { .. })
        {
            self.goals.insert(binding.to_owned(), declared.id.clone());
        } else if let Payload::View(view) = &declared.payload {
            let columns = view
                .select
                .iter()
                .filter(|col| matches!(col.value, ViewValue::Aggregate { .. }))
                .map(|col| (col.name.clone(), col.ty.clone()))
                .collect();
            self.views.insert(
                binding.to_owned(),
                Metrics {
                    id: declared.id.clone(),
                    columns,
                },
            );
        }
    }
}

fn error(node: P<Node>, message: impl Into<String>) -> CompileError {
    CompileError::new("NORN-V2-INTENT", message, node)
}

fn keyword<T: DeserializeOwned>(scope: &Scope, node: P<Node>) -> Result<T, CompileError> {
    let value = scope.string(node)?;
    serde_json::from_value(serde_json::Value::String(value.to_owned()))
        .map_err(|why| error(node, why.to_string()))
}

fn reference<'a, T>(
    scope: &Scope,
    node: P<Node>,
    refs: &'a BTreeMap<String, T>,
    kind: &str,
) -> Result<&'a T, CompileError> {
    let node = Scope::unwrap(node);
    if node.kind() == Kind::Identifier
        && let Some(value) = scope.symbol(node).and_then(|key| refs.get(key))
    {
        return Ok(value);
    }
    Err(error(node, format!("reference a declared {kind} binding")))
}

pub(super) fn intent(
    scope: &Scope,
    refs: &References,
    domain: &DomainDecl,
    form: Form,
    spec: P<Node>,
) -> Result<Declared, CompileError> {
    let mut keys = vec!["id", "name", "priorityTier"];
    let mut optional = Vec::new();
    match form {
        Form::Goal => {
            keys.push("scopeOwner");
            optional.push("parent");
        }
        Form::Constraint => keys.extend(["goal", "law", "rationale"]),
        Form::Objective => {
            keys.extend(["goal", "view", "column", "unitCode", "direction"]);
            optional.extend(["lowerBound", "upperBound", "targetValue"]);
        }
    }
    let required = keys.len();
    keys.extend(optional);
    let record = scope.record(spec, &keys, keys.get(..required).unwrap_or_default())?;
    let text = |key| scope.string(record.require(key)?).map(str::to_owned);
    let integer = |key| record.get(key).map(|node| scope.integer(node)).transpose();
    let goal = |node| reference(scope, node, &refs.goals, "Norn.goal").cloned();
    let id = local_id(scope, domain, record.require("id")?)?;
    let name = text("name")?;
    let priority_tier = keyword(scope, record.require("priorityTier")?)?;
    let declaration = match form {
        Form::Goal => Intent::Goal {
            id,
            name,
            priority_tier,
            scope_owner: text("scopeOwner")?,
            parent: record.get("parent").map(goal).transpose()?,
        },
        Form::Constraint => Intent::Constraint {
            id,
            name,
            priority_tier,
            goal: goal(record.require("goal")?)?,
            law: reference(scope, record.require("law")?, &refs.laws, "row Norn.law")?.clone(),
            rationale: text("rationale")?,
        },
        Form::Objective => {
            let Metrics { id: view, columns } =
                reference(scope, record.require("view")?, &refs.views, "Norn.view")?;
            let column = text("column")?;
            let unit_code = text("unitCode")?;
            if !columns
                .get(&column)
                .is_some_and(|ty| numeric_metric(ty, &unit_code))
            {
                return Err(error(
                    record.require("column")?,
                    format!("use a numeric aggregate of {view} and match its declared unit"),
                ));
            }
            Intent::Objective {
                id,
                name,
                priority_tier,
                goal: goal(record.require("goal")?)?,
                view: view.clone(),
                column,
                direction: keyword(scope, record.require("direction")?)?,
                unit_code,
                target_value: integer("targetValue")?,
                lower_bound: integer("lowerBound")?,
                upper_bound: integer("upperBound")?,
            }
        }
    };
    declaration.validate().map_err(|why| error(spec, why))?;
    Ok(Declared {
        kind: DefinitionKind::Intent,
        id: declaration.id().to_owned(),
        payload: Payload::Intent(Box::new(declaration)),
        cores: Vec::new(),
    })
}
