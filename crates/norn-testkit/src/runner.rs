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

/// Execution profile controlling property, Hegel, and simulation case budgets (`NORN_TEST_PROFILE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestProfile {
    /// Bounded PR budget for release-evidence and transitional PR properties.
    Pr,
    /// Authored local/default budget.
    Default,
    /// Medium-deep staging pre-promotion budget.
    Staging,
    /// Scheduled nightly heavy sweep budget.
    Nightly,
    /// Release-gate heavy sweep budget.
    Release,
}

impl TestProfile {
    /// Parses `pr`, `staging`, `nightly`, or `release`, defaulting to [`Self::Default`].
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

    /// Reads the active profile from `NORN_TEST_PROFILE`.
    #[must_use]
    pub fn from_env() -> Self {
        Self::parse(std::env::var("NORN_TEST_PROFILE").ok().as_deref())
    }

    /// Scales an authored `base` case count for this profile (always >= 1).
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

    /// Whether this profile uses fresh randomized seeds when `HEGEL_SEED` is unset.
    #[must_use]
    pub const fn randomize_unseeded(self) -> bool {
        matches!(self, Self::Staging | Self::Nightly | Self::Release)
    }
}

/// Computes the effective case count, honoring `HEGEL_TEST_CASES`/`PROPTEST_CASES` before `NORN_TEST_PROFILE`.
#[must_use]
pub fn effective_cases(base: u64) -> u64 {
    for var in ["HEGEL_TEST_CASES", "PROPTEST_CASES"] {
        if let Some(n) = std::env::var(var)
            .ok()
            .and_then(|raw| raw.trim().parse::<u64>().ok())
            .filter(|&count| count > 0)
        {
            return n;
        }
    }
    TestProfile::from_env().scale_cases(base)
}

/// Standard Hegel settings for `base_cases` with tiered profile scaling and seed handling.
#[must_use]
pub fn hegel_settings(base_cases: u64) -> hegel::Settings {
    let profile = TestProfile::from_env();
    let mut settings = hegel::Settings::new()
        .test_cases(effective_cases(base_cases))
        .database(Database::Disabled)
        .suppress_health_check([
            HealthCheck::TooSlow,
            HealthCheck::TestCasesTooLarge,
            HealthCheck::LargeInitialTestCase,
        ]);
    if let Some(seed) = std::env::var("HEGEL_SEED")
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
    {
        settings = settings.seed(Some(seed));
    } else if !profile.randomize_unseeded() {
        settings = settings.derandomize(true);
    }
    settings
}

/// Cases per run unless `HEGEL_TEST_CASES` or `NORN_TEST_PROFILE` overrides it.
pub const DEFAULT_CASES: u32 = 64;
/// Seed used unless `HEGEL_SEED` is set.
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
    /// Settings for a test in `source_file` — pass `file!()`.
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

    /// Case count when `HEGEL_TEST_CASES` is unset, clamped to at least 1.
    #[must_use]
    pub const fn cases(mut self, cases: u32) -> Self {
        self.cases = cases;
        self
    }

    /// Seed when `HEGEL_SEED` is unset.
    #[must_use]
    pub const fn seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self
    }

    /// Range of sequence lengths (transitions per case). Default `1..32`.
    #[must_use]
    pub fn transitions(mut self, transitions: Range<usize>) -> Self {
        self.transitions = transitions;
        self
    }

    /// Runs quietly with no reproducer line, for runs that expect a failure.
    #[must_use]
    pub const fn without_persistence(mut self) -> Self {
        self.persist = false;
        self
    }

    /// Reports the first counterexample found without shrinking it.
    #[must_use]
    pub const fn max_shrink_iters(mut self, iters: u32) -> Self {
        self.shrink_iters = Some(iters);
        self
    }

    pub(crate) fn steps(&self) -> i64 {
        let longest = self.transitions.end.saturating_sub(1).max(1);
        i64::try_from(longest).unwrap_or(i64::MAX)
    }

    /// The hegel settings this run uses.
    #[must_use]
    pub fn hegel(&self) -> hegel::Settings {
        let mut settings = hegel::Settings::new()
            .test_cases(effective_cases(u64::from(self.cases.max(1))))
            .database(Database::Disabled)
            .suppress_health_check(HealthCheck::all());
        if std::env::var_os("HEGEL_SEED").is_none() {
            settings = settings.seed(Some(self.seed));
        }
        if self.shrink_iters.is_some() {
            settings = settings.phases([Phase::Generate]);
        }
        if !self.persist {
            settings = settings.print_blob(false).verbosity(Verbosity::Quiet);
        }
        settings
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
    /// The assertion message of the minimal failing case, or why the run
    /// aborted.
    pub reason: String,
    /// The minimal failing transitions, in order; empty if the run aborted.
    pub transitions: Vec<T>,
}

