//! Deterministic spend traces through signed hosted dispatch over file-backed actors.
//! See the crate README for the simulated transport assumptions.
use std::error::Error;
use std::io::Write as _;
use std::time::{Duration, Instant};

use ed25519_dalek::SigningKey;
use norn_api::scope::CellScope;
use norn_cell::cell_identity::{CellOwnership, OwnershipGeneration};
use norn_cell::federation::{
    ActorReceipt, CellCommand as Cmd, FederationError, PartitionTopology, RecoveryCheckpoint,
};
use norn_cell::{HostStore, Model, StoreOptions, engine::NativeEngine};
use norn_cell_do::federation::{Directory, HostedActor, PlacementReview, StoreSource};
use norn_cell_do::policy::DEMO_GRANTS;
use norn_cell_do::principal::NoPrincipals;
use norn_cell_do::server::{Request, Response};
use norn_cell_do::tenant::{Served, Tenant};
use norn_checker::partition_analysis::{
    PartitionConstraints, PartitionGraph, TopologyApproval, TopologyApprovalError,
    evaluate_reviewed,
};
use norn_kernel::cell_commitment::CommitmentState;
use norn_kernel::escrow::{EscrowBudget, EscrowId};
#[path = "../../norn-cell/examples/cell_scaling/workload.rs"]
mod workload;
use serde_json::{Value, json};
use workload::{FIRST_SPEND, SPENDS, TRACES, Workload};

type Run<T> = Result<T, Box<dyn Error>>;
type Host = Tenant<NativeEngine>;

/// Fixed synthetic approval for this escrow-only workload. No application
/// definitions are installed. Never mint a fresh approval on recovery.
struct Review {
    scope: CellScope,
    graph: PartitionGraph,
    constraints: PartitionConstraints,
    approval: TopologyApproval,
}

impl Review {
    fn new(topology: &PartitionTopology, alternate: &PartitionTopology) -> Run<Self> {
        let scope = CellScope {
            org_id: "scaling".into(),
            environment_id: "hosted-dev".into(),
        };
        let graph = PartitionGraph::from_artifacts([], &[])?;
        let constraints = PartitionConstraints::default();
        let digest = topology.digest()?;
        let approval = TopologyApproval {
            scope: scope.as_scope_ref(),
            graph_digest: graph.digest()?,
            constraints_digest: constraints.digest()?,
            from_topology_digest: digest.clone(),
            proposed_topology_digest: digest,
            approval_id: "scaling-fixed-placement".into(),
        };
        let check = |from: &PartitionTopology,
                     to: &PartitionTopology,
                     record: Option<&TopologyApproval>| {
            evaluate_reviewed(
                &graph,
                from,
                to,
                &scope.as_scope_ref(),
                &constraints,
                record,
            )
        };
        assert_eq!(
            check(topology, topology, None),
            Err(TopologyApprovalError::Missing)
        );
        assert_eq!(
            check(alternate, topology, Some(&approval)),
            Err(TopologyApprovalError::StaleSourceTopology)
        );
        assert_eq!(
            check(topology, alternate, Some(&approval)),
            Err(TopologyApprovalError::StaleProposal)
        );
        let mut stale = approval.clone();
        stale.graph_digest.push('0');
        assert_eq!(
            check(topology, topology, Some(&stale)),
            Err(TopologyApprovalError::StaleGraph)
        );
        let mut changed = approval.clone();
        changed.constraints_digest.push('0');
        assert_eq!(
            check(topology, topology, Some(&changed)),
            Err(TopologyApprovalError::StaleConstraints)
        );
        let mut unnamed = approval.clone();
        unnamed.approval_id.clear();
        assert_eq!(
            check(topology, topology, Some(&unnamed)),
            Err(TopologyApprovalError::InvalidApprovalId)
        );
        let mut foreign = approval.clone();
        foreign.scope.environment_id = Some("other".into());
        assert_eq!(
            check(topology, topology, Some(&foreign)),
            Err(TopologyApprovalError::ScopeMismatch)
        );
        Ok(Self {
            scope,
            graph,
            constraints,
            approval,
        })
    }
}

