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
    Database, HealthCheck, Hegel, NondeterminismStrictness, Phase, TestCase, Verbosity,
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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct RunStats {
    pub(crate) cases: u64,
    pub(crate) executed_transitions: u64,
    pub(crate) rejected_transitions: u64,
    pub(crate) max_trace_len: usize,
}

pub(crate) fn take_coverage() -> Coverage {
    Coverage {
        counts: COUNTS.with(|counts| std::mem::take(&mut *counts.borrow_mut())),
        stats: RunStats::default(),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Coverage {
    counts: BTreeMap<String, u64>,
    stats: RunStats,
}

impl Coverage {
    pub(crate) const fn with_stats(mut self, stats: RunStats) -> Self {
        self.stats = stats;
        self
    }

    #[must_use]
    pub const fn cases(&self) -> u64 {
        self.stats.cases
    }

    #[must_use]
    pub const fn executed_transitions(&self) -> u64 {
        self.stats.executed_transitions
    }

    #[must_use]
    pub const fn rejected_transitions(&self) -> u64 {
        self.stats.rejected_transitions
    }

    #[must_use]
    pub const fn max_trace_len(&self) -> usize {
        self.stats.max_trace_len
    }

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
    pub fn assert_non_vacuous(&self, min_cases: u64, min_transitions: u64) {
        assert!(
            self.stats.cases >= min_cases && self.stats.executed_transitions >= min_transitions,
            "vacuous run: expected >= {min_cases} cases and >= {min_transitions} transitions\n{self}"
        );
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
        if self.stats.cases > 0
            || self.stats.executed_transitions > 0
            || self.stats.rejected_transitions > 0
        {
            writeln!(
                f,
                "cases={} executed_transitions={} rejected_transitions={} max_trace_len={}",
                self.stats.cases,
                self.stats.executed_transitions,
                self.stats.rejected_transitions,
                self.stats.max_trace_len,
            )?;
        }
        for (label, count) in &self.counts {
            writeln!(f, "{count:>8}  {label}")?;
        }
        Ok(())
    }
}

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

fn env_trimmed(var: &str) -> Option<String> {
    let raw = std::env::var(var).ok()?;
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn env_u64(var: &str) -> Option<u64> {
    env_trimmed(var)?.parse().ok()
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

const SUPPRESSED_HEALTH_CHECKS: [HealthCheck; 3] = [
    HealthCheck::TooSlow,
    HealthCheck::TestCasesTooLarge,
    HealthCheck::LargeInitialTestCase,
];

fn apply_env_seed(settings: hegel::Settings, default_seed: Option<u64>) -> hegel::Settings {
    match env_trimmed("HEGEL_SEED").as_deref() {
        Some(raw) if raw.eq_ignore_ascii_case("none") => settings.seed(None).derandomize(false),
        Some(raw) => match raw.parse::<u64>() {
            Ok(seed) => settings.seed(Some(seed)).derandomize(false),
            Err(_) => settings,
        },
        None => {
            if TestProfile::from_env().randomize_unseeded() {
                settings.seed(None).derandomize(false)
            } else {
                match default_seed {
                    Some(seed) => settings.seed(Some(seed)).derandomize(false),
                    None => settings.seed(None).derandomize(true),
                }
            }
        }
    }
}

#[must_use]
pub fn hegel_settings(base_cases: u64) -> hegel::Settings {
    let settings = hegel::Settings::new()
        .test_cases(effective_cases(base_cases))
        .database(Database::Disabled)
        .suppress_health_check(SUPPRESSED_HEALTH_CHECKS);
    apply_env_seed(settings, None)
}

pub const DEFAULT_CASES: u32 = 64;
pub const DEFAULT_SEED: u64 = 0x6e6f_726e_2d70_736d;

#[derive(Debug, Clone, Copy)]
enum Budget {
    Scaled(u32),
    AtLeast(u32),
    Exact(u32),
}

#[derive(Debug, Clone)]
pub struct Settings {
    source_file: &'static str,
    cases: Budget,
    seed: Option<u64>,
    transitions: Range<usize>,
    persist: bool,
    shrink: bool,
}

impl Settings {
    #[must_use]
    pub const fn new(source_file: &'static str) -> Self {
        Self {
            source_file,
            cases: Budget::Scaled(DEFAULT_CASES),
            seed: None,
            transitions: 1..32,
            persist: true,
            shrink: true,
        }
    }

    #[must_use]
    pub const fn cases(mut self, cases: u32) -> Self {
        self.cases = Budget::Scaled(cases);
        self
    }

    #[must_use]
    pub const fn at_least_cases(mut self, cases: u32) -> Self {
        self.cases = Budget::AtLeast(cases);
        self
    }

    #[must_use]
    pub const fn exact_cases(mut self, cases: u32) -> Self {
        assert!(cases > 0);
        self.cases = Budget::Exact(cases);
        self
    }

    #[must_use]
    pub const fn seed(mut self, seed: u64) -> Self {
        self.seed = Some(seed);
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
    pub const fn without_shrinking(mut self) -> Self {
        self.shrink = false;
        self
    }

    #[must_use]
    pub fn campaign_seed() -> u64 {
        env_u64("HEGEL_SEED").unwrap_or(DEFAULT_SEED)
    }

    pub(crate) fn steps(&self) -> i64 {
        i64::try_from(self.transitions.end.saturating_sub(1).max(1)).unwrap_or(i64::MAX)
    }

    #[must_use]
    pub fn case_budget(&self) -> u64 {
        match self.cases {
            Budget::Scaled(n) => effective_cases(u64::from(n)),
            Budget::AtLeast(n) => effective_cases(u64::from(n)).max(u64::from(n)),
            Budget::Exact(n) => u64::from(n),
        }
    }

    #[must_use]
    pub fn hegel(&self) -> hegel::Settings {
        let mut settings = hegel::Settings::new()
            .test_cases(self.case_budget())
            .database(Database::Disabled)
            .nondeterminism_strictness(NondeterminismStrictness::Error)
            .suppress_health_check(SUPPRESSED_HEALTH_CHECKS);
        settings = match self.seed {
            Some(seed) => settings.seed(Some(seed)).derandomize(false),
            None => apply_env_seed(settings, Some(DEFAULT_SEED)),
        };
        if !self.shrink {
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
            "counterexample ({} executed transitions):",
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
    fn check_invariants(_sut: &mut Self::SystemUnderTest, _reference: &StateOf<Self>) {}
}

struct FailureCapture<T> {
    by_reason: BTreeMap<String, Vec<T>>,
    last: Option<String>,
}

impl<T> Default for FailureCapture<T> {
    fn default() -> Self {
        Self {
            by_reason: BTreeMap::new(),
            last: None,
        }
    }
}

impl<T: Clone> FailureCapture<T> {
    fn record(&mut self, reason: String, recorded: &[T]) {
        if !reason.is_empty() {
            self.last = Some(reason.clone());
            self.by_reason.insert(reason, recorded.to_vec());
        }
    }

    fn take_for_reason(&mut self, reason: &str) -> Vec<T> {
        self.by_reason
            .remove(reason)
            .or_else(|| self.by_reason.remove(self.last.as_deref()?))
            .unwrap_or_default()
    }
}

fn capture_failure<T: Clone, R>(
    capture: &RefCell<FailureCapture<T>>,
    recorded: &RefCell<Vec<T>>,
    body: impl FnOnce() -> R,
) -> R {
    match catch_unwind(AssertUnwindSafe(body)) {
        Ok(value) => value,
        Err(panic) => {
            capture
                .borrow_mut()
                .record(panic_message(panic.as_ref()), &recorded.borrow());
            resume_unwind(panic);
        }
    }
}

struct Running<'a, M: MachineTest> {
    reference: Option<StateOf<M>>,
    sut: Option<M::SystemUnderTest>,
    recorded: &'a RefCell<Vec<TransitionOf<M>>>,
    capture: &'a RefCell<FailureCapture<TransitionOf<M>>>,
    stats: &'a RefCell<RunStats>,
}

impl<M: MachineTest> Running<'_, M> {
    #[expect(clippy::needless_pass_by_value, reason = "hegel rule signature")]
    fn step(&mut self, tc: TestCase) {
        let Some(reference) = &self.reference else {
            return;
        };
        let (transition, allowed) = capture_failure(self.capture, self.recorded, || {
            let transition = M::Reference::transitions(reference, &tc);
            let allowed = M::Reference::preconditions(reference, &transition);
            (transition, allowed)
        });
        if !allowed {
            let mut stats = self.stats.borrow_mut();
            stats.rejected_transitions = stats.rejected_transitions.saturating_add(1);
            drop(stats);
            tc.reject();
        }
        let (Some(reference), Some(sut)) = (self.reference.take(), self.sut.take()) else {
            return;
        };
        self.recorded.borrow_mut().push(transition.clone());
        let (reference, sut) = capture_failure(self.capture, self.recorded, || {
            let reference = M::Reference::apply(reference, &transition);
            let sut = M::apply(sut, &reference, transition);
            (reference, sut)
        });
        let mut stats = self.stats.borrow_mut();
        stats.executed_transitions = stats.executed_transitions.saturating_add(1);
        drop(stats);
        self.sut = Some(sut);
        self.reference = Some(reference);
    }

    fn laws(&mut self, _: TestCase) {
        if let (Some(reference), Some(sut)) = (&self.reference, &mut self.sut) {
            capture_failure(self.capture, self.recorded, || {
                M::check_invariants(sut, reference);
            });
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
) -> Result<RunStats, Failure<TransitionOf<M>>> {
    let steps = settings.steps();
    let capture: RefCell<FailureCapture<TransitionOf<M>>> = RefCell::new(FailureCapture::default());
    let stats = RefCell::new(RunStats::default());
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        Hegel::new(|tc: TestCase| {
            let recorded = RefCell::new(Vec::new());
            let reference = capture_failure(&capture, &recorded, || M::Reference::init_state(&tc));
            let sut = capture_failure(&capture, &recorded, || M::init_test(&reference));
            hegel::stateful::machine(Running::<M> {
                reference: Some(reference),
                sut: Some(sut),
                recorded: &recorded,
                capture: &capture,
                stats: &stats,
            })
            .steps(steps)
            .run(tc);
            let trace_len = recorded.borrow().len();
            let mut run_stats = stats.borrow_mut();
            run_stats.cases = run_stats.cases.saturating_add(1);
            run_stats.max_trace_len = run_stats.max_trace_len.max(trace_len);
        })
        .settings(settings.hegel().report_multiple_failures(false))
        .run();
    }));
    match outcome {
        Ok(()) => {
            let final_stats = stats.into_inner();
            assert!(
                final_stats.cases > 0 && final_stats.executed_transitions > 0,
                "vacuous property run in {}: executed {} cases and {} transitions",
                settings.source_file(),
                final_stats.cases,
                final_stats.executed_transitions,
            );
            Ok(final_stats)
        }
        Err(panic) => {
            let msg = panic_message(panic.as_ref());
            let transitions = capture.borrow_mut().take_for_reason(&msg);
            Err(Failure {
                reason: format!("{msg}\nin {}", settings.source_file()),
                transitions,
            })
        }
    }
}

pub(crate) fn replay_machine<M: MachineTest>(
    initial: StateOf<M>,
    transitions: Vec<TransitionOf<M>>,
) {
    let mut reference = initial;
    let mut sut = M::init_test(&reference);
    M::check_invariants(&mut sut, &reference);
    for transition in transitions {
        reference = M::Reference::apply(reference, &transition);
        sut = M::apply(sut, &reference, transition);
        M::check_invariants(&mut sut, &reference);
    }
}

pub fn assert_hegel(cases: u64, property: impl FnMut(TestCase)) {
    Hegel::new(property).settings(hegel_settings(cases)).run();
}