impl<T: fmt::Debug> fmt::Display for Failure<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "{}", self.reason)?;
        writeln!(
            f,
            "minimal counterexample ({} transitions):",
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
        .or_else(|| panic.downcast_ref::<&str>().map(|text| (*text).to_owned()))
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
            let recording = RefCell::new(Recording {
                note: None,
                transitions: Vec::new(),
            });
            if let Err(panic) = catch_unwind(AssertUnwindSafe(|| body(&tc, &recording))) {
                *failing.borrow_mut() = Some(recording.into_inner());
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
            let reason = panic_message(panic.as_ref());
            let reason = note.map_or_else(|| reason.clone(), |note| format!("{reason}\n{note}"));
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

    fn preconditions(state: &Self::State, transition: &Self::Transition) -> bool {
        let _ = (state, transition);
        true
    }

    fn apply(state: Self::State, transition: &Self::Transition) -> Self::State;

    fn note(state: &Self::State, settings: &Settings) -> Option<String> {
        let _ = (state, settings);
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

    fn check_invariants(sut: &Self::SystemUnderTest, reference: &StateOf<Self>) {
        let _ = (sut, reference);
    }
}

struct Running<'a, M: MachineTest> {
    reference: Option<StateOf<M>>,
    sut: Option<M::SystemUnderTest>,
    recording: &'a RefCell<Recording<TransitionOf<M>>>,
}

impl<M: MachineTest> Running<'_, M> {
    #[expect(clippy::needless_pass_by_value, reason = "hegel rule signature")]
    fn step(&mut self, tc: TestCase) {
        let Some(reference) = &self.reference else {
            return;
        };
        let transition = M::Reference::transitions(reference, &tc);
        tc.assume(M::Reference::preconditions(reference, &transition));
        let (Some(reference), Some(sut)) = (self.reference.take(), self.sut.take()) else {
            return;
        };
        self.recording
            .borrow_mut()
            .transitions
            .push(transition.clone());
        let reference = M::Reference::apply(reference, &transition);
        self.sut = Some(M::apply(sut, &reference, transition));
        self.reference = Some(reference);
    }

    fn laws(&mut self, _: TestCase) {
        if let (Some(reference), Some(sut)) = (&self.reference, &self.sut) {
            M::check_invariants(sut, reference);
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
    initial: StateOf<M>,
    transitions: Vec<TransitionOf<M>>,
) {
    let mut reference = initial;
    let mut sut = M::init_test(&reference);
    M::check_invariants(&sut, &reference);
    for transition in transitions {
        reference = M::Reference::apply(reference, &transition);
        sut = M::apply(sut, &reference, transition);
        M::check_invariants(&sut, &reference);
    }
}

/// Runs model `M`'s machine and returns its coverage, or the minimal counterexample.
///
/// # Errors
/// Returns the shrunk [`Failure`] if any law or model check fails.
pub fn run<M: DeciderModel>(settings: &Settings) -> Result<Coverage, Failure<TurnOf<M>>> {
    coverage::reset();
    let result = run_machine::<DeciderMachine<M>>(settings);
    let counts = coverage::take();
    result.map(|()| counts)
}

/// [`run`], panicking with the minimal counterexample on failure.
///
/// # Panics
/// Panics if any law or model check fails.
#[must_use = "assert the coverage with `Coverage::assert_covered`"]
#[track_caller]
#[expect(clippy::panic, reason = "test-support entry point")]
pub fn check<M: DeciderModel>(settings: &Settings) -> Coverage {
    match run::<M>(settings) {
        Ok(coverage) => coverage,
        Err(failure) => panic!("{failure}"),
    }
}

/// Runs a model-free property over values drawn from `generator`.
///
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
        if let Err(error) = test(value) {
            std::panic::resume_unwind(Box::new(error.to_string()));
        }
    })
}

/// [`run_property`], panicking with the minimal failing value on failure.
///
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
///
/// # Panics
/// Panics with the shrunk counterexample if the property fails.
pub fn assert_hegel(cases: u64, property: impl FnMut(TestCase)) {
    Hegel::new(property).settings(hegel_settings(cases)).run();
}
