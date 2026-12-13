//! Sampled native and signed replay. See the fixture for assumptions and accounting.
use super::hosted::{request, scope};
use ed25519_dalek::SigningKey;
use norn_cell::engine::SqlEngine;
use norn_cell::engine::{EngineFault, EngineFaultKind, FaultEngine, FaultSwitch, NativeEngine};
use norn_cell::federation::{
    AuthorityBoundary as Boundary, AuthorityKind::Store, CellCommand as Cmd, FederationError as Fe,
    NornCell, PartitionPlacement as Place, PartitionTopology,
};
use norn_cell::{CellError::LedgerCorrupt, HostStore, Model, StoreOptions};
use norn_cell_do::federation::DispatchResponse;
use norn_cell_do::federation::{DELIVER_PATH, HostedActor, PlacementReview, StoreSource};
use norn_cell_do::tenant::{Served, Tenant};
use norn_cell_do::{policy::DEMO_GRANTS, principal::NoPrincipals};
use norn_checker::partition_analysis::{PartitionConstraints, PartitionGraph, TopologyApproval};
use norn_kernel::cell_commitment::{
    CellId, CellOwnership, CommitmentId, CommitmentState as State, OwnershipGeneration as Gen,
};
use norn_kernel::escrow::EscrowBudget;
use serde_json::{Value, json};
use std::collections::BTreeMap;
type Engine = FaultEngine<NativeEngine>;
type Host = Tenant<Engine>;
type Cell = NornCell<Engine>;
type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
fn actor(host: &mut Host) -> Result<&mut HostedActor<Engine>> {
    host.federation().ok_or_else(|| "not mounted".into())
}
#[test]
fn signed_inbox_survives_crash_reordering_lost_replies_and_restore() -> Result {
    use StoreSource::{Current, Restore};
    let (dir, faults) = (tempfile::tempdir()?, FaultSwitch::default());
    let path = |name: &str| dir.path().join(name);
    let database = |name: &str| NativeEngine::open(&path(name), StoreOptions::default());
    let [origin, target] = [1_u8, 2].map(|n| format!("{n:032x}"));
    let (origin, target) = (CellId::try_from(origin)?, CellId::try_from(target)?);
    let (mut placements, constraints) = (BTreeMap::new(), PartitionConstraints::default());
    for cell in [&origin, &target] {
        let scope = cell.as_str().to_owned();
        let boundary = Boundary { kind: Store, scope };
        let place = Place {
            cell: cell.clone(),
            local_only: false,
            offline_pinned: None,
        };
        placements.insert(boundary, place);
    }
    let topology = PartitionTopology::new(placements).map_err(|e| format!("{e:?}"))?;
    let model = Model::from_definitions(&[], &[])?;
    let graph = PartitionGraph::from_artifacts([], &[])?;
    let mount = |file: &str, seed, gen_a, env: &str, source| -> Result<_> {
        let key = |n| SigningKey::from_bytes(&[n; 32]);
        let a = (origin.clone(), (Gen(gen_a), key(1).verifying_key()));
        let b = (target.clone(), (Gen(0), key(2).verifying_key()));
        let (cell, (generation, _)) = if seed == 1 { a.clone() } else { b.clone() };
        let owner = CellOwnership { cell, generation };
        let memory = Engine::new(NativeEngine::open_in_memory()?, FaultSwitch::default());
        let base = HostStore::from_engine(memory, model.clone())?;
        let tenant = Tenant::seeded(scope("org", env), &DEMO_GRANTS, base, None)?;
        let store = |name: &str| {
            let engine = Engine::new(database(name)?, faults.clone());
            HostStore::from_engine_bound(engine, model.clone(), &owner.cell)
        };
        let (copy, db) = (store(&format!("{file}.native"))?, store(file)?);
        let peers = BTreeMap::from([a, b]);
        let native = NornCell::open(copy, tenant.scope().key(), owner.clone(), topology.clone())?;
        let approval = TopologyApproval {
            scope: tenant.scope().as_scope_ref(),
            graph_digest: graph.digest()?,
            constraints_digest: constraints.digest()?,
            from_topology_digest: topology.digest()?,
            proposed_topology_digest: topology.digest()?,
            approval_id: "fixture".into(),
        };
        let review = PlacementReview {
            installed: &topology,
            proposed: topology.clone(),
            graph: &graph,
            constraints: &constraints,
            approval: &approval,
        };
        let host = tenant.with_reviewed_federation(db, owner, review, key(seed), peers, source)?;
        Ok((native, host))
    };
    let cursor = |file: &str, env: &str| -> Result<_> {
        let (_, mut host) = mount(file, 1, 0, env, Current)?;
        Ok(actor(&mut host)?.dispatch_cursor_identity()?)
    };
    assert_ne!(cursor("nfc", "caf\u{e9}")?, cursor("nfd", "cafe\u{301}")?);
    assert!(mount("large", 1, 0, &"\\ ".repeat(6000), Current).is_err());
    let open = |file: &str, seed| mount(file, seed, 0, "dev", Current);
    let ((mut x, mut a), (mut y, mut b)) = (open("a", 1)?, open("b", 2)?);
    let post = |host: &mut Host, body: &str, now| {
        let req = request("POST", DELIVER_PATH, "", None, 0, body);
        let principals = NoPrincipals(host.caller());
        let Served::Cell(response) = host.serve(None, &principals, &req, now) else {
            unreachable!()
        };
        response
    };
    let shares = |a, b| [(origin.clone(), a), (target.clone(), b)].into();
    let cap = EscrowBudget::new("pages".into(), 100, shares(70, 30))?;
    let (mut src, mut dst) = (open("src", 1)?.1, open("dst", 2)?.1);
    for host in [&mut src, &mut dst] {
        actor(host)?.submit(1, 1, Cmd::Install(&cap))?;
    }
    let reservation = |budget, amount| Cmd::Reserve {
        target: &target,
        budget,
        amount,
        expires_at: 10,
    };
    let page_budget = cap.id()?;
    for key in 2..=66 {
        actor(&mut src)?.submit(key, 2, reservation(&page_budget, 1))?;
    }
    let (page, bound) = actor(&mut src)?.prepare_sweep(0, None)?;
    assert_eq!((page.len(), bound), (64, Some(66)));
    let lost = page.first().ok_or("empty page")?;
    let req = request("POST", DELIVER_PATH, "", None, 0, lost.body());
    let received = dst.handle_with_web_fetch_at(&NoPrincipals(dst.caller()), &req, None, 3);
    assert_eq!(received.status, 200);
    let crash = EngineFault {
        transaction: 1,
        at_statement: u32::MAX,
        kind: EngineFaultKind::Crash,
    };
    let ack = |status, body| DispatchResponse { status, body };
    let reply = ack(received.status, received.body.clone());
    faults.arm(crash);
    let interrupted = actor(&mut src)?.acknowledge_dispatch(3, lost, Some(reply.clone()));
    assert!(interrupted.is_err());
    assert!(faults.disarm());
    drop(src);
    let mut src = open("src", 1)?.1;
    actor(&mut src)?.submit(67, 4, reservation(&page_budget, 1))?;
    let (tail, resume) =
        actor(&mut src)?.prepare_sweep(page.last().ok_or("no cursor")?.sequence(), bound)?;
    assert_eq!((tail.len(), resume), (1, None));
    let (retry, next_bound) = actor(&mut src)?.prepare_sweep(0, resume)?;
    assert_eq!(next_bound, Some(67));
    let retried = retry.first().ok_or("no retry")?;
    assert_eq!(post(&mut dst, retried.body(), 5), received);
    let sender = actor(&mut src)?;
    let regressed = sender.submit(68, 3, reservation(&page_budget, 1));
    assert!(matches!(regressed, Err(Fe::ClockRegression)));
    for request in [lost, retried] {
        assert!(sender.acknowledge_dispatch(3, request, Some(reply.clone()))?);
        let pending = sender.actor().outbox(0, 1)?;
        assert_eq!(pending.value.first().map(|m| m.sender_commit_seq), Some(3));
        assert_eq!(pending.frontier.sequences().get(&origin), Some(&68));
    }
    let genesis = EscrowBudget::new("cap".into(), 100, shares(60, 40))?;
    let (budget, fixture) = (&genesis.id()?, include_str!("fixtures/federation.json"));
    let ([ref id, ref other], model): ([CommitmentId; 2], Value) = serde_json::from_str(fixture)?;
    let check = |step: &str, x: &Cell, a: &mut Host, y: &Cell, b: &mut Host| -> Result {
        let project = |cell: &Cell| -> Result<_> {
            let (quota, owner) = (cell.allocation(budget)?, cell.ownership());
            let head = quota.frontier.sequences().get(&owner.cell);
            let out = cell.outbox(0, 3)?.value;
            let pending: Vec<_> = out.iter().map(|m| m.sender_commit_seq).collect();
            let states = [cell.commitment(id)?.value, cell.commitment(other)?.value];
            let (rights, used) = (quota.value.allocated(), quota.value.used());
            let row = json!([head, owner.generation, rights, used, states, pending]);
            Ok((rights, states, row))
        };
        let due = |host: &Host| host.next_due_with_dispatch(20).map_err(|e| e.code);
        let wakes = [due(a)?, due(b)?];
        for (native, wake) in [x, y].into_iter().zip(wakes) {
            let retry = (!native.outbox(0, 1)?.value.is_empty()).then_some(20);
            assert_eq!(wake, native.next_expiry()?.into_iter().chain(retry).min());
        }
        for (left, right) in [(x, y), (actor(a)?.actor(), actor(b)?.actor())] {
            let ((src, sent, from), (dst, seen, to)) = (project(left)?, project(right)?);
            let owed = |(a, b)| a == Some(State::Reserved) && b != Some(State::Accepted);
            let amounts = sent.into_iter().zip(seen).zip([7_u64, 5]);
            let flight: u64 = amounts.map(|(p, n)| if owed(p) { n } else { 0 }).sum();
            assert_eq!(src.checked_add(dst), 100_u64.checked_sub(flight), "{step}");
            let actual = json!([from, to, flight, wakes]);
            assert_eq!(model.get(step), Some(&actual), "{step}");
        }
        Ok(())
    };
    for (native, host) in [(&mut x, &mut a), (&mut y, &mut b)] {
        native.submit(1, 1, Cmd::Install(&genesis))?;
        actor(host)?.submit(1, 1, Cmd::Install(&genesis))?;
    }
    let reserve = |amount| reservation(budget, amount);
    let first = x.submit(2, 2, reserve(7))?;
    for _ in 0..2 {
        assert_eq!(actor(&mut a)?.submit(2, 2, reserve(7))?, first);
    }
    let conflict = actor(&mut a)?.submit(2, 2, reserve(8));
    assert!(matches!(conflict, Err(Fe::ConflictingRetry)));
    let anchored = actor(&mut a)?.actor().recovery_checkpoint()?;
    let next = x.submit(3, 3, reserve(5))?;
    assert_eq!(actor(&mut a)?.submit(3, 3, reserve(5))?, next);
    check("reserve", &x, &mut a, &y, &mut b)?;
    let prepared = actor(&mut a)?.prepare_dispatch(3, 0)?;
    let [stale, later] = <&[_; 2]>::try_from(prepared.as_slice())?;
    let (earlier, resume) = actor(&mut a)?.prepare_sweep(0, Some(first.commit_seq))?;
    assert_eq!((earlier.len(), resume), (1, None));
    let (one, two) = (stale.body(), later.body());
    for (file, generation, env) in [("foreign", 0, "prod"), ("stale", 1, "dev")] {
        let mut bad = mount(file, 2, generation, env, Current)?.1;
        assert_eq!(post(&mut bad, one, 3).status, 403);
    }
    let altered = one.replace("\"amount\":7", "\"amount\":8");
    assert_eq!(post(&mut b, &altered, 3).status, 403);
    faults.arm(crash);
    assert_eq!(post(&mut b, two, 3).status, 409);
    assert!(faults.fired());
    drop((y, b));
    let (mut y, mut b) = open("b", 2)?;
    assert_eq!(b.next_due().map_err(|e| e.code)?, None);
    check("partition", &x, &mut a, &y, &mut b)?;
    let second = post(&mut b, two, 4);
    assert_eq!(second.status, 200);
    let back = &next.outgoing.ok_or("second")?;
    y.receive(4, x.ownership(), back)?;
    check("reorder", &x, &mut a, &y, &mut b)?;
    let reply = post(&mut b, one, 4);
    assert_eq!(reply.status, 200);
    assert_eq!(post(&mut b, one, 4), reply);
    let front = &first.outgoing.ok_or("first")?;
    y.receive(4, x.ownership(), front)?;
    let mut fork = open("conflicting", 1)?.1;
    let sender = actor(&mut fork)?;
    sender.submit(1, 1, Cmd::Install(&genesis))?;
    sender.submit(2, 2, reserve(8))?;
    let divergent = sender.actor().recovery_checkpoint()?;
    assert_eq!(divergent.head().seq, anchored.head().seq);
    let refused = sender.actor().verify_recovery(&anchored);
    assert!(matches!(refused, Err(Fe::Store(LedgerCorrupt { .. }))));
    sender.dispatch(4, 0, |_, req| {
        assert_eq!(post(&mut b, req.body, 4).status, 409);
        None
    })?;
    check("duplicate", &x, &mut a, &y, &mut b)?;
    let state = State::Accepted;
    let cmd = Cmd::Resolve { id, state };
    let accepted = y.submit(2, 5, cmd.clone())?;
    assert_eq!(actor(&mut b)?.submit(2, 5, cmd)?, accepted);
    let checkpoint = actor(&mut b)?.actor().recovery_checkpoint()?;
    drop((a, b, x, y));
    for name in ["b", "b.native"] {
        database(name)?.backup_to_file(&path(&name.replace('b', "restored")))?;
    }
    database("restored")?.execute_batch(
        "DELETE FROM _norn_actor_inbox; DELETE FROM _norn_actor_outbox; DELETE FROM _norn_actor_quota;",
    )?;
    let (mut x, mut a) = open("a", 1)?;
    let (mut y, mut b) = mount("restored", 2, 0, "dev", Restore(&checkpoint))?;
    assert_eq!(post(&mut b, one, 6), reply);
    check("restore", &x, &mut a, &y, &mut b)?;
    let swapped = actor(&mut a)?.dispatch(6, 0, |_, _| Some(second.clone()))?;
    assert_eq!(swapped.acknowledged, 1);
    x.acknowledge(6, back)?;
    assert_eq!(b.next_due().map_err(|e| e.code)?, Some(10));
    for n in [1, 0] {
        assert_eq!(b.run_due(None, 10).map_err(|e| e.code)?.timers, n);
        assert_eq!(y.expire_due(10, 2)?, n);
    }
    check("expire", &x, &mut a, &y, &mut b)?;
    let pump = |from: &mut Host, to: &mut Host, lose: bool| -> Result<_> {
        let sweep = actor(from)?.dispatch(11, 0, |_, req| {
            let response = post(to, req.body, 11);
            assert_eq!(response.status, 200);
            (!lose).then_some(response)
        })?;
        Ok(sweep.acknowledged)
    };
    assert_eq!(pump(&mut b, &mut a, true)?, 0);
    for msg in y.outbox(0, 2)?.value {
        x.receive(11, y.ownership(), &msg)?;
    }
    check("lost", &x, &mut a, &y, &mut b)?;
    let destination = &target;
    for cmd in [Cmd::Rotate, Cmd::Fence { destination }] {
        let result = actor(&mut a)?.submit(4, 11, cmd);
        assert!(matches!(result, Err(Fe::InFlight)));
    }
    drop((x, a, y, b));
    let ((mut x, mut a), (mut y, mut b)) = (open("a", 1)?, open("restored", 2)?);
    check("restart", &x, &mut a, &y, &mut b)?;
    assert_eq!(pump(&mut b, &mut a, false)?, 2);
    for msg in y.outbox(0, 2)?.value {
        x.receive(11, y.ownership(), &msg)?;
        y.acknowledge(11, &msg)?;
    }
    assert_eq!(pump(&mut a, &mut b, false)?, 1);
    x.acknowledge(11, front)?;
    check("drain", &x, &mut a, &y, &mut b)?;
    x.submit(4, 12, Cmd::Rotate)?;
    actor(&mut a)?.submit(4, 12, Cmd::Rotate)?;
    drop((x, a));
    assert!(open("a", 1).is_err());
    let (mut x, mut a) = mount("a", 1, 1, "dev", Current)?;
    check("rotated", &x, &mut a, &y, &mut b)?;
    let response = ack(reply.status, reply.body);
    assert!(!actor(&mut a)?.acknowledge_dispatch(12, stale, Some(response))?);
    x.submit(5, 13, Cmd::Fence { destination })?;
    actor(&mut a)?.submit(5, 13, Cmd::Fence { destination })?;
    drop((x, a));
    let mut fenced = mount("a", 1, 2, "dev", Current)?.1;
    let source = actor(&mut fenced)?;
    assert!(matches!(source.prepare_dispatch(13, 0), Err(Fe::Fenced)));
    database("a")?.backup_to_file(&path("handoff"))?;
    database("a.native")?.backup_to_file(&path("handoff.native"))?;
    let (copy, mut snapshot) = mount("handoff", 1, 2, "dev", Current)?;
    assert_eq!(copy.handoff()?, actor(&mut snapshot)?.actor().handoff()?);
    source.submit(6, 14, Cmd::SnapshotCopied)?;
    source.submit(7, 15, Cmd::HandOff)?;
    let retry = source.submit(2, 16, reserve(7));
    assert!(matches!(retry, Err(Fe::Redirect(cell)) if cell == target));
    let latest = actor(&mut b)?.actor().recovery_checkpoint()?;
    let old = mount("b", 2, 0, "dev", Restore(&latest)).err();
    let cause = old.as_ref().and_then(|e| e.downcast_ref::<Fe>());
    assert!(matches!(cause, Some(Fe::Store(LedgerCorrupt { .. }))));
    Ok(())
}
