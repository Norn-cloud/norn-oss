//! Native and signed federation differential property replay.
use super::hosted::{request, scope};
use norn_cell::engine::{self as eng, FaultEngine, FaultSwitch, NativeEngine, SqlEngine};
use norn_cell::federation::{
    ActorReceipt, AuthorityBoundary as B, AuthorityKind::Store, CellCommand as Cmd,
    CellSplitHandoff as H, FederationError as Fe, NornCell, PartitionTopology as Topo,
};
use norn_cell::{CellError::LedgerCorrupt, HostStore, Model, StoreOptions};
use norn_cell_do::federation::{DELIVER_PATH, HostedActor, PlacementReview, StoreSource as Src};
use norn_cell_do::{policy::DEMO_GRANTS, principal::NoPrincipals, server, tenant as tn};
use norn_checker::partition_analysis::{PartitionConstraints, PartitionGraph, TopologyApproval};
use norn_kernel::cell_commitment::{self as cc, CellId, CellOwnership, CommitmentState as State};
use serde_json::json;
use std::collections::BTreeMap;

type Engine = FaultEngine<NativeEngine>;
type Host = tn::Tenant<Engine>;
type Cell = NornCell<Engine>;
type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Clone, Copy, Debug)]
struct Params {
    orig_share: u64,
    dest_share: u64,
    first_amt: u64,
    second_amt: u64,
    expiry: u64,
}

struct Harness {
    dir: tempfile::TempDir,
    faults: FaultSwitch,
    origin: CellId,
    target: CellId,
    topology: Topo,
    model: Model,
    graph: PartitionGraph,
    constraints: PartitionConstraints,
}

fn actor(host: &mut Host) -> Result<&mut HostedActor<Engine>> {
    host.federation().ok_or_else(|| "not mounted".into())
}

fn submit_both(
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

fn post(to: &mut Host, body: &str, now: u64) -> Result<server::Response> {
    let req = request("POST", DELIVER_PATH, "", None, 0, body);
    let tn::Served::Cell(out) = to.serve(None, &NoPrincipals(to.caller()), &req, now) else {
        return Err("expected cell response".into());
    };
    Ok(out)
}

fn reject(to: &mut Host, body: &str, now: u64, status: u16) -> Result {
    let req = request("POST", DELIVER_PATH, "", None, 0, body);
    let web = to.handle_with_web_fetch_at(&NoPrincipals(to.caller()), &req, None, now);
    let out = post(to, body, now)?;
    assert!(out.status == status && out.body == "{}" && web == out);
    Ok(())
}

fn cause(err: Option<Box<dyn std::error::Error>>) -> Option<Fe> {
    err?.downcast::<Fe>().ok().map(|fe| *fe)
}

fn crash_fault() -> eng::EngineFault {
    eng::EngineFault {
        transaction: 1,
        at_statement: u32::MAX,
        kind: eng::EngineFaultKind::Crash,
    }
}

fn ack(status: u16, body: String) -> norn_cell_do::federation::DispatchResponse {
    norn_cell_do::federation::DispatchResponse { status, body }
}

fn reserve_cmd<'a>(
    target: &'a CellId,
    budget: &'a norn_kernel::escrow::EscrowId,
    amount: u64,
    expires_at: u64,
) -> Cmd<'a> {
    Cmd::Reserve {
        target,
        budget,
        amount,
        expires_at,
    }
}

impl Harness {
    fn new() -> Result<Self> {
        let [origin, target] = [1_u8, 2].map(|n| format!("{n:032x}"));
        let (origin, target) = (CellId::try_from(origin)?, CellId::try_from(target)?);
        let mut placements = BTreeMap::new();
        for cell in [&origin, &target] {
            let (scope_key, cell) = (cell.as_str().to_owned(), cell.clone());
            let place = norn_cell::federation::PartitionPlacement {
                cell,
                local_only: false,
                offline_pinned: None,
            };
            placements.insert(
                B {
                    kind: Store,
                    scope: scope_key,
                },
                place,
            );
        }
        let topology = Topo::new(placements).map_err(|e| format!("{e:?}"))?;
        Ok(Self {
            dir: tempfile::tempdir()?,
            faults: FaultSwitch::default(),
            origin,
            target,
            topology,
            model: Model::from_definitions(&[], &[])?,
            graph: PartitionGraph::from_artifacts([], &[])?,
            constraints: PartitionConstraints::default(),
        })
    }

