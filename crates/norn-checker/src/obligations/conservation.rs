#![doc = " Compatibility surface for exact-rational conservation checks (`norn-cell`, `norn-kernel`)."]

use std::collections::BTreeMap;

use norn_ir::{ActionRoot, UnitRef};

pub use crate::exact_rational::Rational;

#[doc = " One coordinate of a conserved functional."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Coordinate {
    pub id: String,
    pub scope: BTreeMap<String, String>,
    pub unit: UnitRef,
    pub weight: Rational,
    pub cell: Option<Cell>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Cell {
    pub object_type: String,
    pub root: String,
    pub member: String,
    pub key: CellKey,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum CellKey {
    Fixed(String),
    Input(String),
    Computed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delta {
    Affine(Vec<Vec<Rational>>),
    Unknown(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Writer {
    pub id: String,
    pub delta: Delta,
    pub assigns: Vec<String>,
    pub source: WriterSource,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriterSource {
    Unbound,
    Action(BoundAction),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundAction {
    action_id: String,
}

impl BoundAction {
    #[must_use]
    pub fn of(action: &ActionRoot) -> Self {
        Self {
            action_id: action.action_id.clone(),
        }
    }

    #[must_use]
    pub fn action_id(&self) -> &str {
        &self.action_id
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstalledActions;

impl InstalledActions {
    #[must_use]
    pub fn none() -> Self {
        Self
    }

    #[doc = " # Errors"]
    #[doc = " Never fails in compatibility mode."]
    pub fn from_canonical_set(_canonical_set: &str) -> Result<Self, Failure> {
        Ok(Self)
    }
}

#[doc = " Why a conservation check failed or could not be established."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    Malformed,
    Unbalanced {
        writer: String,
        coordinate: String,
        column: usize,
        residual: Rational,
    },
    Aliased {
        writer: String,
        detail: String,
    },
    Unknown(String),
}

#[doc = " Certification result for a compiled ledger pack."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerPackCertification {
    pub pack_id: String,
    pub templates_checked: usize,
}

#[doc = " Check exact conservation over coordinates and writers."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Fails closed with [`Failure::Unknown`] because legacy conservation solver is retired."]
pub fn check(
    _coordinates: &[Coordinate],
    _writers: &[Writer],
    _weights: &[Rational],
    _installed: &InstalledActions,
) -> Result<(), Failure> {
    Err(Failure::Unknown(
        "legacy conservation checker is retired".to_owned(),
    ))
}

#[doc = " Certify a compiled ledger pack (compatibility shim for `quantity_ledger/boundary.rs`)."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Fails closed with [`Failure::Unknown`]."]
pub fn certify_ledger_pack(
    _pack: &crate::quantity_ledger::CompiledLedgerPack,
) -> Result<LedgerPackCertification, Failure> {
    Err(Failure::Unknown(
        "legacy ledger conservation certification is retired".to_owned(),
    ))
}

pub mod discovery {
    use super::{Coordinate, Failure, Rational, Writer};

    #[doc = " # Errors"]
    #[doc = " Fails closed with [`Failure::Unknown`]."]
    pub fn discover(
        _coordinates: &[Coordinate],
        _writers: &[Writer],
        _anchors: &[Option<Rational>],
    ) -> Result<Vec<Rational>, Failure> {
        Err(Failure::Unknown(
            "legacy conservation discovery is retired".to_owned(),
        ))
    }
}
