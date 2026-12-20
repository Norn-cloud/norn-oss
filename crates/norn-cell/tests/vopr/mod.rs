mod scenarios;

use crate::hegel_support::{Gen, TestCase, cases, draw, gs};
use std::fmt::Debug;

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
    pub(super) conflicts: u64,
    pub(super) clock_jumps: u64,
    pub(super) disclosure_refusals: u64,
    pub(super) outbox_stale_acks: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sabotage {
    None,
    AllowBackwardsClock,
    SkipDiskFullRollbackCheck,
    AcceptStaleGenerationAck,
    SkipSiblingCellIsolation,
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
    for (name, got) in [
        ("commits", c.commits),
        ("reopens", c.reopens),
        ("disk_full", c.disk_full_refusals),
        ("conflicts", c.conflicts),
        ("clock_jumps", c.clock_jumps),
        ("disclosure", c.disclosure_refusals),
        ("stale_acks", c.outbox_stale_acks),
    ] {
        req(&format!("{name} {got} < {min}"), got >= min)?;
    }
    Ok(())
}

#[test]
fn vopr_seeded_simulation_meets_all_floors() -> VoprResult {
    let mut c = CoverageCounters::default();
    norn_testkit::finite::check_oracle(0_u64..8, |idx| {
        let seed = idx.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        run_oracle_steps(seed, &ALL_STEPS, &mut c, Sabotage::None, false)
            .map_err(|e| format!("seed={seed:#x}: {e}"))
    })?;
    check_floors(&c, 8)
}

#[test]
#[ignore = "nightly 2,000-seed VOPR sweep with PRAGMA synchronous = FULL"]
fn vopr_nightly_2000_seed_sweep() -> VoprResult {
    let mut c = CoverageCounters::default();
    for idx in 0_u64..2_000 {
        let seed = idx.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        if let Err(err) = run_oracle_steps(seed, &ALL_STEPS, &mut c, Sabotage::None, true) {
            let minimal = ddmin_steps(&ALL_STEPS, |cand| {
                let mut probe = CoverageCounters::default();
                run_oracle_steps(seed, cand, &mut probe, Sabotage::None, true).is_err()
            });
            let mode = if seed & 1 == 0 { "WAL" } else { "DELETE" };
            return Err(format!(
                "nightly VOPR failure seed={seed:#x} idx={idx} journal={mode} sync_full=true \
                 steps={ALL_STEPS:?} minimal_1_ddmin={minimal:?} error={err}"
            ));
        }
    }
    check_floors(&c, 2_000)
}

#[hegel::test(cases(3))]
fn vopr_sabotage_and_ddmin_shrinker(tc: TestCase) {
    let seed = draw(&tc, Gen(gs::integers::<u64>()));
    let run = || -> VoprResult {
        for (mutant, want) in [
            (Sabotage::AllowBackwardsClock, "clock floor"),
            (Sabotage::SkipDiskFullRollbackCheck, "disk rb"),
            (Sabotage::AcceptStaleGenerationAck, "stale ACK"),
            (Sabotage::SkipSiblingCellIsolation, "idle"),
        ] {
            let mut c = CoverageCounters::default();
            let err = run_oracle_steps(seed, &ALL_STEPS, &mut c, mutant, false).err();
            req(want, err.is_some_and(|m| m.contains(want)))?;
        }
        let fails = |steps: &[VoprStep]| {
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
        let min = ddmin_steps(&ALL_STEPS, fails);
        eq(
            "ddmin",
            min.as_slice(),
            [VoprStep::HostileOutbox].as_slice(),
        )?;
        req("1-minimal", !fails(&[]))
    };
    run().unwrap_or_else(|e| panic!("{e}"));
}
