//! Asymmetric Decision Economics — fail-closed derivation of Bayes-optimal
//! binary thresholds, Newsvendor critical fractiles, and non-compensatory
//! lexicographic safety-floor overrides (#19).
//!
//! Never falls back to naive `0.5` binary thresholds or `q50` median ordering:
//! any asymmetric decision lacking both explicit economic costs and a declared
//! [`PriorityTier::ConstitutionalHard`] / [`PriorityTier::SafetyHarmFloor`]
//! safety floor is explicitly refused with
//! [`EconomicsRefusal::UndeclaredAsymmetricRisk`].
//!
//! Ring 0 — pure, deterministic, zero IO, zero third-party dependencies.

use std::collections::BTreeMap;
use std::fmt;

use norn_ir::JsonValue;

use super::PriorityTier;
use super::solver::normalize_float;

/// Non-compensatory lexicographic safety floor overriding expected-cost optima.
#[derive(Debug, Clone, PartialEq)]
pub struct SafetyFloorOverride {
    /// Must be [`PriorityTier::ConstitutionalHard`] or [`PriorityTier::SafetyHarmFloor`].
    pub tier: PriorityTier,
    /// Enforced probability threshold (for Bayes binary intervention: act when
    /// risk `>= value`, so lower values are stricter) or service-level quantile
    /// (for Newsvendor inventory: stock to `>= value`, so higher values are stricter).
    pub enforced_value: f64,
    /// Auditable rationale or governing law identifier.
    pub rationale: String,
}

/// Input specification for deriving a governed [`DecisionEconomicsPolicy`].
#[derive(Debug, Clone, PartialEq)]
pub struct DecisionEconomicsInput {
    /// Stable identifier of the decision rule or policy being derived.
    pub decision_id: String,
    /// Costs of false positives and false negatives.
    pub binary_costs: BinaryDecisionCosts,
    /// Costs of underage and overage.
    pub inventory_costs: InventoryDecisionCosts,
    /// Optional non-compensatory safety floor overriding expected-cost optima.
    pub safety_floor: Option<SafetyFloorOverride>,
}

/// Costs of underage and overage.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InventoryDecisionCosts {
    /// Underage / stockout cost per unit (`C_u > 0`) for Newsvendor sizing.
    pub underage_cost: Option<f64>,
    /// Overage / excess holding cost per unit (`C_o > 0`) for Newsvendor sizing.
    pub overage_cost: Option<f64>,
}

/// Costs of false positives and false negatives.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BinaryDecisionCosts {
    /// Cost of a false positive (`C_FP > 0`) for binary classification/action.
    pub false_positive_cost: Option<f64>,
    /// Cost of a false negative (`C_FN > 0`) for binary classification/action.
    pub false_negative_cost: Option<f64>,
}

/// Fail-closed refusal when asymmetric decision economics are missing or malformed.
#[derive(Debug, Clone, PartialEq)]
pub enum EconomicsRefusal {
    /// Neither explicit economic costs nor a declared safety floor were provided.
    /// The engine refuses to default to naive `0.5` or `q50`.
    UndeclaredAsymmetricRisk {
        /// Identifier of the refused decision.
        decision_id: String,
    },
    /// A declared economic cost was non-finite or `<= 0.0`.
    InvalidCost {
        /// Name of the offending cost field.
        field: &'static str,
        /// Provided numeric value.
        value: f64,
    },
    /// Cost parameters were incomplete or mixed incompatible models.
    AmbiguousCostModel {
        /// Identifier of the offending decision.
        decision_id: String,
        /// Human-readable reason.
        reason: &'static str,
    },
    /// A safety floor declared a lower compensable [`PriorityTier`].
    InvalidSafetyFloorTier {
        /// Offending priority tier.
        tier: PriorityTier,
    },
    /// A safety floor threshold/quantile fell outside `(0.0, 1.0)`.
    InvalidSafetyFloorValue {
        /// Offending value.
        value: f64,
    },
    /// Decision identifier or safety floor rationale was blank.
    EmptyIdentifier(&'static str),
}

impl fmt::Display for EconomicsRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UndeclaredAsymmetricRisk { decision_id } => write!(
                f,
                "refused to auto-decide `{decision_id}`: asymmetric risk requires explicit costs or a safety floor (naive 0.5/q50 defaults are forbidden)"
            ),
            Self::InvalidCost { field, value } => {
                write!(f, "cost `{field}` must be finite and positive, got {value}")
            }
            Self::AmbiguousCostModel {
                decision_id,
                reason,
            } => write!(
                f,
                "ambiguous decision economics for `{decision_id}`: {reason}"
            ),
            Self::InvalidSafetyFloorTier { tier } => write!(
                f,
                "safety floor tier `{}` is compensable; expected constitutional_hard or safety_harm_floor",
                tier.as_str()
            ),
            Self::InvalidSafetyFloorValue { value } => write!(
                f,
                "safety floor probability/quantile `{value}` must lie strictly within (0.0, 1.0)"
            ),
            Self::EmptyIdentifier(field) => write!(f, "`{field}` must not be empty"),
        }
    }
}

