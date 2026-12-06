use std::collections::BTreeMap;

use norn_ir::LawSeverity;

use crate::optimization::{
    DecisionVariable, LexicographicStage, LinearConstraint, LinearObjective, MilpProblem,
};

use super::{
    super::{IntelligenceError, identifier, invalid},
    Allocation, Assignment, Binding, Commitment, GoalMetric, LawRule, TimeInterval,
};

pub(super) struct Model {
    pub(super) problem: MilpProblem,
    pub(super) stages: Vec<LexicographicStage>,
    pub(super) assignments: BTreeMap<String, Assignment>,
    pub(super) constraint_bindings: BTreeMap<String, Binding>,
    pub(super) safety_rows: BTreeMap<String, String>,
    pub(super) costs: BTreeMap<String, f64>,
    pub(super) has_cost_goal: bool,
}

#[derive(Default)]
struct Rows {
    constraints: Vec<LinearConstraint>,
    bindings: BTreeMap<String, Binding>,
    safety: BTreeMap<String, String>,
}

impl Rows {
    fn insert(&mut self, binding: Binding, mut row: LinearConstraint, floor: Option<&str>) {
        row.name = format!("constraint-{}", self.constraints.len());
        self.bindings.insert(row.name.clone(), binding);
        if let Some(law) = floor {
            self.safety.insert(row.name.clone(), law.to_owned());
        }
        self.constraints.push(row);
    }
}

struct Usage<'a> {
    window: TimeInterval,
    variable: &'a String,
    units: f64,
}