struct Cluster {
    review: Review,
    dir: tempfile::TempDir,
    topology: PartitionTopology,
    genesis: EscrowBudget,
    budget: EscrowId,
    keys: Vec<SigningKey>,
    hosts: Vec<Host>,
}

impl Cluster {
    fn reopen(&mut self, count: usize) -> Run<()> {
        self.mount(count, None)
    }

    fn mount(&mut self, count: usize, checkpoints: Option<&[RecoveryCheckpoint]>) -> Run<()> {
        self.hosts.clear();
        let model = Model::from_definitions(&[], &[])?;
        let cells: Vec<_> = self.topology.cells().into_iter().cloned().collect();
        if cells.len() != self.keys.len() || cells.len() != count {
            return Err("topology and signing key directory differ".into());
        }
        let directory: Directory = cells
            .iter()
            .cloned()
            .zip(&self.keys)
            .map(|(id, key)| (id, (OwnershipGeneration(0), key.verifying_key())))
            .collect();
        for (index, (cell, key)) in cells.into_iter().zip(&self.keys).enumerate() {
            let owner = CellOwnership {
                cell: cell.clone(),
                generation: OwnershipGeneration(0),
            };
            let host_store =
                HostStore::from_engine(NativeEngine::open_in_memory()?, model.clone())?;
            let tenant = Tenant::seeded(self.review.scope.clone(), &DEMO_GRANTS, host_store, None)?;
            let path = self.dir.path().join(format!("{}.sqlite", cell.as_str()));
            let store =
                HostStore::open_bound(&path, model.clone(), StoreOptions::default(), &cell)?;
            self.hosts.push(tenant.with_reviewed_federation(
                store,
                owner,
                PlacementReview {
                    installed: &self.topology,
                    proposed: self.topology.clone(),
                    graph: &self.review.graph,
                    constraints: &self.review.constraints,
                    approval: &self.review.approval,
                },
                key.clone(),
                directory.clone(),
                match checkpoints {
                    None => StoreSource::Current,
                    Some(saved) => {
                        StoreSource::Restore(saved.get(index).ok_or("missing checkpoint")?)
                    }
                },
            )?);
        }
        Ok(())
    }

    fn actor(&mut self, index: usize) -> Run<&mut HostedActor<NativeEngine>> {
        self.hosts
            .get_mut(index)
            .ok_or("missing hosted tenant")?
            .federation()
            .ok_or_else(|| "missing hosted actor".into())
    }

    fn audit(&mut self, count: usize, in_flight: u64, used: u64) -> Run<()> {
        let held = self
            .hosts
            .iter_mut()
            .map(|host| {
                host.federation()
                    .ok_or("missing hosted actor")?
                    .actor()
                    .allocation(&self.budget)
                    .map(|allocation| allocation.value)
                    .map_err(Into::into)
            })
            .collect::<Run<Vec<_>>>()?;
        assert_eq!(held.len(), count);
        assert!(self.genesis.conserves(&held, in_flight.into()));
        assert_eq!(
            held.iter()
                .map(|allocation| allocation.allocated())
                .sum::<u64>()
                .checked_add(in_flight),
            Some(self.genesis.global_cap())
        );
        assert_eq!(
            held.iter().map(|allocation| allocation.used()).sum::<u64>(),
            used
        );
        Ok(())
    }

    fn check_head(&mut self, index: usize, receipt: &ActorReceipt) -> Run<()> {
        let budget = self.budget.clone();
        let actor = self.actor(index)?;
        let head = actor.actor().allocation(&budget)?.frontier;
        assert_eq!(
            head.sequences().get(&receipt.owner.cell),
            Some(&receipt.commit_seq)
        );
        Ok(())
    }

