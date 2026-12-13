//! Deterministic simulation harness (`norn-vopr`) over real `norn-kernel`
//! and `SqliteCell` storage, checked against the `MemoryCell` oracle.

mod scenarios;

use std::fmt::Debug;

use norn_cell::JournalMode;

pub(super) type VoprResult<T = ()> = Result<T, String>;
/// Deterministic `SplitMix64` PRNG supporting seed zero.
#[derive(Debug, Clone, Copy)]
pub(super) struct VoprRng(pub(super) u64);
impl VoprRng {
    pub(super) const fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut w = self.0;
        w = (w ^ (w >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        w = (w ^ (w >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        w ^ (w >> 31)
    }
    pub(super) fn pick(&mut self, bound: u32) -> u32 {
        let m = u64::from(bound.max(1));
        u32::try_from(self.next_u64().checked_rem(m).unwrap_or_default()).unwrap_or_default()
    }
    pub(super) const fn coin(&mut self) -> bool {
        self.next_u64() & 1 == 1
    }
}
/// Observed-outcome hit counters enforced after every PR VOPR run.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct CoverageCounters {
    pub(super) commits: u64,
    pub(super) reopens: u64,
    pub(super) disk_full_refusals: u64,
    pub(super) conflicts: u64,
    pub(super) clock_jumps: u64,
    pub(super) twin_world_checks: u64,
    pub(super) disclosure_refusals: u64,
    pub(super) envelope_rollbacks: u64,
    pub(super) outbox_stale_acks: u64,
    pub(super) upgrade_rollbacks: u64,
}
/// Test-only sabotage hooks verified by the self-test so every oracle check stays live.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sabotage {
    None,
    DropCommitReplayCheck,
    AllowBackwardsClock,
    LeakMarkedValueToPublic,
    SkipDiskFullRollbackCheck,
    AcceptStaleGenerationAck,
    CorruptModelHashOnReopen,
    IgnoreFuelExhaustion,
    SkipSiblingCellIsolation,
}
/// Individual VOPR simulation phases for traceable execution and delta-debugging.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum VoprStep {
    StorageAndDiskFull,
    HotUpgrade,
    ConcurrencyAndBudgets,
    StormyClocks,
    HostileOutbox,
    GovernedDisclosure,
    DerivedLineage,
    PoisonAndIsolation,
    NativeDoRefinement,
}

const ALL_STEPS: [VoprStep; 9] = [
    VoprStep::StorageAndDiskFull,
    VoprStep::HotUpgrade,
    VoprStep::ConcurrencyAndBudgets,
    VoprStep::StormyClocks,
    VoprStep::HostileOutbox,
    VoprStep::GovernedDisclosure,
    VoprStep::DerivedLineage,
    VoprStep::PoisonAndIsolation,
    VoprStep::NativeDoRefinement,
];

fn base_steps() -> &'static [VoprStep] {
    ALL_STEPS.split_last().map_or(&ALL_STEPS, |(_, head)| head)
}

/// Per-seed simulation context shared across all VOPR torture classes.
pub(super) struct Run<'a> {
    pub(super) rng: VoprRng,
    pub(super) j: JournalMode,
    pub(super) sync_full: bool,
    pub(super) c: &'a mut CoverageCounters,
    pub(super) sab: Sabotage,
}

pub(super) const fn bump(slot: &mut u64) {
    *slot = slot.saturating_add(1);
}
pub(super) fn eq<T: PartialEq + Debug + ?Sized>(tag: &str, got: &T, want: &T) -> VoprResult {
    let err = || format!("{tag}: expected {want:?}, got {got:?}");
    (got == want).then_some(()).ok_or_else(err)
}
pub(super) fn req(tag: &str, cond: bool) -> VoprResult {
    cond.then_some(()).ok_or_else(|| format!("{tag}: failed"))
}
pub(super) fn ok<T, E: Debug>(res: Result<T, E>) -> VoprResult<T> {
    res.map_err(|err| format!("{err:?}"))
}

