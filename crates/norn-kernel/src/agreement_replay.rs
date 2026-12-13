//! AGREEMENT-1: compare a checked affine law with governed action commits.
//!
//! Use a fresh, isolated host per input. The modeled writers, parameter bindings,
//! and completeness of the writer closure come from the law's lowering adapter.
//! Replay is bounded evidence about those bindings, never commit authority.

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::obligations::agreement::{self, Field, Modelled, Point};
use norn_checker::obligations::conservation::{
    self, BoundAction, CellKey, Coordinate, Delta, Failure, InstalledActions, Rational, Writer,
    WriterSource,
};
use norn_ir::{RuntimeValue, UnitRef};

use crate::cell_host::JsonObject;
use crate::{
    ActionAuthorizer, ActionCall, ActionOutcome, ActionRefusal, CellHost, CommitModel, FactEvent,
    FactKey, FactState, TypeCatalog, commit_action,
};

/// A checked delta with its ordered parameter columns bound to action inputs.
#[derive(Debug)]
pub struct CandidateWriter {
    /// The conservation checker's source-bound writer.
    pub writer: Writer,
    /// Integer input fields in column order. The constant column is implicit.
    pub parameters: Vec<String>,
}

/// A conservation verdict bound to the exact model and writer set it checked.
#[derive(Debug)]
pub struct CheckedLaw<'a> {
    coordinates: &'a [Coordinate],
    writers: &'a [CandidateWriter],
    open_boundaries: &'a [String],
    verdict: Result<(), Failure>,
}

/// Evidence for the stated closure and concrete inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvidenceKind {
    /// The checker proved the affine law and each writer has a matching commit.
    CheckedProof,
    /// An algebraic counterexample is confirmed by a matching runtime witness.
    Refuted,
    /// There is a gap in the closure, model, observation or agreement.
    Unknown,
}

/// The checker's prediction and the observed kernel outcome for one action call.
#[derive(Debug, PartialEq, Eq)]
pub struct ReplayOutcome {
    /// The action's stable writer id.
    pub writer: String,
    /// Exact raw input also passed to the governed commit.
    pub input: JsonObject,
    /// The symbolic guard decision and predicted affine update, or why unknown.
    pub prediction: Result<Prediction, String>,
    /// The symbolic guard accepts and this point instantiates the checker's
    /// unbalanced writer with a nonzero residual in the indicated partition.
    pub checker_witness: bool,
    /// What the governed commit actually did.
    pub actual: Actual,
    /// Whether there was enough evidence to compare the two outcomes.
    pub agreement: Agreement,
}

/// One model prediction at the input used for replay.
#[derive(Debug, PartialEq, Eq)]
pub enum Prediction {
    /// The first modeled action precondition that is false.
    GuardRefused(String),
    /// Predicted exact changes.
    Commit {
        /// Changes keyed by coordinate id.
        deltas: BTreeMap<String, Rational>,
        /// Weighted changes keyed by the first coordinate in each scope/unit partition.
        law_delta: BTreeMap<String, Rational>,
    },
}

/// The observed result of calling the kernel with the replay input.
#[derive(Debug, PartialEq, Eq)]
pub enum Actual {
    /// A new commit and the exact law measurements read back from storage.
    Committed {
        /// The executed rule binding from the action record, when present.
        rule_binding: Option<String>,
        /// The measured transition, or why it could not be measured exactly.
        change: Result<CommittedChange, String>,
    },
    /// The kernel refused the call.
    Refused {
        /// The stable kernel refusal code.
        code: &'static str,
        /// The false precondition, when evaluation returned false.
        false_guard: Option<String>,
        /// Whether the observed facts, including their versions, stayed unchanged.
        unchanged: Result<bool, String>,
    },
    /// An idempotency hit produced no new transition.
    Replayed,
    /// The input could not be observed safely on this host.
    NotRun(String),
}

/// Exact state read back across a successful commit.
#[derive(Debug, PartialEq, Eq)]
pub struct CommittedChange {
    /// Pre-state values keyed by coordinate id.
    pub before: BTreeMap<String, Rational>,
    /// Committed post-state values keyed by coordinate id.
    pub after: BTreeMap<String, Rational>,
    /// Weighted changes keyed by the first coordinate in each scope/unit partition.
    pub law_delta: BTreeMap<String, Rational>,
}

