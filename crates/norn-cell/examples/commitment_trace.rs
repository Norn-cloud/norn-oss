#![doc = " Emit native SQLite observations for the transfer and handoff models."]
#![doc = " Each invocation uses fresh actors and a single reservation per outcome."]

use norn_cell::cell_identity::{CellId, CellOwnership, OwnershipGeneration};
use norn_cell::federation::{
    AuthorityBoundary, AuthorityKind, CellCommand as Cmd, CellSplitHandoff as Phase,
    FederationError as Fe, NornCell, PartitionPlacement, PartitionTopology,
};
use norn_cell::{HostStore, Model, StoreOptions};
use norn_kernel::cell_commitment::{CommitmentId, CommitmentState as State};
use norn_kernel::escrow::{EscrowBudget, EscrowId};
use serde_json::{Value, json};
use std::{collections::BTreeMap, error::Error, path::Path};

type Run<T> = Result<T, Box<dyn Error>>;

fn open(path: &Path, owner: CellOwnership, topology: &PartitionTopology) -> Run<NornCell> {
    let store = HostStore::open_bound(
        path,
        Model::from_definitions(&[], &[])?,
        StoreOptions::default(),
        &owner.cell,
    )?;
    Ok(NornCell::open(
        store,
        "test/transfer".into(),
        owner,
        topology.clone(),
    )?)
}

fn status(state: Option<State>) -> &'static str {
    match state {
        None => "Empty",
        Some(State::Reserved) => "Reserved",
        Some(State::Accepted) => "Accepted",
        Some(State::Expired) => "Expired",
        Some(State::Released) => "Released",
    }
}

struct Trace {
    budget: EscrowId,
    id: CommitmentId,
    steps: Vec<Value>,
}

impl Trace {
    #[doc = " After the fence, no quota or reservation is readable. Check the denial"]
    #[doc = " instead of substituting the last known balance for an observation."]
    fn record(&mut self, src: &NornCell, dst: &NornCell, action: &str, outcome: &str) -> Run<()> {
        let phase = match src.handoff()? {
            Phase::Active => "Active",
            Phase::Fenced(cell) | Phase::SnapshotCopied(cell) | Phase::HandedOff(cell)
                if cell != dst.ownership().cell =>
            {
                return Err("unexpected destination".into());
            }
            Phase::Fenced(_) => "Fenced",
            Phase::SnapshotCopied(_) => "Copied",
            Phase::HandedOff(_) => "Retired",
        };
        let (source, left, pending) = if phase == "Active" {
            let a = src.allocation(&self.budget)?.value;
            assert_eq!(a.used(), 0);
            (
                status(src.commitment(&self.id)?.value),
                i64::try_from(a.allocated())?,
                !src.outbox(0, 1)?.value.is_empty(),
            )
        } else {
            match src.allocation(&self.budget) {
                Err(Fe::Fenced) if phase != "Retired" => {}
                Err(Fe::Redirect(cell)) if phase == "Retired" && cell == dst.ownership().cell => {}
                _ => return Err("invalid fenced quota response".into()),
            }
            ("Hidden", -1, false)
        };
        let target = status(dst.commitment(&self.id)?.value);
        let refusal = match (action, outcome) {
            ("premature", "TooEarly") => Some("unknown_commitment"),
            ("stale_sender", "Stale") => Some("stale_sender"),
            ("fence", "Pending") => Some("in_flight"),
            ("old_owner", "Stale") => Some("stale_ownership"),
            ("spend", "Closed") => Some("fenced"),
            ("spend", "Redirected") => Some("redirect"),
            _ => None,
        };
        let state = json!({
            "source": source, "target": target, "left": left,
            "right": dst.allocation(&self.budget)?.value.allocated(),
            "pending": pending, "phase": phase,
            "epoch": src.ownership().generation.0, "outcome": outcome
        });
        self.steps.push(if action == "init" {
            json!({"state":state,"refusal":refusal})
        } else {
            let args = if action == "resolve" {
                vec![target]
            } else {
                vec![]
            };
            json!({"state":state,"action":action,"args":args,"refusal":refusal})
        });
        Ok(())
    }
}

