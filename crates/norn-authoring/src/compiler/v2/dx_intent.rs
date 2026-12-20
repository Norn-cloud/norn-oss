use std::collections::BTreeMap;

use norn_ir::v2::intent::{Intent, currency_metric, numeric_metric};
use norn_ir::v2::ty::CoreType;
use norn_ir::v2::view::ViewIrV2;
use serde::de::DeserializeOwned;
use tsrs_ast::{Kind, Node};
use tsrs_core::P;

use super::dx::{Declared, Registry, local_id};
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
    views: BTreeMap<String, Box<ViewIrV2>>,
}

impl Registry {
    fn metric_unit(&self, view: &ViewIrV2, property: &norn_ir::PropertyId, unit: &str) -> bool {
        let Some(mut object) = self.local_or_base_object(view.from.as_str()) else {
            return false;
        };
        let Some(field) = object.properties.get(property.as_str()) else {
            return false;
        };
        let Some(source) = &field.contract.currency_source else {
            return true;
        };
        for link in &source.links {
            let Some(target) = object
                .links
                .get(link.as_str())
                .filter(|edge| {
                    edge.cardinality.to == norn_ir::Multiplicity::One && edge.cardinality.required
                })
                .and_then(|edge| self.object(edge.target.as_str()))
            else {
                return false;
            };
            object = target;
        }
        let Some(currency) = object.properties.get(source.property.as_str()) else {
            return false;
        };
        if let CoreType::Enum { values } = &currency.ty {
            currency_metric(view, source, values.iter().map(String::as_str), unit)
        } else {
            currency.ty == CoreType::Currency
                && currency_metric(view, source, norn_ir::ISO_4217.iter().copied(), unit)
        }
    }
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
            self.views.insert(binding.to_owned(), view.clone());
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

fn constraint_law(
    scope: &Scope,
    registry: &Registry,
    node: P<Node>,
) -> Result<(String, Option<norn_ir::ObjectTypeName>), CompileError> {
    if scope.deref(node).kind() == Kind::ObjectLiteralExpression {
        let keys = ["on", "inherited"];
        let spec = scope.record(node, &keys, &keys)?;
        let target = Scope::unwrap(spec.require("on")?);
        if target.kind() != Kind::Identifier {
            return Err(error(
                target,
                "bind the inherited law to a declared Norn.object",
            ));
        }
        let object = super::dx::object_ref(scope, registry, target)?;
        let id = scope.string(spec.require("inherited")?)?;
        Ok((id.to_owned(), Some(object)))
    } else {
        let refs = &registry.locals.references;
        let law = reference(scope, node, &refs.laws, "row Norn.law")?;
        Ok((law.clone(), None))
    }
}

pub(super) fn intent(
    scope: &Scope,
    registry: &Registry,
    domain: &DomainDecl,
    form: Form,
    spec: P<Node>,
) -> Result<Declared, CompileError> {
    let refs = &registry.locals.references;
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
        Form::Constraint => {
            let (law, inherited_on) = constraint_law(scope, registry, record.require("law")?)?;
            Intent::Constraint {
                id,
                name,
                priority_tier,
                goal: goal(record.require("goal")?)?,
                law,
                inherited_on,
                rationale: text("rationale")?,
            }
        }
        Form::Objective => {
            let metric = reference(scope, record.require("view")?, &refs.views, "Norn.view")?;
            let column = text("column")?;
            let unit_code = text("unitCode")?;
            let view = &metric.view_id;
            if !numeric_metric(metric, &column, &unit_code, |field| {
                registry.metric_unit(metric, field, &unit_code)
            }) {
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
