use std::collections::BTreeMap;

use norn_ir::v2::goal::{GoalConstraint, GoalDirection, GoalIr, GoalObjective};
use norn_ir::v2::view::ViewIrV2;
use tsrs_ast::{Kind, Node};
use tsrs_core::P;

use super::dx::{Declared, Registry, local_id, name_error};
use super::model::DomainDecl;
use super::syntax::{Scope, is_member_id};
use super::{DefinitionKind, Payload};
use crate::compiler::types::CompileError;

const OBJECTIVE: [&str; 8] = [
    "view",
    "column",
    "unit",
    "per",
    "direction",
    "weight",
    "minWeight",
    "maxWeight",
];

#[derive(Default)]
pub(super) struct References {
    laws: BTreeMap<String, GoalConstraint>,
    views: BTreeMap<String, ViewIrV2>,
}

impl References {
    pub(super) fn insert(&mut self, binding: &str, declared: &Declared) {
        if let Payload::Rule(rule) = &declared.payload
            && declared.kind == DefinitionKind::Law
            && let [row] = rule.slice.as_slice()
        {
            let law = GoalConstraint {
                on: row.object_type.clone(),
                law: declared.id.clone(),
            };
            self.laws.insert(binding.to_owned(), law);
        } else if let Payload::View(view) = &declared.payload {
            self.views.insert(binding.to_owned(), view.as_ref().clone());
        }
    }
}

fn refused(node: P<Node>, message: impl Into<String>) -> CompileError {
    CompileError::new("NORN-V2-GOAL", message, node)
}

fn reference<'a, T>(
    scope: &Scope,
    node: P<Node>,
    declared: &'a BTreeMap<String, T>,
    kind: &str,
) -> Result<&'a T, CompileError> {
    let name = Scope::unwrap(node);
    (name.kind() == Kind::Identifier)
        .then(|| scope.symbol(name.text()))
        .flatten()
        .and_then(|key| declared.get(key))
        .ok_or_else(|| refused(node, format!("name a {kind} binding declared above")))
}

fn objective(
    scope: &Scope,
    views: &BTreeMap<String, ViewIrV2>,
    id: &str,
    node: P<Node>,
) -> Result<GoalObjective, CompileError> {
    let record = scope.record(node, &OBJECTIVE, &OBJECTIVE)?;
    let view = reference(scope, record.require("view")?, views, "Norn.view")?;
    let column = record.require("column")?;
    let direction = record.require("direction")?;
    let objective = GoalObjective {
        id: id.to_owned(),
        view: view.view_id.clone(),
        column: scope.string(column)?.to_owned(),
        unit: scope.string(record.require("unit")?)?.to_owned(),
        per: scope.decimal(record.require("per")?)?,
        direction: match scope.string(direction)? {
            "min" => GoalDirection::Min,
            "max" => GoalDirection::Max,
            _ => return Err(refused(direction, "a direction is \"min\" or \"max\"")),
        },
        weight: scope.unsigned(record.require("weight")?)?,
        min_weight: scope.unsigned(record.require("minWeight")?)?,
        max_weight: scope.unsigned(record.require("maxWeight")?)?,
    };
    if objective.measure(view).is_none() {
        return Err(refused(
            column,
            format!(
                "{id} measures one count or sum of the ungrouped view {} in its declared unit",
                view.view_id
            ),
        ));
    }
    Ok(objective)
}

pub(super) fn goal(
    scope: &Scope,
    registry: &Registry,
    domain: &DomainDecl,
    spec: P<Node>,
) -> Result<Declared, CompileError> {
    let record = scope.record(
        spec,
        &["id", "access", "constraints", "objectives"],
        &["id", "objectives"],
    )?;
    let declared = &registry.locals.references;
    let mut constraints = Vec::new();
    if let Some(node) = record.get("constraints") {
        for item in scope.list(node)? {
            constraints.push(reference(scope, item, &declared.laws, "Norn.law")?.clone());
        }
    }
    let mut objectives = Vec::new();
    for (id, value, prop) in scope.entries(record.require("objectives")?)? {
        if !is_member_id(id) {
            return Err(name_error(prop, id));
        }
        objectives.push(objective(scope, &declared.views, id, value)?);
    }
    let goal = GoalIr {
        goal_id: local_id(scope, domain, record.require("id")?)?,
        access: super::dx_view::read_access(scope, domain, record.get("access"))?,
        constraints,
        objectives,
    };
    goal.validate().map_err(|reason| refused(spec, reason))?;
    Ok(Declared {
        kind: DefinitionKind::Goal,
        id: goal.goal_id.clone(),
        payload: Payload::Goal(Box::new(goal)),
        cores: Vec::new(),
    })
}
