//! Deterministic spend traces over file-backed native actors. See the crate README.
use std::error::Error;
use std::io::Write as _;
use std::time::{Duration, Instant};

use norn_cell::cell_identity::{CellId, CellOwnership, OwnershipGeneration};
use norn_cell::federation::{
    ActorReceipt, AuthorityBoundary, AuthorityKind, CellCommand as Cmd, NornCell,
    PartitionPlacement, PartitionTopology,
};
use norn_cell::{HostStore, Model, StoreOptions};
use norn_kernel::cell_commitment::{CommitmentEnvelope, CommitmentState};
use norn_kernel::escrow::{EscrowBudget, EscrowId};
use serde_json::{Value, json};

type Run<T> = Result<T, Box<dyn Error>>;
const SPENDS: u32 = 1024;
const FIRST_SPEND: u64 = 100;

struct Cluster {
    dir: tempfile::TempDir,
    topology: PartitionTopology,
    genesis: EscrowBudget,
    budget: EscrowId,
    cells: Vec<NornCell>,
}

impl Cluster {
    fn reopen(&mut self) -> Run<()> {
        self.cells.clear();
        for cell in self.topology.cells() {
            let path = self.dir.path().join(format!("{}.sqlite", cell.as_str()));
            let store = HostStore::open_bound(
                &path,
                Model::from_definitions(&[], &[])?,
                StoreOptions::default(),
                cell,
            )?;
            let owner = CellOwnership {
                cell: cell.clone(),
                generation: OwnershipGeneration(0),
            };
            self.cells.push(NornCell::open(
                store,
                "bench/native".into(),
                owner,
                self.topology.clone(),
            )?);
        }
        Ok(())
    }

    fn audit(&self, in_flight: u64, used: u64) -> Run<()> {
        let held = self
            .cells
            .iter()
            .map(|cell| cell.allocation(&self.budget).map(|a| a.value))
            .collect::<Result<Vec<_>, _>>()?;
        assert!(self.genesis.conserves(&held, in_flight.into()));
        assert_eq!(
            held.iter()
                .map(|a| a.allocated())
                .sum::<u64>()
                .checked_add(in_flight),
            Some(self.genesis.global_cap())
        );
        assert_eq!(held.iter().map(|a| a.used()).sum::<u64>(), used);
        Ok(())
    }

    fn actor(&mut self, index: usize) -> Run<&mut NornCell> {
        self.cells
            .get_mut(index)
            .ok_or_else(|| "missing actor".into())
    }

    fn check_head(&self, index: usize, receipt: &ActorReceipt) -> Run<()> {
        let cell = self.cells.get(index).ok_or("missing actor")?;
        let head = cell.allocation(&self.budget)?.frontier;
        assert_eq!(
            head.sequences().get(&receipt.owner.cell),
            Some(&receipt.commit_seq)
        );
        Ok(())
    }

    /// Only one transfer is outstanding. Always dispatch from the durable outbox.
    fn deliver(&mut self, from: usize, to: usize, now: u64) -> Run<(ActorReceipt, usize)> {
        let sender = self.actor(from)?;
        let pending = sender.outbox(0, 2)?.value;
        let [message] = pending.as_slice() else {
            return Err("expected one pending envelope".into());
        };
        let bytes = message.canonical_json()?;
        let owner = sender.ownership().clone();
        let decoded = CommitmentEnvelope::from_canonical_json(&bytes)?;
        Ok((self.actor(to)?.receive(now, &owner, &decoded)?, bytes.len()))
    }