    fn post(target: &mut Host, request: &Request<'_>, now: u64) -> Response {
        let principals = NoPrincipals(target.caller());
        match target.serve(None, &principals, request, now) {
            Served::Cell(response) => response,
            Served::Connect(_) => Response {
                status: 500,
                body: "{}".into(),
            },
        }
    }

    fn dispatch(
        &mut self,
        from: usize,
        to: usize,
        now: u64,
        lose_reply: bool,
    ) -> Run<(Value, String)> {
        let [sender, receiver] = self.hosts.get_disjoint_mut([from, to])?;
        let before = Instant::now();
        let mut request_bytes = 0_usize;
        let mut signed_ack = String::new();
        let sweep = sender
            .federation()
            .ok_or("missing sender actor")?
            .dispatch(now, 0, |recipient, request| {
                assert_eq!(recipient, &receiver.federation()?.actor().ownership().cell);
                request_bytes = request_bytes.saturating_add(request.body.len());
                let response = Self::post(receiver, request, now);
                assert_eq!(response.status, 200);
                signed_ack.clone_from(&response.body);
                (!lose_reply).then_some(response)
            })?;
        let elapsed = before.elapsed();
        assert_eq!(sweep.attempted, 1);
        assert_eq!(sweep.acknowledged, u32::from(!lose_reply));
        assert_ne!(signed_ack, "");
        Ok((
            json!({
                "dispatch_ns": elapsed.as_nanos(), "signed_request_bytes": request_bytes,
                "signed_ack_bytes": signed_ack.len(), "ack_dropped": lose_reply
            }),
            signed_ack,
        ))
    }