    fn path(&self, name: &str) -> std::path::PathBuf {
        self.dir.path().join(name)
    }

    fn database(&self, name: &str) -> std::result::Result<NativeEngine, norn_cell::CellError> {
        NativeEngine::open(&self.path(name), StoreOptions::default())
    }

    fn shares(&self, orig: u64, dest: u64) -> BTreeMap<CellId, u64> {
        [(self.origin.clone(), orig), (self.target.clone(), dest)].into()
    }

    fn mount(
        &self,
        file: &str,
        seed: u8,
        gen_a: u64,
        env: &str,
        src: Src<'_>,
    ) -> Result<(Cell, Host)> {
        use cc::OwnershipGeneration as Gen;
        let key = |s| ed25519_dalek::SigningKey::from_bytes(&[s; 32]);
        let a = (self.origin.clone(), (Gen(gen_a), key(1).verifying_key()));
        let b = (self.target.clone(), (Gen(0), key(2).verifying_key()));
        let (cell, (generation, _)) = if seed == 1 { a.clone() } else { b.clone() };
        let own = CellOwnership { cell, generation };
        let mem = Engine::new(NativeEngine::open_in_memory()?, FaultSwitch::default());
        let base = HostStore::from_engine(mem, self.model.clone())?;
        let tenant = tn::Tenant::seeded(scope("org", env), &DEMO_GRANTS, base, None)?;
        let store = |name: &str| {
            let sql = Engine::new(self.database(name)?, self.faults.clone());
            HostStore::from_engine_bound(sql, self.model.clone(), &own.cell)
        };
        let (copy, db) = (store(&format!("{file}.native"))?, store(file)?);
        let peers = BTreeMap::from([a, b]);
        let approval = TopologyApproval {
            scope: tenant.scope().as_scope_ref(),
            graph_digest: self.graph.digest()?,
            constraints_digest: self.constraints.digest()?,
            from_topology_digest: self.topology.digest()?,
            proposed_topology_digest: self.topology.digest()?,
            approval_id: "fixture".into(),
        };
        let rev = PlacementReview {
            installed: &self.topology,
            proposed: self.topology.clone(),
            graph: &self.graph,
            constraints: &self.constraints,
            approval: &approval,
        };
        let hs = tenant.with_reviewed_federation(db, own.clone(), rev, key(seed), peers, src)?;
        let nat = NornCell::open(copy, hs.scope().key(), own, self.topology.clone())?;
        Ok((nat, hs))
    }

    fn dev(&self, file: &str, seed: u8, gen_a: u64) -> Result<(Cell, Host)> {
        self.mount(file, seed, gen_a, "dev", Src::Current)
    }

    fn open(&self, file: &str, seed: u8) -> Result<(Cell, Host)> {
        self.dev(file, seed, 0)
    }

    fn mk(&self, file: &str, seed: u8, env: &str) -> Result<(Cell, Host)> {
        self.mount(file, seed, 0, env, Src::Current)
    }
}

struct CheckCtx<'a> {
    budget: &'a norn_kernel::escrow::EscrowId,
    ids: [&'a cc::CommitmentId; 2],
    params: Params,
}

