//! Sampled native and signed replay. See the fixture for assumptions and accounting.
use super::hosted::{request, scope};
use norn_cell::engine::{self as eng, FaultEngine, FaultSwitch, NativeEngine, SqlEngine};
use norn_cell::federation::{
    ActorReceipt, AuthorityBoundary as B, AuthorityKind::Store, CellCommand as Cmd,
    CellSplitHandoff as H, FederationError as Fe, NornCell, PartitionTopology as Topo,
};
use norn_cell::{CellError::LedgerCorrupt, HostStore, Model, StoreOptions};
use norn_cell_do::federation::{DELIVER_PATH, HostedActor, PlacementReview, StoreSource as Src};
use norn_cell_do::{policy::DEMO_GRANTS, principal::NoPrincipals, tenant as tn};
use norn_checker::partition_analysis::{PartitionConstraints, PartitionGraph, TopologyApproval};
use norn_kernel::cell_commitment::{self as cc, CellId, CellOwnership, CommitmentState as State};
use serde_json::{Value as V, json};
use std::collections::BTreeMap;
type Engine = FaultEngine<NativeEngine>;
type Host = tn::Tenant<Engine>;
type Cell = NornCell<Engine>;
type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
fn actor(host: &mut Host) -> Result<&mut HostedActor<Engine>> {
    host.federation().ok_or_else(|| "not mounted".into())
}
fn assert_differential(
    cell: &mut Cell,
    host: &mut Host,
    key: u64,
    at: u64,
    cmd: Cmd<'_>,
) -> Result<ActorReceipt> {
    let receipt = cell.submit(key, at, cmd.clone())?;
    assert_eq!(actor(host)?.submit(key, at, cmd)?, receipt);
    Ok(receipt)
}
#[test]
fn signed_inbox_survives_crash_reordering_lost_replies_and_restore() -> Result {
    use cc::OwnershipGeneration as Gen;
    let (dir, faults) = (tempfile::tempdir()?, FaultSwitch::default());
    let path = |name: &str| dir.path().join(name);
    let database = |name: &str| NativeEngine::open(&path(name), StoreOptions::default());
    let [origin, target] = [1_u8, 2].map(|n| format!("{n:032x}"));
    let (origin, target) = (CellId::try_from(origin)?, CellId::try_from(target)?);
    let (mut placements, constraints) = (BTreeMap::new(), PartitionConstraints::default());
    for cell in [&origin, &target] {
        let (scope, cell) = (cell.as_str().to_owned(), cell.clone());
        let place = norn_cell::federation::PartitionPlacement {
            cell,
            local_only: false,
            offline_pinned: None,
        };
        placements.insert(B { kind: Store, scope }, place);
    }
    let topology = Topo::new(placements).map_err(|e| format!("{e:?}"))?;
    let model = Model::from_definitions(&[], &[])?;
    let graph = PartitionGraph::from_artifacts([], &[])?;
    let key = |seed| ed25519_dalek::SigningKey::from_bytes(&[seed; 32]);
    let mount = |file: &str, seed, gen_a, env: &str, src| -> Result<_> {
        let a = (origin.clone(), (Gen(gen_a), key(1).verifying_key()));
        let b = (target.clone(), (Gen(0), key(2).verifying_key()));
        let (cell, (generation, _)) = if seed == 1 { a.clone() } else { b.clone() };
        let own = CellOwnership { cell, generation };
        let mem = Engine::new(NativeEngine::open_in_memory()?, FaultSwitch::default());
        let base = HostStore::from_engine(mem, model.clone())?;
        let tenant = tn::Tenant::seeded(scope("org", env), &DEMO_GRANTS, base, None)?;
        let store = |name: &str| {
            let sql = Engine::new(database(name)?, faults.clone());
            HostStore::from_engine_bound(sql, model.clone(), &own.cell)
        };
        let (copy, db) = (store(&format!("{file}.native"))?, store(file)?);
        let peers = BTreeMap::from([a, b]);
        let approval = TopologyApproval {
            scope: tenant.scope().as_scope_ref(),
            graph_digest: graph.digest()?,
            constraints_digest: constraints.digest()?,
            from_topology_digest: topology.digest()?,
            proposed_topology_digest: topology.digest()?,
            approval_id: "fixture".into(),
        };
        let rev = PlacementReview {
            installed: &topology,
            proposed: topology.clone(),
            graph: &graph,
            constraints: &constraints,
            approval: &approval,
        };
        let hs = tenant.with_reviewed_federation(db, own.clone(), rev, key(seed), peers, src)?;
        let nat = NornCell::open(copy, hs.scope().key(), own, topology.clone())?;
        Ok((nat, hs))
    };
    let cause = |err: Option<Box<dyn std::error::Error>>| err?.downcast::<Fe>().ok().map(|fe| *fe);
    let dev = |file: &str, seed, gen_a| mount(file, seed, gen_a, "dev", Src::Current);
    let open = |file: &str, seed| dev(file, seed, 0);
    let mk = |file: &str, seed, env: &str| mount(file, seed, 0, env, Src::Current);
    let c1 = actor(&mut mk("nfc", 1, "caf\u{e9}")?.1)?.dispatch_cursor_identity()?;
    let c2 = actor(&mut mk("nfd", 1, "cafe\u{301}")?.1)?.dispatch_cursor_identity()?;
    assert!(c1 != c2 && mk("large", 1, &"\\ ".repeat(6000)).is_err());
    let ((mut x, mut a), (mut y, mut b)) = (open("a", 1)?, open("b", 2)?);
    let post = |to: &mut Host, body: &str, now| {
        let req = request("POST", DELIVER_PATH, "", None, 0, body);
        let tn::Served::Cell(out) = to.serve(None, &NoPrincipals(to.caller()), &req, now) else {
            unreachable!()
        };
        out
    };
    let reject = |to: &mut Host, body: &str, now, st| {
        let req = request("POST", DELIVER_PATH, "", None, 0, body);
        let web = to.handle_with_web_fetch_at(&NoPrincipals(to.caller()), &req, None, now);
        let out = post(to, body, now);
        assert!(out.status == st && out.body == "{}" && web == out);
    };
    let shares = |orig, dest| [(origin.clone(), orig), (target.clone(), dest)].into();
    let cap = norn_kernel::escrow::EscrowBudget::new("pages".into(), 100, shares(70, 30))?;
    let (mut src, mut dst) = (open("src", 1)?.1, open("dst", 2)?.1);
    actor(&mut src)?.submit(1, 1, Cmd::Install(&cap))?;
    actor(&mut dst)?.submit(1, 1, Cmd::Install(&cap))?;
    let res = |target, budget, amount, expires_at| Cmd::Reserve {
        target,
        budget,
        amount,
        expires_at,
    };
    let (page_budget, sr) = (cap.id()?, actor(&mut src)?);
    let pg_res = res(&target, &page_budget, 1, 10);
    (2..=66).try_for_each(|key| sr.submit(key, 2, pg_res.clone()).map(|_| ()))?;
    let (page, bound) = sr.prepare_sweep(0, None)?;
    let lost = page.first().ok_or("empty page")?;
    let req = request("POST", DELIVER_PATH, "", None, 0, lost.body());
    let received = dst.handle_with_web_fetch_at(&NoPrincipals(dst.caller()), &req, None, 3);
    assert_eq!((page.len(), bound, received.status), (64, Some(66), 200));
    let crash = eng::EngineFault {
        transaction: 1,
        at_statement: u32::MAX,
        kind: eng::EngineFaultKind::Crash,
    };
    let ack = |status, body| norn_cell_do::federation::DispatchResponse { status, body };
    let rep = ack(received.status, received.body.clone());
    faults.arm(crash);
    assert!(sr.acknowledge_dispatch(3, lost, Some(rep.clone())).is_err() && faults.disarm());
    drop(src);
    let mut src = open("src", 1)?.1;
    let sr = actor(&mut src)?;
    sr.submit(67, 4, pg_res.clone())?;
    let (tail, resume) = sr.prepare_sweep(page.last().ok_or("no cursor")?.sequence(), bound)?;
    let (retry, next_bound) = sr.prepare_sweep(0, resume)?;
    let retried = retry.first().ok_or("no retry")?;
    assert_eq!((tail.len(), resume, next_bound), (1, None, Some(67)));
    let (got, reg) = (post(&mut dst, retried.body(), 5), sr.submit(68, 3, pg_res));
    assert!(got == received && matches!(reg, Err(Fe::ClockRegression)));
    for req in [lost, retried] {
        assert!(sr.acknowledge_dispatch(3, req, Some(rep.clone()))?);
        let out = sr.actor().outbox(0, 1)?;
        assert_eq!(out.value.first().map(|msg| msg.sender_commit_seq), Some(3));
        assert_eq!(out.frontier.sequences().get(&origin), Some(&68));
    }
    let genesis = norn_kernel::escrow::EscrowBudget::new("cap".into(), 100, shares(60, 40))?;
    let (budget, fixture) = (&genesis.id()?, include_str!("fixtures/federation.json"));
    let ([ref id, ref other], model): ([cc::CommitmentId; 2], V) = serde_json::from_str(fixture)?;
    let check = |step: &str, x: &Cell, a: &mut Host, y: &Cell, b: &mut Host| -> Result {
        let proj = |cl: &Cell| -> Result<_> {
            let (qt, ow, out) = (cl.allocation(budget)?, cl.ownership(), cl.outbox(0, 3)?);
            let pd: Vec<_> = out.value.iter().map(|ev| ev.sender_commit_seq).collect();
            let st = [cl.commitment(id)?.value, cl.commitment(other)?.value];
            let (rt, us) = (qt.value.allocated(), qt.value.used());
            let hd = qt.frontier.sequences().get(&ow.cell);
            Ok((rt, st, json!([hd, ow.generation, rt, us, st, pd])))
        };
        let due = |hs: &Host| hs.next_due_with_dispatch(20).map_err(|err| err.code);
        let wakes = [due(a)?, due(b)?];
        for (nat, wake) in [x, y].into_iter().zip(wakes) {
            let retry = (!nat.outbox(0, 1)?.value.is_empty()).then_some(20);
            assert_eq!(wake, nat.next_expiry()?.into_iter().chain(retry).min());
        }
        for (lhs, rhs) in [(x, y), (actor(a)?.actor(), actor(b)?.actor())] {
            let ((src, sent, from), (dst, seen, to)) = (proj(lhs)?, proj(rhs)?);
            let owed = |(s0, s1)| s0 == Some(State::Reserved) && s1 != Some(State::Accepted);
            let amts = sent.into_iter().zip(seen).zip([7_u64, 5]);
            let fl: u64 = amts.map(|(pr, amt)| if owed(pr) { amt } else { 0 }).sum();
            assert_eq!(src.checked_add(dst), 100_u64.checked_sub(fl), "{step}");
            let row = json!([from, to, fl, wakes]);
            assert_eq!(model.get(step), Some(&row), "{step}");
        }
        Ok(())
    };
    assert_differential(&mut x, &mut a, 1, 1, Cmd::Install(&genesis))?;
    assert_differential(&mut y, &mut b, 1, 1, Cmd::Install(&genesis))?;
    let reserve = |amount| res(&target, budget, amount, 10);
    let first = assert_differential(&mut x, &mut a, 2, 2, reserve(7))?;
    let act = actor(&mut a)?;
    let (r1, r2) = (act.submit(2, 2, reserve(7))?, act.submit(2, 2, reserve(8)));
    assert!(r1 == first && matches!(r2, Err(Fe::ConflictingRetry)));
    let anchored = act.actor().recovery_checkpoint()?;
    let next = assert_differential(&mut x, &mut a, 3, 3, reserve(5))?;
    check("reserve", &x, &mut a, &y, &mut b)?;
    let act = actor(&mut a)?;
    let prepared = act.prepare_dispatch(3, 0)?;
    let [stale, later] = <&[_; 2]>::try_from(prepared.as_slice())?;
    let (earlier, resume) = act.prepare_sweep(0, Some(first.commit_seq))?;
    assert_eq!((earlier.len(), resume), (1, None));
    let (one, two) = (stale.body(), later.body());
    assert_eq!(post(&mut mk("foreign", 2, "prod")?.1, one, 3).status, 403);
    assert_eq!(post(&mut dev("stale", 2, 1)?.1, one, 3).status, 403);
    let tampered = one.replace("\"amount\":7", "\"amount\":8");
    assert_eq!(post(&mut b, &tampered, 3).status, 403);
    faults.arm(crash);
    assert_eq!((post(&mut b, two, 3).status, faults.fired()), (409, true));
    drop((y, b));
    let (mut y, mut b) = open("b", 2)?;
    assert_eq!(b.next_due().map_err(|e| e.code)?, None);
    check("partition", &x, &mut a, &y, &mut b)?;
    let (second, back) = (post(&mut b, two, 4), &next.outgoing.ok_or("second")?);
    assert_eq!(second.status, 200);
    y.receive(4, x.ownership(), back)?;
    check("reorder", &x, &mut a, &y, &mut b)?;
    let (reply, front) = (post(&mut b, one, 4), &first.outgoing.ok_or("first")?);
    assert!(reply.status == 200 && post(&mut b, one, 4) == reply);
    y.receive(4, x.ownership(), front)?;
    let corrupt = |err: Fe| matches!(err, Fe::Store(LedgerCorrupt { .. }));
    let mut fork = open("conflicting", 1)?.1;
    let act = actor(&mut fork)?;
    act.submit(1, 1, Cmd::Install(&genesis))?;
    act.submit(2, 2, reserve(8))?;
    let diverged = act.actor().recovery_checkpoint()?;
    assert_eq!(diverged.head().seq, anchored.head().seq);
    assert!(act.actor().verify_recovery(&anchored).is_err_and(corrupt));
    act.dispatch(4, 0, |_, req| {
        assert_eq!(post(&mut b, req.body, 4).status, 409);
        None
    })?;
    check("duplicate", &x, &mut a, &y, &mut b)?;
    let state = State::Accepted;
    assert_differential(&mut y, &mut b, 2, 5, Cmd::Resolve { id, state })?;
    let checkpoint = actor(&mut b)?.actor().recovery_checkpoint()?;
    drop((a, b, x, y));
    database("b")?.backup_to_file(&path("restored"))?;
    database("b.native")?.backup_to_file(&path("restored.native"))?;
    database("restored")?.execute_batch(
        "DELETE FROM _norn_actor_inbox; DELETE FROM _norn_actor_outbox; DELETE FROM _norn_actor_quota;",
    )?;
    let (mut x, mut a) = open("a", 1)?;
    let (mut y, mut b) = mount("restored", 2, 0, "dev", Src::Restore(&checkpoint))?;
    assert_eq!(post(&mut b, one, 6), reply);
    check("restore", &x, &mut a, &y, &mut b)?;
    let sw = actor(&mut a)?.dispatch(6, 0, |_, _| Some(second.clone()))?;
    assert!(sw.acknowledged == 1 && b.next_due().map_err(|e| e.code)? == Some(10));
    x.acknowledge(6, back)?;
    assert!(b.run_due(None, 10).map_err(|e| e.code)?.timers == 1 && y.expire_due(10, 2)? == 1);
    assert!(b.run_due(None, 10).map_err(|e| e.code)?.timers == 0 && y.expire_due(10, 2)? == 0);
    check("expire", &x, &mut a, &y, &mut b)?;
    let pump = |from: &mut Host, to: &mut Host, lose: bool| -> Result<_> {
        let sw = actor(from)?.dispatch(11, 0, |_, req| {
            let resp = post(to, req.body, 11);
            assert_eq!(resp.status, 200);
            (!lose).then_some(resp)
        })?;
        Ok(sw.acknowledged)
    };
    assert_eq!(pump(&mut b, &mut a, true)?, 0);
    for msg in y.outbox(0, 2)?.value {
        x.receive(11, y.ownership(), &msg)?;
    }
    check("lost", &x, &mut a, &y, &mut b)?;
    let (destination, ac, inf) = (&target, actor(&mut a)?, |fe: Fe| matches!(fe, Fe::InFlight));
    assert!(ac.submit(4, 11, Cmd::Rotate).is_err_and(inf));
    assert!(ac.submit(4, 11, Cmd::Fence { destination }).is_err_and(inf));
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
    assert_differential(&mut x, &mut a, 4, 12, Cmd::Rotate)?;
    drop((x, a));
    assert!(open("a", 1).is_err());
    let (mut x, mut a) = dev("a", 1, 1)?;
    check("rotated", &x, &mut a, &y, &mut b)?;
    let resp = ack(reply.status, reply.body);
    assert!(!actor(&mut a)?.acknowledge_dispatch(12, stale, Some(resp))?);
    let latest = actor(&mut b)?.actor().recovery_checkpoint()?;
    assert!(cause(mount("b", 2, 0, "dev", Src::Restore(&latest)).err()).is_some_and(corrupt));
    drop((y, b));
    actor(&mut dev("restored", 2, 1)?.1)?.submit(3, 14, res(&origin, budget, 1, 30))?;
    let prep = |gen_a| -> Result<String> {
        let page = actor(&mut dev("restored", 2, gen_a)?.1)?.prepare_dispatch(14, 0)?;
        let [msg] = <&[_; 1]>::try_from(page.as_slice())?;
        Ok(msg.body().to_owned())
    };
    let (stale_msg, live_msg) = (prep(1)?, prep(2)?);
    assert_differential(&mut x, &mut a, 5, 13, Cmd::Fence { destination })?;
    let (act, se) = (actor(&mut a)?, |err: Fe| matches!(err, Fe::StaleOwnership));
    assert!(act.actor().handoff().is_err_and(se) && act.prepare_dispatch(13, 0).is_err_and(se));
    assert!(act.submit(6, 14, Cmd::SnapshotCopied).is_err_and(se));
    reject(&mut a, &stale_msg, 14, 409);
    drop((x, a));
    assert!(cause(dev("a", 1, 1).err()).is_some_and(se));
    let mut fenced = dev("a", 1, 2)?.1;
    reject(&mut fenced, &stale_msg, 14, 403);
    database("a")?.backup_to_file(&path("handoff"))?;
    database("a.native")?.backup_to_file(&path("handoff.native"))?;
    let (copy, mut snapshot) = dev("handoff", 1, 2)?;
    assert_eq!(copy.handoff()?, actor(&mut snapshot)?.actor().handoff()?);
    let redir = |err: Fe| matches!(err, Fe::Redirect(cell) if cell == target);
    let (dest, copied) = (target.clone(), H::SnapshotCopied(target.clone()));
    for (cmd, now, want) in [
        (None, 14_u64, H::Fenced(dest.clone())),
        (Some((6, Cmd::SnapshotCopied)), 15_u64, copied),
        (Some((7, Cmd::HandOff)), 16_u64, H::HandedOff(dest)),
    ] {
        let done = matches!(want, H::HandedOff(_));
        if let Some((key, op)) = cmd {
            actor(&mut fenced)?.submit(key, now.saturating_sub(1), op)?;
            if !done {
                drop(fenced);
                fenced = dev("a", 1, 2)?.1;
            }
        }
        let act = actor(&mut fenced)?;
        let ok = |fe: Fe| (!done && matches!(fe, Fe::Fenced)) || (done && redir(fe));
        assert!(act.actor().handoff()? == want && act.prepare_dispatch(now, 0).is_err_and(ok));
        assert!(act.submit(2, now, reserve(7)).is_err_and(ok));
        reject(&mut fenced, &live_msg, now, 409);
    }
    drop(fenced);
    assert!(cause(dev("a", 1, 2).err()).is_some_and(redir));
    assert!(cause(dev("a", 1, 1).err()).is_some_and(redir));
    Ok(())
}