impl std::error::Error for EconomicsRefusal {}

/// Derived asymmetric decision policy kind.
#[derive(Debug, Clone, PartialEq)]
pub enum EconomicsPolicyKind {
    /// Bayes-optimal binary decision threshold `p* = C_FP / (C_FP + C_FN)`.
    BayesOptimalThreshold {
        /// Declared false-positive cost `C_FP`.
        false_positive_cost: f64,
        /// Declared false-negative cost `C_FN`.
        false_negative_cost: f64,
        /// Derived optimal threshold `p*`.
        threshold: f64,
    },
    /// Newsvendor optimal service quantile `q* = C_u / (C_u + C_o)`.
    NewsvendorQuantile {
        /// Declared underage / stockout cost `C_u`.
        underage_cost: f64,
        /// Declared overage / excess cost `C_o`.
        overage_cost: f64,
        /// Derived critical fractile `q*`.
        critical_fractile: f64,
    },
    /// Non-compensatory safety floor overriding expected-cost optimization.
    LexicographicSafetyFloor {
        /// Non-compensatory priority tier (`ConstitutionalHard` or `SafetyHarmFloor`).
        tier: PriorityTier,
        /// Enforced threshold or service-level quantile.
        enforced_value: f64,
        /// Expected-cost optimum that was overridden, if monetary costs were also declared.
        overrides_expected_cost_value: Option<f64>,
        /// Governing law or safety rationale.
        rationale: String,
    },
}

/// Governed, non-naive decision economics policy carried in receipts.
#[derive(Debug, Clone, PartialEq)]
pub struct DecisionEconomicsPolicy {
    /// Stable identifier of the governed decision.
    pub decision_id: String,
    /// Derived threshold, quantile, or lexicographic safety floor override.
    pub kind: EconomicsPolicyKind,
}

impl DecisionEconomicsPolicy {
    /// Derive a [`DecisionEconomicsPolicy`] from explicit asymmetric costs
    /// and/or a non-compensatory safety floor. Fails closed if neither is declared.
    pub fn derive(input: &DecisionEconomicsInput) -> Result<Self, EconomicsRefusal> {
        if input.decision_id.trim().is_empty() {
            return Err(EconomicsRefusal::EmptyIdentifier("decision_id"));
        }
        if let Some(floor) = &input.safety_floor {
            validate_safety_floor(floor)?;
        }

        let has_bayes = input.binary_costs.false_positive_cost.is_some()
            || input.binary_costs.false_negative_cost.is_some();
        let has_newsvendor = input.inventory_costs.underage_cost.is_some()
            || input.inventory_costs.overage_cost.is_some();

        if has_bayes && has_newsvendor {
            return Err(EconomicsRefusal::AmbiguousCostModel {
                decision_id: input.decision_id.clone(),
                reason: "cannot declare both binary (C_FP/C_FN) and Newsvendor (C_u/C_o) costs simultaneously",
            });
        }

        if has_bayes {
            let (Some(false_alarm_cost), Some(missed_event_cost)) = (
                input.binary_costs.false_positive_cost,
                input.binary_costs.false_negative_cost,
            ) else {
                return Err(EconomicsRefusal::AmbiguousCostModel {
                    decision_id: input.decision_id.clone(),
                    reason: "binary Bayes threshold requires both false_positive_cost and false_negative_cost",
                });
            };
            return Self::bayes_binary(
                input.decision_id.clone(),
                false_alarm_cost,
                missed_event_cost,
                input.safety_floor.clone(),
            );
        }

        if has_newsvendor {
            let (Some(underage), Some(overage)) = (
                input.inventory_costs.underage_cost,
                input.inventory_costs.overage_cost,
            ) else {
                return Err(EconomicsRefusal::AmbiguousCostModel {
                    decision_id: input.decision_id.clone(),
                    reason: "Newsvendor quantile requires both underage_cost and overage_cost",
                });
            };
            return Self::newsvendor(
                input.decision_id.clone(),
                underage,
                overage,
                input.safety_floor.clone(),
            );
        }

        if let Some(floor) = &input.safety_floor {
            return Ok(Self {
                decision_id: input.decision_id.clone(),
                kind: EconomicsPolicyKind::LexicographicSafetyFloor {
                    tier: floor.tier,
                    enforced_value: normalize_float(floor.enforced_value),
                    overrides_expected_cost_value: None,
                    rationale: floor.rationale.clone(),
                },
            });
        }

        Err(EconomicsRefusal::UndeclaredAsymmetricRisk {
            decision_id: input.decision_id.clone(),
        })
    }