    /// Restart with rights reserved, then lose the settlement acknowledgement
    /// and replay the pending reply after a second restart.
    fn transfer(&mut self, donor: usize, amount: u64) -> Run<Value> {
        let now = u64::try_from(donor)?.saturating_mul(10);
        let target = self.actor(0)?.ownership().cell.clone();
        let budget = self.budget.clone();
        let start = Instant::now();
        let reserve = self.actor(donor)?.submit(
            now,
            now,
            Cmd::Reserve {
                target: &target,
                budget: &budget,
                amount,
                expires_at: FIRST_SPEND,
            },
        )?;
        let mut service = start.elapsed();
        self.audit(amount, 0)?;

        let recovery = Instant::now();
        self.reopen()?;
        let reserve_reopen = recovery.elapsed();
        self.audit(amount, 0)?;
        let start = Instant::now();
        let (delivery, request_bytes) = self.deliver(donor, 0, now)?;
        service = service.saturating_add(start.elapsed());
        self.audit(amount, 0)?;
        assert_eq!(self.deliver(donor, 0, now)?.0, delivery);
        self.check_head(0, &delivery)?;
        self.audit(amount, 0)?;

        let id = &reserve.outgoing.ok_or("missing reservation")?.commitment.id;
        let state = CommitmentState::Accepted;
        let start = Instant::now();
        let resolved = self
            .actor(0)?
            .submit(now, now, Cmd::Resolve { id, state })?;
        service = service.saturating_add(start.elapsed());
        self.audit(0, 0)?;
        let start = Instant::now();
        let (settled, reply_bytes) = self.deliver(0, donor, now)?;
        service = service.saturating_add(start.elapsed());
        self.audit(0, 0)?;

        let recovery = Instant::now();
        self.reopen()?;
        assert_eq!(self.deliver(0, donor, now)?.0, settled);
        let reply_recovery = recovery.elapsed();
        self.check_head(donor, &settled)?;
        self.audit(0, 0)?;
        let start = Instant::now();
        for (index, commit_seq) in [(donor, reserve.commit_seq), (0, resolved.commit_seq)] {
            self.actor(index)?.submit(
                now.saturating_add(1),
                now,
                Cmd::Acknowledge { commit_seq },
            )?;
        }
        service = service.saturating_add(start.elapsed());
        for index in [donor, 0] {
            let cell = self.actor(index)?;
            assert!(matches!(cell.outbox(0, 1)?.value.as_slice(), []));
            assert_eq!(cell.commitment(id)?.value, Some(state));
        }
        self.audit(0, 0)?;
        Ok(json!({
            "donor": donor, "rights": amount, "service_ns": service.as_nanos(),
            "request_bytes": request_bytes, "reply_bytes": reply_bytes,
            "reserve_reopen_ns": reserve_reopen.as_nanos(), "reply_recovery_ns": reply_recovery.as_nanos(),
            "duplicate_request_and_reply_preserved": true
        }))
    }
}

fn percentile(sorted: &[Duration], percent: usize) -> Run<u128> {
    let rank = sorted.len().saturating_mul(percent).div_ceil(100);
    Ok(sorted
        .get(rank.saturating_sub(1))
        .ok_or("empty sample")?
        .as_nanos())
}

fn measure(cluster: &mut Cluster, queues: &[Vec<u64>]) -> Run<Value> {
    let budget = &cluster.budget;
    let spend = Cmd::Spend { budget, amount: 1 };
    let start = Instant::now();
    let workers = std::thread::scope(|scope| -> Run<Vec<_>> {
        let mut handles = Vec::new();
        for (cell, keys) in cluster.cells.iter_mut().zip(queues) {
            let command = spend.clone();
            handles.push(scope.spawn(move || {
                let mut samples = Vec::with_capacity(keys.len());
                let mut last = None;
                for &key in keys {
                    let before = Instant::now();
                    let receipt = cell
                        .submit(key, key, command.clone())
                        .map_err(|e| e.to_string())?;
                    samples.push(before.elapsed());
                    last = Some((key, receipt));
                }
                Ok::<_, String>((samples, last))
            }));
        }
        handles
            .into_iter()
            .map(|handle| Ok(handle.join().map_err(|_panic| "worker failed")??))
            .collect()
    })?;
    let elapsed = start.elapsed();
    let mut samples = Vec::new();
    let mut retries = Vec::new();
    for (times, last) in workers {
        samples.extend(times);
        retries.push(last.ok_or("idle actor")?);
    }
    assert_eq!(samples.len(), usize::try_from(SPENDS)?);
    cluster.audit(0, SPENDS.into())?;

    let recovery = Instant::now();
    cluster.reopen()?;
    for (cell, &(key, ref receipt)) in cluster.cells.iter_mut().zip(&retries) {
        assert_eq!(
            cell.submit(
                key,
                key,
                Cmd::Spend {
                    budget: &cluster.budget,
                    amount: 1
                }
            )?,
            *receipt
        );
    }
    let recovered = recovery.elapsed();
    for (index, (_, receipt)) in retries.iter().enumerate() {
        cluster.check_head(index, receipt)?;
    }
    cluster.audit(0, SPENDS.into())?;
    for (cell, keys) in cluster.cells.iter().zip(queues) {
        let allocation = cell.allocation(&cluster.budget)?.value;
        assert_eq!(allocation.used(), u64::try_from(keys.len())?);
        assert!(matches!(cell.outbox(0, 1)?.value.as_slice(), []));
    }
    samples.sort_unstable();
    Ok(json!({
        "spends": SPENDS, "wall_ns": elapsed.as_nanos(),
        "spends_per_second": Duration::from_secs(SPENDS.into()).div_duration_f64(elapsed),
        "p95_ns": percentile(&samples, 95)?, "p99_ns": percentile(&samples, 99)?,
        "reopen_and_retry_ns": recovered.as_nanos(),
        "rights_conserved": true, "spend_retries_preserved": true, "outboxes_empty": true
    }))
}

