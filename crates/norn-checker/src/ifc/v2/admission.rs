//! The cooperative v2 admission context.
//!
//! Each rule or action core program is admitted exactly once by `norn-core`
//! ([`admit_core`]), which delegates its match tables to the single match
//! authority (`norn-match`) over the scrutinee ranges it infers. The
//! resulting [`ProgramFacts`] are the one source every v2 check reads: the
//! totality report and match reports feed [`summarize`] directly, so a
//! derive admission proved total never joins `commit_pc`, a match that may
//! find no arm does, and a program whose static fuel bound exceeds its
//! budget joins every value it reaches.
//!
//! A `RuleIR` v3 payload is admitted from its structured `program`; a payload
//! carrying only a ZEN `body` is lowered from the row subset reading its
//! parameters as `input.<name>`, and anything else fails closed.

use std::collections::BTreeMap;
use std::fmt;

use norn_core::{AdmittedCore, CheckError, CoreEnv, Totality, admit_core};
use norn_expr::lower_core::{Unsupported, lower_core_source};
use norn_ir::v2::core::{CoreProgram, ReadPath, RulePayloadV3, TotalityReport, TrapSite};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::label::{ImplicitRead, LabelSet};
use norn_ir::v2::ty::CoreType;

use super::lattice::LabelCatalog;
use super::summary::{DeclassifyGuard, SummaryInput, SummaryReport, WriteTarget, summarize};

/// The slice alias a ZEN rule body reads its parameters through.
pub const RULE_INPUT_ALIAS: &str = "input";

/// Why a v2 program has no admitted facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmissionRefusal {
    /// A `RuleIR` v3 payload with neither a structured program nor a body.
    NoProgram,
    /// The ZEN body is outside the lowerable fragment.
    Lowering(Unsupported),
    /// Core admission refused the program.
    Core(CheckError),
}

impl fmt::Display for AdmissionRefusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoProgram => formatter.write_str("v3 rule has neither program nor body"),
            Self::Lowering(error) => write!(formatter, "v3 rule body: {error}"),
            Self::Core(error) => write!(formatter, "core admission: {error}"),
        }
    }
}

impl std::error::Error for AdmissionRefusal {}

/// What an action adds to its program's summary: the values it refuses on
/// and that fix its write set, its writes, the kernel reads that govern it,
/// its declassification guard and the schema labels of its reads.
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
}

impl ProgramFacts {
    /// Admit `program` once under `env`.
    ///
    /// # Errors
    ///
    /// [`AdmissionRefusal::Core`] when admission refuses it.
    pub fn admit(program: CoreProgram, env: &CoreEnv) -> Result<Self, AdmissionRefusal> {
        admit_core(program, env)
            .map(|admitted| Self {
                totality: admitted.report().clone(),
                admitted,
            })
            .map_err(AdmissionRefusal::Core)
    }

    /// Admit a `RuleIR` v3 payload: its structured program, else its lowered
    /// ZEN body.
    ///
    /// # Errors
    ///
    /// [`AdmissionRefusal::NoProgram`] with neither, [`AdmissionRefusal::Lowering`]
    /// for a body outside the fragment, or [`AdmissionRefusal::Core`].
    pub fn admit_rule(payload: &RulePayloadV3, env: &CoreEnv) -> Result<Self, AdmissionRefusal> {
        let program = match (&payload.program, &payload.body) {
            (Some(program), _) => program.clone(),
            (None, Some(body)) => {
                lower_core_source(body.as_str(), RULE_INPUT_ALIAS, &payload.params)
                    .map_err(AdmissionRefusal::Lowering)?
                    .program
            }
            (None, None) => return Err(AdmissionRefusal::NoProgram),
        };
        Self::admit_output(program, &payload.output, env)
    }

    /// Admit `program` as a rule whose result narrows to `output`: a result
    /// range that does not fit `output` is an out-of-range trap at the result.
    ///
    /// # Errors
    ///
    /// [`AdmissionRefusal::Core`] when admission refuses it.
    pub fn admit_output(
        program: CoreProgram,
        output: &CoreType,
        env: &CoreEnv,
    ) -> Result<Self, AdmissionRefusal> {
        let mut facts = Self::admit(program, env)?;
        let at = facts.admitted.program().body.result;
        let narrowed = facts.admitted.range().narrowing(output);
        facts
            .totality
            .traps
            .extend(narrowed.into_iter().map(|kind| TrapSite { at, kind }));
        Ok(facts)
    }

    /// The admitted program and its analysis.
    #[must_use]
    pub const fn admitted(&self) -> &AdmittedCore {
        &self.admitted
    }

    /// Whether the static fuel bound exceeds the budget.
    #[must_use]
    pub fn over_budget(&self) -> bool {
        match self.admitted.totality() {
            Totality::Total => false,
            Totality::Fallible { over_budget, .. } => over_budget,
        }
    }

    /// The information-flow summary of this program with `flows`, read
    /// from the shared admission facts.
    #[must_use]
    pub fn summarize(&self, catalog: &LabelCatalog, flows: &ActionFlows<'_>) -> SummaryReport {
        let input = SummaryInput {
            program: self.admitted.program(),
            totality: &self.totality,
            matches: self.admitted.match_reports(),
            preconditions: flows.preconditions,
            identity: flows.identity,
            writes: flows.writes,
            governing: flows.governing,
            declassify: flows.declassify,
            schema: flows.schema,
            fuel_over_budget: self.over_budget(),
        };
        summarize(catalog, &input)
    }
}

#[cfg(test)]
#[rustfmt::skip]
mod tests {
    use std::collections::BTreeMap;
    use norn_core::CoreEnv;
    use serde_json::{from_value, json};
    use super::{ActionFlows, DeclassifyGuard, ProgramFacts};
    use crate::ifc::v2::lattice::LabelCatalog;

    #[test]
    fn blind_cashier_variance_spills_the_expected_count_only_when_it_can_trap() {
        let int = |lo: i64, hi: i64| json!({ "kind": "int", "lo": lo, "hi": hi });
        let read = |p: &str| json!({ "kind": "read", "path": { "alias": "till", "property": p } });
        for (variance, spills) in [(int(-1_000_000, 1_000_000), false), (int(-9, 9), true)] {
            let lets = json!([{ "id": 0, "ty": int(0, 1_000_000), "op": read("counted") }, { "id": 1, "ty": int(0, 1_000_000), "op": read("expected") },
                { "id": 2, "ty": variance, "op": { "kind": "bin", "fun": "sub", "lhs": 0, "rhs": 1 } }]);
            let program = from_value(json!({ "params": [], "body": { "lets": lets, "result": 2 } })).expect("program");
            let facts = ProgramFacts::admit(program, &CoreEnv { budget: 1_000, ..CoreEnv::default() }).expect("admits");
            let schema = BTreeMap::new();
            let flows = ActionFlows { preconditions: &[], identity: &[], writes: &[], governing: &[], declassify: DeclassifyGuard::default(), schema: &schema };
            let pc = serde_json::to_string(&facts.summarize(&LabelCatalog::new(&[]), &flows).summary.commit_pc).expect("json");
            assert_eq!(pc.contains("expected"), spills, "{pc}");
        }
    }
}