    /// Reserve rights, restart with the request pending, then restart again
    /// after target settlement and replay the signed reply.
    fn transfer(&mut self, count: usize, donor: usize, amount: u64) -> Run<Value> {
        let now = u64::try_from(donor)?.saturating_mul(10);
        let target = self.actor(0)?.actor().ownership().cell.clone();
        let budget = self.budget.clone();
        let started = Instant::now();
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
        self.audit(count, amount, 0)?;
        self.reopen(count)?;
        self.audit(count, amount, 0)?;
        let (request, _) = self.dispatch(donor, 0, now, false)?;
        self.audit(count, amount, 0)?;
        let id = &reserve.outgoing.ok_or("missing reservation")?.commitment.id;
        self.actor(0)?.submit(
            now,
            now,
            Cmd::Resolve {
                id,
                state: CommitmentState::Accepted,
            },
        )?;
        self.audit(count, 0, 0)?;
        let (settlement, dropped) = self.dispatch(0, donor, now, true)?;
        let committed = self.actor(donor)?.actor().recovery_checkpoint()?;
        self.audit(count, 0, 0)?;
        let recovery = Instant::now();
        self.reopen(count)?;
        let (retry, replayed) = self.dispatch(0, donor, now, false)?;
        let recovered = recovery.elapsed();
        assert_eq!(replayed, dropped);
        assert_eq!(self.actor(donor)?.actor().recovery_checkpoint()?, committed);
        for index in [donor, 0] {
            let actor = self.actor(index)?;
            assert!(matches!(actor.actor().outbox(0, 1)?.value.as_slice(), []));
            assert_eq!(
                actor.actor().commitment(id)?.value,
                Some(CommitmentState::Accepted)
            );
        }
        self.audit(count, 0, 0)?;
        Ok(json!({
            "donor": donor, "rights": amount, "service_ns": started.elapsed().as_nanos(),
            "reservation": request, "settlement": settlement, "retry": retry,
            "restart_retry_ns": recovered.as_nanos(), "duplicate_delivery_preserved": true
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

fn retry_spend(
    host: &mut Host,
    budget: &EscrowId,
    (key, receipt): &(u64, ActorReceipt),
) -> Run<()> {
    let actor = host.federation().ok_or("missing actor")?;
    assert_eq!(
        actor.submit(*key, *key, Cmd::Spend { budget, amount: 1 })?,
        *receipt
    );
    Ok(())
}

fn reopen_and_retry(
    cluster: &mut Cluster,
    queues: &[Vec<u64>],
    retries: &[Vec<(u64, ActorReceipt)>],
    checkpoints: Option<&[RecoveryCheckpoint]>,
) -> Run<Duration> {
    let count = queues.len();
    assert_eq!(retries.len(), count);
    let recovery = Instant::now();
    cluster.mount(count, checkpoints)?;
    for (host, receipts) in cluster.hosts.iter_mut().zip(retries) {
        retry_spend(host, &cluster.budget, receipts.last().ok_or("idle actor")?)?;
    }
    let recovered = recovery.elapsed();
    for (index, receipts) in retries.iter().enumerate() {
        let (last, earlier) = receipts.split_last().ok_or("idle actor")?;
        let host = cluster.hosts.get_mut(index).ok_or("missing actor")?;
        for entry in earlier.iter().rev() {
            retry_spend(host, &cluster.budget, entry)?;
        }
        cluster.check_head(index, &last.1)?;
    }
    cluster.audit(count, 0, SPENDS.into())?;
    for (host, keys) in cluster.hosts.iter_mut().zip(queues) {
        let actor = host.federation().ok_or("missing actor")?;
        assert_eq!(
            actor.actor().allocation(&cluster.budget)?.value.used(),
            u64::try_from(keys.len())?
        );
        assert!(matches!(actor.actor().outbox(0, 1)?.value.as_slice(), []));
    }
    Ok(recovered)
}

fn measure(cluster: &mut Cluster, count: usize, queues: &[Vec<u64>]) -> Run<Value> {
    let budget = cluster.budget.clone();
    let opening = cluster
        .hosts
        .iter_mut()
        .map(|host| -> Run<_> {
            let actor = host.federation().ok_or("missing hosted actor")?;
            Ok(actor.actor().allocation(&budget)?.frontier)
        })
        .collect::<Run<Vec<_>>>()?;
    let start = Instant::now();
    let workers = std::thread::scope(|scope| -> Run<Vec<_>> {
        let mut handles = Vec::new();
        for (host, keys) in cluster.hosts.iter_mut().zip(queues) {
            let actor = host.federation().ok_or("missing hosted actor")?;
            let budget = budget.clone();
            handles.push(scope.spawn(move || {
                let mut samples = Vec::with_capacity(keys.len());
                let mut receipts = Vec::with_capacity(keys.len());
                for &key in keys {
                    let before = Instant::now();
                    let receipt = actor.submit(
                        key,
                        key,
                        Cmd::Spend {
                            budget: &budget,
                            amount: 1,
                        },
                    )?;
                    samples.push(before.elapsed());
                    receipts.push((key, receipt));
                }
                Ok::<_, FederationError>((samples, receipts))
            }));
        }
        handles
            .into_iter()
            .map(|handle| {
                Ok(handle
                    .join()
                    .map_err(|_panic| "hosted workload worker panicked")??)
            })
            .collect()
    })?;
    let elapsed = start.elapsed();
    let mut samples = Vec::new();
    let mut retries = Vec::new();
    for (times, receipts) in workers {
        samples.extend(times);
        retries.push(receipts);
    }
    assert_eq!(samples.len(), usize::try_from(SPENDS)?);
    cluster.audit(count, 0, SPENDS.into())?;
    let recovered = reopen_and_retry(cluster, queues, &retries, None)?;
    let backup = tempfile::tempdir()?;
    let capture = Instant::now();
    let mut checkpoints = Vec::with_capacity(count);
    for host in &mut cluster.hosts {
        let actor = host.federation().ok_or("missing actor")?.actor();
        let cell = actor.ownership().cell.as_str();
        checkpoints.push(actor.recovery_checkpoint()?);
        actor.backup_to_file(&backup.path().join(format!("{cell}.sqlite")))?;
    }
    let captured = capture.elapsed();
    cluster.hosts.clear();
    cluster.dir = backup;
    let restored = reopen_and_retry(cluster, queues, &retries, Some(&checkpoints))?;
    let reviewed = cluster.review.approval.graph_digest.clone();
    cluster.review.approval.graph_digest.push('0');
    let refused = cluster.mount(count, Some(&checkpoints));
    cluster.review.approval.graph_digest = reviewed;
    assert!(refused.is_err_and(|error| matches!(
        error.downcast_ref::<FederationError>(),
        Some(FederationError::Placement)
    )));
    assert!(cluster.hosts.is_empty());
    samples.sort_unstable();
    Ok(json!({
        "spend_receipts_sha256": workload::receipt_digest(&opening, queues, &retries)?,
        "spends": SPENDS, "wall_ns": elapsed.as_nanos(),
        "spends_per_second": Duration::from_secs(SPENDS.into()).div_duration_f64(elapsed),
        "p95_ns": percentile(&samples, 95)?, "p99_ns": percentile(&samples, 99)?,
        "restart_retry_ns": recovered.as_nanos(), "checkpoint_backup_ns": captured.as_nanos(),
        "restore_retry_ns": restored.as_nanos(), "rights_conserved": true,
        "spend_retries_preserved": true, "receipts_checked_per_recovery": samples.len(), "outboxes_empty": true
    }))
}

fn run(count: usize, name: &str, pattern: &[usize; 8]) -> Run<Value> {
    let Workload {
        topology,
        genesis,
        share,
        queues,
    } = workload::prepare(count, pattern)?;
    let keys = (0..count)
        .map(|index| {
            let seed_index = index.checked_add(1).ok_or("signing key index overflow")?;
            let seed = u8::try_from(seed_index)?;
            Ok(SigningKey::from_bytes(&[seed; 32]))
        })
        .collect::<Run<Vec<_>>>()?;
    let alternate = workload::prepare(if count == 1 { 2 } else { 1 }, pattern)?;
    let mut cluster = Cluster {
        review: Review::new(&topology, &alternate.topology)?,
        dir: tempfile::tempdir()?,
        topology,
        budget: genesis.id()?,
        genesis,
        keys,
        hosts: Vec::new(),
    };
    cluster.reopen(count)?;
    for host in &mut cluster.hosts {
        host.federation()
            .ok_or("missing actor")?
            .submit(1, 1, Cmd::Install(&cluster.genesis))?;
    }
    cluster.audit(count, 0, 0)?;
    let mut transfers = Vec::new();
    for (donor, keys) in queues.iter().enumerate().skip(1) {
        let surplus = share
            .checked_sub(u64::try_from(keys.len())?)
            .ok_or("unexpected deficit")?;
        if surplus > 0 {
            transfers.push(cluster.transfer(count, donor, surplus)?);
        }
    }
    let metrics = measure(&mut cluster, count, &queues)?;
    Ok(json!({
        "runtime": "hosted-file-sqlite", "cells": count, "trace": name,
        "placement_digest": cluster.topology.digest()?, "budget": cluster.budget.as_str(),
        "per_cell_spends": queues.iter().map(Vec::len).collect::<Vec<_>>(),
        "transfers": transfers, "metrics": metrics,
        "transport_assumptions": "signed JSON request/reply routed in-process through Tenant::serve; no sockets, TLS, latency, packet loss, or independent host scheduling"
    }))
}

fn assert_differential(count: usize) -> Run<()> {
    for (name, pattern) in TRACES {
        let row = run(count, name, &pattern)?;
        writeln!(std::io::stdout().lock(), "{row}")?;
    }
    Ok(())
}

fn main() -> Run<()> {
    [1, 2, 4].into_iter().try_for_each(assert_differential)
}
