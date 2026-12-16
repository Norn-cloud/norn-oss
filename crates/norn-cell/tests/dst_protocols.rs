#![doc = " Seeded and Hegel-shrunk schedules over real SQLite federation actors."]

use std::collections::{BTreeMap, BTreeSet};

use crate::hegel_support::{TestCase, VecOf, With, assert_hegel, draw};
use crate::multi_cell_commitment::{TestResult, open_with, owner, topology};
use norn_cell::StoreOptions;
use norn_cell::cell_identity::{CellId, CellOwnership};
use norn_cell::engine::{EngineFault, EngineFaultKind, FaultEngine, FaultSwitch, NativeEngine};
use norn_cell::federation::{
    ActorReceipt, CellCommand as Cmd, CellSplitHandoff as Handoff, FederationError as Fe, NornCell,
    PartitionTopology,
};
use norn_kernel::cell_commitment::{
    CommitmentEnvelope as Env,
    CommitmentError::{Deadline, InvalidTransition},
    CommitmentId, CommitmentState as State,
};
use norn_kernel::escrow::{EscrowBudget, EscrowError::InsufficientSlack, EscrowId};
use tempfile::TempDir;

type FaultCell = NornCell<FaultEngine<NativeEngine>>;
type Picker<'a> = &'a mut dyn FnMut(u32) -> u32;

struct Fixture(TempDir, PartitionTopology, [CellOwnership; 2], EscrowId);
impl Fixture {
    fn new(name: &str, share: u64) -> TestResult<(Self, EscrowBudget)> {
        let (dir, (_, _, topo)) = (tempfile::tempdir()?, topology()?);
        let owners = [owner('a', 0)?, owner('b', 0)?];
        let allocs = owners.iter().map(|o| (o.cell.clone(), share)).collect();
        let budget = EscrowBudget::new(name.to_owned(), share.saturating_mul(2), allocs)?;
        let quota = budget.id()?;
        Ok((Self(dir, topo, owners, quota), budget))
    }
    fn dst_id(&self) -> &CellId {
        &self.2[1].cell
    }
    fn open_native(&self, name: &str, who: CellOwnership) -> Result<NornCell, Fe> {
        let p = self.0.path().join(name);
        let eng = NativeEngine::open_unsynced(&p, StoreOptions::default())?;
        open_with(eng, who, &self.1)
    }
}