pub(super) fn lower(input: &Allocation) -> Result<Model, IntelligenceError> {
    validate_records(input)?;
    let Decisions {
        assignments,
        costs,
        variables,
    } = decisions(input);

    let mut indexes = UsageIndexes::default();
    let commitments: BTreeMap<_, _> = input
        .commitments
        .iter()
        .map(|item| (item.id.as_str(), item))
        .collect();
    for (variable, assignment) in &assignments {
        let commitment = commitments
            .get(assignment.commitment_id.as_str())
            .ok_or_else(|| invalid("assignment references unknown Commitment"))?;
        indexes.insert(variable, assignment, commitment);
    }

    let mut rows = Rows::default();
    for commitment in &input.commitments {
        let terms = indexes.coverage(&commitment.id);
        let binding = Binding::Commitment(commitment.id.clone());
        rows.insert(
            binding.clone(),
            LinearConstraint::ge("", terms.clone(), f64::from(commitment.minimum_agents)),
            None,
        );
        rows.insert(
            binding,
            LinearConstraint::le("", terms, f64::from(commitment.maximum_agents)),
            None,
        );
    }
    for agent in &input.agents {
        if let Some(uses) = indexes.agent.get(agent.id.as_str()) {
            capacity_rows(uses, 1.0, &Binding::Agent(agent.id.clone()), &mut rows);
        }
    }
    for resource in &input.resources {
        if let Some(uses) = indexes.resource.get(resource.id.as_str()) {
            capacity_rows(
                uses,
                f64::from(resource.capacity),
                &Binding::Resource(resource.id.clone()),
                &mut rows,
            );
        }
    }
    lower_laws(input, &indexes, &commitments, &mut rows)?;
    let stages = input
        .goals
        .iter()
        .map(|goal| {
            let objective = match &goal.metric {
                GoalMetric::MinimizeCost => LinearObjective::minimize(costs.clone()),
                GoalMetric::MaximizeCoverage { commitment_id } => {
                    if !commitments.contains_key(commitment_id.as_str()) {
                        return Err(invalid(format!(
                            "Goal {} references unknown Commitment",
                            goal.id
                        )));
                    }
                    LinearObjective::maximize(indexes.coverage(commitment_id))
                }
            };
            Ok(LexicographicStage {
                tier: goal.tier,
                label: goal.id.clone(),
                objective,
                epsilon_tolerance: 0.0,
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let objective = stages
        .first()
        .ok_or_else(|| invalid("missing Goal"))?
        .objective
        .clone();
    let problem = MilpProblem {
        variables,
        constraints: rows.constraints,
        objective,
    };

    Ok(Model {
        problem,
        stages,
        assignments,
        constraint_bindings: rows.bindings,
        safety_rows: rows.safety,
        costs,
        has_cost_goal: input
            .goals
            .iter()
            .any(|goal| goal.metric == GoalMetric::MinimizeCost),
    })
}

struct Decisions {
    assignments: BTreeMap<String, Assignment>,
    costs: BTreeMap<String, f64>,
    variables: Vec<DecisionVariable>,
}

fn decisions(input: &Allocation) -> Decisions {
    let mut assignments = BTreeMap::new();
    let mut costs = BTreeMap::new();
    let mut variables = Vec::new();
    for commitment in &input.commitments {
        for agent in &input.agents {
            if !agent.roles.contains(&commitment.role) || !agent.window.covers(commitment.window) {
                continue;
            }
            for resource in &input.resources {
                if !commitment.resource_ids.contains(&resource.id)
                    || !resource.window.covers(commitment.window)
                    || u32::from(commitment.resource_units_per_agent) > resource.capacity
                {
                    continue;
                }
                let name = format!("assignment-{}", variables.len());
                variables.push(DecisionVariable::binary(&name));
                costs.insert(name.clone(), f64::from(resource.allocation_cost_minor));
                assignments.insert(
                    name,
                    Assignment {
                        commitment_id: commitment.id.clone(),
                        agent_id: agent.id.clone(),
                        resource_id: resource.id.clone(),
                    },
                );
            }
        }
    }

    Decisions {
        assignments,
        costs,
        variables,
    }
}

fn validate_records(input: &Allocation) -> Result<(), IntelligenceError> {
    for resource in &input.resources {
        if !resource.window.valid() {
            return Err(invalid(format!("invalid Resource window {}", resource.id)));
        }
    }
    for agent in &input.agents {
        if !agent.window.valid() {
            return Err(invalid(format!("invalid Agent window {}", agent.id)));
        }
        for role in &agent.roles {
            identifier(role)?;
        }
    }
    for commitment in &input.commitments {
        identifier(&commitment.role)?;
        identifier(&commitment.control_scope)?;
        if !commitment.window.valid()
            || commitment.minimum_agents > commitment.maximum_agents
            || commitment.resource_units_per_agent == 0
            || commitment.resource_ids.is_empty()
        {
            return Err(invalid(format!("invalid Commitment {}", commitment.id)));
        }
        for resource_id in &commitment.resource_ids {
            if input
                .resources
                .binary_search_by(|resource| resource.id.cmp(resource_id))
                .is_err()
            {
                return Err(invalid(format!("unknown Resource {resource_id}")));
            }
        }
    }
    Ok(())
}

type RoleUses<'a> = BTreeMap<&'a str, Vec<&'a String>>;

#[derive(Default)]
struct UsageIndexes<'a> {
    agent: BTreeMap<&'a str, Vec<Usage<'a>>>,
    resource: BTreeMap<&'a str, Vec<Usage<'a>>>,
    by_commitment: BTreeMap<&'a str, Vec<&'a String>>,
    by_scope: BTreeMap<(&'a str, &'a str), RoleUses<'a>>,
}

impl<'a> UsageIndexes<'a> {
    fn insert(
        &mut self,
        variable: &'a String,
        assignment: &'a Assignment,
        commitment: &'a Commitment,
    ) {
        let window = commitment.window;
        self.by_commitment
            .entry(&assignment.commitment_id)
            .or_default()
            .push(variable);
        self.by_scope
            .entry((&assignment.agent_id, &commitment.control_scope))
            .or_default()
            .entry(&commitment.role)
            .or_default()
            .push(variable);
        self.agent
            .entry(&assignment.agent_id)
            .or_default()
            .push(Usage {
                window,
                variable,
                units: 1.0,
            });
        self.resource
            .entry(&assignment.resource_id)
            .or_default()
            .push(Usage {
                window,
                variable,
                units: f64::from(commitment.resource_units_per_agent),
            });
    }

    fn coverage(&self, commitment_id: &str) -> Vec<(String, f64)> {
        self.by_commitment
            .get(commitment_id)
            .into_iter()
            .flatten()
            .map(|variable| ((*variable).clone(), 1.0))
            .collect()
    }
}

fn capacity_rows(uses: &[Usage<'_>], capacity: f64, binding: &Binding, rows: &mut Rows) {
    let mut starts = BTreeMap::<i64, Vec<_>>::new();
    for usage in uses {
        starts.entry(usage.window.start_ms).or_default().push(usage);
    }
    let mut active = BTreeMap::<_, f64>::new();
    for (start, starting) in starts {
        while let Some((&(end, _), _)) = active.first_key_value() {
            if end > start {
                break;
            }
            active.pop_first();
        }
        for usage in starting {
            active.insert((usage.window.end_ms, usage.variable), usage.units);
        }
        let terms = active
            .iter()
            .map(|(&(_, name), &units)| (name.clone(), units));
        rows.insert(
            binding.clone(),
            LinearConstraint::le("", terms, capacity),
            None,
        );
    }
}

fn lower_laws(
    input: &Allocation,
    indexes: &UsageIndexes<'_>,
    commitments: &BTreeMap<&str, &Commitment>,
    rows: &mut Rows,
) -> Result<(), IntelligenceError> {
    for law in &input.laws {
        if law.severity == LawSeverity::Warning && !law.safety_non_compensatory {
            continue;
        }
        let binding = Binding::Law(law.id.clone());
        let floor = law.safety_non_compensatory.then_some(law.id.as_str());
        match &law.rule {
            LawRule::MinimumCoverage {
                commitment_id,
                agents,
            } => {
                if !commitments.contains_key(commitment_id.as_str()) {
                    return Err(invalid(format!(
                        "Law {} references unknown Commitment",
                        law.id
                    )));
                }
                rows.insert(
                    binding,
                    LinearConstraint::ge("", indexes.coverage(commitment_id), f64::from(*agents)),
                    floor,
                );
            }
            LawRule::SegregationOfDuties {
                first_role,
                second_role,
            } => {
                identifier(first_role)?;
                identifier(second_role)?;
                if first_role == second_role {
                    return Err(invalid("segregation of duties requires distinct roles"));
                }
                for roles in indexes.by_scope.values() {
                    let Some(first) = roles.get(first_role.as_str()) else {
                        continue;
                    };
                    let Some(second) = roles.get(second_role.as_str()) else {
                        continue;
                    };
                    for &a in first {
                        for &b in second {
                            rows.insert(
                                binding.clone(),
                                LinearConstraint::le("", [(a.clone(), 1.0), (b.clone(), 1.0)], 1.0),
                                floor,
                            );
                        }
                    }
                }
            }
            LawRule::Unsupported { .. } => {
                return Err(invalid("unsupported hard Law entered lowering"));
            }
        }
    }
    Ok(())
}