impl CommittedChange {
    /// Each scope/unit partition preserves its own weighted total.
    #[must_use]
    pub fn conserved(&self) -> bool {
        self.law_delta.values().copied().all(is_zero)
    }
}

/// Agreement at a single input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Agreement {
    /// The guard refusal and unchanged facts, or each committed delta, match.
    Matches,
    /// The observed transition contradicts the model.
    Misread,
    /// One side of the comparison is unavailable.
    Unknown,
}

/// Checker evidence with independent runtime observations.
#[derive(Debug)]
pub struct ReplayReport {
    /// Exact writer ids in the conservation query, in checker order.
    pub compared_writers: Vec<String>,
    /// Boundaries the lowering adapter could not close.
    pub open_boundaries: Vec<String>,
    /// Every opaque or nonlinear writer and the reason it is unsupported.
    pub unsupported_cases: Vec<(String, String)>,
    /// The exact-rational checker result. A failure's coefficient is algebraic evidence.
    pub checker_verdict: Result<(), Failure>,
    /// Evidence classification after comparing with the observed transitions.
    pub evidence_kind: EvidenceKind,
    /// One outcome per supplied concrete action input, in input order.
    pub replay_outcomes: Vec<ReplayOutcome>,
}

fn is_zero(value: Rational) -> bool {
    Rational::new(0, 1) == Some(value)
}

impl<'a> CheckedLaw<'a> {
    /// Run the conservation checker over the declared functional and writer set.
    #[must_use]
    pub fn check(
        coordinates: &'a [Coordinate],
        writers: &'a [CandidateWriter],
        installed: &InstalledActions,
        open_boundaries: &'a [String],
    ) -> Self {
        let weights: Vec<_> = coordinates
            .iter()
            .map(|coordinate| coordinate.weight)
            .collect();
        let model: Vec<_> = writers
            .iter()
            .map(|candidate| candidate.writer.clone())
            .collect();
        Self {
            coordinates,
            writers,
            open_boundaries,
            verdict: conservation::check(coordinates, &model, &weights, installed),
        }
    }

    /// Compare the checker verdict with action calls on independently seeded hosts.
    /// Each supplied host is consumed and may be mutated by the actual commit.
    #[must_use]
    pub fn replay<'call, H>(
        self,
        catalog: &TypeCatalog<'_>,
        authorizer: &dyn ActionAuthorizer,
        cases: impl IntoIterator<Item = (H, ActionCall<'call>)>,
    ) -> ReplayReport
    where
        H: CellHost,
        H::Event: From<FactEvent>,
        H::Command: From<JsonObject>,
        H::Input: From<JsonObject>,
    {
        let replay_outcomes: Vec<_> = cases
            .into_iter()
            .map(|(host, call)| self.replay_case(host, catalog, authorizer, call))
            .collect();
        let unsupported_cases: Vec<_> = self
            .writers
            .iter()
            .filter_map(|candidate| match &candidate.writer.delta {
                Delta::Unknown(reason) => Some((candidate.writer.id.clone(), reason.clone())),
                Delta::Affine(_) => None,
            })
            .collect();
        let evidence_kind = if self.open_boundaries.is_empty() && unsupported_cases.is_empty() {
            self.evidence_kind(&replay_outcomes)
        } else {
            EvidenceKind::Unknown
        };
        ReplayReport {
            compared_writers: self.writers.iter().map(|c| c.writer.id.clone()).collect(),
            open_boundaries: self.open_boundaries.to_vec(),
            unsupported_cases,
            checker_verdict: self.verdict,
            evidence_kind,
            replay_outcomes,
        }
    }

