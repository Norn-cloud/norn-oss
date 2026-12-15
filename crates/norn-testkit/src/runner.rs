//! Deterministic hegel runner, state-machine driver, and failure reports.

use std::cell::RefCell;
use std::fmt;
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

use hegel::generators::Generator;
use hegel::stateful::{Invariant, Rule, StateMachine};
use hegel::{Database, HealthCheck, Hegel, Phase, TestCase, Verbosity};

use crate::coverage::{self, Coverage};
use crate::machine::DeciderMachine;
use crate::model::{DeciderModel, TurnOf};

/// Execution profile (`NORN_TEST_PROFILE`: `pr`, `default`, `staging`, `nightly`, `release`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestProfile {
    Pr,
    Default,
    Staging,
    Nightly,
    Release,
}

impl TestProfile {
    #[must_use]
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(str::trim) {
            Some(s) if s.eq_ignore_ascii_case("pr") => Self::Pr,
            Some(s) if s.eq_ignore_ascii_case("staging") => Self::Staging,
            Some(s) if s.eq_ignore_ascii_case("nightly") => Self::Nightly,
            Some(s) if s.eq_ignore_ascii_case("release") => Self::Release,
            _ => Self::Default,
        }
    }

    #[must_use]
    pub fn from_env() -> Self {
        Self::parse(std::env::var("NORN_TEST_PROFILE").ok().as_deref())
    }

    #[must_use]
    pub fn scale_cases(self, base: u64) -> u64 {
        let base = base.max(1);
        match self {
            Self::Default => base,
            Self::Pr if base <= 8 => base,
            Self::Pr if base <= 32 => (base >> 1).max(8),
            Self::Pr => (base >> 2).clamp(16, 64),
            Self::Staging => base.saturating_mul(2).min(512).max(base),
            Self::Nightly | Self::Release => base.saturating_mul(4).min(2_000).max(base),
        }
    }

    #[must_use]
    pub const fn randomize_unseeded(self) -> bool {
        matches!(self, Self::Staging | Self::Nightly | Self::Release)
    }
}

fn env_u64(var: &str) -> Option<u64> {
    std::env::var(var).ok()?.trim().parse().ok()
}

fn cases_override() -> Option<u64> {
    ["HEGEL_TEST_CASES", "PROPTEST_CASES"]
        .into_iter()
        .find_map(|v| env_u64(v).filter(|&n| n > 0))
}

#[must_use]
pub fn effective_cases(base: u64) -> u64 {
    cases_override().unwrap_or_else(|| TestProfile::from_env().scale_cases(base))
}

#[must_use]
pub fn hegel_settings(base_cases: u64) -> hegel::Settings {
    let settings = hegel::Settings::new()
        .test_cases(effective_cases(base_cases))
        .database(Database::Disabled)
        .suppress_health_check([
            HealthCheck::TooSlow,
            HealthCheck::TestCasesTooLarge,
            HealthCheck::LargeInitialTestCase,
        ]);
    match env_u64("HEGEL_SEED") {
        Some(seed) => settings.seed(Some(seed)),
        None => settings.derandomize(!TestProfile::from_env().randomize_unseeded()),
    }
}

pub const DEFAULT_CASES: u32 = 64;
pub const DEFAULT_SEED: u64 = 0x6e6f_726e_2d70_736d;

/// How one hegel run is configured (`HEGEL_TEST_CASES` and `HEGEL_SEED` override).
#[derive(Debug, Clone)]
pub struct Settings {
    source_file: &'static str,
    cases: u32,
    seed: u64,
    transitions: Range<usize>,
    persist: bool,
    shrink_iters: Option<u32>,
}

