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
//! parameters as `input.<name>`, and anything else fails closed. When the
//! inferred result range is not within the payload's declared `output`, the
//! commit refuses `core.out_of_range` after clearance on some input, so the
//! result's observed label joins `commit_pc` like a precondition: a marked
//! value can never be binary-searched through that refusal.

use std::collections::BTreeMap;
use std::fmt;

use norn_core::{Abs, AdmittedCore, CheckError, CoreEnv, Totality, admit_core};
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
    escapes_output: bool,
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
                escapes_output: false,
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
        facts.escapes_output =
            !Abs::of(output).is_ok_and(|out| within(facts.admitted.range(), &out));
        let at = facts.admitted.program().body.result;
        let narrowed = facts.admitted.range().narrowing(output);
        facts
            .totality
            .traps
            .extend(narrowed.into_iter().map(|kind| TrapSite { at, kind }));
        Ok(facts)
    }

    /// Whether some value of the inferred result range is outside the
    /// payload's declared `output`, so the commit may refuse `core.out_of_range`.
    #[must_use]
    pub const fn escapes_output(&self) -> bool {
        self.escapes_output
    }

    /// The admitted program and its analysis.
    #[must_use]
    pub const fn admitted(&self) -> &AdmittedCore {
        &self.admitted
    }

    /// Whether the program can neither trap, leave its declared output nor
    /// run out of fuel, so it yields a value on every admitted input.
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

    /// The information-flow summary of this program with `flows`, read
    /// from the shared admission facts.
    #[must_use]
    pub fn summarize(&self, catalog: &LabelCatalog, flows: &ActionFlows<'_>) -> SummaryReport {
        let mut preconditions = flows.preconditions.to_vec();
        if self.escapes_output {
            preconditions.push(self.admitted.program().body.result);
        }
        let input = SummaryInput {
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
        };
        summarize(catalog, &input)
    }
}

/// Whether every value `range` admits is one `target` admits, per [`Abs::contains`].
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
                scale: tscale,
                lo: tlo,
                hi: thi,
                ..
            },
        ) => scale == tscale && tlo <= lo && hi <= thi,
        (Abs::Text { max_bytes }, Abs::Text { max_bytes: tmax }) => max_bytes <= tmax,
        (Abs::Enum(values), Abs::Enum(tvalues)) => values.is_subset(tvalues),
        (Abs::Enum(values), Abs::Text { max_bytes }) => values
            .iter()
            .all(|value| u32::try_from(value.len()).is_ok_and(|len| len <= *max_bytes)),
        (Abs::Date { lo, hi }, Abs::Date { lo: tlo, hi: thi }) => tlo <= lo && hi <= thi,
        (
            Abs::Opt { may_none, inner },
            Abs::Opt {
                may_none: tnone,
                inner: tinner,
            },
        ) => (!may_none || *tnone) && within(inner, tinner),
        (
            Abs::List { max_len, elem },
            Abs::List {
                max_len: tlen,
                elem: telem,
            },
        ) => max_len <= tlen && within(elem, telem),
        (Abs::Record(members), Abs::Record(tmembers)) => {
            members.keys().eq(tmembers.keys())
                && members
                    .values()
                    .zip(tmembers.values())
                    .all(|(member, tmember)| within(member, tmember))
        }
        _ => false,
    }
}

#[cfg(test)] #[rustfmt::skip] mod tests {
    use std::collections::BTreeMap; use norn_core::CoreEnv; use serde_json::{from_value, json};
    use super::{ActionFlows, DeclassifyGuard, ProgramFacts}; use crate::ifc::v2::lattice::LabelCatalog;
    #[test]
    fn marked_sources_join_commit_pc_when_a_program_can_trap_or_leave_its_declared_output() {
        let int = |lo: i64, hi: i64| json!({ "kind": "int", "lo": lo, "hi": hi });
        let read = |p: &str| json!({ "kind": "read", "path": { "alias": "till", "property": p } });
        let (sub, seven, wide) = (json!({ "kind": "bin", "fun": "sub", "lhs": 0, "rhs": 1 }), json!({ "kind": "const", "value": { "kind": "int", "value": 7 } }), int(-1_000_000, 1_000_000));
        for (op, ty, output, escapes, spills) in [(&sub, wide.clone(), wide.clone(), false, false), (&sub, int(-9, 9), int(-9, 9), false, true), (&sub, wide.clone(), int(-100, 100), true, true),
            (&sub, wide, json!({ "kind": "bool" }), true, true), (&seven, int(7, 7), int(0, 5), true, false), (&seven, int(7, 7), int(0, 9), false, false)] {
            let lets = json!([{ "id": 0, "ty": int(0, 1_000_000), "op": read("counted") }, { "id": 1, "ty": int(0, 1_000_000), "op": read("expected") }, { "id": 2, "ty": ty, "op": op }]);
            let payload = from_value(json!({ "ruleId": "till.write.variance", "ruleVersion": "3", "params": {}, "output": output, "program": { "params": [], "body": { "lets": lets, "result": 2 } } })).expect("payload");
            let facts = ProgramFacts::admit_rule(&payload, &CoreEnv { budget: 1_000, ..CoreEnv::default() }).expect("admits");
            let schema = BTreeMap::new();
            let flows = ActionFlows { preconditions: &[], identity: &[], writes: &[], governing: &[], declassify: DeclassifyGuard::default(), schema: &schema };
            let pc = serde_json::to_string(&facts.summarize(&LabelCatalog::new(&[]), &flows).summary.commit_pc).expect("json");
            assert_eq!((facts.escapes_output(), pc.contains("expected")), (escapes, spills), "{output} {pc}");
        }
    }
}
