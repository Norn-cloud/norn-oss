use microlp::{ComparisonOp, Constraint, OptimizationDirection, Problem, Solution};
use norn_cert::{
    BoundCertificate, CertBudget, CertGoal, Certificate, LinearInequality, Obligation,
};

const PRECISIONS: [u32; 4] = [20, 30, 10, 0];
const CLOSE: f64 = 1e-6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AtMost {
    pub(crate) terms: Vec<(usize, i64)>,
    pub(crate) bound: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Model {
    pub(crate) lower: Vec<i64>,
    pub(crate) upper: Vec<i64>,
    pub(crate) rows: Vec<AtMost>,
    pub(crate) cost: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Outcome {
    pub(crate) best: Option<Vec<i64>>,
    pub(crate) complete: bool,
}

struct Suggestion {
    point: Option<Vec<f64>>,
    weights: Vec<f64>,
}

struct Space {
    lower: Vec<i64>,
    upper: Vec<i64>,
}

fn float(value: i64) -> f64 {
    value.to_string().parse().unwrap_or(f64::NAN)
}

fn whole(value: f64) -> Option<i64> {
    format!("{value:.0}").parse().ok()
}

pub(crate) fn activity(terms: &[(usize, i64)], point: &[i64]) -> Option<i128> {
    terms.iter().try_fold(0_i128, |sum, &(index, factor)| {
        sum.checked_add(i128::from(factor).checked_mul(i128::from(*point.get(index)?))?)
    })
}

fn largest(values: impl Iterator<Item = i64>) -> f64 {
    values
        .map(|value| float(value).abs())
        .fold(0.0, f64::max)
        .max(1.0)
}

impl Model {
    pub(crate) fn value(&self, point: &[i64]) -> Option<i128> {
        self.cost
            .iter()
            .zip(point)
            .try_fold(0_i128, |sum, (&factor, &value)| {
                sum.checked_add(i128::from(factor).checked_mul(i128::from(value))?)
            })
    }

    fn admits(&self, point: &[i64]) -> bool {
        point.len() == self.lower.len()
            && point
                .iter()
                .zip(self.lower.iter().zip(&self.upper))
                .all(|(value, (lower, upper))| (lower..=upper).contains(&value))
            && self.rows.iter().all(|row| {
                activity(&row.terms, point).is_some_and(|used| used <= i128::from(row.bound))
            })
    }

    fn problem(&self, space: &Space, elastic: bool) -> (Problem, Vec<microlp::Variable>, f64) {
        let scale = if elastic {
            1.0
        } else {
            largest(self.cost.iter().copied())
        };
        let mut problem = Problem::new(OptimizationDirection::Minimize);
        let variables = self
            .cost
            .iter()
            .zip(space.lower.iter().zip(&space.upper))
            .map(|(&cost, (&lower, &upper))| {
                let cost = if elastic { 0.0 } else { float(cost) / scale };
                problem.add_var(cost, (float(lower), float(upper)))
            })
            .collect();
        (problem, variables, scale)
    }

    fn attach(
        &self,
        problem: &mut Problem,
        variables: &[microlp::Variable],
        elastic: bool,
    ) -> Vec<Option<(Constraint, f64)>> {
        self.rows
            .iter()
            .map(|row| {
                if row.terms.is_empty() {
                    return None;
                }
                let scale = largest(row.terms.iter().map(|&(_, factor)| factor));
                let mut terms = row
                    .terms
                    .iter()
                    .filter_map(|&(index, factor)| {
                        variables
                            .get(index)
                            .map(|&variable| (variable, float(factor) / scale))
                    })
                    .collect::<Vec<_>>();
                if elastic {
                    terms.push((problem.add_var(1.0, (0.0, f64::INFINITY)), -1.0));
                }
                let handle =
                    problem.add_constraint(terms, ComparisonOp::Le, float(row.bound) / scale);
                Some((handle, scale))
            })
            .collect()
    }

    fn solve(&self, space: &Space, elastic: bool) -> Option<(Vec<f64>, Vec<f64>)> {
        let (mut problem, variables, cost_scale) = self.problem(space, elastic);
        let handles = self.attach(&mut problem, &variables, elastic);
        let solution: Solution = problem.solve().ok()?.into_solution().ok()?;
        let point = variables
            .iter()
            .map(|&variable| solution.var_value(variable))
            .collect();
        let weights = handles
            .iter()
            .map(|handle| {
                handle.map_or(0.0, |(handle, scale)| {
                    solution
                        .dual(handle)
                        .map_or(0.0, |dual| (-dual * cost_scale / scale).max(0.0))
                })
            })
            .collect();
        Some((point, weights))
    }

    fn suggest(&self, space: &Space) -> Suggestion {
        if self
            .rows
            .iter()
            .any(|row| row.terms.is_empty() && row.bound < 0)
        {
            return Suggestion {
                point: None,
                weights: self
                    .rows
                    .iter()
                    .map(|row| {
                        if row.terms.is_empty() && row.bound < 0 {
                            1.0
                        } else {
                            0.0
                        }
                    })
                    .collect(),
            };
        }
        if let Some((point, weights)) = self.solve(space, false) {
            return Suggestion {
                point: Some(point),
                weights,
            };
        }
        Suggestion {
            point: None,
            weights: self
                .solve(space, true)
                .map(|(_, weights)| weights)
                .unwrap_or_default(),
        }
    }

    fn hypotheses(&self, space: &Space, below: Option<i64>) -> Option<Vec<LinearInequality>> {
        let width = self.cost.len();
        let mut out = Vec::new();
        for row in &self.rows {
            let mut coefficients = vec![0_i64; width];
            for &(index, factor) in &row.terms {
                let slot = coefficients.get_mut(index)?;
                *slot = slot.checked_sub(factor)?;
            }
            out.push(LinearInequality {
                coefficients,
                constant: row.bound,
            });
        }
        if let Some(below) = below {
            out.push(LinearInequality {
                coefficients: self
                    .cost
                    .iter()
                    .map(|cost| cost.checked_neg())
                    .collect::<Option<_>>()?,
                constant: below,
            });
        }
        for (bounds, sign) in [(&space.lower, 1_i64), (&space.upper, -1_i64)] {
            for (index, &bound) in bounds.iter().enumerate() {
                let mut coefficients = vec![0_i64; width];
                *coefficients.get_mut(index)? = sign;
                out.push(LinearInequality {
                    coefficients,
                    constant: bound.checked_mul(sign)?.checked_neg()?,
                });
            }
        }
        Some(out)
    }

    fn certificate(
        &self,
        weights: &[f64],
        below: Option<i64>,
        precision: u32,
    ) -> Option<Vec<String>> {
        let unit = 1_i64.checked_shl(precision)?;
        let scaled = weights
            .iter()
            .map(|weight| whole(weight * float(unit)))
            .collect::<Option<Vec<_>>>()?;
        if scaled.len() != self.rows.len() {
            return None;
        }
        let mut residual = self
            .cost
            .iter()
            .map(|&cost| below.map_or(Some(0), |_| i128::from(cost).checked_mul(i128::from(unit))))
            .collect::<Option<Vec<_>>>()?;
        for (row, &weight) in self.rows.iter().zip(&scaled) {
            for &(index, factor) in &row.terms {
                let slot = residual.get_mut(index)?;
                *slot = slot.checked_add(i128::from(factor).checked_mul(i128::from(weight))?)?;
            }
        }
        Some(
            scaled
                .iter()
                .map(ToString::to_string)
                .chain(below.map(|_| unit.to_string()))
                .chain(residual.iter().map(|value| (*value).max(0).to_string()))
                .chain(
                    residual
                        .iter()
                        .map(|value| value.min(&0).unsigned_abs().to_string()),
                )
                .collect(),
        )
    }

    fn closes(&self, space: &Space, weights: &[f64], below: Option<i64>) -> bool {
        let Some(inequalities) = self.hypotheses(space, below) else {
            return false;
        };
        let Ok(variables) = u32::try_from(self.cost.len()) else {
            return false;
        };
        let goal = CertGoal::new(
            [0; 32],
            [0; 32],
            1,
            1,
            Obligation::LinearInfeasible {
                variables,
                inequalities,
            },
        );
        PRECISIONS.iter().any(|&precision| {
            self.certificate(weights, below, precision)
                .is_some_and(|multipliers| {
                    norn_cert::verify(
                        &goal,
                        &BoundCertificate {
                            binding: goal.binding(),
                            certificate: Certificate::FarkasLra { multipliers },
                        },
                        &CertBudget::default(),
                    )
                    .is_ok()
                })
        })
    }

    pub(crate) fn search(&self, remaining: &mut u32) -> Outcome {
        let mut best: Option<(Vec<i64>, i128)> = None;
        let mut pending = vec![Space {
            lower: self.lower.clone(),
            upper: self.upper.clone(),
        }];
        while let Some(space) = pending.pop() {
            let Some(left) = remaining.checked_sub(1) else {
                return Outcome {
                    best: best.map(|(point, _)| point),
                    complete: false,
                };
            };
            *remaining = left;
            if space.lower == space.upper {
                self.offer(&space.lower, &mut best);
                continue;
            }
            let suggestion = self.suggest(&space);
            if let Some(point) = &suggestion.point {
                for rounded in roundings(point) {
                    self.offer(&rounded, &mut best);
                }
            }
            let below = match (&suggestion.point, &best) {
                (Some(_), Some((_, value))) => value
                    .checked_sub(1)
                    .and_then(|value| i64::try_from(value).ok()),
                (None, _) | (_, None) => None,
            };
            if self.closes(&space, &suggestion.weights, below) {
                continue;
            }
            let Some((far, near)) = split(&space, suggestion.point.as_deref()) else {
                return Outcome {
                    best: best.map(|(point, _)| point),
                    complete: false,
                };
            };
            pending.push(far);
            pending.push(near);
        }
        Outcome {
            best: best.map(|(point, _)| point),
            complete: true,
        }
    }

    fn offer(&self, point: &[i64], best: &mut Option<(Vec<i64>, i128)>) {
        if !self.admits(point) {
            return;
        }
        if let Some(value) = self.value(point)
            && best.as_ref().is_none_or(|(_, held)| value < *held)
        {
            *best = Some((point.to_vec(), value));
        }
    }
}

fn roundings(point: &[f64]) -> Vec<Vec<i64>> {
    [
        f64::round,
        |value: f64| (value + CLOSE).floor(),
        |value: f64| (value - CLOSE).ceil(),
    ]
    .iter()
    .filter_map(|round| point.iter().map(|&value| whole(round(value))).collect())
    .collect()
}

fn split(space: &Space, point: Option<&[f64]>) -> Option<(Space, Space)> {
    let open = |index: usize| -> Option<i64> {
        space
            .upper
            .get(index)?
            .checked_sub(*space.lower.get(index)?)
            .filter(|width| *width > 0)
    };
    let mut fractional: Option<(usize, f64)> = None;
    for (index, value) in point.unwrap_or_default().iter().enumerate() {
        let distance = (value - value.round()).abs();
        if distance > CLOSE
            && open(index).is_some()
            && fractional.is_none_or(|(_, held)| distance > held)
        {
            fractional = Some((index, distance));
        }
    }
    let widest = || {
        (0..space.lower.len())
            .filter_map(|index| open(index).map(|width| (width, std::cmp::Reverse(index))))
            .max()
            .map(|(_, index)| index.0)
    };
    let index = fractional.map(|(index, _)| index).or_else(widest)?;
    let (lower, upper) = (*space.lower.get(index)?, *space.upper.get(index)?);
    let middle = lower.checked_add(upper.checked_sub(lower)?.checked_div(2)?)?;
    let suggested = point.and_then(|point| point.get(index)).copied();
    let cut = suggested
        .and_then(|value| whole(value.floor()))
        .unwrap_or(middle)
        .clamp(lower, upper.checked_sub(1)?);
    let mut low = Space {
        lower: space.lower.clone(),
        upper: space.upper.clone(),
    };
    let mut high = Space {
        lower: space.lower.clone(),
        upper: space.upper.clone(),
    };
    *low.upper.get_mut(index)? = cut;
    *high.lower.get_mut(index)? = cut.checked_add(1)?;
    let prefers_high = suggested.is_some_and(|value| value - float(cut) > 0.5);
    Some(if prefers_high {
        (low, high)
    } else {
        (high, low)
    })
}

#[cfg(test)]
#[path = "../tests/search.rs"]
mod tests;
