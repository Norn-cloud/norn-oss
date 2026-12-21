mod history;
mod scenarios;

use std::fmt::Debug;
use std::io::Write as _;

use crate::hegel_support::{TestCase, cases, gs};
use norn_cell::JournalMode;

pub(super) type VoprResult<T = ()> = Result<T, String>;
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
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct CoverageCounters {
    pub(super) commits: u64,
    pub(super) reopens: u64,
    pub(super) disk_full_refusals: u64,
    pub(super) callback_refusals: u64,
    pub(super) conflicts: u64,
    pub(super) clock_jumps: u64,
    pub(super) disclosure_refusals: u64,
    pub(super) outbox_stale_acks: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sabotage {
    None,
    LoseClock,
    LeakRefusedWrite,
    RetagStaleAck,
    WriteSibling,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum VoprStep {
    StorageAndDiskFull,
    StormyClocks,
    HostileOutbox,
    GovernedDisclosure,
    PoisonAndIsolation,
    NativeCallbackRefinement,
}

const ALL_STEPS: [VoprStep; 6] = [
    VoprStep::StorageAndDiskFull,
    VoprStep::StormyClocks,
    VoprStep::HostileOutbox,
    VoprStep::GovernedDisclosure,
    VoprStep::PoisonAndIsolation,
    VoprStep::NativeCallbackRefinement,
];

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
    (got == want)
        .then_some(())
        .ok_or_else(|| format!("{tag}: expected {want:?}, got {got:?}"))
}
pub(super) fn req(tag: &str, cond: bool) -> VoprResult {
    cond.then_some(()).ok_or_else(|| format!("{tag}: failed"))
}
pub(super) fn ok<T, E: Debug>(res: Result<T, E>) -> VoprResult<T> {
    res.map_err(|err| format!("{err:?}"))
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
        let res = match step {
            VoprStep::StorageAndDiskFull => run.storage_and_disk_full(),
            VoprStep::StormyClocks => run.stormy_clocks(),
            VoprStep::HostileOutbox => run.hostile_outbox(),
            VoprStep::GovernedDisclosure => run.check_governed_disclosure(),
            VoprStep::PoisonAndIsolation => run.check_poison_and_isolation(),
            VoprStep::NativeCallbackRefinement => run.native_callback_refinement(),
        };
        res.map_err(|err| format!("step={step:?}: {err}"))?;
    }
    Ok(())
}

fn ddmin_steps<T: Copy>(trace: &[T], fails: impl Fn(&[T]) -> bool) -> Vec<T> {
    if trace.is_empty() || !fails(trace) {
        return trace.to_vec();
    }
    if fails(&[]) {
        return Vec::new();
    }
    let (mut cur, mut parts) = (trace.to_vec(), 2_usize);
    while cur.len() >= 2 {
        let width = cur.len().div_ceil(parts);
        let mut reduced = false;
        'pass: for keep_in in [true, false] {
            let mut start = 0_usize;
            while start < cur.len() {
                let end = start.saturating_add(width).min(cur.len());
                let cand: Vec<T> = cur
                    .iter()
                    .enumerate()
                    .filter_map(|(i, &x)| ((start..end).contains(&i) == keep_in).then_some(x))
                    .collect();
                if !cand.is_empty() && cand.len() < cur.len() && fails(&cand) {
                    cur = cand;
                    parts = if keep_in {
                        2
                    } else {
                        parts.saturating_sub(1).max(2)
                    };
                    reduced = true;
                    break 'pass;
                }
                start = end;
            }
        }
        if !reduced {
            if parts >= cur.len() {
                break;
            }
            parts = parts.saturating_mul(2).min(cur.len());
        }
    }
    cur
}

fn check_floors(c: &CoverageCounters, min: u64) -> VoprResult {
    for (name, got, min) in [
        ("commits", c.commits, min),
        ("reopens", c.reopens, min),
        ("disk_full", c.disk_full_refusals, min),
        ("callback", c.callback_refusals, min),
        ("conflicts", c.conflicts, min),
        ("clock_jumps", c.clock_jumps, min),
        ("disclosure", c.disclosure_refusals, min),
        ("stale_acks", c.outbox_stale_acks, min.saturating_mul(2)),
    ] {
        req(&format!("{name} {got} < {min}"), got >= min)?;
    }
    Ok(())
}

#[test]
fn vopr_seeded_simulation_meets_all_floors() -> VoprResult {
    let mut c = CoverageCounters::default();
    let seeds = (0_u64..8).chain((1_u64..8).map(scenario_seed));
    norn_testkit::finite::check_oracle(seeds, |seed| {
        run_oracle_steps(seed, &ALL_STEPS, &mut c, Sabotage::None, false)
            .map_err(|e| format!("seed={seed:#x}: {e}"))
    })?;
    check_floors(&c, 15)
}

const fn scenario_seed(index: u64) -> u64 {
    index.wrapping_mul(0x9e37_79b9_7f4a_7c15)
}

