//! Sampled native and signed replay. See the fixture for assumptions and accounting.
use super::hosted::{request, scope};
use norn_cell::engine::{self as eng, FaultEngine, FaultSwitch, NativeEngine, SqlEngine};
use norn_cell::federation::{
    ActorReceipt, AuthorityBoundary as B, AuthorityKind::Store, CellCommand as Cmd,
    CellSplitHandoff as H, FederationError as Fe, NornCell, PartitionTopology as Topo,
};
use norn_cell::{CellError::LedgerCorrupt, HostStore, Model, StoreOptions};
use norn_cell_do::federation::{DELIVER_PATH, HostedActor, PlacementReview, StoreSource};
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
fn both(n: &mut Cell, h: &mut Host, k: u64, t: u64, c: Cmd<'_>) -> Result<ActorReceipt> {
    let r = n.submit(k, t, c.clone())?;
    assert_eq!(actor(h)?.submit(k, t, c)?, r);
    Ok(r)
}
#[test]
fn signed_inbox_survives_crash_reordering_lost_replies_and_restore() -> Result {
    use StoreSource::{Current, Restore};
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
    let k = |n| ed25519_dalek::SigningKey::from_bytes(&[n; 32]);
    let mount = |file: &str, seed, gen_a, env: &str, src| -> Result<_> {
        let a = (origin.clone(), (Gen(gen_a), k(1).verifying_key()));
        let b = (target.clone(), (Gen(0), k(2).verifying_key()));
        let (cell, (generation, _)) = if seed == 1 { a.clone() } else { b.clone() };
        let o = CellOwnership { cell, generation };
        let mem = Engine::new(NativeEngine::open_in_memory()?, FaultSwitch::default());
        let base = HostStore::from_engine(mem, model.clone())?;
        let tenant = tn::Tenant::seeded(scope("org", env), &DEMO_GRANTS, base, None)?;
        let store = |name: &str| {
            let e = Engine::new(database(name)?, faults.clone());
            HostStore::from_engine_bound(e, model.clone(), &o.cell)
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
        let h = tenant.with_reviewed_federation(db, o.clone(), rev, k(seed), peers, src)?;
        let n = NornCell::open(copy, h.scope().key(), o, topology.clone())?;
        Ok((n, h))
    };
    let cause = |e: Option<Box<dyn std::error::Error>>| e?.downcast::<Fe>().ok().map(|fe| *fe);
    let dev = |file: &str, seed, gen_a| mount(file, seed, gen_a, "dev", Current);
    let open = |file: &str, seed| dev(file, seed, 0);
    let m = |f, env| mount(f, 1, 0, env, Current);
    let c1 = actor(&mut m("nfc", "caf\u{e9}")?.1)?.dispatch_cursor_identity()?;
    let c2 = actor(&mut m("nfd", "cafe\u{301}")?.1)?.dispatch_cursor_identity()?;
    assert!(c1 != c2 && m("large", &"\\ ".repeat(6000)).is_err());
    let ((mut x, mut a), (mut y, mut b)) = (open("a", 1)?, open("b", 2)?);
    let post = |h: &mut Host, body: &str, now| {
        let req = request("POST", DELIVER_PATH, "", None, 0, body);
        let tn::Served::Cell(r) = h.serve(None, &NoPrincipals(h.caller()), &req, now) else {
            unreachable!()
        };
        r
    };
    let reject = |h: &mut Host, body: &str, now, st| {
        let req = request("POST", DELIVER_PATH, "", None, 0, body);
        let w = h.handle_with_web_fetch_at(&NoPrincipals(h.caller()), &req, None, now);
        let p = post(h, body, now);
        assert!(p.status == st && p.body == "{}" && w == p);
    };
    let shares = |a, b| [(origin.clone(), a), (target.clone(), b)].into();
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
    let (page_budget, s) = (cap.id()?, actor(&mut src)?);
    let page_res = res(&target, &page_budget, 1, 10);
    (2..=66).try_for_each(|k| s.submit(k, 2, page_res.clone()).map(|_| ()))?;
    let (page, bound) = s.prepare_sweep(0, None)?;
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
    let err = s.acknowledge_dispatch(3, lost, Some(rep.clone()));
    assert!(err.is_err() && faults.disarm());
    drop(src);
    let mut src = open("src", 1)?.1;
    let s = actor(&mut src)?;
    s.submit(67, 4, page_res.clone())?;
    let (tail, resume) = s.prepare_sweep(page.last().ok_or("no cursor")?.sequence(), bound)?;
    let (retry, next_bound) = s.prepare_sweep(0, resume)?;
    let retried = retry.first().ok_or("no retry")?;
    assert_eq!((tail.len(), resume, next_bound), (1, None, Some(67)));
    let (got, reg) = (post(&mut dst, retried.body(), 5), s.submit(68, 3, page_res));
    assert!(got == received && matches!(reg, Err(Fe::ClockRegression)));
    for req in [lost, retried] {
        assert!(s.acknowledge_dispatch(3, req, Some(rep.clone()))?);
        let p = s.actor().outbox(0, 1)?;
        assert_eq!(p.value.first().map(|m| m.sender_commit_seq), Some(3));
        assert_eq!(p.frontier.sequences().get(&origin), Some(&68));
    }
    let genesis = norn_kernel::escrow::EscrowBudget::new("cap".into(), 100, shares(60, 40))?;
    let (budget, fixture) = (&genesis.id()?, include_str!("fixtures/federation.json"));
    let ([ref id, ref other], model): ([cc::CommitmentId; 2], V) = serde_json::from_str(fixture)?;
    let check = |step: &str, x: &Cell, a: &mut Host, y: &Cell, b: &mut Host| -> Result {
        let proj = |c: &Cell| -> Result<_> {
            let (q, o, out) = (c.allocation(budget)?, c.ownership(), c.outbox(0, 3)?.value);
            let p: Vec<_> = out.iter().map(|m| m.sender_commit_seq).collect();
            let st = [c.commitment(id)?.value, c.commitment(other)?.value];
            let (r, u, f) = (q.value.allocated(), q.value.used(), q.frontier.sequences());
            Ok((r, st, json!([f.get(&o.cell), o.generation, r, u, st, p])))
        };
        let due = |h: &Host| h.next_due_with_dispatch(20).map_err(|e| e.code);
        let wakes = [due(a)?, due(b)?];
        for (n, w) in [x, y].into_iter().zip(wakes) {
            let r = (!n.outbox(0, 1)?.value.is_empty()).then_some(20);
            assert_eq!(w, n.next_expiry()?.into_iter().chain(r).min());
        }
        for (l, r) in [(x, y), (actor(a)?.actor(), actor(b)?.actor())] {
            let ((src, sent, from), (dst, seen, to)) = (proj(l)?, proj(r)?);
            let owed = |(a, b)| a == Some(State::Reserved) && b != Some(State::Accepted);
            let amts = sent.into_iter().zip(seen).zip([7_u64, 5]);
            let f: u64 = amts.map(|(p, n)| if owed(p) { n } else { 0 }).sum();
            assert_eq!(src.checked_add(dst), 100_u64.checked_sub(f), "{step}");
            let row = json!([from, to, f, wakes]);
            assert_eq!(model.get(step), Some(&row), "{step}");
        }
        Ok(())
    };
    both(&mut x, &mut a, 1, 1, Cmd::Install(&genesis))?;
    both(&mut y, &mut b, 1, 1, Cmd::Install(&genesis))?;
    let reserve = |amount| res(&target, budget, amount, 10);
    let first = both(&mut x, &mut a, 2, 2, reserve(7))?;
    let s = actor(&mut a)?;
    let (r1, r2) = (s.submit(2, 2, reserve(7))?, s.submit(2, 2, reserve(8)));
    assert!(r1 == first && matches!(r2, Err(Fe::ConflictingRetry)));
    let anchored = s.actor().recovery_checkpoint()?;
    let next = both(&mut x, &mut a, 3, 3, reserve(5))?;
    check("reserve", &x, &mut a, &y, &mut b)?;
    let s = actor(&mut a)?;
    let prepared = s.prepare_dispatch(3, 0)?;
    let [stale, later] = <&[_; 2]>::try_from(prepared.as_slice())?;
    let (earlier, resume) = s.prepare_sweep(0, Some(first.commit_seq))?;
    assert_eq!((earlier.len(), resume), (1, None));
    let (one, two) = (stale.body(), later.body());
    assert!(post(&mut mount("foreign", 2, 0, "prod", Current)?.1, one, 3).status == 403);
    assert!(post(&mut mount("stale", 2, 1, "dev", Current)?.1, one, 3).status == 403);
    assert!(post(&mut b, &one.replace("\"amount\":7", "\"amount\":8"), 3).status == 403);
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
    let corrupt = |e: Fe| matches!(e, Fe::Store(LedgerCorrupt { .. }));
    let mut fork = open("conflicting", 1)?.1;
    let s = actor(&mut fork)?;
    s.submit(1, 1, Cmd::Install(&genesis))?;
    s.submit(2, 2, reserve(8))?;
    assert!(s.actor().recovery_checkpoint()?.head().seq == anchored.head().seq);
    assert!(s.actor().verify_recovery(&anchored).is_err_and(corrupt));
    s.dispatch(4, 0, |_, r| {
        assert_eq!(post(&mut b, r.body, 4).status, 409);
        None
    })?;
    check("duplicate", &x, &mut a, &y, &mut b)?;
    let state = State::Accepted;
    both(&mut y, &mut b, 2, 5, Cmd::Resolve { id, state })?;
    let checkpoint = actor(&mut b)?.actor().recovery_checkpoint()?;
    drop((a, b, x, y));
    database("b")?.backup_to_file(&path("restored"))?;
    database("b.native")?.backup_to_file(&path("restored.native"))?;
    database("restored")?.execute_batch(
        "DELETE FROM _norn_actor_inbox; DELETE FROM _norn_actor_outbox; DELETE FROM _norn_actor_quota;",
    )?;
    let (mut x, mut a) = open("a", 1)?;
    let (mut y, mut b) = mount("restored", 2, 0, "dev", Restore(&checkpoint))?;
    assert_eq!(post(&mut b, one, 6), reply);
    check("restore", &x, &mut a, &y, &mut b)?;
    let sw = actor(&mut a)?.dispatch(6, 0, |_, _| Some(second.clone()))?;
    assert!(sw.acknowledged == 1 && b.next_due().map_err(|e| e.code)? == Some(10));
    x.acknowledge(6, back)?;
    assert!(b.run_due(None, 10).map_err(|e| e.code)?.timers == 1 && y.expire_due(10, 2)? == 1);
    assert!(b.run_due(None, 10).map_err(|e| e.code)?.timers == 0 && y.expire_due(10, 2)? == 0);
    check("expire", &x, &mut a, &y, &mut b)?;
    let pump = |from: &mut Host, to: &mut Host, lose: bool| -> Result<_> {
        let sw = actor(from)?.dispatch(11, 0, |_, r| {
            let resp = post(to, r.body, 11);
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
    let (destination, s, inf) = (&target, actor(&mut a)?, |e: Fe| matches!(e, Fe::InFlight));
    assert!(s.submit(4, 11, Cmd::Rotate).is_err_and(inf));
    assert!(s.submit(4, 11, Cmd::Fence { destination }).is_err_and(inf));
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
    both(&mut x, &mut a, 4, 12, Cmd::Rotate)?;
    drop((x, a));
    assert!(open("a", 1).is_err());
    let (mut x, mut a) = dev("a", 1, 1)?;
    check("rotated", &x, &mut a, &y, &mut b)?;
    let resp = ack(reply.status, reply.body);
    assert!(!actor(&mut a)?.acknowledge_dispatch(12, stale, Some(resp))?);
    let latest = actor(&mut b)?.actor().recovery_checkpoint()?;
    assert!(cause(mount("b", 2, 0, "dev", Restore(&latest)).err()).is_some_and(corrupt));
    drop((y, b));
    actor(&mut dev("restored", 2, 1)?.1)?.submit(3, 14, res(&origin, budget, 1, 30))?;
    let prep = |g| -> Result<String> {
        let p = actor(&mut dev("restored", 2, g)?.1)?.prepare_dispatch(14, 0)?;
        let [m] = <&[_; 1]>::try_from(p.as_slice())?;
        Ok(m.body().to_owned())
    };
    let (stale_msg, live_msg) = (prep(1)?, prep(2)?);
    both(&mut x, &mut a, 5, 13, Cmd::Fence { destination })?;
    let (s, se) = (actor(&mut a)?, |e: Fe| matches!(e, Fe::StaleOwnership));
    assert!(s.actor().handoff().is_err_and(se) && s.prepare_dispatch(13, 0).is_err_and(se));
    assert!(s.submit(6, 14, Cmd::SnapshotCopied).is_err_and(se));
    reject(&mut a, &stale_msg, 14, 409);
    drop((x, a));
    assert!(cause(dev("a", 1, 1).err()).is_some_and(se));
    let mut fenced = dev("a", 1, 2)?.1;
    reject(&mut fenced, &stale_msg, 14, 403);
    database("a")?.backup_to_file(&path("handoff"))?;
    database("a.native")?.backup_to_file(&path("handoff.native"))?;
    let (copy, mut snapshot) = dev("handoff", 1, 2)?;
    assert_eq!(copy.handoff()?, actor(&mut snapshot)?.actor().handoff()?);
    let redir = |e: Fe| matches!(e, Fe::Redirect(c) if c == target);
    let (d, copied) = (target.clone(), H::SnapshotCopied(target.clone()));
    for (cmd, now, want) in [
        (None, 14, H::Fenced(d.clone())),
        (Some((6, Cmd::SnapshotCopied)), 15, copied),
        (Some((7, Cmd::HandOff)), 16, H::HandedOff(d)),
    ] {
        let done = matches!(want, H::HandedOff(_));
        if let Some((k, c)) = cmd {
            actor(&mut fenced)?.submit(k, now.saturating_sub(1), c)?;
            if !done {
                drop(fenced);
                fenced = dev("a", 1, 2)?.1;
            }
        }
        let s = actor(&mut fenced)?;
        let ok = |e: Fe| (!done && matches!(e, Fe::Fenced)) || (done && redir(e));
        assert!(s.actor().handoff()? == want && s.prepare_dispatch(now, 0).is_err_and(ok));
        assert!(s.submit(2, now, reserve(7)).is_err_and(ok));
        reject(&mut fenced, &live_msg, now, 409);
    }
    drop(fenced);
    assert!(cause(dev("a", 1, 2).err()).is_some_and(redir));
    assert!(cause(dev("a", 1, 1).err()).is_some_and(redir));
    Ok(())
}