impl Settings {
    #[must_use]
    pub const fn new(source_file: &'static str) -> Self {
        Self {
            source_file,
            cases: DEFAULT_CASES,
            seed: DEFAULT_SEED,
            transitions: 1..32,
            persist: true,
            shrink_iters: None,
        }
    }
    #[must_use]
    pub const fn cases(mut self, cases: u32) -> Self {
        self.cases = cases;
        self
    }
    #[must_use]
    pub const fn seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self
    }
    #[must_use]
    pub fn transitions(mut self, transitions: Range<usize>) -> Self {
        self.transitions = transitions;
        self
    }
    #[must_use]
    pub const fn without_persistence(mut self) -> Self {
        self.persist = false;
        self
    }
    #[must_use]
    pub const fn max_shrink_iters(mut self, iters: u32) -> Self {
        self.shrink_iters = Some(iters);
        self
    }

    pub(crate) fn steps(&self) -> i64 {
        i64::try_from(self.transitions.end.saturating_sub(1).max(1)).unwrap_or(i64::MAX)
    }

    #[must_use]
    pub fn hegel(&self) -> hegel::Settings {
        let authored = u64::from(self.cases.max(1));
        let cases = cases_override()
            .unwrap_or_else(|| TestProfile::from_env().scale_cases(authored).max(authored));
        let mut s = hegel::Settings::new()
            .test_cases(cases)
            .database(Database::Disabled)
            .suppress_health_check(HealthCheck::all());
        if std::env::var_os("HEGEL_SEED").is_none() {
            s = s.seed(Some(self.seed));
        }
        if self.shrink_iters.is_some() {
            s = s.phases([Phase::Generate]);
        }
        if !self.persist {
            s = s.print_blob(false).verbosity(Verbosity::Quiet);
        }
        s
    }

    pub(crate) const fn source_file(&self) -> &'static str {
        self.source_file
    }
    pub(crate) fn effective_seed(&self) -> String {
        std::env::var("HEGEL_SEED").unwrap_or_else(|_| self.seed.to_string())
    }
}

/// A failed run: the reason and the shrunk (minimal) transition sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure<T> {
    pub reason: String,
    pub transitions: Vec<T>,
}

impl<T: fmt::Debug> fmt::Display for Failure<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "{}\nminimal counterexample ({} transitions):",
            self.reason,
            self.transitions.len()
        )?;
        for (ix, turn) in self.transitions.iter().enumerate() {
            writeln!(f, "  #{ix}: {turn:?}")?;
        }
        Ok(())
    }
}

pub(crate) fn panic_message(panic: &(dyn std::any::Any + Send)) -> String {
    panic
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| panic.downcast_ref::<&str>().map(|s| (*s).to_owned()))
        .unwrap_or_default()
}

pub(crate) struct Recording<T> {
    pub(crate) note: Option<String>,
    pub(crate) transitions: Vec<T>,
}

pub(crate) fn drive<T>(
    settings: &Settings,
    mut body: impl FnMut(&TestCase, &RefCell<Recording<T>>),
) -> Result<(), Failure<T>> {
    let failing: RefCell<Option<Recording<T>>> = RefCell::new(None);
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        Hegel::new(|tc: TestCase| {
            let rec = RefCell::new(Recording {
                note: None,
                transitions: Vec::new(),
            });
            if let Err(panic) = catch_unwind(AssertUnwindSafe(|| body(&tc, &rec))) {
                *failing.borrow_mut() = Some(rec.into_inner());
                resume_unwind(panic);
            }
        })
        .settings(settings.hegel())
        .run();
    }));
    match outcome {
        Ok(()) => Ok(()),
        Err(panic) => {
            let Recording { note, transitions } = failing.take().unwrap_or(Recording {
                note: None,
                transitions: Vec::new(),
            });
            let raw = panic_message(panic.as_ref());
            let reason = note.map_or_else(|| raw.clone(), |n| format!("{raw}\n{n}"));
            Err(Failure {
                reason,
                transitions,
            })
        }
    }
}

pub(crate) type StateOf<M> = <<M as MachineTest>::Reference as ReferenceMachine>::State;
pub(crate) type TransitionOf<M> = <<M as MachineTest>::Reference as ReferenceMachine>::Transition;

pub(crate) trait ReferenceMachine {
    type State;
    type Transition: Clone;
    fn init_state(tc: &TestCase) -> Self::State;
    fn transitions(state: &Self::State, tc: &TestCase) -> Self::Transition;
    fn preconditions(_state: &Self::State, _transition: &Self::Transition) -> bool {
        true
    }
    fn apply(state: Self::State, transition: &Self::Transition) -> Self::State;
    fn note(_state: &Self::State, _settings: &Settings) -> Option<String> {
        None
    }
}

pub(crate) trait MachineTest {
    type Reference: ReferenceMachine;
    type SystemUnderTest;
    fn init_test(reference: &StateOf<Self>) -> Self::SystemUnderTest;
    fn apply(
        sut: Self::SystemUnderTest,
        reference: &StateOf<Self>,
        transition: TransitionOf<Self>,
    ) -> Self::SystemUnderTest;
    fn check_invariants(_sut: &Self::SystemUnderTest, _reference: &StateOf<Self>) {}
}