fn setup(
    dir: &tempfile::TempDir,
    quota: u64,
) -> Run<(NornCell, NornCell, PartitionTopology, Trace)> {
    let path = dir.path().join("source");
    let owner = |digit: char| -> Run<CellOwnership> {
        Ok(CellOwnership {
            cell: CellId::try_from(digit.to_string().repeat(32))?,
            generation: OwnershipGeneration(0),
        })
    };
    let (a, b) = (owner('a')?, owner('b')?);
    let place = |cell: CellId| {
        (
            AuthorityBoundary {
                kind: AuthorityKind::Store,
                scope: cell.as_str().to_owned(),
            },
            PartitionPlacement {
                cell,
                offline_pinned: None,
                local_only: false,
            },
        )
    };
    let topology = PartitionTopology::new(BTreeMap::from([
        place(a.cell.clone()),
        place(b.cell.clone()),
    ]))
    .map_err(|e| format!("{e:?}"))?;
    let genesis = EscrowBudget::new(
        "one".into(),
        quota.checked_add(1).ok_or("quota overflow")?,
        BTreeMap::from([(a.cell.clone(), quota), (b.cell.clone(), 1)]),
    )?;
    let mut src = open(&path, a.clone(), &topology)?;
    let mut dst = open(&dir.path().join("target"), b, &topology)?;
    src.submit(1, 1, Cmd::Install(&genesis))?;
    dst.submit(1, 1, Cmd::Install(&genesis))?;
    let mut trace = Trace {
        budget: genesis.id()?,
        id: CommitmentId {
            origin: a.cell,
            origin_commit_seq: 2,
        },
        steps: Vec::new(),
    };
    trace.record(&src, &dst, "init", "Ready")?;
    Ok((src, dst, topology, trace))
}

#[doc = " Exercise each independent reason the source is not drained. The released"]
#[doc = " case has acknowledged delivery but still awaits the terminal reply."]
fn history(result: State) -> Run<Vec<Value>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("source");
    let (mut src, mut dst, topology, mut trace) = setup(&dir, 2)?;
    let (a, b) = (src.ownership().clone(), dst.ownership().clone());
    let budget = trace.budget.clone();
    let msg = src
        .submit(
            2,
            2,
            Cmd::Reserve {
                target: &b.cell,
                budget: &budget,
                amount: 1,
                expires_at: 5,
            },
        )?
        .outgoing
        .ok_or("missing reservation")?;
    let id = &msg.commitment.id;
    assert_eq!(id, &trace.id);
    trace.record(&src, &dst, "reserve", "Applied")?;
    let resolve = Cmd::Resolve { id, state: result };
    assert!(matches!(
        dst.submit(2, 2, resolve.clone()),
        Err(Fe::UnknownCommitment)
    ));
    trace.record(&src, &dst, "premature", "TooEarly")?;
    let next = CellOwnership {
        generation: OwnershipGeneration(1),
        ..a.clone()
    };
    assert!(matches!(dst.receive(2, &next, &msg), Err(Fe::StaleSender)));
    trace.record(&src, &dst, "stale_sender", "Stale")?;
    let receipt = dst.receive(2, &a, &msg)?;
    trace.record(&src, &dst, "deliver", "Applied")?;
    let now = if result == State::Expired { 5 } else { 3 };
    let reply = dst
        .submit(2, now, resolve)?
        .outgoing
        .ok_or("missing reply")?;
    trace.record(&src, &dst, "resolve", "Applied")?;
    assert_eq!(dst.receive(now, &a, &msg)?, receipt);
    trace.record(&src, &dst, "deliver", "Duplicate")?;
    let early_ack = result == State::Released;
    if early_ack {
        src.acknowledge(now, &msg)?;
        trace.record(&src, &dst, "ack", "Applied")?;
    }
    let fence = Cmd::Fence {
        destination: &b.cell,
    };
    assert!(matches!(
        src.submit(3, now, fence.clone()),
        Err(Fe::InFlight)
    ));
    trace.record(&src, &dst, "fence", "Pending")?;
    let settled = src.receive(now, &b, &reply)?;
    trace.record(&src, &dst, "settle", "Applied")?;
    src = open(&path, a, &topology)?;
    assert_eq!(src.receive(now, &b, &reply)?, settled);
    trace.record(&src, &dst, "settle", "Duplicate")?;
    if !early_ack {
        assert!(matches!(
            src.submit(3, now, fence.clone()),
            Err(Fe::InFlight)
        ));
        trace.record(&src, &dst, "fence", "Pending")?;
        src.acknowledge(now, &msg)?;
        trace.record(&src, &dst, "ack", "Applied")?;
    }
    src.submit(3, now, fence)?;
    let successor = open(&path, next, &topology)?;
    publish(
        &mut src,
        successor,
        &dst,
        &topology,
        &dir.path().join("copy"),
        now,
        trace,
    )
}