fn run_step(run: &mut Run<'_>, step: VoprStep) -> VoprResult {
    match step {
        VoprStep::StorageAndDiskFull => run.storage_and_disk_full(),
        VoprStep::HotUpgrade => run.hot_upgrade(),
        VoprStep::ConcurrencyAndBudgets => run.concurrency_and_budgets(),
        VoprStep::StormyClocks => run.stormy_clocks(),
        VoprStep::HostileOutbox => run.hostile_outbox(),
        VoprStep::GovernedDisclosure => run.check_governed_disclosure(),
        VoprStep::DerivedLineage => run.check_derived_lineage(),
        VoprStep::PoisonAndIsolation => run.check_poison_and_isolation(),
        VoprStep::NativeDoRefinement => run.native_do_refinement(),
    }
}

fn run_oracle_steps(
    seed: u64,
    steps: &[VoprStep],
    c: &mut CoverageCounters,
    sab: Sabotage,
    sync_full: bool,
) -> VoprResult {
    let j = if seed & 1 == 0 {
        JournalMode::Wal
    } else {
        JournalMode::Delete
    };
    let mut run = Run {
        rng: VoprRng(seed),
        j,
        sync_full,
        c,
        sab,
    };
    for &step in steps {
        run_step(&mut run, step).map_err(|err| format!("step={step:?}: {err}"))?;
    }
    Ok(())
}

fn slice_window<T: Copy>(items: &[T], start: usize, end: usize, keep_inside: bool) -> Vec<T> {
    items
        .iter()
        .enumerate()
        .filter_map(|(idx, &item)| ((start..end).contains(&idx) == keep_inside).then_some(item))
        .collect()
}

/// Deterministic 1-minimal Zeller delta-debugging shrinker over step sequences.
fn ddmin_steps<T: Copy>(trace: &[T], fails: impl Fn(&[T]) -> bool) -> Vec<T> {
    if trace.is_empty() || !fails(trace) {
        return trace.to_vec();
    }
    if fails(&[]) {
        return Vec::new();
    }
    let (mut current, mut partitions) = (trace.to_vec(), 2_usize);
    while current.len() >= 2 {
        let width = current.len().div_ceil(partitions);
        let mut reduced = false;
        'pass: for keep_inside in [true, false] {
            let mut start = 0_usize;
            while start < current.len() {
                let end = start.saturating_add(width).min(current.len());
                let cand = slice_window(&current, start, end, keep_inside);
                if !cand.is_empty() && cand.len() < current.len() && fails(&cand) {
                    current = cand;
                    let dec = partitions.saturating_sub(1).max(2);
                    partitions = if keep_inside { 2 } else { dec };
                    reduced = true;
                    break 'pass;
                }
                start = end;
            }
        }
        if !reduced {
            if partitions >= current.len() {
                break;
            }
            partitions = partitions.saturating_mul(2).min(current.len());
        }
    }
    current
}

fn check_floors(c: &CoverageCounters, scale: u64) -> VoprResult {
    for (name, actual, base) in [
        ("commits", c.commits, 16_u64),
        ("reopens", c.reopens, 16),
        ("disk_full_refusals", c.disk_full_refusals, 8),
        ("conflicts", c.conflicts, 16),
        ("clock_jumps", c.clock_jumps, 16),
        ("twin_world_checks", c.twin_world_checks, 8),
        ("disclosure_refusals", c.disclosure_refusals, 8),
        ("envelope_rollbacks", c.envelope_rollbacks, 8),
        ("outbox_stale_acks", c.outbox_stale_acks, 8),
        ("upgrade_rollbacks", c.upgrade_rollbacks, 8),
    ] {
        let min = base.saturating_mul(scale);
        req(&format!("{name} {actual} < {min}"), actual >= min)?;
    }
    Ok(())
}

#[test]
fn vopr_seeded_simulation_meets_all_floors() -> VoprResult {
    let mut c = CoverageCounters::default();
    for (base, steps) in [(0_u64, ALL_STEPS.as_slice()), (8_u64, base_steps())] {
        for offset in 0_u64..8 {
            let idx = base.saturating_add(offset);
            let seed = idx.wrapping_mul(0x9e37_79b9_7f4a_7c15);
            run_oracle_steps(seed, steps, &mut c, Sabotage::None, false)
                .map_err(|e| format!("seed={seed:#x}: {e}"))?;
        }
    }
    check_floors(&c, 1)
}