fn check_state(
    ctx: &CheckCtx<'_>,
    step: &str,
    x: &Cell,
    a: &mut Host,
    y: &Cell,
    b: &mut Host,
) -> Result {
    let proj = |cl: &Cell| -> Result<_> {
        let (qt, ow, out) = (cl.allocation(ctx.budget)?, cl.ownership(), cl.outbox(0, 3)?);
        let pd: Vec<_> = out.value.iter().map(|ev| ev.sender_commit_seq).collect();
        let [id, other] = ctx.ids;
        let st = [cl.commitment(id)?.value, cl.commitment(other)?.value];
        let (rt, us) = (qt.value.allocated(), qt.value.used());
        let hd = qt.frontier.sequences().get(&ow.cell);
        Ok((rt, st, json!([hd, ow.generation, rt, us, st, pd])))
    };
    let retry_at = ctx.params.expiry.saturating_add(10);
    let due = |hs: &Host| hs.next_due_with_dispatch(retry_at).map_err(|err| err.code);
    let wakes = [due(a)?, due(b)?];
    for (nat, wake) in [x, y].into_iter().zip(wakes) {
        let retry = (!nat.outbox(0, 1)?.value.is_empty()).then_some(retry_at);
        assert_eq!(wake, nat.next_expiry()?.into_iter().chain(retry).min());
    }
    let total = ctx.params.orig_share.saturating_add(ctx.params.dest_share);
    let mut rows = Vec::new();
    for (lhs, rhs) in [(x, y), (actor(a)?.actor(), actor(b)?.actor())] {
        let ((src, sent, from), (dst, seen, to)) = (proj(lhs)?, proj(rhs)?);
        let owed = |(s0, s1)| s0 == Some(State::Reserved) && s1 != Some(State::Accepted);
        let amts = sent
            .into_iter()
            .zip(seen)
            .zip([ctx.params.first_amt, ctx.params.second_amt]);
        let fl: u64 = amts.map(|(pr, amt)| if owed(pr) { amt } else { 0 }).sum();
        assert_eq!(src.checked_add(dst), total.checked_sub(fl), "{step}");
        rows.push(json!([from, to, fl, wakes]));
    }
    assert_eq!(
        rows.first(),
        rows.get(1),
        "{step}: native vs hosted diverged"
    );
    Ok(())
}

fn check_paged_sweep(h: &Harness) -> Result {
    let c1 = actor(&mut h.mk("nfc", 1, "caf\u{e9}")?.1)?.dispatch_cursor_identity()?;
    let c2 = actor(&mut h.mk("nfd", 1, "cafe\u{301}")?.1)?.dispatch_cursor_identity()?;
    assert!(c1 != c2 && h.mk("large", 1, &"\\ ".repeat(6000)).is_err());
    let cap = norn_kernel::escrow::EscrowBudget::new("pages".into(), 100, h.shares(70, 30))?;
    let (mut src, mut dst) = (h.open("src", 1)?.1, h.open("dst", 2)?.1);
    actor(&mut src)?.submit(1, 1, Cmd::Install(&cap))?;
    actor(&mut dst)?.submit(1, 1, Cmd::Install(&cap))?;
    let (page_budget, sr) = (cap.id()?, actor(&mut src)?);
    let pg_res = reserve_cmd(&h.target, &page_budget, 1, 10);
    (2..=66).try_for_each(|key| sr.submit(key, 2, pg_res.clone()).map(|_| ()))?;
    let (page, bound) = sr.prepare_sweep(0, None)?;
    let lost = page.first().ok_or("empty page")?;
    let req = request("POST", DELIVER_PATH, "", None, 0, lost.body());
    let received = dst.handle_with_web_fetch_at(&NoPrincipals(dst.caller()), &req, None, 3);
    assert_eq!((page.len(), bound, received.status), (64, Some(66), 200));
    let rep = ack(received.status, received.body.clone());
    h.faults.arm(crash_fault());
    assert!(sr.acknowledge_dispatch(3, lost, Some(rep.clone())).is_err() && h.faults.disarm());
    drop(src);
    let mut src = h.open("src", 1)?.1;
    let sr = actor(&mut src)?;
    sr.submit(67, 4, pg_res.clone())?;
    let (tail, resume) = sr.prepare_sweep(page.last().ok_or("no cursor")?.sequence(), bound)?;
    let (retry, next_bound) = sr.prepare_sweep(0, resume)?;
    let retried = retry.first().ok_or("no retry")?;
    assert_eq!((tail.len(), resume, next_bound), (1, None, Some(67)));
    let (got, reg) = (post(&mut dst, retried.body(), 5)?, sr.submit(68, 3, pg_res));
    assert!(got == received && matches!(reg, Err(Fe::ClockRegression)));
    for msg in [lost, retried] {
        assert!(sr.acknowledge_dispatch(3, msg, Some(rep.clone()))?);
        let out = sr.actor().outbox(0, 1)?;
        assert_eq!(out.value.first().map(|m| m.sender_commit_seq), Some(3));
        assert_eq!(out.frontier.sequences().get(&h.origin), Some(&68));
    }
    Ok(())
}

