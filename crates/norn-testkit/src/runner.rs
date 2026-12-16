#![doc = " Deterministic hegel runner, state-machine driver, coverage counters, and failure reports."]
#![allow(
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    reason = "test-support harness"
)]

use std::{
    cell::RefCell,
    collections::BTreeMap,
    fmt,
    ops::Range,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
};

use hegel::{
    Database, HealthCheck, Hegel, Phase, TestCase, Verbosity,
    stateful::{Invariant, Rule, StateMachine},
};

thread_local! {
    static COUNTS: RefCell<BTreeMap<String, u64>> = const { RefCell::new(BTreeMap::new()) };
}

pub(crate) fn hit_prefixed(prefix: &str, label: &str) {
    let key = format!("{prefix}:{label}");
    COUNTS.with(|counts| {
        let mut counts = counts.borrow_mut();
        let slot = counts.entry(key).or_default();
        *slot = slot.saturating_add(1);
    });
}

pub(crate) fn reset_coverage() {
    COUNTS.with(|counts| counts.borrow_mut().clear());
}

pub(crate) fn take_coverage() -> Coverage {
    Coverage {
        counts: COUNTS.with(|counts| std::mem::take(&mut *counts.borrow_mut())),
    }
}

#[doc = " Label hit counts recorded during one state-machine run."]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Coverage {
    counts: BTreeMap<String, u64>,
}

impl Coverage {
    #[must_use]
    pub fn count(&self, label: &str) -> u64 {
        self.counts.get(label).copied().unwrap_or(0)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, u64)> {
        self.counts.iter().map(|(l, c)| (l.as_str(), *c))
    }

    #[must_use]
    pub fn missing<'a>(&self, required: &[&'a str]) -> Vec<&'a str> {
        required
            .iter()
            .copied()
            .filter(|label| self.count(label) == 0)
            .collect()
    }

    #[track_caller]
    pub fn assert_covered(&self, required: &[&str]) {
        let missing = self.missing(required);
        assert_eq!(
            missing.len(),
            0,
            "coverage gap: {missing:?} never exercised; raise cases or reweight generators\n{self}"
        );
    }
}

impl fmt::Display for Coverage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (label, count) in &self.counts {
            writeln!(f, "{count:>8}  {label}")?;
        }
        Ok(())
    }
}

#[doc = " Execution profile (`NORN_TEST_PROFILE`: `pr`, `default`, `staging`, `nightly`, `release`)."]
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
        let mut settings = hegel::Settings::new()
            .test_cases(cases)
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure<T> {
    pub reason: String,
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
    recorded: &'a RefCell<Vec<TransitionOf<M>>>,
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
        self.recorded.borrow_mut().push(transition.clone());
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
    let failing: RefCell<Option<Vec<TransitionOf<M>>>> = RefCell::new(None);
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        Hegel::new(|tc: TestCase| {
            let recorded = RefCell::new(Vec::new());
            if let Err(panic) = catch_unwind(AssertUnwindSafe(|| {
                let reference = M::Reference::init_state(&tc);
                let sut = M::init_test(&reference);
                hegel::stateful::machine(Running::<M> {
                    reference: Some(reference),
                    sut: Some(sut),
                    recorded: &recorded,
                })
                .steps(steps)
                .run(tc.clone());
            })) {
                *failing.borrow_mut() = Some(recorded.into_inner());
                resume_unwind(panic);
            }
        })
        .settings(settings.hegel())
        .run();
    }));
    match outcome {
        Ok(()) => Ok(()),
        Err(panic) => Err(Failure {
            reason: format!(
                "{}\nin {}",
                panic_message(panic.as_ref()),
                settings.source_file()
            ),
            transitions: failing.take().unwrap_or_default(),
        }),
    }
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

pub fn assert_hegel(cases: u64, property: impl FnMut(TestCase)) {
    Hegel::new(property).settings(hegel_settings(cases)).run();
}