#[test]
#[ignore = "nightly 2,000-seed VOPR sweep with PRAGMA synchronous = FULL"]
fn vopr_nightly_2000_seed_sweep() -> VoprResult {
    let mut c = CoverageCounters::default();
    for idx in 0_u64..2_000 {
        let seed = scenario_seed(idx);
        if let Err(err) = run_oracle_steps(seed, &ALL_STEPS, &mut c, Sabotage::None, true) {
            let repeats = |cand: &[VoprStep]| {
                let mut probe = CoverageCounters::default();
                run_oracle_steps(seed, cand, &mut probe, Sabotage::None, true)
                    .is_err_and(|failure| failure == err)
            };
            let minimal = ddmin_steps(&ALL_STEPS, repeats);
            let replayed = repeats(&minimal);
            let mode = if seed & 1 == 0 { "WAL" } else { "DELETE" };
            return Err(format!(
                "nightly VOPR failure seed={seed:#x} idx={idx} journal={mode} sync_full=true \
                 steps={ALL_STEPS:?} minimal_1_ddmin={minimal:?} replayed={replayed} error={err}"
            ));
        }
    }
    check_floors(&c, 2_000)?;
    history::sweep()
}

const FAULTS: [(Sabotage, VoprStep, &str); 4] = [
    (Sabotage::LoseClock, VoprStep::StormyClocks, "clock floor"),
    (
        Sabotage::LeakRefusedWrite,
        VoprStep::StorageAndDiskFull,
        "disk rollback",
    ),
    (
        Sabotage::RetagStaleAck,
        VoprStep::HostileOutbox,
        "stale ACK",
    ),
    (Sabotage::WriteSibling, VoprStep::PoisonAndIsolation, "idle"),
];

#[hegel::test(cases(3))]
fn vopr_sabotage_and_ddmin_shrinker(tc: TestCase) {
    let seed = tc.draw(gs::integers::<u64>());
    let run = |steps: &[VoprStep], sab| {
        run_oracle_steps(seed, steps, &mut CoverageCounters::default(), sab, false)
    };
    assert_eq!(run(&ALL_STEPS, Sabotage::None), Ok(()), "seed={seed:#x}");
    for (mutant, step, law) in FAULTS {
        let prefix = format!("step={step:?}: {law}:");
        let fails = |steps: &[VoprStep]| run(steps, mutant).is_err_and(|e| e.starts_with(&prefix));
        assert!(fails(&ALL_STEPS), "seed={seed:#x} expected {prefix}");
        if mutant == Sabotage::RetagStaleAck {
            assert_eq!(ddmin_steps(&ALL_STEPS, fails), [VoprStep::HostileOutbox]);
            assert!(!fails(&[]));
        }
    }
}

#[test]
fn planted_faults_are_detected_by_their_own_oracle() -> VoprResult {
    for (mutant, step, law) in FAULTS {
        let mut seeds = Vec::new();
        for seed in [0, 1] {
            let run =
                |sab| run_oracle_steps(seed, &[step], &mut CoverageCounters::default(), sab, false);
            run(Sabotage::None)?;
            let err = run(mutant)
                .err()
                .ok_or_else(|| format!("{mutant:?} survived"))?;
            req(&err, err.starts_with(&format!("step={step:?}: {law}:")))?;
            seeds.push(seed);
        }
        let report = serde_json::json!({"mutant":format!("{mutant:?}"), "law":law, "seeds":seeds});
        ok(writeln!(
            std::io::stderr().lock(),
            "VOPR_MUTANT_COVERAGE {report}"
        ))?;
    }
    Ok(())
}

pub(super) fn regressions() -> VoprResult {
    run_oracle_steps(
        1,
        &ALL_STEPS,
        &mut CoverageCounters::default(),
        Sabotage::None,
        true,
    )?;
    let isolation = [VoprStep::GovernedDisclosure, VoprStep::PoisonAndIsolation];
    let fails = |steps: &[VoprStep]| {
        run_oracle_steps(
            0,
            steps,
            &mut CoverageCounters::default(),
            Sabotage::WriteSibling,
            false,
        )
        .is_err_and(|e| e.starts_with("step=PoisonAndIsolation: idle:"))
    };
    run_oracle_steps(
        0,
        &isolation,
        &mut CoverageCounters::default(),
        Sabotage::None,
        false,
    )?;
    eq(
        "shrink sibling write",
        &ddmin_steps(&isolation, fails),
        &vec![VoprStep::PoisonAndIsolation],
    )?;
    history::regressions()
}

pub(super) fn memory_sample() -> VoprResult {
    history::contention::sweep(0, 256, 0)
}

#[test]
#[ignore = "nightly and release in-memory contention histories"]
fn memory_nightly_100000_histories() -> VoprResult {
    history::contention::sweep(norn_testkit::Settings::campaign_seed(), 100_000, 64)
}

#[test]
#[ignore = "read a saved contention history from stdin"]
fn replay_contention() -> VoprResult {
    history::contention::replay()
}

#[test]
#[ignore = "read a saved JSON history from stdin"]
fn replay_history() -> VoprResult {
    history::replay()
}