fn pump(from: &mut Host, to: &mut Host, at: u64, lose: bool) -> Result<u32> {
    let sw = actor(from)?.dispatch(at, 0, |_, req| {
        let resp = post(to, req.body, at).ok()?;
        assert_eq!(resp.status, 200);
        (!lose).then_some(resp)
    })?;
    Ok(sw.acknowledged)
}

fn check_handoff(
    h: &Harness,
    mut x: Cell,
    mut a: Host,
    budget: &norn_kernel::escrow::EscrowId,
    params: Params,
) -> Result {
    let fence_at = params.expiry.saturating_add(3);
    let t1 = params.expiry.saturating_add(4);
    let t2 = params.expiry.saturating_add(5);
    let t3 = params.expiry.saturating_add(6);
    actor(&mut h.dev("restored", 2, 1)?.1)?.submit(
        3,
        t1,
        reserve_cmd(&h.origin, budget, 1, params.expiry.saturating_add(20)),
    )?;
    let prep = |gen_a| -> Result<String> {
        let page = actor(&mut h.dev("restored", 2, gen_a)?.1)?.prepare_dispatch(t1, 0)?;
        let [msg] = <&[_; 1]>::try_from(page.as_slice())?;
        Ok(msg.body().to_owned())
    };
    let (stale_msg, live_msg) = (prep(1)?, prep(2)?);
    let destination = &h.target;
    submit_both(&mut x, &mut a, 5, fence_at, Cmd::Fence { destination })?;
    let (act, se) = (actor(&mut a)?, |err: Fe| matches!(err, Fe::StaleOwnership));
    assert!(
        act.actor().handoff().is_err_and(se) && act.prepare_dispatch(fence_at, 0).is_err_and(se)
    );
    assert!(act.submit(6, t1, Cmd::SnapshotCopied).is_err_and(se));
    reject(&mut a, &stale_msg, t1, 409)?;
    drop((x, a));
    assert!(cause(h.dev("a", 1, 1).err()).is_some_and(se));
    let mut fenced = h.dev("a", 1, 2)?.1;
    reject(&mut fenced, &stale_msg, t1, 403)?;
    h.database("a")?.backup_to_file(&h.path("handoff"))?;
    h.database("a.native")?
        .backup_to_file(&h.path("handoff.native"))?;
    let (copy, mut snapshot) = h.dev("handoff", 1, 2)?;
    assert_eq!(copy.handoff()?, actor(&mut snapshot)?.actor().handoff()?);
    let redir = |err: Fe| matches!(err, Fe::Redirect(cell) if cell == h.target);
    let (dest, copied) = (h.target.clone(), H::SnapshotCopied(h.target.clone()));
    for (cmd, now, want) in [
        (None, t1, H::Fenced(dest.clone())),
        (Some((6, Cmd::SnapshotCopied)), t2, copied),
        (Some((7, Cmd::HandOff)), t3, H::HandedOff(dest)),
    ] {
        let done = matches!(want, H::HandedOff(_));
        if let Some((key, op)) = cmd {
            actor(&mut fenced)?.submit(key, now.saturating_sub(1), op)?;
            if !done {
                drop(fenced);
                fenced = h.dev("a", 1, 2)?.1;
            }
        }
        let act = actor(&mut fenced)?;
        let ok = |fe: Fe| (!done && matches!(fe, Fe::Fenced)) || (done && redir(fe));
        assert!(act.actor().handoff()? == want && act.prepare_dispatch(now, 0).is_err_and(ok));
        let res = reserve_cmd(&h.target, budget, params.first_amt, params.expiry);
        assert!(act.submit(2, now, res).is_err_and(ok));
        reject(&mut fenced, &live_msg, now, 409)?;
    }
    drop(fenced);
    assert!(cause(h.dev("a", 1, 2).err()).is_some_and(redir));
    assert!(cause(h.dev("a", 1, 1).err()).is_some_and(redir));
    Ok(())
}