    /// Derive a Bayes-optimal binary threshold `p* = C_FP / (C_FP + C_FN)`.
    ///
    /// If a stricter [`SafetyFloorOverride`] (`enforced_value < p*`, triggering
    /// protective intervention at a lower risk probability) is supplied, the
    /// lexicographic safety floor overrides the expected-cost optimum.
    pub fn bayes_binary(
        decision_id: impl Into<String>,
        false_positive_cost: f64,
        false_negative_cost: f64,
        safety_floor: Option<SafetyFloorOverride>,
    ) -> Result<Self, EconomicsRefusal> {
        let decision_id = decision_id.into();
        if decision_id.trim().is_empty() {
            return Err(EconomicsRefusal::EmptyIdentifier("decision_id"));
        }
        validate_positive_cost("false_positive_cost", false_positive_cost)?;
        validate_positive_cost("false_negative_cost", false_negative_cost)?;

        let p_star = normalized_ratio(false_positive_cost, false_negative_cost);

        if let Some(floor) = safety_floor {
            validate_safety_floor(&floor)?;
            if floor.enforced_value < p_star {
                return Ok(Self {
                    decision_id,
                    kind: EconomicsPolicyKind::LexicographicSafetyFloor {
                        tier: floor.tier,
                        enforced_value: normalize_float(floor.enforced_value),
                        overrides_expected_cost_value: Some(p_star),
                        rationale: floor.rationale,
                    },
                });
            }
        }

        Ok(Self {
            decision_id,
            kind: EconomicsPolicyKind::BayesOptimalThreshold {
                false_positive_cost: normalize_float(false_positive_cost),
                false_negative_cost: normalize_float(false_negative_cost),
                threshold: p_star,
            },
        })
    }

    /// Derive a Newsvendor optimal quantile `q* = C_u / (C_u + C_o)`.
    ///
    /// If a stricter [`SafetyFloorOverride`] (`enforced_value > q*`, demanding
    /// a higher service-level quantile) is supplied, the lexicographic safety
    /// floor overrides the expected-cost optimum.
    pub fn newsvendor(
        decision_id: impl Into<String>,
        underage_cost: f64,
        overage_cost: f64,
        safety_floor: Option<SafetyFloorOverride>,
    ) -> Result<Self, EconomicsRefusal> {
        let decision_id = decision_id.into();
        if decision_id.trim().is_empty() {
            return Err(EconomicsRefusal::EmptyIdentifier("decision_id"));
        }
        validate_positive_cost("underage_cost", underage_cost)?;
        validate_positive_cost("overage_cost", overage_cost)?;

        let q_star = normalized_ratio(underage_cost, overage_cost);

        if let Some(floor) = safety_floor {
            validate_safety_floor(&floor)?;
            if floor.enforced_value > q_star {
                return Ok(Self {
                    decision_id,
                    kind: EconomicsPolicyKind::LexicographicSafetyFloor {
                        tier: floor.tier,
                        enforced_value: normalize_float(floor.enforced_value),
                        overrides_expected_cost_value: Some(q_star),
                        rationale: floor.rationale,
                    },
                });
            }
        }

        Ok(Self {
            decision_id,
            kind: EconomicsPolicyKind::NewsvendorQuantile {
                underage_cost: normalize_float(underage_cost),
                overage_cost: normalize_float(overage_cost),
                critical_fractile: q_star,
            },
        })
    }

