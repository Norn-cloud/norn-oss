#![doc = " PROOF-TRANSITION-1: exact affine views of the checker-owned relation."]
#![doc = ""]
#![doc = " This consumes the same normalized expressions as Quint, never declarations"]
#![doc = " or emitted solver text. Integers are coefficients in the retained common"]
#![doc = " scale/unit, not floating point. All finite input/presence assumptions remain"]
#![doc = " on the relation; these views supply neither writer closure nor proof authority."]

use std::collections::{BTreeMap, BTreeSet};

use super::explicit::{
    expr::{self, Compare, Node, Type},
    linear,
};
pub use super::finite::{Batch, Bounds};
use norn_ir::{ObjectTypeName, PropertyId, PropertyType};
use std::sync::Arc;

#[doc = " Where the final stored value came from; never an implicit universal claim."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssignmentOrigin {
    Input,
    Derivation(usize),
    DefaultAbsentInput,
}

#[doc = " One numeric derivation in the finite checker profile."]
#[derive(Debug, Clone, PartialEq)]
pub struct Derivation {
    pub property: PropertyId,
    pub expression: Number,
    pub input_required: bool,
}

#[doc = " One stored numeric coefficient, interpreted by its effective declaration."]
#[derive(Debug, Clone, PartialEq)]
pub struct ScalarState {
    pub symbol: String,
    pub property: PropertyId,
    pub property_type: PropertyType,
}

#[doc = " Inclusive finite coefficient domain for one writer input."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FiniteInput {
    pub symbol: String,
    pub property: PropertyId,
    pub lower: i64,
    pub upper: i64,
}

#[doc = " Finite empty-to-singleton creation and its pointwise law interpretation."]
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

#[doc = " One immutable slot layout for all expressions over a single domain."]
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

#[doc = " Keep normalized spelling for byte-exact solver emission only. Slot names"]
#[doc = " belong to the checked tree and cannot be rebound by changing the relation."]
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

#[doc = " A checked integer expression in the common coefficient scale."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Number(Term);

impl Number {
    pub(super) fn parse(text: &str, names: &Arc<Bindings>) -> Result<Self, String> {
        Term::parse(text, names, Type::Int).map(Self)
    }

    #[doc = " Normalized backend spelling."]
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0.spelling
    }

    fn project(&self, symbols: &BTreeSet<String>) -> Result<Affine, String> {
        self.0.arithmetic(&self.0.tree, symbols)
    }
}

#[doc = " A checked Boolean guard, law condition or response."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Predicate(Term);

impl Predicate {
    pub(super) fn parse(text: &str, names: &Arc<Bindings>) -> Result<Self, String> {
        Term::parse(text, names, Type::Bool).map(Self)
    }

    #[doc = " Normalized backend spelling."]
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

#[doc = " An exact integer constant plus a sorted map of symbolic integer coefficients."]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Affine {
    #[doc = " Constant in the relation's scaled integer interpretation."]
    pub constant: i128,
    #[doc = " Dimensionless coefficients keyed by retained state/input symbols."]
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

#[doc = " Arithmetic views only; each unsupported part has its own Unknown reason."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AffineRelation {
    #[doc = " Empty-to-created per-property delta; the absent numeric pre-state is zero."]
    pub deltas: Vec<(String, Result<Affine, String>)>,
    #[doc = " Ordered derivation values, with targets and input requirements on the relation."]
    pub derivations: Vec<Result<Affine, String>>,
    #[doc = " Left minus right of one equality, interpreted as equal to zero."]
    #[doc = " Guards and the law condition are not discharged or erased by this view."]
    pub law_equality: Result<Affine, String>,
}

#[doc = " Project already lowered relations; finite coverage is never generalized."]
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

#[doc = " Parse only normalized additive arithmetic over explicitly retained symbols."]
#[doc = " # Errors"]
#[doc = " Unsupported syntax, unknown symbols, budget exhaustion or overflow is Unknown."]
pub fn affine(source: &str, symbols: &BTreeSet<String>) -> Result<Affine, String> {
    Number::parse(source, &Bindings::bind(symbols.clone()))?.project(symbols)
}

#[doc = " Return the exact residual of a single affine equality."]
#[doc = " # Errors"]
#[doc = " Non-equality/Boolean predicates remain Unknown, rather than losing conjuncts."]
pub fn equality(source: &str, symbols: &BTreeSet<String>) -> Result<Affine, String> {
    Predicate::parse(source, &Bindings::bind(symbols.clone()))?.residual(symbols)
}