#[test]
fn vopr_sabotage_self_test_kills_every_mutant() -> VoprResult {
    norn_testkit::check_property(
        &norn_testkit::Settings::new(file!()).cases(3),
        &(proptest::num::u64::ANY),
        |seed| {
            let run = || -> VoprResult {
                let mut base = CoverageCounters::default();
                run_oracle_steps(seed, base_steps(), &mut base, Sabotage::None, false)?;
                for (mutant, want) in [
                    (Sabotage::DropCommitReplayCheck, "replay record"),
                    (Sabotage::AllowBackwardsClock, "clock floor"),
                    (Sabotage::LeakMarkedValueToPublic, "twin low bytes"),
                    (Sabotage::SkipDiskFullRollbackCheck, "disk rb"),
                    (Sabotage::AcceptStaleGenerationAck, "stale ACK"),
                    (Sabotage::CorruptModelHashOnReopen, "model hash"),
                    (Sabotage::IgnoreFuelExhaustion, "envelope rollback"),
                    (Sabotage::SkipSiblingCellIsolation, "idle"),
                ] {
                    let mut c = CoverageCounters::default();
                    let e = run_oracle_steps(seed, base_steps(), &mut c, mutant, false).err();
                    req(want, e.is_some_and(|m| m.contains(want)))?;
                }
                Ok(())
            };
            let result = run();
            result.map_err(|error| proptest::test_runner::TestCaseError::fail(error.to_string()))
        },
    );
    Ok(())
}

#[test]
fn vopr_ddmin_shrinker_produces_deterministic_1_minimal_trace() -> VoprResult {
    norn_testkit::check_property(
        &norn_testkit::Settings::new(file!()).cases(3),
        &(proptest::num::u64::ANY),
        |seed| {
            let run = || -> VoprResult {
                let vopr_fails = |steps: &[VoprStep]| {
                    let mut c = CoverageCounters::default();
                    run_oracle_steps(
                        seed,
                        steps,
                        &mut c,
                        Sabotage::AcceptStaleGenerationAck,
                        false,
                    )
                    .is_err()
                };
                let min_vopr = ddmin_steps(base_steps(), vopr_fails);
                eq(
                    "vopr ddmin",
                    min_vopr.as_slice(),
                    [VoprStep::HostileOutbox].as_slice(),
                )?;
                eq(
                    "vopr repeat",
                    &ddmin_steps(base_steps(), vopr_fails),
                    &min_vopr,
                )?;
                req("1-minimal vopr", !vopr_fails(&[]))
            };
            let result = run();
            result.map_err(|error| proptest::test_runner::TestCaseError::fail(error.to_string()))
        },
    );
    Ok(())
}

#[test]
#[ignore = "#401: nightly 2,000-seed VOPR sweep with PRAGMA synchronous = FULL"]
fn vopr_nightly_2000_seed_sweep() -> VoprResult {
    let mut c = CoverageCounters::default();
    for base in [0_u64, 500, 1_000, 1_500] {
        for offset in 0_u64..500 {
            let idx = base.saturating_add(offset);
            let seed = idx.wrapping_mul(0x9e37_79b9_7f4a_7c15);
            let steps = if idx.checked_rem(8) == Some(0) {
                ALL_STEPS.as_slice()
            } else {
                base_steps()
            };
            if let Err(err) = run_oracle_steps(seed, steps, &mut c, Sabotage::None, true) {
                let minimal = ddmin_steps(steps, |cand| {
                    let mut probe = CoverageCounters::default();
                    run_oracle_steps(seed, cand, &mut probe, Sabotage::None, true).is_err()
                });
                let mode = if seed & 1 == 0 { "WAL" } else { "DELETE" };
                return Err(format!(
                    "nightly VOPR failure seed={seed:#x} idx={idx} journal={mode} sync_full=true \
                     steps={steps:?} minimal_1_ddmin={minimal:?} error={err}"
                ));
            }
        }
    }
    check_floors(&c, 125)?;
    Ok(())
}
