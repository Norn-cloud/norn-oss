use std::collections::BTreeMap;

use norn_ir::v2::core::CoreProgram;

pub const ENGINE_LIMIT: i128 = 79_228_162_514_264_337_593_543_950_335;
pub const INTEGER_LIMIT: i128 = 9_223_372_036_854_775_807;

pub trait Solver {
    fn run(&mut self, script: &str) -> Result<String, String>;
}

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

pub type Point = BTreeMap<String, i128>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Modelled {
    Bool(bool),
    Number(i128),
}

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

pub fn model(_program: &CoreProgram, _fields: &BTreeMap<String, Field>) -> Result<Model, String> {
    Err("legacy v1 agreement model is retired".to_owned())
}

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
