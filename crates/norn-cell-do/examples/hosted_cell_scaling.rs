//! Deterministic spend traces through signed hosted dispatch over file-backed actors.
//! See the crate README for the simulated transport assumptions.
use std::error::Error;
use std::io::Write as _;
use std::time::{Duration, Instant};

use ed25519_dalek::SigningKey;
use norn_api::scope::CellScope;
use norn_cell::cell_identity::{CellId, CellOwnership, OwnershipGeneration};
use norn_cell::federation::{
    ActorReceipt, AuthorityBoundary, AuthorityKind, CellCommand as Cmd, PartitionPlacement,
    PartitionTopology,
};
use norn_cell::{HostStore, Model, StoreOptions, engine::NativeEngine};
use norn_cell_do::federation::{Directory, HostedActor, StoreSource};
use norn_cell_do::policy::DEMO_GRANTS;
use norn_cell_do::principal::NoPrincipals;
use norn_cell_do::server::{Request, Response};
use norn_cell_do::tenant::{Served, Tenant};
use norn_kernel::cell_commitment::CommitmentState;
use norn_kernel::escrow::{EscrowBudget, EscrowId};
use serde_json::{Value, json};

type Run<T> = Result<T, Box<dyn Error>>;
type Host = Tenant<NativeEngine>;
const SPENDS: u32 = 1024;
const FIRST_SPEND: u64 = 100;

struct Cluster {
    dir: tempfile::TempDir,
    topology: PartitionTopology,
    genesis: EscrowBudget,
    budget: EscrowId,
    keys: Vec<SigningKey>,
    hosts: Vec<Host>,
}

