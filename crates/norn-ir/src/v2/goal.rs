use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::ty::CoreType;
use super::view::{AggFn, ViewColumn, ViewIrV2, ViewValue};
use crate::DecimalLiteral;
use crate::entity_v2::object::ObjectTypeName;

pub const MAX_OBJECTIVES: usize = 8;
pub const MAX_WEIGHT: u16 = 1_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GoalIr {
    pub goal_id: String,
    pub access: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub constraints: Vec<GoalConstraint>,
    pub objectives: Vec<GoalObjective>,
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GoalConstraint {
    pub on: ObjectTypeName,
    pub law: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GoalObjective {
    pub id: String,
    pub view: String,
    pub column: String,
    pub unit: String,
    pub per: DecimalLiteral,
    pub direction: GoalDirection,
    pub weight: u16,
    pub min_weight: u16,
    pub max_weight: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum GoalDirection {
    Min,
    Max,
}

impl GoalDirection {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Min => "min",
            Self::Max => "max",
        }
    }
}

impl GoalObjective {
    #[must_use]
    pub fn measure<'a>(&self, view: &'a ViewIrV2) -> Option<&'a ViewColumn> {
        let mut named = view
            .select
            .iter()
            .filter(|column| column.name == self.column);
        let column = named.next()?;
        if named.next().is_some() || !view.group_by.is_empty() {
            return None;
        }
        let ViewValue::Aggregate { fun, path } = &column.value else {
            return None;
        };
        let measured = match (fun, path) {
            (AggFn::Count, None) => matches!(column.ty, CoreType::Int(_)),
            (AggFn::Sum, Some(path)) => {
                path.hops.is_empty()
                    && (matches!(column.ty, CoreType::Int(_) | CoreType::Decimal(_))
                        || matches!(&column.ty, CoreType::Quantity(amount) if amount.unit.code == self.unit))
            }
            (AggFn::Count | AggFn::Sum | AggFn::Avg | AggFn::Min | AggFn::Max, _) => false,
        };
        measured.then_some(column)
    }

    fn validate(&self) -> Result<(), String> {
        let Self { id, .. } = self;
        if id.is_empty() || self.unit.trim().is_empty() {
            return Err("an objective needs an id and a unit".to_owned());
        }
        if self.max_weight > MAX_WEIGHT {
            return Err(format!("{id}: maxWeight is at most {MAX_WEIGHT}"));
        }
        let per = self.per.as_str();
        if per.starts_with('-') || !per.bytes().any(|byte| matches!(byte, b'1'..=b'9')) {
            return Err(format!("{id}: per is a positive amount of {}", self.unit));
        }
        Ok(())
    }
}

impl GoalIr {
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=MAX_OBJECTIVES).contains(&self.objectives.len()) {
            return Err(format!("a goal has 1 to {MAX_OBJECTIVES} objectives"));
        }
        let mut ids = BTreeSet::new();
        for objective in &self.objectives {
            objective.validate()?;
            if !ids.insert(&objective.id) {
                return Err(format!("objective {} is declared twice", objective.id));
            }
        }
        let laws: BTreeSet<_> = self.constraints.iter().collect();
        if laws.len() != self.constraints.len() {
            return Err("a goal names each law once".to_owned());
        }
        self.weights(&BTreeMap::new()).map(drop)
    }

    pub fn weights(&self, overrides: &BTreeMap<String, u16>) -> Result<Vec<u16>, String> {
        if let Some(unknown) = overrides
            .keys()
            .find(|id| !self.objectives.iter().any(|objective| objective.id == **id))
        {
            return Err(format!("{unknown} is not an objective of this goal"));
        }
        let mut weights = Vec::with_capacity(self.objectives.len());
        for objective in &self.objectives {
            let weight = overrides
                .get(&objective.id)
                .copied()
                .unwrap_or(objective.weight);
            if !(objective.min_weight..=objective.max_weight).contains(&weight) {
                return Err(format!(
                    "{}: weight {weight} is outside {} to {}",
                    objective.id, objective.min_weight, objective.max_weight
                ));
            }
            weights.push(weight);
        }
        if weights.iter().all(|weight| *weight == 0) {
            return Err("at least one weight is above zero".to_owned());
        }
        Ok(weights)
    }
}