    /// Return the effective probability threshold or critical fractile enforced
    /// by this policy.
    #[must_use]
    pub const fn effective_value(&self) -> f64 {
        match self.kind {
            EconomicsPolicyKind::BayesOptimalThreshold { threshold, .. } => threshold,
            EconomicsPolicyKind::NewsvendorQuantile {
                critical_fractile, ..
            } => critical_fractile,
            EconomicsPolicyKind::LexicographicSafetyFloor { enforced_value, .. } => enforced_value,
        }
    }

    /// Serialize this policy into deterministic canonical [`JsonValue`].
    #[must_use]
    pub fn to_json(&self) -> JsonValue {
        let mut obj = BTreeMap::new();
        obj.insert(
            "decisionId".to_owned(),
            JsonValue::String(self.decision_id.clone()),
        );
        match &self.kind {
            EconomicsPolicyKind::BayesOptimalThreshold {
                false_positive_cost,
                false_negative_cost,
                threshold,
            } => {
                obj.insert(
                    "kind".to_owned(),
                    JsonValue::String("bayes_optimal_threshold".to_owned()),
                );
                obj.insert(
                    "falsePositiveCost".to_owned(),
                    JsonValue::Number(*false_positive_cost),
                );
                obj.insert(
                    "falseNegativeCost".to_owned(),
                    JsonValue::Number(*false_negative_cost),
                );
                obj.insert("threshold".to_owned(), JsonValue::Number(*threshold));
            }
            EconomicsPolicyKind::NewsvendorQuantile {
                underage_cost,
                overage_cost,
                critical_fractile,
            } => {
                obj.insert(
                    "kind".to_owned(),
                    JsonValue::String("newsvendor_quantile".to_owned()),
                );
                obj.insert("underageCost".to_owned(), JsonValue::Number(*underage_cost));
                obj.insert("overageCost".to_owned(), JsonValue::Number(*overage_cost));
                obj.insert(
                    "criticalFractile".to_owned(),
                    JsonValue::Number(*critical_fractile),
                );
            }
            EconomicsPolicyKind::LexicographicSafetyFloor {
                tier,
                enforced_value,
                overrides_expected_cost_value,
                rationale,
            } => {
                obj.insert(
                    "kind".to_owned(),
                    JsonValue::String("lexicographic_safety_floor".to_owned()),
                );
                obj.insert(
                    "tier".to_owned(),
                    JsonValue::String(tier.as_str().to_owned()),
                );
                obj.insert(
                    "enforcedValue".to_owned(),
                    JsonValue::Number(*enforced_value),
                );
                obj.insert(
                    "overridesExpectedCostValue".to_owned(),
                    overrides_expected_cost_value.map_or(JsonValue::Null, JsonValue::Number),
                );
                obj.insert("rationale".to_owned(), JsonValue::String(rationale.clone()));
            }
        }
        JsonValue::Object(obj)
    }
}

/// Compute `numerator / (numerator + other)`, scaling by `max(numerator, other)`
/// when the sum overflows `f64` (such as `1e308`) while preserving exact IEEE
/// ratios for finite sums.
fn normalized_ratio(numerator: f64, other: f64) -> f64 {
    let sum = numerator + other;
    if sum.is_finite() {
        return normalize_float(numerator / sum);
    }
    let scale = numerator.max(other);
    let a = numerator / scale;
    let b = other / scale;
    normalize_float(a / (a + b))
}

fn validate_positive_cost(field: &'static str, value: f64) -> Result<(), EconomicsRefusal> {
    if !value.is_finite() || value <= 0.0 {
        return Err(EconomicsRefusal::InvalidCost { field, value });
    }
    Ok(())
}

fn validate_safety_floor(floor: &SafetyFloorOverride) -> Result<(), EconomicsRefusal> {
    if !floor.tier.is_hard_non_compensatory() {
        return Err(EconomicsRefusal::InvalidSafetyFloorTier { tier: floor.tier });
    }
    if !floor.enforced_value.is_finite()
        || floor.enforced_value <= 0.0
        || floor.enforced_value >= 1.0
    {
        return Err(EconomicsRefusal::InvalidSafetyFloorValue {
            value: floor.enforced_value,
        });
    }
    if floor.rationale.trim().is_empty() {
        return Err(EconomicsRefusal::EmptyIdentifier("safety_floor.rationale"));
    }
    Ok(())
}