    fn evidence_kind(&self, outcomes: &[ReplayOutcome]) -> EvidenceKind {
        if outcomes.is_empty() || outcomes.iter().any(|o| o.agreement != Agreement::Matches) {
            return EvidenceKind::Unknown;
        }
        match &self.verdict {
            Ok(())
                if self.writers.iter().all(|candidate| {
                    outcomes.iter().any(|outcome| {
                        outcome.writer == candidate.writer.id
                            && matches!(&outcome.actual, Actual::Committed { change: Ok(change), .. } if change.conserved())
                    })
                }) =>
            {
                EvidenceKind::CheckedProof
            }
            Err(Failure::Unbalanced { .. })
                if outcomes.iter().any(|outcome| outcome.checker_witness) =>
            {
                EvidenceKind::Refuted
            }
            Ok(())
            | Err(
                Failure::Unbalanced { .. }
                | Failure::Malformed
                | Failure::Unknown(_)
                | Failure::Aliased { .. },
            ) => EvidenceKind::Unknown,
        }
    }

    fn replay_case<H>(
        &self,
        mut host: H,
        catalog: &TypeCatalog<'_>,
        authorizer: &dyn ActionAuthorizer,
        call: ActionCall<'_>,
    ) -> ReplayOutcome
    where
        H: CellHost,
        H::Event: From<FactEvent>,
        H::Command: From<JsonObject>,
        H::Input: From<JsonObject>,
    {
        let writer = call.action.action_id.clone();
        let prediction = self
            .writers
            .iter()
            .find(|c| c.writer.id == writer)
            .ok_or_else(|| format!("{writer} is outside the modeled writer set"))
            .and_then(|candidate| predict(candidate, self.coordinates, &call));
        let checker_witness = matches!((&self.verdict, &prediction),
            (Err(Failure::Unbalanced { writer: unbalanced, coordinate, .. }), Ok(Prediction::Commit { law_delta, .. }))
            if *unbalanced == writer && law_delta.get(coordinate).is_some_and(|delta| !is_zero(*delta)));
        let actual = match storage_keys(self.coordinates, catalog, &call) {
            Ok(keys) => observe_commit(
                &mut host,
                catalog,
                &call,
                authorizer,
                &keys,
                self.coordinates,
            ),
            Err(reason) => Actual::NotRun(reason),
        };
        let agreement = compare(&prediction, &actual);
        ReplayOutcome {
            writer,
            input: call.input,
            prediction,
            checker_witness,
            actual,
            agreement,
        }
    }
}

fn precondition_program(
    guard: &norn_ir::ZenExpression,
    fields: &BTreeMap<String, Field>,
) -> Result<norn_ir::v2::core::CoreProgram, String> {
    let row = norn_expr::row_expression(guard.as_str(), "input")
        .ok()
        .flatten()
        .ok_or("the precondition is outside the modeled fragment")?;
    let integer = norn_ir::v2::ty::CoreType::Int(norn_ir::v2::ty::IntRange {
        lo: i64::MIN,
        hi: i64::MAX,
    });
    let columns = fields
        .keys()
        .map(|name| (name.clone(), integer.clone()))
        .collect();
    norn_core::lower_core::lower_core(&row, "input", &columns)
        .map(|lowered| lowered.program)
        .map_err(|_error| "the precondition is outside the modeled fragment".into())
}

