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
/// Per-seed simulation context shared across all VOPR torture classes.
pub(super) struct Run<'a> {
    pub(super) rng: VoprRng,
    pub(super) j: JournalMode,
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

fn run_seed(seed: u64, c: &mut CoverageCounters, sab: Sabotage, with_do: bool) -> VoprResult {
    let j = if seed & 1 == 0 {
        JournalMode::Wal
    } else {
        JournalMode::Delete
    };
    let mut run = Run {
        rng: VoprRng(seed),
        j,
        c,
        sab,
    };
    run.storage_and_disk_full()?;
    run.hot_upgrade()?;
    run.concurrency_and_budgets()?;
    run.stormy_clocks()?;
    run.hostile_outbox()?;
    run.check_governed_disclosure()?;
    run.check_derived_lineage()?;
    run.check_poison_and_isolation()?;
    if with_do {
        run.native_do_refinement()?;
    }
    Ok(())
}

#[test]
fn vopr_seeded_simulation_meets_all_floors() -> VoprResult {
    let mut c = CoverageCounters::default();
    for idx in 0_u64..16 {
        let seed = idx.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        run_seed(seed, &mut c, Sabotage::None, idx < 8)
            .map_err(|e| format!("seed={seed:#x}: {e}"))?;
    }
    for (name, actual, min) in [
        ("commits", c.commits, 16),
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
        req(&format!("{name} {actual} < {min}"), actual >= min)?;
    }
    Ok(())
}

#[test]
fn vopr_sabotage_self_test_kills_every_mutant() -> VoprResult {
    let mut base = CoverageCounters::default();
    run_seed(0x42, &mut base, Sabotage::None, false)?;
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
        let e = run_seed(0x42, &mut c, mutant, false).err();
        req(want, e.is_some_and(|m| m.contains(want)))?;
    }
    Ok(())
}