fn splitmix(s: &mut u64, bound: u32) -> u32 {
    *s = s.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut w = *s;
    w = (w ^ (w >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    w = (w ^ (w >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    u32::try_from((w ^ (w >> 31)).checked_rem(u64::from(bound)).unwrap_or(0)).unwrap_or(0)
}
fn seeded<T>(mut s: u64, n: usize, op: fn(Picker<'_>) -> T) -> Vec<T> {
    (0..n).map(|_| op(&mut |b| splitmix(&mut s, b))).collect()
}
fn draw_ops<T>(tc: &TestCase, max: usize, op: fn(Picker<'_>) -> T) -> Vec<T> {
    let step = With(|c: &TestCase| op(&mut |b| draw(c, 0..b)));
    draw(tc, VecOf(step, 1..=max))
}
fn bump(k: &mut u64) -> u64 {
    let v = *k;
    *k = v.saturating_add(1);
    v
}

#[derive(Clone, Copy, Debug)]
enum EscrowOp {
    Spend(usize, Option<u32>),
    Reserve(usize, Option<u32>),
    Deliver(usize),
    Resolve(usize, State),
    Ack(usize),
    Partition(bool),
    Restart(usize),
    Tick,
}
fn escrow_op(p: Picker<'_>) -> EscrowOp {
    let (n, i) = (usize::from(p(2) == 1), usize::try_from(p(6)).unwrap_or(0));
    let c = (p(5) == 0).then(|| p(12));
    match p(11) {
        0 | 1 => EscrowOp::Spend(n, c),
        2 | 3 => EscrowOp::Reserve(n, c),
        4 | 5 => EscrowOp::Deliver(i),
        6 => match p(3) {
            0 => EscrowOp::Resolve(i, State::Accepted),
            1 => EscrowOp::Resolve(i, State::Expired),
            _ => EscrowOp::Resolve(i, State::Released),
        },
        7 => EscrowOp::Ack(n),
        8 => EscrowOp::Partition(p(2) == 1),
        9 => EscrowOp::Restart(n),
        _ => EscrowOp::Tick,
    }
}

struct Escrow {
    fx: Fixture,
    switches: [FaultSwitch; 2],
    cells: [Option<FaultCell>; 2],
    net: Vec<Env>,
    tracked: Vec<CommitmentId>,
    settled: BTreeSet<CommitmentId>,
    previous: [(u64, BTreeMap<CommitmentId, State>); 2],
    split: bool,
    now: u64,
    key: u64,
}
impl Escrow {
    fn run(ops: &[EscrowOp]) -> TestResult {
        let (fx, budget) = Fixture::new("dst-cap", 2)?;
        let mut c = Self {
            fx,
            switches: [FaultSwitch::default(), FaultSwitch::default()],
            cells: [None, None],
            net: Vec::new(),
            tracked: Vec::new(),
            settled: BTreeSet::new(),
            previous: Default::default(),
            split: false,
            now: 1,
            key: 2,
        };
        for n in 0..2 {
            c.reopen(n)?;
            c.actor(n)?.submit(1, 1, Cmd::Install(&budget))?;
        }
        for &op in ops {
            match op {
                EscrowOp::Spend(n, cr) => c.write(n, false, cr)?,
                EscrowOp::Reserve(n, cr) => c.write(n, true, cr)?,
                EscrowOp::Deliver(i) => c.deliver(i)?,
                EscrowOp::Resolve(i, s) => c.resolve(i, s)?,
                EscrowOp::Ack(n) => {
                    if let Some(m) = c.actor(n)?.outbox(0, 8)?.value.first() {
                        let (k, now) = (bump(&mut c.key), c.now);
                        let cmd = Cmd::Acknowledge {
                            commit_seq: m.sender_commit_seq,
                        };
                        c.actor(n)?.submit(k, now, cmd)?;
                    }
                }
                EscrowOp::Partition(s) => c.split = s,
                EscrowOp::Restart(n) => c.reopen(n)?,
                EscrowOp::Tick => c.now = c.now.saturating_add(1),
            }
            c.check()?;
        }
        Ok(())
    }
    fn actor(&mut self, n: usize) -> TestResult<&mut FaultCell> {
        let slot = self.cells.get_mut(n).ok_or("actor")?;
        slot.as_mut().ok_or_else(|| "missing actor".into())
    }
    fn reopen(&mut self, n: usize) -> TestResult {
        let slot = self.cells.get_mut(n).ok_or("actor")?;
        drop(slot.take());
        let path = self.fx.0.path().join(if n == 0 { "e.db" } else { "n.db" });
        let eng = NativeEngine::open_unsynced(&path, StoreOptions::default())?;
        let switch = self.switches.get(n).ok_or("switch")?.clone();
        let owner = self.fx.2.get(n).ok_or("owner")?.clone();
        *slot = Some(open_with(FaultEngine::new(eng, switch), owner, &self.fx.1)?);
        Ok(())
    }
    fn write(&mut self, n: usize, reserve: bool, crash: Option<u32>) -> TestResult {
        let q = self.fx.3.clone();
        let before = self.actor(n)?.allocation(&q)?.value;
        let (k, now) = (bump(&mut self.key), self.now);
        let [east, north] = &self.fx.2;
        let peer = if n == 0 { north } else { east }.cell.clone();
        let switch = self.switches.get(n).ok_or("switch")?.clone();
        if let Some(at_statement) = crash {
            switch.arm(EngineFault {
                kind: EngineFaultKind::Crash,
                transaction: 1,
                at_statement,
            });
        }
        let expires_at = now.saturating_add(2);
        let cmd = if reserve {
            Cmd::Reserve {
                target: &peer,
                budget: &q,
                amount: 1,
                expires_at,
            }
        } else {
            Cmd::Spend {
                budget: &q,
                amount: 1,
            }
        };
        let res = self.actor(n)?.submit(k, now, cmd);
        if switch.disarm() {
            assert!(res.is_err());
            self.reopen(n)?;
            assert_eq!(self.actor(n)?.allocation(&q)?.value, before);
            return Ok(());
        }
        if before.local_slack() == 0 {
            assert!(matches!(res, Err(Fe::Escrow(InsufficientSlack))));
            return Ok(());
        }
        assert!(crash.is_none(), "scheduled crash fired");
        let rec = res?;
        if reserve {
            let msg = rec.outgoing.ok_or("missing outgoing")?;
            let wire = msg.canonical_json()?;
            assert_eq!(Env::from_canonical_json(&wire)?, msg);
            self.tracked.push(msg.commitment.id.clone());
            self.net.push(msg);
        }
        Ok(())
    }
    fn deliver(&mut self, idx: usize) -> TestResult {
        let Some(pos) = idx.checked_rem(self.net.len()).filter(|_| !self.split) else {
            return Ok(());
        };
        let msg = self.net.get(pos).ok_or("message")?.clone();
        let owners = &self.fx.2;
        let origin = owners.iter().find(|o| &o.cell == msg.sender());
        let sender = origin.ok_or("sender")?.clone();
        let (dst, now) = (usize::from(msg.recipient() == self.fx.dst_id()), self.now);
        let first = self.actor(dst)?.receive(now, &sender, &msg)?;
        self.reopen(dst)?;
        assert_eq!(self.actor(dst)?.receive(now, &sender, &msg)?, first);
        if msg.state.is_terminal() && msg.state != State::Accepted {
            self.settled.insert(msg.commitment.id);
        }
        Ok(())
    }
    fn resolve(&mut self, idx: usize, state: State) -> TestResult {
        let Some(pos) = idx.checked_rem(self.tracked.len()) else {
            return Ok(());
        };
        let id = self.tracked.get(pos).ok_or("commitment")?.clone();
        let dst = usize::from(&id.origin != self.fx.dst_id());
        let (k, now) = (bump(&mut self.key), self.now);
        let cmd = Cmd::Resolve { id: &id, state };
        match self.actor(dst)?.submit(k, now, cmd) {
            Ok(rec) => {
                let msg = rec.outgoing.ok_or("missing terminal")?;
                if state == State::Accepted {
                    self.settled.insert(id);
                }
                self.net.push(msg);
                Ok(())
            }
            Err(Fe::UnknownCommitment | Fe::Commitment(Deadline | InvalidTransition)) => Ok(()),
            Err(e) => Err(format!("unexpected resolve error: {e:?}").into()),
        }
    }
    fn check(&mut self) -> TestResult {
        let q = &self.fx.3;
        let [Some(east), Some(north)] = &self.cells else {
            return Err("missing actor".into());
        };
        let (r0, r1) = (east.allocation(q)?, north.allocation(q)?);
        let merged = r0.frontier.merge(&r1.frontier);
        assert_eq!(merged.map_err(|e| format!("{e:?}"))?.sequences().len(), 2);
        let (a0, a1) = (r0.value, r1.value);
        let inf = u64::try_from(self.tracked.len().saturating_sub(self.settled.len())).unwrap_or(0);
        let spent = a0.used().checked_add(a1.used());
        let a = a0
            .allocated()
            .checked_add(a1.allocated())
            .and_then(|s| s.checked_add(inf));
        assert!(spent.is_some_and(|s| s <= 4) && a == Some(4));
        for ((actor, allocation), (used, states)) in [(east, a0), (north, a1)]
            .into_iter()
            .zip(&mut self.previous)
        {
            assert!(allocation.used() <= allocation.allocated() && allocation.used() >= *used);
            *used = allocation.used();
            for id in &self.tracked {
                let cur = actor.commitment(id)?.value;
                if let Some(old) = states.get(id).copied() {
                    assert!(cur.is_some() && (!old.is_terminal() || cur == Some(old)));
                }
                if let Some(s) = cur {
                    states.insert(id.clone(), s);
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
enum HandoffOp {
    Spend(bool, bool, u64),
    Rotate,
    Fence,
    Copy,
    Publish,
    Restart,
}
fn handoff_op(p: Picker<'_>) -> HandoffOp {
    match p(9) {
        0 => HandoffOp::Rotate,
        1 => HandoffOp::Fence,
        2 => HandoffOp::Copy,
        3 => HandoffOp::Publish,
        4 => HandoffOp::Restart,
        _ => HandoffOp::Spend(p(3) == 0, p(3) == 1, u64::from(p(5)).saturating_add(10)),
    }
}

struct Split {
    fx: Fixture,
    src: NornCell,
    stale: NornCell,
    dst: NornCell,
    phase: Handoff,
    src_gen: u64,
    now: u64,
    admin: u64,
    recs: [BTreeMap<u64, ActorReceipt>; 2],
    frozen: Option<u64>,
}
impl Split {
    fn run(ops: &[HandoffOp]) -> TestResult {
        let (fx, budget) = Fixture::new("handoff-cap", 32)?;
        let mut src = fx.open_native("src.db", fx.2[0].clone())?;
        let stale = fx.open_native("src.db", fx.2[0].clone())?;
        let mut dst = fx.open_native("dst.db", fx.2[1].clone())?;
        src.submit(1, 1, Cmd::Install(&budget))?;
        dst.submit(1, 1, Cmd::Install(&budget))?;
        let mut sim = Self {
            fx,
            src,
            stale,
            dst,
            phase: Handoff::Active,
            src_gen: 0,
            now: 2,
            admin: 101,
            recs: [BTreeMap::new(), BTreeMap::new()],
            frozen: None,
        };
        for &op in ops {
            sim.now = sim.now.saturating_add(1);
            match op {
                HandoffOp::Spend(d, s, k) => sim.spend(d, s, k)?,
                HandoffOp::Rotate => sim.rotate_or_fence(false)?,
                HandoffOp::Fence => sim.rotate_or_fence(true)?,
                HandoffOp::Copy => sim.copy_or_publish(false)?,
                HandoffOp::Publish => sim.copy_or_publish(true)?,
                HandoffOp::Restart => sim.restart()?,
            }
            let n0 = u64::try_from(sim.recs[0].len()).unwrap_or(0);
            if sim.phase == Handoff::Active {
                assert_eq!(sim.src.allocation(&sim.fx.3)?.value.used(), n0);
            } else {
                let read = sim.src.allocation(&sim.fx.3);
                sim.check_err(&read, |e| matches!(e, Fe::Fenced));
                assert_eq!(sim.frozen, Some(n0));
                if matches!(sim.phase, Handoff::HandedOff(_)) {
                    let n1 = u64::try_from(sim.recs[1].len()).unwrap_or(0);
                    assert_eq!(sim.dst.allocation(&sim.fx.3)?.value.used(), n1);
                }
            }
        }
        Ok(())
    }
    fn is_redirect<T>(&self, r: &Result<T, Fe>) -> bool {
        matches!(r, Err(Fe::Redirect(t)) if t == self.fx.dst_id())
    }
    fn check_err<T>(&self, r: &Result<T, Fe>, ok: fn(&Fe) -> bool) {
        if matches!(self.phase, Handoff::HandedOff(_)) {
            assert!(self.is_redirect(r));
        } else {
            assert!(matches!(r, Err(e) if ok(e)));
        }
    }
    fn record(receipts: &mut BTreeMap<u64, ActorReceipt>, key: u64, rec: ActorReceipt) {
        if let Some(prev) = receipts.get(&key) {
            assert_eq!(&rec, prev);
        } else {
            receipts.insert(key, rec);
        }
    }
    fn spend(&mut self, on_dest: bool, stale: bool, key: u64) -> TestResult {
        let cmd = Cmd::Spend {
            budget: &self.fx.3,
            amount: 1,
        };
        if stale && self.src_gen > 0 {
            let r = self.stale.submit(key, self.now, cmd);
            self.check_err(&r, |e| matches!(e, Fe::StaleOwnership));
            return Ok(());
        }
        if on_dest {
            if matches!(self.phase, Handoff::HandedOff(_)) {
                let rec = self.dst.submit(key, self.now, cmd)?;
                Self::record(&mut self.recs[1], key, rec);
            }
            return Ok(());
        }
        let r = self.src.submit(key, self.now, cmd);
        if self.phase == Handoff::Active {
            Self::record(&mut self.recs[0], key, r?);
        } else {
            self.check_err(&r, |e| matches!(e, Fe::Fenced));
        }
        Ok(())
    }
    fn rotate_or_fence(&mut self, fence: bool) -> TestResult {
        let key = bump(&mut self.admin);
        if fence && self.phase == Handoff::Active {
            self.frozen = Some(self.src.allocation(&self.fx.3)?.value.used());
        }
        let destination = self.fx.dst_id();
        let cmd = if fence {
            Cmd::Fence { destination }
        } else {
            Cmd::Rotate
        };
        let r = self.src.submit(key, self.now, cmd);
        if self.phase != Handoff::Active {
            self.check_err(&r, |e| matches!(e, Fe::Fenced));
            return Ok(());
        }
        r?;
        self.src_gen = self.src_gen.saturating_add(1);
        self.src = self.fx.open_native("src.db", owner('a', self.src_gen)?)?;
        if fence {
            self.phase = Handoff::Fenced(self.fx.dst_id().clone());
            assert_eq!(self.src.handoff()?, self.phase);
        }
        Ok(())
    }
    fn copy_or_publish(&mut self, publish: bool) -> TestResult {
        let key = bump(&mut self.admin);
        let snap_path = self.fx.0.path().join("snap.db");
        let dst = self.fx.dst_id().clone();
        if !publish && matches!(self.phase, Handoff::Fenced(_)) {
            self.src.backup_to_file(&snap_path)?;
            self.src.submit(key, self.now, Cmd::SnapshotCopied)?;
            self.phase = Handoff::SnapshotCopied(dst.clone());
            let snap = self.fx.open_native("snap.db", owner('a', self.src_gen)?)?;
            assert_eq!(snap.handoff()?, Handoff::Fenced(dst));
            return Ok(());
        }
        let cmd = if publish {
            Cmd::HandOff
        } else {
            Cmd::SnapshotCopied
        };
        let r = self.src.submit(key, self.now, cmd);
        if publish && matches!(self.phase, Handoff::SnapshotCopied(_)) {
            r?;
            self.phase = Handoff::HandedOff(dst);
            assert!(self.is_redirect(&self.src.backup_to_file(&snap_path)));
            return Ok(());
        }
        self.check_err(&r, |e| matches!(e, Fe::InvalidHandoff));
        Ok(())
    }
    fn restart(&mut self) -> TestResult {
        let r = self.fx.open_native("src.db", owner('a', self.src_gen)?);
        if matches!(self.phase, Handoff::HandedOff(_)) {
            assert!(self.is_redirect(&r));
            return Ok(());
        }
        self.src = r?;
        assert_eq!(self.src.handoff()?, self.phase);
        if self.src_gen > 0 {
            let stale = self.fx.open_native("src.db", owner('a', 0)?);
            assert!(matches!(stale, Err(Fe::StaleOwnership)));
        }
        Ok(())
    }
}

fn assert_ok(res: TestResult, ctx: &(impl std::fmt::Debug + ?Sized)) {
    assert_eq!(res.map_err(|e| e.to_string()), Ok(()), "{ctx:?}");
}
#[test]
fn two_cell_protocols_survive_partition_and_handoff_interleavings() {
    for seed in 0..32 {
        let (e, h) = (seeded(seed, 32, escrow_op), seeded(seed, 24, handoff_op));
        assert_ok(Escrow::run(&e), &("escrow", seed, &e));
        assert_ok(Split::run(&h), &("handoff", seed, &h));
    }
    assert_hegel(8, |tc| {
        assert_ok(Escrow::run(&draw_ops(&tc, 32, escrow_op)), "escrow");
    });
    assert_hegel(8, |tc| {
        assert_ok(Split::run(&draw_ops(&tc, 24, handoff_op)), "handoff");
    });
}