fn predict(
    candidate: &CandidateWriter,
    coordinates: &[Coordinate],
    call: &ActionCall<'_>,
) -> Result<Prediction, String> {
    if candidate.writer.source != WriterSource::Action(BoundAction::of(call.action)) {
        return Err("the action revision differs from the lowered writer".into());
    }
    if !call.action.derive.is_empty() {
        return Err("derived action inputs have no replay binding".into());
    }
    let rows = match &candidate.writer.delta {
        Delta::Affine(rows) => rows,
        Delta::Unknown(reason) => return Err(reason.clone()),
    };
    let fields = call
        .input
        .iter()
        .filter(|(_, value)| value.as_i64().is_some())
        .map(|(name, _)| (name.clone(), Field::integer()))
        .collect();
    for guard in &call.action.preconditions {
        let model = agreement::model(&precondition_program(guard, &fields)?, &fields)?;
        if model.root != "input" && !model.symbols.is_empty() {
            return Err("the precondition reads outside the modeled input".into());
        }
        let point: Option<Point> = model
            .symbols
            .iter()
            .map(|(symbol, (field, _))| {
                Some((symbol.clone(), i128::from(call.input.get(field)?.as_i64()?)))
            })
            .collect();
        match point.as_ref().and_then(|point| model.value(point)) {
            Some(Modelled::Bool(true)) => {}
            Some(Modelled::Bool(false)) => {
                return Ok(Prediction::GuardRefused(guard.as_str().to_owned()));
            }
            Some(Modelled::Number(_)) | None => {
                return Err("the precondition has no exact Boolean prediction".into());
            }
        }
    }
    let parameters: Option<Vec<_>> = candidate
        .parameters
        .iter()
        .map(|field| Rational::new(call.input.get(field)?.as_i64()?, 1))
        .collect();
    let parameters = parameters.ok_or("the affine parameters must bind to integer inputs")?;
    if rows.len() != coordinates.len()
        || rows
            .iter()
            .any(|row| row.len() != parameters.len().saturating_add(1))
    {
        return Err("affine dimensions differ from the replay bindings".into());
    }
    let deltas: Option<BTreeMap<_, _>> = coordinates
        .iter()
        .zip(rows)
        .map(|(coordinate, row)| {
            let (constant, coefficients) = row.split_last()?;
            let delta = coefficients
                .iter()
                .zip(&parameters)
                .try_fold(*constant, |sum, (factor, value)| {
                    sum.checked_add(factor.checked_mul(*value)?)
                })?;
            Some((coordinate.id.clone(), delta))
        })
        .collect();
    let deltas = deltas.ok_or("the predicted change exceeds the exact rational limit")?;
    let law_delta = functional_delta(coordinates, &deltas)?;
    Ok(Prediction::Commit { deltas, law_delta })
}

fn storage_keys(
    coordinates: &[Coordinate],
    catalog: &TypeCatalog<'_>,
    call: &ActionCall<'_>,
) -> Result<Vec<FactKey>, String> {
    let model = CommitModel::new(catalog);
    let mut seen = BTreeSet::new();
    coordinates
        .iter()
        .map(|coordinate| {
            let storage = coordinate
                .cell
                .as_ref()
                .ok_or_else(|| format!("{} has no stored cell", coordinate.id))?;
            let key = match &storage.key {
                CellKey::Fixed(key) => key,
                CellKey::Input(field) if call.action.derive.is_empty() => call
                    .input
                    .get(field)
                    .and_then(RuntimeValue::as_str)
                    .ok_or_else(|| format!("{field} does not name a stored row"))?,
                CellKey::Input(_) | CellKey::Computed(_) => {
                    return Err(format!("{} has no replayable row key", coordinate.id));
                }
            };
            let key = FactKey::new(&storage.object_type, key);
            let canonical = model.canonical(&key);
            if canonical.object_type.as_str() != storage.root
                || !seen.insert((canonical, &storage.member))
            {
                return Err(format!(
                    "{} has an unsupported storage identity or alias",
                    coordinate.id
                ));
            }
            Ok(key)
        })
        .collect()
}

fn observe_commit<H>(
    host: &mut H,
    catalog: &TypeCatalog<'_>,
    call: &ActionCall<'_>,
    authorizer: &dyn ActionAuthorizer,
    keys: &[FactKey],
    coordinates: &[Coordinate],
) -> Actual
where
    H: CellHost,
    H::Event: From<FactEvent>,
    H::Command: From<JsonObject>,
    H::Input: From<JsonObject>,
{
    let before = match load_facts(host, keys) {
        Ok(before) => before,
        Err(reason) => return Actual::NotRun(reason),
    };
    match commit_action(host, catalog, call, authorizer) {
        Ok(ActionOutcome::Committed { record, .. }) => Actual::Committed {
            rule_binding: record.attribution.rule_binding,
            change: load_facts(host, keys).and_then(|after| measure(coordinates, &before, &after)),
        },
        Ok(ActionOutcome::Replayed { .. }) => Actual::Replayed,
        Err(refusal) => {
            let code = refusal.code();
            let false_guard = if let ActionRefusal::PreconditionFailed {
                precondition,
                reason: None,
            } = refusal
            {
                Some(precondition)
            } else {
                None
            };
            Actual::Refused {
                code,
                false_guard,
                unchanged: load_facts(host, keys).map(|after| before == after),
            }
        }
    }
}

