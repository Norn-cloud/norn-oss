//! Cooperative v2 admission context: admits each program once and feeds its facts to [`summarize`].

use std::collections::BTreeMap;
use std::fmt;

use norn_core::{Abs, AdmittedCore, CheckError, CoreEnv, Totality, admit_core};
use norn_ir::v2::core::{CoreProgram, ReadPath, RulePayloadV3, TotalityReport, TrapSite};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::label::{ImplicitRead, LabelSet};

use super::lattice::LabelCatalog;
use super::summary::{DeclassifyGuard, SummaryInput, SummaryReport, WriteTarget, summarize};

/// Why a v2 program has no admitted facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmissionRefusal {
    /// Core admission refused the typed program.
    Core(CheckError),
}

impl fmt::Display for AdmissionRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Core(err) => write!(f, "core admission: {err}"),
        }
    }
}

impl std::error::Error for AdmissionRefusal {}

/// What an action adds to its program's summary.
#[derive(Debug, Clone, Copy)]
pub struct ActionFlows<'a> {
    pub preconditions: &'a [ValueId],
    pub identity: &'a [ValueId],
    pub writes: &'a [WriteTarget],
    pub governing: &'a [ImplicitRead],
    pub declassify: DeclassifyGuard<'a>,
    pub schema: &'a BTreeMap<ReadPath, LabelSet>,
}

/// One admitted v2 program and the facts its checks share.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramFacts {
    admitted: AdmittedCore,
    totality: TotalityReport,
    escapes_output: bool,
}

impl ProgramFacts {
    /// Admit `program` once under `env`.
    ///
    /// # Errors
    /// [`AdmissionRefusal::Core`] when admission refuses it.
    pub fn admit(program: CoreProgram, env: &CoreEnv) -> Result<Self, AdmissionRefusal> {
        admit_core(program, env)
            .map(|admitted| Self {
                totality: admitted.report().clone(),
                admitted,
                escapes_output: false,
            })
            .map_err(AdmissionRefusal::Core)
    }

    /// Admit a v3 rule payload, marking any result escaping `payload.output` as a trap.
    ///
    /// # Errors
    /// [`AdmissionRefusal::Core`] for mismatched inputs or a refused program.
    pub fn admit_rule(payload: &RulePayloadV3, env: &CoreEnv) -> Result<Self, AdmissionRefusal> {
        payload.check_params().map_err(|error| {
            AdmissionRefusal::Core(CheckError {
                at: None,
                code: norn_core::ErrorCode::UnknownParam,
                detail: error.to_string(),
            })
        })?;
        let output = &payload.output;
        let mut facts = Self::admit(payload.program.clone(), env)?;
        facts.escapes_output =
            !Abs::of(output).is_ok_and(|out| within(facts.admitted.range(), &out));
        let at = facts.admitted.program().body.result;
        facts.totality.traps.extend(
            facts
                .admitted
                .range()
                .narrowing(output)
                .into_iter()
                .map(|kind| TrapSite { at, kind }),
        );
        Ok(facts)
    }

    /// Whether the inferred result range may leave `payload.output`.
    #[must_use]
    pub const fn escapes_output(&self) -> bool {
        self.escapes_output
    }

    /// The admitted program and its analysis.
    #[must_use]
    pub const fn admitted(&self) -> &AdmittedCore {
        &self.admitted
    }

    /// Whether the program can neither trap, leave its declared output nor exceed fuel.
    #[must_use]
    pub fn total(&self) -> bool {
        self.totality.traps.is_empty() && !self.escapes_output && !self.over_budget()
    }

    /// Whether the static fuel bound exceeds the budget.
    #[must_use]
    pub fn over_budget(&self) -> bool {
        match self.admitted.totality() {
            Totality::Total => false,
            Totality::Fallible { over_budget, .. } => over_budget,
        }
    }

    /// The information-flow summary of this program with `flows`.
    #[must_use]
    pub fn summarize(&self, catalog: &LabelCatalog, flows: &ActionFlows<'_>) -> SummaryReport {
        let mut preconditions = flows.preconditions.to_vec();
        if self.escapes_output {
            preconditions.push(self.admitted.program().body.result);
        }
        summarize(
            catalog,
            &SummaryInput {
                program: self.admitted.program(),
                totality: &self.totality,
                matches: self.admitted.match_reports(),
                preconditions: &preconditions,
                identity: flows.identity,
                writes: flows.writes,
                governing: flows.governing,
                declassify: flows.declassify,
                schema: flows.schema,
                fuel_over_budget: self.over_budget(),
            },
        )
    }
}

fn within(range: &Abs, target: &Abs) -> bool {
    match (range, target) {
        (Abs::Bool, Abs::Bool)
        | (Abs::Currency, Abs::Currency)
        | (Abs::Instant, Abs::Instant)
        | (Abs::Duration, Abs::Duration)
        | (Abs::Json, Abs::Json) => true,
        (Abs::Int { lo, hi }, Abs::Int { lo: tlo, hi: thi }) => tlo <= lo && hi <= thi,
        (
            Abs::Dec { scale, lo, hi, .. },
            Abs::Dec {
                scale: ts,
                lo: tlo,
                hi: thi,
                ..
            },
        ) => scale == ts && tlo <= lo && hi <= thi,
        (Abs::Text { max_bytes }, Abs::Text { max_bytes: tmax }) => max_bytes <= tmax,
        (Abs::Enum(v), Abs::Enum(tv)) => v.is_subset(tv),
        (Abs::Enum(v), Abs::Text { max_bytes }) => v
            .iter()
            .all(|s| u32::try_from(s.len()).is_ok_and(|n| n <= *max_bytes)),
        (Abs::Date { lo, hi }, Abs::Date { lo: tlo, hi: thi }) => tlo <= lo && hi <= thi,
        (
            Abs::Opt { may_none, inner },
            Abs::Opt {
                may_none: tn,
                inner: ti,
            },
        ) => (!may_none || *tn) && within(inner, ti),
        (
            Abs::List { max_len, elem },
            Abs::List {
                max_len: tl,
                elem: te,
            },
        ) => max_len <= tl && within(elem, te),
        (Abs::Record(m), Abs::Record(tm)) => {
            m.keys().eq(tm.keys()) && m.values().zip(tm.values()).all(|(a, b)| within(a, b))
        }
        _ => false,
    }
}
