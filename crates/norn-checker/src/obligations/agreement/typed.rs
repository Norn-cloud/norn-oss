//! Direct, bounded Core-to-affine projection and evaluation of the same program.
use super::{
    Affine, Comparison, Field, MAX_SYMBOLS, Mismatch, Model, Modelled, Operator, Report, Shape,
    finite, model,
};
use crate::lifecycle_guard::{self, Predicate as P};
use norn_ir::v2::core::CoreProgram;
use std::collections::{BTreeMap, BTreeSet};

/// The input that agreement evaluates for a rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuleExpression {
    /// A standalone law or precondition.
    Source(String),
    /// A typed invariant or lifecycle guard.
    Program(Box<CoreProgram>),
}

impl RuleExpression {
    pub(crate) fn model(&self, fields: &BTreeMap<String, Field>) -> Result<Model, String> {
        let program = match self {
            Self::Source(text) => return model(text, fields),
            Self::Program(program) => program,
        };
        let names: BTreeSet<_> = program
            .read_paths()
            .into_iter()
            .map(|path| path.property.0)
            .collect();
        if names.len() > MAX_SYMBOLS {
            return Err("expression reads too many fields".into());
        }
        let mut symbols = BTreeMap::new();
        let mut by_name = BTreeMap::new();
        let mut scale = None;
        for (index, name) in names.into_iter().enumerate() {
            let field = *fields
                .get(&name)
                .ok_or("a Core read has no numeric contract")?;
            if *scale.get_or_insert(field.scale) != field.scale {
                return Err("mixed scales are unsupported".into());
            }
            let symbol = format!("s{index}");
            by_name.insert(name.clone(), symbol.clone());
            symbols.insert(symbol, (name, field));
        }
        let scale = scale.unwrap_or(0);
        let shape = Shape::Predicate(core_comparisons(program, scale, |name| {
            let symbol = by_name.get(name).ok_or("missing field")?;
            Ok(Affine {
                constant: 0,
                coefficients: BTreeMap::from([(symbol.clone(), 1)]),
            })
        })?);
        Ok(Model {
            source: self.clone(),
            root: "self".to_owned(),
            scale,
            symbols,
            shape,
        })
    }
}

pub(crate) fn operand(
    node: &P,
    scale: u32,
    field: &impl Fn(&str) -> Result<Affine, String>,
) -> Result<Affine, String> {
    let literal = match node {
        P::Read(path) if path.alias == "self" && path.hops.is_empty() => {
            return field(path.property.as_str());
        }
        P::Add(a, b) | P::Sub(a, b) => {
            return operand(a, scale, field)?.combine(
                operand(b, scale, field)?,
                if matches!(node, P::Sub(..)) { -1 } else { 1 },
            );
        }
        P::Decimal(value) => finite::scaled(value, scale)?,
        P::Int(value) => finite::scaled(&value.to_string(), scale)?,
        P::Bool(_)
        | P::Read(_)
        | P::Not(_)
        | P::And(..)
        | P::Or(..)
        | P::Eq(..)
        | P::Ne(..)
        | P::Lt(..)
        | P::Le(..)
        | P::Gt(..)
        | P::Ge(..)
        | P::Text(_)
        | P::Enum(_)
        | P::None => return Err("unsupported Core affine operand".into()),
    };
    Ok(Affine {
        constant: i128::from(literal),
        ..Affine::default()
    })
}

pub(crate) fn core_comparisons(
    program: &CoreProgram,
    scale: u32,
    field: impl Fn(&str) -> Result<Affine, String>,
) -> Result<Vec<Comparison>, String> {
    lifecycle_guard::admit(program)?;
    let root = lifecycle_guard::predicate(program).ok_or("unsupported Core predicate")?;
    let mut pending = vec![&root];
    let mut terms = Vec::new();
    while let Some(node) = pending.pop() {
        let (operator, left, right) = match node {
            P::And(a, b) => {
                pending.push(b);
                pending.push(a);
                continue;
            }
            P::Eq(a, b) => (Operator::Eq, a, b),
            P::Ne(a, b) => (Operator::Ne, a, b),
            P::Le(a, b) => (Operator::Le, a, b),
            P::Lt(a, b) => (Operator::Lt, a, b),
            P::Ge(a, b) => (Operator::Ge, a, b),
            P::Gt(a, b) => (Operator::Gt, a, b),
            P::Bool(_)
            | P::Read(_)
            | P::Add(..)
            | P::Sub(..)
            | P::Not(_)
            | P::Or(..)
            | P::Int(_)
            | P::Decimal(_)
            | P::Text(_)
            | P::Enum(_)
            | P::None => return Err("Core model requires a conjunction of comparisons".into()),
        };

        terms.push(Comparison {
            operator,
            left: operand(left, scale, &field)?,
            right: operand(right, scale, &field)?,
        });
    }
    Ok(terms)
}

impl Report {
    pub(super) fn run_core(
        &mut self,
        core: &norn_core::AdmittedCore,
        input: BTreeMap<String, String>,
        expected: Modelled,
    ) -> bool {
        let Some(row) = input
            .iter()
            .map(|(key, value)| {
                Some((
                    key.clone(),
                    norn_ir::RuntimeValue::from_json_text(value).ok()?,
                ))
            })
            .collect::<Option<norn_ir::RuntimeObject>>()
        else {
            self.outside = self.outside.saturating_add(1);
            return false;
        };
        let mut budget = core.report().cost_bound;
        let result = lifecycle_guard::evaluate_admitted_runtime_row(core, &row, &mut budget);
        self.points = self.points.saturating_add(1);
        if matches!((&result,expected),(Ok(actual), Modelled::Bool(want)) if *actual==want) {
            self.agreed = self.agreed.saturating_add(1);
        } else {
            self.mismatches.push(Mismatch {
                input,
                evaluator: "core",
                model: format!("{expected:?}"),
                answer: format!("{result:?}"),
            });
        }
        true
    }
}