fn load_facts(host: &impl CellHost, keys: &[FactKey]) -> Result<Vec<FactState>, String> {
    keys.iter()
        .map(|key| {
            host.load(key)
                .map_err(|error| format!("could not read {key}: {error}"))
        })
        .collect()
}

fn measure(
    coordinates: &[Coordinate],
    before: &[FactState],
    after: &[FactState],
) -> Result<CommittedChange, String> {
    fn value(coordinate: &Coordinate, state: &FactState) -> Option<Rational> {
        let member = &coordinate.cell.as_ref()?.member;
        let decimal = state.values.as_ref()?.get(member)?.as_decimal()?;
        let numerator = decimal.canonical().replace('.', "").parse().ok()?;
        Rational::normalize(numerator, 10_i128.checked_pow(decimal.scale())?)
    }
    let mut change = CommittedChange {
        before: BTreeMap::new(),
        after: BTreeMap::new(),
        law_delta: BTreeMap::new(),
    };
    let mut deltas = BTreeMap::new();
    for (coordinate, (before, after)) in coordinates.iter().zip(before.iter().zip(after)) {
        let missing = || format!("{} is missing an exact balance", coordinate.id);
        let before = value(coordinate, before).ok_or_else(missing)?;
        let after = value(coordinate, after).ok_or_else(missing)?;
        let delta = after
            .checked_sub(before)
            .ok_or("the observed change exceeds the exact rational limit")?;
        deltas.insert(coordinate.id.clone(), delta);
        change.before.insert(coordinate.id.clone(), before);
        change.after.insert(coordinate.id.clone(), after);
    }
    change.law_delta = functional_delta(coordinates, &deltas)?;
    Ok(change)
}

fn functional_delta(
    coordinates: &[Coordinate],
    deltas: &BTreeMap<String, Rational>,
) -> Result<BTreeMap<String, Rational>, String> {
    let mut partitions = BTreeMap::<(&BTreeMap<String, String>, &UnitRef), (&str, Rational)>::new();
    for coordinate in coordinates {
        let delta = deltas
            .get(&coordinate.id)
            .and_then(|delta| delta.checked_mul(coordinate.weight))
            .ok_or("the weighted change exceeds the exact rational limit")?;
        match partitions.entry((&coordinate.scope, &coordinate.unit)) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert((&coordinate.id, delta));
            }
            std::collections::btree_map::Entry::Occupied(mut entry) => {
                let (_, sum) = entry.get_mut();
                *sum = sum
                    .checked_add(delta)
                    .ok_or("the weighted change exceeds the exact rational limit")?;
            }
        }
    }
    Ok(partitions
        .into_values()
        .map(|(id, delta)| (id.to_owned(), delta))
        .collect())
}

fn compare(prediction: &Result<Prediction, String>, actual: &Actual) -> Agreement {
    let matches = match (prediction, actual) {
        (Err(_), _) | (_, Actual::Replayed | Actual::NotRun(_)) => return Agreement::Unknown,
        (
            Ok(Prediction::GuardRefused(guard)),
            Actual::Refused {
                false_guard,
                unchanged,
                ..
            },
        ) => match unchanged {
            Ok(unchanged) => *unchanged && false_guard.as_ref() == Some(guard),
            Err(_) => return Agreement::Unknown,
        },
        (Ok(Prediction::Commit { deltas, law_delta }), Actual::Committed { change, .. }) => {
            let Ok(change) = change else {
                return Agreement::Unknown;
            };
            *law_delta == change.law_delta
                && deltas.iter().all(|(id, predicted)| {
                    change
                        .after
                        .get(id)
                        .zip(change.before.get(id))
                        .and_then(|(after, before)| after.checked_sub(*before))
                        == Some(*predicted)
                })
        }
        (Ok(Prediction::Commit { .. }), Actual::Refused { .. })
        | (Ok(Prediction::GuardRefused(_)), Actual::Committed { .. }) => false,
    };
    if matches {
        Agreement::Matches
    } else {
        Agreement::Misread
    }
}