struct Running<'a, M: MachineTest> {
    reference: Option<StateOf<M>>,
    sut: Option<M::SystemUnderTest>,
    recording: &'a RefCell<Recording<TransitionOf<M>>>,
}

impl<M: MachineTest> Running<'_, M> {
    #[expect(clippy::needless_pass_by_value, reason = "hegel rule signature")]
    fn step(&mut self, tc: TestCase) {
        let Some(ref_state) = &self.reference else {
            return;
        };
        let tr = M::Reference::transitions(ref_state, &tc);
        tc.assume(M::Reference::preconditions(ref_state, &tr));
        let (Some(ref_state), Some(sut)) = (self.reference.take(), self.sut.take()) else {
            return;
        };
        self.recording.borrow_mut().transitions.push(tr.clone());
        let next_ref = M::Reference::apply(ref_state, &tr);
        self.sut = Some(M::apply(sut, &next_ref, tr));
        self.reference = Some(next_ref);
    }

    fn laws(&mut self, _: TestCase) {
        if let (Some(r), Some(s)) = (&self.reference, &self.sut) {
            M::check_invariants(s, r);
        }
    }
}

impl<M: MachineTest> StateMachine for Running<'_, M> {
    fn rules(&self) -> Vec<Rule<Self>> {
        vec![Rule::new("transition", 1.0, Self::step)]
    }
    fn invariants(&self) -> Vec<Invariant<Self>> {
        vec![Invariant::new_always_run("laws", Self::laws)]
    }
}

pub(crate) fn run_machine<M: MachineTest>(
    settings: &Settings,
) -> Result<(), Failure<TransitionOf<M>>> {
    let steps = settings.steps();
    drive(settings, |tc, recording| {
        let reference = M::Reference::init_state(tc);
        recording.borrow_mut().note = M::Reference::note(&reference, settings);
        let sut = M::init_test(&reference);
        hegel::stateful::machine(Running::<M> {
            reference: Some(reference),
            sut: Some(sut),
            recording,
        })
        .steps(steps)
        .run(tc.clone());
    })
}

pub(crate) fn replay_machine<M: MachineTest>(
    mut reference: StateOf<M>,
    transitions: Vec<TransitionOf<M>>,
) {
    let mut sut = M::init_test(&reference);
    M::check_invariants(&sut, &reference);
    for tr in transitions {
        reference = M::Reference::apply(reference, &tr);
        sut = M::apply(sut, &reference, tr);
        M::check_invariants(&sut, &reference);
    }
}

/// # Errors
/// Returns the shrunk [`Failure`] if any law or model check fails.
pub fn run<M: DeciderModel>(settings: &Settings) -> Result<Coverage, Failure<TurnOf<M>>> {
    coverage::reset();
    let res = run_machine::<DeciderMachine<M>>(settings);
    let counts = coverage::take();
    res.map(|()| counts)
}

/// # Panics
/// Panics if any law or model check fails.
#[must_use = "assert the coverage with `Coverage::assert_covered`"]
#[track_caller]
#[expect(clippy::panic, reason = "test-support entry point")]
pub fn check<M: DeciderModel>(settings: &Settings) -> Coverage {
    match run::<M>(settings) {
        Ok(cov) => cov,
        Err(failure) => panic!("{failure}"),
    }
}

/// # Errors
/// Returns the shrunk failing value as a one-element [`Failure`].
pub fn run_property<T: Clone, E: fmt::Display>(
    settings: &Settings,
    generator: &impl Generator<T>,
    test: impl Fn(T) -> Result<(), E>,
) -> Result<(), Failure<T>> {
    drive(settings, |tc, recording| {
        let value = tc.draw_silent(generator);
        recording.borrow_mut().transitions.push(value.clone());
        if let Err(err) = test(value) {
            resume_unwind(Box::new(err.to_string()));
        }
    })
}

/// # Panics
/// Panics if the property fails.
#[track_caller]
#[expect(clippy::panic, reason = "test-support entry point")]
pub fn check_property<T: Clone + fmt::Debug, E: fmt::Display>(
    settings: &Settings,
    generator: &impl Generator<T>,
    test: impl Fn(T) -> Result<(), E>,
) {
    if let Err(failure) = run_property(settings, generator, test) {
        panic!("{failure}\nin {}", settings.source_file());
    }
}

/// Runs `property` over `cases` hegel test cases scaled by [`effective_cases`].
pub fn assert_hegel(cases: u64, property: impl FnMut(TestCase)) {
    Hegel::new(property).settings(hegel_settings(cases)).run();
}