impl Cluster {
    fn reopen(&mut self, count: usize) -> Run<()> {
        self.hosts.clear();
        let model = Model::from_definitions(&[], &[])?;
        let cells: Vec<_> = self.topology.cells().into_iter().cloned().collect();
        if cells.len() != self.keys.len() {
            return Err("topology and signing key directory differ".into());
        }
        let directory: Directory = cells
            .iter()
            .cloned()
            .zip(&self.keys)
            .map(|(id, key)| (id, (OwnershipGeneration(0), key.verifying_key())))
            .collect();
        for (cell, key) in cells.iter().cloned().zip(&self.keys).take(count) {
            let owner = CellOwnership {
                cell: cell.clone(),
                generation: OwnershipGeneration(0),
            };
            let host_store =
                HostStore::from_engine(NativeEngine::open_in_memory()?, model.clone())?;
            let tenant = Tenant::seeded(
                CellScope {
                    org_id: "scaling".into(),
                    environment_id: "hosted-dev".into(),
                },
                &DEMO_GRANTS,
                host_store,
                None,
            )?;
            let path = self.dir.path().join(format!("{}.sqlite", cell.as_str()));
            let store =
                HostStore::open_bound(&path, model.clone(), StoreOptions::default(), &cell)?;
            self.hosts.push(tenant.with_federation(
                store,
                owner,
                self.topology.clone(),
                key.clone(),
                directory.clone(),
                StoreSource::Current,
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
    ) -> Run<(u16, usize, usize, usize)> {
        let (sender, receiver) = two_mut(&mut self.hosts, from, to)?;
        let before = Instant::now();
        let mut request_bytes = 0_usize;
        let mut reply_bytes = 0_usize;
        let sweep = sender
            .federation()
            .ok_or("missing sender actor")?
            .dispatch(now, 0, |recipient, request| {
                assert_eq!(recipient, &receiver.federation()?.actor().ownership().cell);
                request_bytes = request_bytes.saturating_add(request.body.len());
                let response = Self::post(receiver, request, now);
                reply_bytes = reply_bytes.saturating_add(response.body.len());
                (!lose_reply).then_some(response)
            })?;
        let elapsed_ns = usize::try_from(before.elapsed().as_nanos())?;
        Ok((
            u16::try_from(sweep.acknowledged)?,
            elapsed_ns,
            request_bytes,
            reply_bytes,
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
        let (accepted, request_ns, request_bytes, _) = self.dispatch(donor, 0, now, false)?;
        assert_eq!(accepted, 1);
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
        let (settled, reply_ns, _, reply_bytes) = self.dispatch(0, donor, now, true)?;
        assert_eq!(
            settled, 0,
            "lost signed reply remains pending at the sender"
        );
        self.audit(count, 0, 0)?;
        self.reopen(count)?;
        let (replayed, recovery_ns, _, _) = self.dispatch(0, donor, now, false)?;
        assert_eq!(
            replayed, 1,
            "duplicate target delivery returns its durable receipt"
        );
        for index in [donor, 0] {
            let actor = self.actor(index)?;
            assert!(actor.actor().outbox(0, 1)?.value.is_empty());
            assert_eq!(
                actor.actor().commitment(id)?.value,
                Some(CommitmentState::Accepted)
            );
        }
        self.audit(count, 0, 0)?;
        Ok(json!({
            "donor": donor, "rights": amount, "service_ns": started.elapsed().as_nanos(),
            "signed_request_bytes": request_bytes, "signed_reply_bytes": reply_bytes,
            "request_dispatch_ns": request_ns, "reply_dispatch_ns": reply_ns,
            "restart_retry_ns": recovery_ns, "duplicate_delivery_preserved": true
        }))
    }
}

fn two_mut<T>(items: &mut [T], a: usize, b: usize) -> Run<(&mut T, &mut T)> {
    if a == b {
        return Err("dispatch requires distinct actors".into());
    }
    if a < b {
        let (left, right) = items.split_at_mut(b);
        Ok((
            left.get_mut(a).ok_or("missing left actor")?,
            right.first_mut().ok_or("missing right actor")?,
        ))
    } else {
        let (left, right) = items.split_at_mut(a);
        Ok((
            right.first_mut().ok_or("missing right actor")?,
            left.get_mut(b).ok_or("missing left actor")?,
        ))
    }
}

fn percentile(sorted: &[Duration], percent: usize) -> Run<u128> {
    let rank = sorted.len().saturating_mul(percent).div_ceil(100);
    Ok(sorted
        .get(rank.saturating_sub(1))
        .ok_or("empty sample")?
        .as_nanos())
}

fn measure(cluster: &mut Cluster, count: usize, queues: &[Vec<u64>]) -> Run<Value> {
    let budget = cluster.budget.clone();
    let start = Instant::now();
    let workers = std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for (host, keys) in cluster.hosts.iter_mut().zip(queues) {
            let actor = host.federation().ok_or("missing hosted actor")?;
            let budget = budget.clone();
            handles.push(
                scope.spawn(move || -> Result<_, Box<dyn Error + Send + Sync>> {
                    let mut samples = Vec::with_capacity(keys.len());
                    let mut last = None;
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
                        last = Some((key, receipt));
                    }
                    Ok::<_, Box<dyn Error + Send + Sync>>((samples, last))
                }),
            );
        }
        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .map_err(|panic| std::io::Error::other(format!("worker panicked: {panic:?}")))?
            })
            .collect::<Result<Vec<_>, Box<dyn Error + Send + Sync>>>()
    })?;
    let elapsed = start.elapsed();
    let mut samples = Vec::new();
    let mut retries = Vec::new();
    for (times, last) in workers {
        samples.extend(times);
        retries.push(last.ok_or("idle actor")?);
    }
    assert_eq!(samples.len(), usize::try_from(SPENDS)?);
    cluster.audit(count, 0, SPENDS.into())?;
    let recovery = Instant::now();
    cluster.reopen(count)?;
    for (host, &(key, ref receipt)) in cluster.hosts.iter_mut().zip(&retries) {
        assert_eq!(
            host.federation().ok_or("missing actor")?.submit(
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
    cluster.audit(count, 0, SPENDS.into())?;
    for (host, keys) in cluster.hosts.iter_mut().zip(queues) {
        let actor = host.federation().ok_or("missing actor")?;
        assert_eq!(
            actor.actor().allocation(&cluster.budget)?.value.used(),
            u64::try_from(keys.len())?
        );
        assert!(actor.actor().outbox(0, 1)?.value.is_empty());
    }
    samples.sort_unstable();
    Ok(json!({
        "spends": SPENDS, "wall_ns": elapsed.as_nanos(),
        "spends_per_second": Duration::from_secs(SPENDS.into()).div_duration_f64(elapsed),
        "p95_ns": percentile(&samples, 95)?, "p99_ns": percentile(&samples, 99)?,
        "restart_retry_ns": recovered.as_nanos(), "rights_conserved": true,
        "spend_retries_preserved": true, "outboxes_empty": true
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
        placements.insert(
            AuthorityBoundary {
                kind: AuthorityKind::Store,
                scope: format!("bench/hosted/{lane}"),
            },
            PartitionPlacement {
                cell: CellId::try_from(format!("{:032x}", route(lane)?))?,
                offline_pinned: None,
                local_only: false,
            },
        );
    }
    let topology = PartitionTopology::new(placements).map_err(|error| format!("{error:?}"))?;
    let cap = u64::from(SPENDS);
    let share = cap
        .checked_div(u64::try_from(count)?)
        .ok_or("zero actors")?;
    let shares = topology
        .cells()
        .into_iter()
        .cloned()
        .map(|id| (id, share))
        .collect();
    let genesis = EscrowBudget::new("hosted-scaling".into(), cap, shares)?;
    let keys = (0..count)
        .map(|index| {
            let seed_index = index.checked_add(1).ok_or("signing key index overflow")?;
            let seed = u8::try_from(seed_index)?;
            Ok(SigningKey::from_bytes(&[seed; 32]))
        })
        .collect::<Run<Vec<_>>>()?;
    let mut cluster = Cluster {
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

#[test]
fn hosted_scaling_runs() {
    assert!(main().is_ok());
}