fn run(count: usize, name: &str, pattern: &[usize]) -> Run<Value> {
    let route = |lane: usize| lane.checked_rem(count).ok_or("zero actors");
    let mut queues = vec![Vec::new(); count];
    for (key, &lane) in (FIRST_SPEND..)
        .zip(pattern.iter().cycle())
        .take(usize::try_from(SPENDS)?)
    {
        queues
            .get_mut(route(lane)?)
            .ok_or("missing queue")?
            .push(key);
    }
    let mut placements = std::collections::BTreeMap::new();
    for lane in 0..4 {
        let boundary = AuthorityBoundary {
            kind: AuthorityKind::Store,
            scope: format!("bench/native/{lane}"),
        };
        let cell = CellId::try_from(format!("{:032x}", route(lane)?))?;
        placements.insert(
            boundary,
            PartitionPlacement {
                cell,
                offline_pinned: None,
                local_only: false,
            },
        );
    }
    let topology = PartitionTopology::new(placements).map_err(|b| format!("{b:?}"))?;
    let cap = u64::from(SPENDS);
    let share = cap
        .checked_div(u64::try_from(count)?)
        .ok_or("zero actors")?;
    let shares = topology
        .cells()
        .into_iter()
        .map(|id| (id.clone(), share))
        .collect();
    let genesis = EscrowBudget::new("inventory".into(), cap, shares)?;
    let mut cluster = Cluster {
        dir: tempfile::tempdir()?,
        topology,
        budget: genesis.id()?,
        genesis,
        cells: Vec::new(),
    };
    cluster.reopen()?;
    assert_eq!(cluster.cells.len(), count);
    for cell in &mut cluster.cells {
        cell.submit(1, 1, Cmd::Install(&cluster.genesis))?;
    }
    cluster.audit(0, 0)?;
    let mut transfers = Vec::new();
    for (donor, keys) in queues.iter().enumerate().skip(1) {
        let surplus = share
            .checked_sub(u64::try_from(keys.len())?)
            .ok_or("unexpected deficit")?;
        if surplus > 0 {
            transfers.push(cluster.transfer(donor, surplus)?);
        }
    }
    let metrics = measure(&mut cluster, &queues)?;
    Ok(json!({
        "runtime": "native-sqlite", "cells": count, "trace": name,
        "placement_digest": cluster.topology.digest()?, "budget": cluster.budget.as_str(),
        "per_cell_spends": queues.iter().map(Vec::len).collect::<Vec<_>>(),
        "transfers": transfers, "metrics": metrics
    }))
}

fn main() -> Run<()> {
    let mut output = std::io::stdout().lock();
    for (name, pattern) in [
        ("balanced", [0, 1, 2, 3, 0, 1, 2, 3]),
        ("hot", [0, 1, 0, 2, 0, 3, 0, 0]),
    ] {
        for count in [1, 2, 4] {
            writeln!(output, "{}", run(count, name, &pattern)?)?;
        }
    }
    Ok(())
}