fn check_conflicting_fork(
    h: &Harness,
    genesis: &norn_kernel::escrow::EscrowBudget,
    cmd: Cmd<'_>,
    anchored: &norn_cell::federation::RecoveryCheckpoint,
    b: &mut Host,
) -> Result {
    let corrupt = |err: Fe| matches!(err, Fe::Store(LedgerCorrupt { .. }));
    let mut fork = h.open("conflicting", 1)?.1;
    let act = actor(&mut fork)?;
    act.submit(1, 1, Cmd::Install(genesis))?;
    act.submit(2, 2, cmd)?;
    let diverged = act.actor().recovery_checkpoint()?;
    assert_eq!(diverged.head().seq, anchored.head().seq);
    assert!(act.actor().verify_recovery(anchored).is_err_and(corrupt));
    act.dispatch(4, 0, |_, req| {
        assert_eq!(post(b, req.body, 4).ok()?.status, 409);
        None
    })?;
    Ok(())
}

fn run_federation_property(params: Params) -> Result {
    let mut stale = Harness::new()?;
    let law = serde_json::from_str(include_str!(
        "../../../registry/packs/compute-units/artifacts/compute.TokenPool.available_non_negative_in_tokens.law.json"
    ))?;
    stale.model = stale.model.with_governing_laws(&[law])?;
    assert!(matches!(
        cause(stale.open("stale-law", 1).err()),
        Some(Fe::Placement)
    ));
    let harness = Harness::new()?;
    check_paged_sweep(&harness)?;
    let ((mut origin_cell, mut origin_host), (mut dest_cell, mut dest_host)) =
        (harness.open("a", 1)?, harness.open("b", 2)?);
    let total = params.orig_share.saturating_add(params.dest_share);
    let genesis = norn_kernel::escrow::EscrowBudget::new(
        "cap".into(),
        total,
        harness.shares(params.orig_share, params.dest_share),
    )?;
    let budget = genesis.id()?;
    submit_both(
        &mut origin_cell,
        &mut origin_host,
        1,
        1,
        Cmd::Install(&genesis),
    )?;
    submit_both(&mut dest_cell, &mut dest_host, 1, 1, Cmd::Install(&genesis))?;
    let reserve = |amount| reserve_cmd(&harness.target, &budget, amount, params.expiry);
    let first = submit_both(
        &mut origin_cell,
        &mut origin_host,
        2,
        2,
        reserve(params.first_amt),
    )?;
    let act = actor(&mut origin_host)?;
    let clash_amt = params.first_amt.saturating_add(1);
    let (r1, r2) = (
        act.submit(2, 2, reserve(params.first_amt))?,
        act.submit(2, 2, reserve(clash_amt)),
    );
    assert!(r1 == first && matches!(r2, Err(Fe::ConflictingRetry)));
    let anchored = act.actor().recovery_checkpoint()?;
    let next = submit_both(
        &mut origin_cell,
        &mut origin_host,
        3,
        3,
        reserve(params.second_amt),
    )?;
    let front = first.outgoing.as_ref().ok_or("first")?;
    let back = next.outgoing.as_ref().ok_or("second")?;
    let id = front.commitment.id.clone();
    let other = back.commitment.id.clone();
    let ctx = CheckCtx {
        budget: &budget,
        ids: [&id, &other],
        params,
    };
    check_state(
        &ctx,
        "reserve",
        &origin_cell,
        &mut origin_host,
        &dest_cell,
        &mut dest_host,
    )?;
    let act = actor(&mut origin_host)?;
    let prepared = act.prepare_dispatch(3, 0)?;
    let [stale, later] = <&[_; 2]>::try_from(prepared.as_slice())?;
    let (earlier, resume) = act.prepare_sweep(0, Some(first.commit_seq))?;
    assert_eq!((earlier.len(), resume), (1, None));
    let (one, two) = (stale.body(), later.body());
    assert_eq!(
        post(&mut harness.mk("foreign", 2, "prod")?.1, one, 3)?.status,
        403
    );
    assert_eq!(
        post(&mut harness.dev("stale", 2, 1)?.1, one, 3)?.status,
        403
    );
    let tampered = one.replace(
        &format!("\"amount\":{}", params.first_amt),
        &format!("\"amount\":{clash_amt}"),
    );
    assert_ne!(tampered, one);
    assert_eq!(post(&mut dest_host, &tampered, 3)?.status, 403);
    harness.faults.arm(crash_fault());
    assert_eq!(
        (post(&mut dest_host, two, 3)?.status, harness.faults.fired()),
        (409, true)
    );
    drop((dest_cell, dest_host));
    let (mut dest_cell, mut dest_host) = harness.open("b", 2)?;
    assert_eq!(dest_host.next_due().map_err(|e| e.code)?, None);
    check_state(
        &ctx,
        "partition",
        &origin_cell,
        &mut origin_host,
        &dest_cell,
        &mut dest_host,
    )?;
    let second = post(&mut dest_host, two, 4)?;
    assert_eq!(second.status, 200);
    dest_cell.receive(4, origin_cell.ownership(), back)?;
    check_state(
        &ctx,
        "reorder",
        &origin_cell,
        &mut origin_host,
        &dest_cell,
        &mut dest_host,
    )?;
    let reply = post(&mut dest_host, one, 4)?;
    assert!(reply.status == 200 && post(&mut dest_host, one, 4)? == reply);
    dest_cell.receive(4, origin_cell.ownership(), front)?;
    check_conflicting_fork(
        &harness,
        &genesis,
        reserve(clash_amt),
        &anchored,
        &mut dest_host,
    )?;
    check_state(
        &ctx,
        "duplicate",
        &origin_cell,
        &mut origin_host,
        &dest_cell,
        &mut dest_host,
    )?;
    let state = State::Accepted;
    submit_both(
        &mut dest_cell,
        &mut dest_host,
        2,
        5,
        Cmd::Resolve { id: &id, state },
    )?;
    let checkpoint = actor(&mut dest_host)?.actor().recovery_checkpoint()?;
    drop((origin_host, dest_host, origin_cell, dest_cell));
    check_restore_and_drain(
        &harness,
        &ctx,
        RestorePhase {
            checkpoint: &checkpoint,
            stale,
            reply,
            second,
            front,
            back,
        },
    )
}

