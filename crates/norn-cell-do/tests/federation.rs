//! Two independently reopened commitment stores behind the hosted peer route.
use std::{collections::BTreeMap, path::Path};

use super::hosted::{request, scope};
use ed25519_dalek::SigningKey;
use norn_cell::engine::{EngineFault, EngineFaultKind, FaultEngine, FaultSwitch, NativeEngine};
use norn_cell::federation::{
    AuthorityBoundary, AuthorityKind, CellCommand as Cmd, FederationError as Fe,
    PartitionPlacement, PartitionTopology,
};
use norn_cell::{HostStore, Model, StoreOptions};
use norn_cell_do::{
    federation::{DELIVER_PATH, HostedActor},
    policy::DEMO_GRANTS,
    principal::NoPrincipals,
    server::Response,
    tenant::{Served, Tenant},
};
use norn_kernel::cell_commitment::{
    CellId, CellOwnership, CommitmentState as State, OwnershipGeneration,
};
use norn_kernel::escrow::EscrowBudget;

type Engine = FaultEngine<NativeEngine>;
type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

fn id(seed: u8) -> Result<CellId> {
    Ok(CellId::try_from(format!("{seed:032x}"))?)
}

fn mount(
    path: &Path,
    seed: u8,
    generation: u64,
    env: &str,
    faults: &FaultSwitch,
) -> Result<Tenant<Engine>> {
    let mut placements = BTreeMap::new();
    let mut directory = BTreeMap::new();
    let key = |n| SigningKey::from_bytes(&[n; 32]);
    for n in [1, 2] {
        let boundary = AuthorityBoundary {
            kind: AuthorityKind::Store,
            scope: n.to_string(),
        };
        placements.insert(
            boundary,
            PartitionPlacement {
                cell: id(n)?,
                local_only: false,
                offline_pinned: None,
            },
        );
        directory.insert(
            id(n)?,
            (
                OwnershipGeneration(if n == 1 { generation } else { 0 }),
                key(n).verifying_key(),
            ),
        );
    }
    let topology = PartitionTopology::new(placements).map_err(|e| format!("{e:?}"))?;
    let owner = CellOwnership {
        cell: id(seed)?,
        generation: directory.get(&id(seed)?).ok_or("missing owner")?.0,
    };
    let model = Model::from_definitions(&[], &[])?;
    let memory = Engine::new(NativeEngine::open_in_memory()?, FaultSwitch::default());
    let tenant = Tenant::seeded(
        scope("org", env),
        &DEMO_GRANTS,
        HostStore::from_engine(memory, model.clone())?,
        None,
    )?;
    let engine = Engine::new(
        NativeEngine::open(path, StoreOptions::default())?,
        faults.clone(),
    );
    let store = HostStore::from_engine_bound(engine, model, &owner.cell)?;
    Ok(tenant.with_federation(store, owner, topology, key(seed), directory)?)
}

fn actor(tenant: &mut Tenant<Engine>) -> Result<&mut HostedActor<Engine>> {
    tenant.federation().ok_or_else(|| "not mounted".into())
}

fn post(tenant: &mut Tenant<Engine>, body: &str, now: u64) -> Response {
    let req = request("POST", DELIVER_PATH, "", None, 0, body);
    let principals = NoPrincipals(tenant.caller());
    let Served::Cell(response) = tenant.serve(None, &principals, &req, now) else {
        unreachable!()
    };
    response
}

fn pump(from: &mut Tenant<Engine>, to: &mut Tenant<Engine>, lose: bool) -> Result<u32> {
    let sweep = actor(from)?.dispatch(11, 0, |_, req| {
        let response = post(to, req.body, 11);
        assert_eq!(response.status, 200);
        (!lose).then_some(response)
    })?;
    Ok(sweep.acknowledged)
}

