//! Emit native SQLite observations for formal/spock/commitment.spock.
//! Each invocation uses fresh actors and a single reservation per outcome.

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
    /// After the fence, no quota or reservation is readable. Check the denial
    /// instead of substituting the last known balance for an observation.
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

fn setup(dir: &tempfile::TempDir) -> Run<(NornCell, NornCell, PartitionTopology, Trace)> {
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
        3,
        BTreeMap::from([(a.cell.clone(), 2), (b.cell.clone(), 1)]),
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

/// Exercise each independent reason the source is not drained. The released
/// case has acknowledged delivery but still awaits the terminal reply.
fn history(result: State) -> Run<Vec<Value>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("source");
    let (mut src, mut dst, topology, mut trace) = setup(&dir)?;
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

fn main() -> Run<()> {
    let mut histories = BTreeMap::new();
    for result in [State::Accepted, State::Released, State::Expired] {
        histories.insert(status(Some(result)), history(result)?);
    }
    serde_json::to_writer(std::io::stdout().lock(), &histories)?;
    Ok(())
}