fn publish(
    src: &mut NornCell,
    mut successor: NornCell,
    dst: &NornCell,
    topology: &PartitionTopology,
    snap: &Path,
    now: u64,
    mut trace: Trace,
) -> Run<Vec<Value>> {
    let next = successor.ownership().clone();
    let b = dst.ownership();
    let budget = trace.budget.clone();
    trace.record(&successor, dst, "fence", "Applied")?;
    let spend = Cmd::Spend {
        budget: &budget,
        amount: 1,
    };
    assert!(matches!(
        src.submit(4, now, spend.clone()),
        Err(Fe::StaleOwnership)
    ));
    trace.record(&successor, dst, "old_owner", "Stale")?;
    assert!(matches!(
        successor.submit(4, now, spend.clone()),
        Err(Fe::Fenced)
    ));
    trace.record(&successor, dst, "spend", "Closed")?;
    successor.backup_to_file(snap)?;
    assert_eq!(
        open(snap, next, topology)?.handoff()?,
        Phase::Fenced(b.cell.clone())
    );
    successor.submit(4, now, Cmd::SnapshotCopied)?;
    trace.record(&successor, dst, "copy_snapshot", "Applied")?;
    successor.submit(5, now, Cmd::HandOff)?;
    trace.record(&successor, dst, "publish", "Applied")?;
    assert!(matches!(successor.submit(6, now, spend), Err(Fe::Redirect(cell)) if cell == b.cell));
    trace.record(&successor, dst, "spend", "Redirected")?;
    Ok(trace.steps)
}

#[doc = " Project the parent prefix only. After fencing, the copied authority's"]
#[doc = " receipt index is not readable through the source handle. Request keys"]
#[doc = " 2..=5 follow genesis, deliberately issued in nonmonotone key order."]
fn handoff_prefix() -> Run<Vec<Value>> {
    let dir = tempfile::tempdir()?;
    let (mut src, dst, topology, trace) = setup(&dir, 8)?;
    let owner = src.ownership().clone();
    let destination = &dst.ownership().cell;
    let budget = &trace.budget;
    let spend = |amount| Cmd::Spend { budget, amount };
    let mut rows = Vec::new();
    let mut receipts = BTreeMap::new();
    let requests = [(4_u64, 2_u64), (2, 1), (5, 1), (3, 2)];
    for (key, amount) in requests {
        let receipt = src.submit(key, 2, spend(amount))?;
        assert_eq!(receipt.owner, owner);
        assert!(receipt.outgoing.is_none());
        let used = src.allocation(budget)?.value.used();
        rows.push(json!({"key":key,"amount":amount,"seq":receipt.commit_seq,"used":used}));
        assert!(receipts.insert(key, receipt).is_none());
    }
    let acknowledged = src.recovery_checkpoint()?;
    drop(src);
    let mut restored = open(&dir.path().join("source"), owner.clone(), &topology)?;
    restored.verify_recovery(&acknowledged)?;
    rows.push(json!({"restart":acknowledged.head().commits}));
    for (key, amount) in requests.into_iter().rev() {
        let receipt = restored.submit(key, 3, spend(amount))?;
        assert_eq!(receipts.get(&key), Some(&receipt));
        let used = restored.allocation(budget)?.value.used();
        rows.push(json!({"key":key,"amount":amount,"seq":receipt.commit_seq,"used":used}));
        let other = if amount == 1 { 2 } else { 1 };
        assert!(matches!(
            restored.submit(key, 3, spend(other)),
            Err(Fe::ConflictingRetry)
        ));
        let used = restored.allocation(budget)?.value.used();
        rows.push(json!({"key":key,"amount":other,"error":"conflicting_retry","used":used}));
        assert_eq!(restored.recovery_checkpoint()?, acknowledged);
    }
    restored.submit(6, 4, Cmd::Fence { destination })?;
    let mut successor = open(
        &dir.path().join("source"),
        CellOwnership {
            generation: OwnershipGeneration(1),
            ..owner
        },
        &topology,
    )?;
    assert_eq!(successor.handoff()?, Phase::Fenced(destination.clone()));
    rows.push(json!({"phase":"Fenced"}));
    assert!(matches!(
        restored.submit(4, 4, spend(2)),
        Err(Fe::StaleOwnership)
    ));
    rows.push(json!({"key":4,"amount":2,"error":"stale_ownership"}));
    assert!(matches!(successor.submit(4, 4, spend(2)), Err(Fe::Fenced)));
    rows.push(json!({"key":4,"amount":2,"error":"fenced"}));
    Ok(rows)
}

fn main() -> Run<()> {
    let mut histories = BTreeMap::new();
    histories.insert("Handoff", handoff_prefix()?);
    for result in [State::Accepted, State::Released, State::Expired] {
        histories.insert(status(Some(result)), history(result)?);
    }
    serde_json::to_writer(std::io::stdout().lock(), &histories)?;
    Ok(())
}
