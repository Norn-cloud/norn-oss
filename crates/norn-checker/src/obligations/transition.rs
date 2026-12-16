use std::collections::{BTreeMap, BTreeSet};

use super::explicit::{
    expr::{self, Compare, Node, Type},
    linear,
};
pub use super::finite::{Batch, Bounds};
use norn_ir::{ObjectTypeName, PropertyId, PropertyType};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssignmentOrigin {
    Input,
    Derivation(usize),
    DefaultAbsentInput,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Derivation {
    pub property: PropertyId,
    pub expression: Number,
    pub input_required: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScalarState {
    pub symbol: String,
    pub property: PropertyId,
    pub property_type: PropertyType,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FiniteInput {
    pub symbol: String,
    pub property: PropertyId,
    pub lower: i64,
    pub upper: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CreateRelation {
    pub law_artifact: String,
    pub writer_artifact: String,
    pub object_type: ObjectTypeName,
    pub identity: String,
    pub state: Vec<ScalarState>,
    pub inputs: Vec<FiniteInput>,
    pub absent_inputs: Vec<PropertyId>,
    pub derivations: Vec<Derivation>,
    pub origins: BTreeMap<String, AssignmentOrigin>,
    pub updates: Vec<(String, Number)>,
    pub guards: Vec<Predicate>,
    pub condition: Predicate,
    pub response: Predicate,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Bindings {
    slots: BTreeMap<String, usize>,
    names: Vec<String>,
    identity: BTreeMap<usize, linear::Affine>,
}

impl Bindings {
    pub(super) fn bind(names: BTreeSet<String>) -> Arc<Self> {
        let names: Vec<_> = names.into_iter().collect();
        let slots = names
            .iter()
            .cloned()
            .enumerate()
            .map(|(i, name)| (name, i))
            .collect();
        let identity = (0..names.len())
            .map(|slot| {
                (
                    slot,
                    linear::Affine {
                        constant: 0,
                        terms: BTreeMap::from([(slot, 1)]),
                    },
                )
            })
            .collect();
        Arc::new(Self {
            slots,
            names,
            identity,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Term {
    spelling: String,
    tree: Node,
    bindings: Arc<Bindings>,
}

impl Term {
    fn parse(spelling: &str, bindings: &Arc<Bindings>, ty: Type) -> Result<Self, String> {
        if spelling.len() > 4096 {
            return Err("finite expression budget".into());
        }
        let tree = expr::compile(spelling, &bindings.slots, ty)?;
        Ok(Self {
            spelling: spelling.to_owned(),
            tree,
            bindings: Arc::clone(bindings),
        })
    }

    fn arithmetic(&self, node: &Node, symbols: &BTreeSet<String>) -> Result<Affine, String> {
        if !self.bindings.names.iter().eq(symbols) {
            return Err("changed finite symbol domain".into());
        }
        let value = linear::affine(node, &self.bindings.identity)?;
        let mut coefficients = BTreeMap::new();
        for (slot, coefficient) in value.terms {
            let name = self
                .bindings
                .names
                .get(slot)
                .ok_or("unbound finite symbol")?;
            coefficients.insert(name.clone(), coefficient);
        }
        Ok(Affine {
            constant: value.constant,
            coefficients,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Number(Term);

impl Number {
    pub(super) fn parse(text: &str, names: &Arc<Bindings>) -> Result<Self, String> {
        Term::parse(text, names, Type::Int).map(Self)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0.spelling
    }

    fn project(&self, symbols: &BTreeSet<String>) -> Result<Affine, String> {
        self.0.arithmetic(&self.0.tree, symbols)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Predicate(Term);

impl Predicate {
    pub(super) fn parse(text: &str, names: &Arc<Bindings>) -> Result<Self, String> {
        Term::parse(text, names, Type::Bool).map(Self)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0.spelling
    }

    fn residual(&self, symbols: &BTreeSet<String>) -> Result<Affine, String> {
        let Node::Compare(Compare::Eq, left, right) = &self.0.tree else {
            return Err("one affine equality required".into());
        };
        self.0
            .arithmetic(left, symbols)?
            .combine(self.0.arithmetic(right, symbols)?, -1)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Affine {
    pub constant: i128,
    pub coefficients: BTreeMap<String, i128>,
}

impl Affine {
    pub(super) fn combine(mut self, rhs: Self, sign: i128) -> Result<Self, String> {
        self.constant = accumulate(self.constant, rhs.constant, sign)?;
        for (symbol, value) in rhs.coefficients {
            let value = accumulate(
                self.coefficients.get(&symbol).copied().unwrap_or(0),
                value,
                sign,
            )?;
            if value == 0 {
                self.coefficients.remove(&symbol);
            } else {
                self.coefficients.insert(symbol, value);
            }
        }
        Ok(self)
    }
}

fn accumulate(left: i128, right: i128, sign: i128) -> Result<i128, String> {
    left.checked_add(right.checked_mul(sign).ok_or("affine overflow")?)
        .ok_or_else(|| "affine overflow".into())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AffineRelation {
    pub deltas: Vec<(String, Result<Affine, String>)>,
    pub derivations: Vec<Result<Affine, String>>,
    pub law_equality: Result<Affine, String>,
}

#[must_use]
pub fn project(relation: &CreateRelation) -> AffineRelation {
    let inputs = relation
        .inputs
        .iter()
        .map(|input| input.symbol.clone())
        .collect();
    let state = relation
        .state
        .iter()
        .map(|field| field.symbol.clone())
        .collect();
    AffineRelation {
        deltas: relation
            .updates
            .iter()
            .map(|(symbol, expression)| (symbol.clone(), expression.project(&inputs)))
            .collect(),
        derivations: relation
            .derivations
            .iter()
            .map(|derivation| derivation.expression.project(&inputs))
            .collect(),
        law_equality: relation.response.residual(&state),
    }
}

pub fn affine(source: &str, symbols: &BTreeSet<String>) -> Result<Affine, String> {
    Number::parse(source, &Bindings::bind(symbols.clone()))?.project(symbols)
}

pub fn equality(source: &str, symbols: &BTreeSet<String>) -> Result<Affine, String> {
    Predicate::parse(source, &Bindings::bind(symbols.clone()))?.residual(symbols)
}
