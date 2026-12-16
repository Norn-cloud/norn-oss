#![doc = " Compatibility surface for the `Solver` trait and retired v1 agreement models."]

use std::collections::BTreeMap;

use norn_ir::v2::core::CoreProgram;

#[doc = " Largest decimal coefficient (`2^96 - 1`)."]
pub const ENGINE_LIMIT: i128 = 79_228_162_514_264_337_593_543_950_335;
#[doc = " Largest signed 64-bit integer value."]
pub const INTEGER_LIMIT: i128 = 9_223_372_036_854_775_807;

#[doc = " SMT solver interface implemented by [`super::prove::LinearSolver`]."]
pub trait Solver {
    #[doc = " Run one SMT-LIB script and return its raw answer (`\"sat\"`, `\"unsat\"`, `\"unknown\"`)."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns an error string when the script cannot be solved."]
    fn run(&mut self, script: &str) -> Result<String, String>;
}

#[doc = " The value contract of one field an expression reads."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Field {
    pub scale: u32,
    pub limit: i128,
}

impl Field {
    #[must_use]
    pub const fn decimal(scale: u32) -> Self {
        Self {
            scale,
            limit: ENGINE_LIMIT,
        }
    }

    #[must_use]
    pub const fn integer() -> Self {
        Self {
            scale: 0,
            limit: INTEGER_LIMIT,
        }
    }
}

#[doc = " Concrete assignment of scaled integer values to symbols."]
pub type Point = BTreeMap<String, i128>;

#[doc = " Value returned by evaluating a modelled expression at a point."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Modelled {
    Bool(bool),
    Number(i128),
}

#[doc = " Compatibility model handle retained for `norn-kernel/src/agreement_replay.rs` until Wave C2b."]
#[derive(Debug, Clone)]
pub struct Model {
    pub root: String,
    pub symbols: BTreeMap<String, (String, Field)>,
}

impl Model {
    #[must_use]
    pub const fn value(&self, _point: &Point) -> Option<Modelled> {
        None
    }
}

#[doc = " # Errors"]
#[doc = " Fails closed because legacy v1 agreement modeling is retired."]
pub fn model(_program: &CoreProgram, _fields: &BTreeMap<String, Field>) -> Result<Model, String> {
    Err("legacy v1 agreement model is retired".to_owned())
}

#[doc = " Kind of rule graded by `GRADE-1`."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RuleKind {
    Law,
    Invariant,
    Guard,
    Precondition,
    Norm,
    Decision,
}

impl RuleKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Law => "law",
            Self::Invariant => "invariant",
            Self::Guard => "guard",
            Self::Precondition => "precondition",
            Self::Norm => "norm",
            Self::Decision => "decision",
        }
    }
}