#[test]
fn signed_inbox_survives_crash_reordering_lost_replies_and_restore() -> Result {
    let dir = tempfile::tempdir()?;
    let path = |name: &str| dir.path().join(name);
    let faults = FaultSwitch::default();
    let open = |file: &str, seed| mount(&path(file), seed, 0, "dev", &faults);
    let mut a = open("a", 1)?;
    let mut b = open("b", 2)?;
    let shares = BTreeMap::from([(id(1)?, 60), (id(2)?, 40)]);
    let genesis = EscrowBudget::new("cap".into(), 100, shares)?;
    let budget = &genesis.id()?;
    for host in [&mut a, &mut b] {
        actor(host)?.submit(1, 1, Cmd::Install(&genesis))?;
    }
    let target = &id(2)?;
    let reserve = |amount| Cmd::Reserve {
        target,
        budget,
        amount,
        expires_at: 10,
    };
    let first = actor(&mut a)?.submit(2, 2, reserve(7))?;
    assert_eq!(actor(&mut a)?.submit(2, 2, reserve(7))?, first);
    assert!(matches!(
        actor(&mut a)?.submit(2, 2, reserve(8)),
        Err(Fe::ConflictingRetry)
    ));
    actor(&mut a)?.submit(3, 3, reserve(5))?;
    let mut packets = vec![];
    let page = actor(&mut a)?.dispatch(3, 0, |_, req| {
        packets.push(req.body.to_owned());
        None
    })?;
    assert_eq!((page.attempted, page.acknowledged), (2, 0));
    let [one, two] = packets.as_slice() else {
        return Err("wrong page".into());
    };
    let mut foreign = mount(&path("foreign"), 2, 0, "prod", &faults)?;
    let mut stale = mount(&path("stale"), 2, 1, "dev", &faults)?;
    for host in [&mut foreign, &mut stale] {
        assert_eq!(post(host, one, 3).status, 403);
    }
    let altered = one.replace("\"amount\":7", "\"amount\":8");
    assert_eq!(post(&mut b, &altered, 3).status, 403);
    faults.arm(EngineFault {
        transaction: 1,
        at_statement: u32::MAX,
        kind: EngineFaultKind::Crash,
    });
    assert_eq!(post(&mut b, two, 3).status, 409);
    assert!(faults.fired());
    drop(b);
    let mut b = open("b", 2)?;
    assert_eq!(b.next_due().map_err(|e| e.code)?, None);
    let second = post(&mut b, two, 4);
    assert_eq!(second.status, 200);
    let reply = post(&mut b, one, 4);
    assert_eq!(reply.status, 200);
    assert_eq!(post(&mut b, one, 4), reply);
    let mut conflicting = open("conflicting", 1)?;
    actor(&mut conflicting)?.submit(1, 1, Cmd::Install(&genesis))?;
    actor(&mut conflicting)?.submit(2, 2, reserve(8))?;
    actor(&mut conflicting)?.dispatch(4, 0, |_, req| {
        assert_eq!(post(&mut b, req.body, 4).status, 409);
        None
    })?;
    let id = &first.outgoing.ok_or("missing message")?.commitment.id;
    actor(&mut b)?.submit(
        2,
        5,
        Cmd::Resolve {
            id,
            state: State::Accepted,
        },
    )?;
    drop(b);
    NativeEngine::open(&path("b"), StoreOptions::default())?.backup_to_file(&path("restored"))?;
    drop(a);
    let mut a = open("a", 1)?;
    let mut b = open("restored", 2)?;
    assert_eq!(post(&mut b, one, 6), reply);
    let swapped = actor(&mut a)?.dispatch(6, 0, |_, _| Some(second.clone()))?;
    assert_eq!(swapped.acknowledged, 1);
    assert_eq!(b.next_due().map_err(|e| e.code)?, Some(10));
    for n in [1, 0] {
        assert_eq!(b.run_due(None, 10).map_err(|e| e.code)?.timers, n);
    }
    assert_eq!(pump(&mut b, &mut a, true)?, 0);
    let fence = Cmd::Fence {
        destination: target,
    };
    for cmd in [Cmd::Rotate, fence] {
        let result = actor(&mut a)?.submit(4, 11, cmd);
        assert!(matches!(result, Err(Fe::InFlight)));
    }
    assert_eq!(pump(&mut b, &mut a, false)?, 2);
    assert_eq!(pump(&mut a, &mut b, false)?, 1);
    for (host, expected) in [(&mut a, 53), (&mut b, 47)] {
        let cell = actor(host)?.actor();
        assert_eq!(cell.allocation(budget)?.value.allocated(), expected);
        assert!(cell.outbox(0, 10)?.value.is_empty());
    }
    actor(&mut a)?.submit(4, 12, Cmd::Rotate)?;
    drop(a);
    assert!(open("a", 1).is_err());
    let mut rotated = mount(&path("a"), 1, 1, "dev", &faults)?;
    assert_eq!(
        actor(&mut rotated)?.actor().commitment(id)?.value,
        Some(State::Accepted)
    );
    Ok(())
}
