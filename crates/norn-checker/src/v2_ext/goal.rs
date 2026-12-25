use std::collections::BTreeMap;

use norn_ir::v2::goal::{GoalConstraint, GoalIr, GoalObjective};
use norn_ir::v2::view::ViewIrV2;
use norn_ir::{ArtifactEnvelope, ArtifactKind, Invariant};
use serde_json::Value;

use super::view::measures_in;
use super::{EXT, SLOT, Site, World, array, at, codes};
use crate::Diagnostic;
use crate::entity_scopes::{ScopedViews, scope_key, scope_visible};

type Declared<'a> = (&'a ArtifactEnvelope, &'a Value);

struct Context<'a, 's> {
    world: &'a World,
    scopes: &'a ScopedViews<'s>,
    views: BTreeMap<&'a str, Vec<Declared<'a>>>,
}

pub(super) fn check(
    declared: &[(&ArtifactEnvelope, Value)],
    world: &World,
    scopes: &ScopedViews<'_>,
    out: &mut Vec<Diagnostic>,
) {
    if !declared
        .iter()
        .any(|(_, payload)| at(payload, EXT).get("goals").is_some())
    {
        return;
    }
    let mut active = BTreeMap::new();
    for (artifact, payload) in declared {
        let key = (scope_key(&artifact.scope), artifact.artifact_id.as_str());
        active.insert(key, (*artifact, payload));
    }
    let mut views: BTreeMap<&str, Vec<Declared<'_>>> = BTreeMap::new();
    for &(artifact, payload) in active.values() {
        for view in array(at(at(payload, EXT), "/views")) {
            if let Some(id) = at(view, "/viewId").as_str() {
                views.entry(id).or_default().push((artifact, view));
            }
        }
    }
    let context = Context {
        world,
        scopes,
        views,
    };
    let mut owners = BTreeMap::new();
    for &(artifact, payload) in active.values() {
        let Some(goals) = at(payload, EXT).get("goals") else {
            continue;
        };
        let mut site = Site {
            artifact: &artifact.artifact_id,
            out,
        };
        let pointer = format!("{SLOT}/goals");
        let Some(goals) = goals
            .as_array()
            .filter(|_| artifact.kind() == ArtifactKind::Policy)
        else {
            site.push(
                codes::CORE_ADMIT,
                &pointer,
                "goals are a list on an access policy".to_owned(),
            );
            continue;
        };
        for (index, raw) in goals.iter().enumerate() {
            let pointer = format!("{pointer}/{index}");
            let goal = match serde_json::from_value::<GoalIr>(raw.clone()) {
                Ok(goal) => goal,
                Err(error) => {
                    site.push(
                        codes::CORE_ADMIT,
                        &pointer,
                        format!("v2 goal does not decode: {error}"),
                    );
                    continue;
                }
            };
            if let Err(reason) = goal.validate() {
                site.push(
                    codes::CORE_ADMIT,
                    &pointer,
                    format!("{}: {reason}", goal.goal_id),
                );
            }
            if let Some(owner) = owners.insert(goal.goal_id.clone(), &artifact.artifact_id) {
                site.push(
                    codes::CORE_ADMIT,
                    &format!("{pointer}/goalId"),
                    format!("{} is also declared by {owner}", goal.goal_id),
                );
            }
            context.goal(&mut site, &pointer, artifact, &goal);
        }
    }
}

impl Context<'_, '_> {
    fn goal(&self, site: &mut Site<'_>, pointer: &str, owner: &ArtifactEnvelope, goal: &GoalIr) {
        if !self.world.policies.contains_key(&goal.access) {
            site.push(
                codes::CORE_ADMIT,
                &format!("{pointer}/access"),
                format!(
                    "{}: no access policy {} is declared",
                    goal.goal_id, goal.access
                ),
            );
        }
        for (index, constraint) in goal.constraints.iter().enumerate() {
            let at = format!("{pointer}/constraints/{index}");
            self.constraint(site, &at, goal, constraint);
        }
        for (index, objective) in goal.objectives.iter().enumerate() {
            let at = format!("{pointer}/objectives/{index}");
            self.objective(site, &at, owner, goal, objective);
        }
    }

    fn constraint(
        &self,
        site: &mut Site<'_>,
        pointer: &str,
        goal: &GoalIr,
        constraint: &GoalConstraint,
    ) {
        let world = self.world;
        let on = constraint.on.as_str();
        let law = world
            .governed
            .get(on)
            .into_iter()
            .flatten()
            .filter_map(|law| law.decoded.as_ref())
            .find(|law| {
                law.payload.slice.len() == 1
                    && (law.payload.rule_id == constraint.law
                        || Invariant::law_id(on, &law.payload.rule_id) == constraint.law)
            });
        let Some(law) = law else {
            site.push(
                codes::CORE_ADMIT,
                pointer,
                format!(
                    "{}: {on} declares no row law {}",
                    goal.goal_id, constraint.law
                ),
            );
            return;
        };
        let revealed = world
            .policies
            .get(&goal.access)
            .map(|grants| world.revealed(grants))
            .unwrap_or_default();
        let label = world
            .schema(&law.payload.program, &law.slice_aliases)
            .into_values()
            .fold(
                world.row(on).unwrap_or_else(|_| world.every.clone()),
                |label, read| world.catalog.join(&label, &read),
            );
        if !world.catalog.flows_to(&label, &revealed) {
            site.push(
                codes::IFC_FLOW,
                pointer,
                format!(
                    "{}: law {} reads marked data, which {} reveals to no role",
                    goal.goal_id, constraint.law, goal.access
                ),
            );
        }
    }

    fn objective(
        &self,
        site: &mut Site<'_>,
        pointer: &str,
        owner: &ArtifactEnvelope,
        goal: &GoalIr,
        objective: &GoalObjective,
    ) {
        let named = format!("{}.{}", goal.goal_id, objective.id);
        let declared = self
            .views
            .get(objective.view.as_str())
            .map_or(&[][..], Vec::as_slice);
        let (source, view) = match declared {
            [(source, raw)] if scope_visible(&owner.scope, &source.scope) => {
                let Ok(view) = serde_json::from_value::<ViewIrV2>((*raw).clone()) else {
                    return;
                };
                (source, view)
            }
            _ => {
                site.push(
                    codes::CORE_ADMIT,
                    &format!("{pointer}/view"),
                    format!("{named}: no single view {} is declared", objective.view),
                );
                return;
            }
        };
        if view.access.as_deref() != Some(goal.access.as_str()) {
            site.push(
                codes::IFC_FLOW,
                &format!("{pointer}/view"),
                format!(
                    "{named}: view {} answers under {}, but the combined score answers under {}",
                    objective.view,
                    view.access.as_deref().unwrap_or("no access policy"),
                    goal.access
                ),
            );
        }
        let Some(column) = objective.measure(&view) else {
            site.push(
                codes::CORE_ADMIT,
                &format!("{pointer}/column"),
                format!(
                    "{named}: {} is not one count or sum in {} of the ungrouped view {}",
                    objective.column, objective.unit, objective.view
                ),
            );
            return;
        };
        if let Some(path) = column.stored_path()
            && !measures_in(
                self.scopes.known(source).catalog(),
                &view,
                path,
                &objective.unit,
            )
        {
            site.push(
                codes::CORE_ADMIT,
                &format!("{pointer}/unit"),
                format!(
                    "{named}: {} is not measured in {}",
                    objective.column, objective.unit
                ),
            );
        }
    }
}
