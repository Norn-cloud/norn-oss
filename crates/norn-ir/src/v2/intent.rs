use super::ty::CoreType;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[must_use]
pub fn numeric_metric(column: &CoreType) -> bool {
    let ty = if let CoreType::Option { inner } = column {
        inner.as_ref()
    } else {
        column
    };
    matches!(
        ty,
        CoreType::Int(_) | CoreType::Decimal(_) | CoreType::Quantity(_)
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PriorityTier {
    ConstitutionalHard,
    SafetyHarmFloor,
    LegalNormative,
    StrategicMission,
    OperationalTarget,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Maximize,
    Minimize,
    SatisfyBand,
    AchieveThreshold,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum Intent {
    #[serde(rename = "goals.Goal")]
    Goal {
        id: String,
        name: String,
        priority_tier: PriorityTier,
        scope_owner: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        parent: Option<String>,
    },
    #[serde(rename = "goals.Constraint")]
    Constraint {
        id: String,
        name: String,
        priority_tier: PriorityTier,
        goal: String,
        law: String,
        rationale: String,
    },
    #[serde(rename = "goals.Objective")]
    Objective {
        id: String,
        name: String,
        priority_tier: PriorityTier,
        goal: String,
        view: String,
        column: String,
        unit_code: String,
        direction: Direction,
        #[serde(skip_serializing_if = "Option::is_none")]
        target_value: Option<i64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        lower_bound: Option<i64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        upper_bound: Option<i64>,
    },
}

impl Intent {
    #[must_use]
    pub fn id(&self) -> &str {
        match self {
            Self::Goal { id, .. } | Self::Constraint { id, .. } | Self::Objective { id, .. } => id,
        }
    }

    #[must_use]
    pub fn goal(&self) -> Option<&str> {
        match self {
            Self::Goal { parent, .. } => parent.as_deref(),
            Self::Constraint { goal, .. } | Self::Objective { goal, .. } => Some(goal),
        }
    }

    #[must_use]
    pub const fn object_type(&self) -> &'static str {
        match self {
            Self::Goal { .. } => "goals.Goal",
            Self::Constraint { .. } => "goals.Constraint",
            Self::Objective { .. } => "goals.Objective",
        }
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        let (name, detail) = match self {
            Self::Goal {
                name, scope_owner, ..
            } => (name, scope_owner),
            Self::Constraint {
                name,
                priority_tier,
                rationale,
                ..
            } => {
                if matches!(
                    priority_tier,
                    PriorityTier::OperationalTarget | PriorityTier::StrategicMission
                ) {
                    return Err("a constraint requires a hard priority tier");
                }
                (name, rationale)
            }
            Self::Objective {
                name,
                direction,
                unit_code,
                lower_bound,
                upper_bound,
                target_value,
                ..
            } => {
                match (direction, lower_bound, upper_bound, target_value) {
                    (Direction::Maximize | Direction::Minimize, None, None, None)
                    | (Direction::AchieveThreshold, None, None, Some(_)) => (),
                    (Direction::SatisfyBand, Some(lo), Some(hi), None) if lo <= hi => (),
                    _ => {
                        return Err(
                            "use targetValue for a threshold, ordered lowerBound and upperBound for a band, or no bounds for maximize and minimize",
                        );
                    }
                }
                if [*lower_bound, *upper_bound, *target_value]
                    .into_iter()
                    .flatten()
                    .any(|bound| bound.unsigned_abs() > 9_007_199_254_740_991)
                {
                    return Err("objective bounds must be exact safe integers");
                }
                (name, unit_code)
            }
        };
        if name.trim().is_empty() || detail.trim().is_empty() {
            return Err("name, scope owner, rationale and units must be nonempty when required");
        }
        Ok(())
    }
}