struct RestorePhase<'a> {
    checkpoint: &'a norn_cell::federation::RecoveryCheckpoint,
    stale: &'a norn_cell_do::federation::DispatchRequest,
    reply: server::Response,
    second: server::Response,
    front: &'a cc::CommitmentEnvelope,
    back: &'a cc::CommitmentEnvelope,
}

#[allow(
    clippy::many_single_char_names,
    reason = "compact test cell/host handles"
)]
fn check_restore_and_drain(h: &Harness, ctx: &CheckCtx<'_>, phase: RestorePhase<'_>) -> Result {
    let RestorePhase {
        checkpoint,
        stale,
        reply,
        second,
        front,
        back,
    } = phase;
    let params = ctx.params;
    let corrupt = |err: Fe| matches!(err, Fe::Store(LedgerCorrupt { .. }));
    h.database("b")?.backup_to_file(&h.path("restored"))?;
    h.database("b.native")?
        .backup_to_file(&h.path("restored.native"))?;
    h.database("restored")?.execute_batch(
        "DELETE FROM _norn_actor_inbox; DELETE FROM _norn_actor_outbox; DELETE FROM _norn_actor_quota;",
    )?;
    let (mut x, mut a) = h.open("a", 1)?;
    let (mut y, mut b) = h.mount("restored", 2, 0, "dev", Src::Restore(checkpoint))?;
    assert_eq!(post(&mut b, stale.body(), 6)?, reply);
    check_state(ctx, "restore", &x, &mut a, &y, &mut b)?;
    let sw = actor(&mut a)?.dispatch(6, 0, |_, _| Some(second.clone()))?;
    assert!(sw.acknowledged == 1 && b.next_due().map_err(|e| e.code)? == Some(params.expiry));
    x.acknowledge(6, back)?;
    assert!(
        b.run_due(None, params.expiry).map_err(|e| e.code)?.timers == 1
            && y.expire_due(params.expiry, 2)? == 1
    );
    assert!(
        b.run_due(None, params.expiry).map_err(|e| e.code)?.timers == 0
            && y.expire_due(params.expiry, 2)? == 0
    );
    check_state(ctx, "expire", &x, &mut a, &y, &mut b)?;
    let after = params.expiry.saturating_add(1);
    assert_eq!(pump(&mut b, &mut a, after, true)?, 0);
    for msg in y.outbox(0, 2)?.value {
        x.receive(after, y.ownership(), &msg)?;
    }
    check_state(ctx, "lost", &x, &mut a, &y, &mut b)?;
    let (destination, ac, inf) = (&h.target, actor(&mut a)?, |fe: Fe| {
        matches!(fe, Fe::InFlight)
    });
    assert!(ac.submit(4, after, Cmd::Rotate).is_err_and(inf));
    assert!(
        ac.submit(4, after, Cmd::Fence { destination })
            .is_err_and(inf)
    );
    drop((x, a, y, b));
    let ((mut x, mut a), (mut y, mut b)) = (h.open("a", 1)?, h.open("restored", 2)?);
    check_state(ctx, "restart", &x, &mut a, &y, &mut b)?;
    assert_eq!(pump(&mut b, &mut a, after, false)?, 2);
    for msg in y.outbox(0, 2)?.value {
        x.receive(after, y.ownership(), &msg)?;
        y.acknowledge(after, &msg)?;
    }
    assert_eq!(pump(&mut a, &mut b, after, false)?, 1);
    x.acknowledge(after, front)?;
    check_state(ctx, "drain", &x, &mut a, &y, &mut b)?;
    let rot_at = params.expiry.saturating_add(2);
    submit_both(&mut x, &mut a, 4, rot_at, Cmd::Rotate)?;
    drop((x, a));
    assert!(h.open("a", 1).is_err());
    let (x, mut a) = h.dev("a", 1, 1)?;
    check_state(ctx, "rotated", &x, &mut a, &y, &mut b)?;
    let resp = ack(reply.status, reply.body);
    assert!(!actor(&mut a)?.acknowledge_dispatch(rot_at, stale, Some(resp))?);
    let latest = actor(&mut b)?.actor().recovery_checkpoint()?;
    assert!(cause(h.mount("b", 2, 0, "dev", Src::Restore(&latest)).err()).is_some_and(corrupt));
    drop((y, b));
    check_handoff(h, x, a, ctx.budget, params)
}

#[test]
fn signed_inbox_survives_crash_reordering_lost_replies_and_restore() {
    crate::hosted::assert_hegel(2, |case| {
        use norn_testkit::hegel::generators::integers;
        let params = Params {
            orig_share: case.draw(integers::<u64>().min_value(50).max_value(80)),
            dest_share: case.draw(integers::<u64>().min_value(20).max_value(50)),
            first_amt: case.draw(integers::<u64>().min_value(1).max_value(10)),
            second_amt: case.draw(integers::<u64>().min_value(1).max_value(10)),
            expiry: case.draw(integers::<u64>().min_value(10).max_value(20)),
        };
        let checked = run_federation_property(params);
        assert!(checked.is_ok(), "{params:?}: {checked:?}");
    });
}
