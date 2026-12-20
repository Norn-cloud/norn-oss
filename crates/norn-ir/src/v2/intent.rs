use super::ty::CoreType;
use super::view::{AggFn, ViewIrV2, ViewValue, fixed_currencies};
use crate::PropertyId;
use crate::metric::DimensionPath;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[must_use]
pub fn numeric_metric(
    view: &ViewIrV2,
    name: &str,
    unit_code: &str,
    matches_source: impl FnOnce(&PropertyId) -> bool,
) -> bool {
    let mut columns = view.select.iter().filter(|column| column.name == name);
    let Some(column) = columns.next() else {
        return false;
    };
    let ViewValue::Aggregate { fun, path } = &column.value else {
        return false;
    };
    if columns.next().is_some() {
        return false;
    }
    if *fun == AggFn::Count {
        return path.is_none() && matches!(column.ty, CoreType::Int(_));
    }
    let ty = column.ty.non_optional();
    let numeric = matches!(ty, CoreType::Int(_) | CoreType::Decimal(_))
        || matches!(ty, CoreType::Quantity(quantity) if quantity.unit.code == unit_code);
    numeric
        && path
            .as_ref()
            .is_some_and(|p| p.hops.is_empty() && matches_source(&p.property))
}

#[must_use]
pub fn currency_metric<'a>(
    view: &ViewIrV2,
    source: &DimensionPath,
    allowed: impl ExactSizeIterator<Item = &'a str>,
    unit: &str,
) -> bool {
    let single = allowed.len() == 1;
    let mut matched = false;
    for code in allowed {
        if !crate::is_currency_code(code) {
            return false;
        }
        matched |= code == unit;
    }
    if !matched {
        return false;
    }
    if !source.links.is_empty() {
        return single;
    }
    fixed_currencies(view)
        .get(&source.property)
        .map_or(single, |codes| codes.len() == 1 && codes.contains(unit))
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
        #[serde(skip_serializing_if = "Option::is_none")]
        inherited_on: Option<crate::ObjectTypeName>,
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
                law,
                inherited_on,
                ..
            } => {
                if inherited_on.is_some()
                    && (!law.contains('.')
                        || law
                            .split('.')
                            .any(|part| part.trim().is_empty() || part.trim() != part))
                {
                    return Err("an inherited constraint requires a qualified law id");
                }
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
