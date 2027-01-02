use std::cell::Cell;
use std::path::Path;
use std::sync::Arc;

use hegel::TestCase;
use hegel::generators as gs;
use norn_cell::engine::NativeEngine;
use norn_cell::model::{ModelDefinitionSnapshot, StatedMarkings};
use norn_cell::{CellError, HostStore, Model, StoreOptions};
use norn_ir::RuntimeObject;
use norn_kernel::authz::ActorKind;
use norn_kernel::{
    CellCommit, CellHost as _, FactKey, FactMutation, FactVersion, FactWrite, LogicalTime,
};
use serde_json::json;

use crate::action_cell::admitted_store_on;
use crate::authz::Authorizer as _;
use crate::clock::{Clock as _, ManualClock};
use crate::host::DevHost;
use crate::ints;
use crate::object_routes::StoreState;
use crate::policy::{LocalActor, PolicyEngine, with_actor};
use crate::scope::demo_scope;

type Outcome<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const CARD: &str = "yard.Card";
const WORKER: &str = "yard.Worker";

#[derive(Debug, Clone, Copy)]
enum Moves {
    Clock,
    Workspace,
    Observed,
}

#[derive(Debug, Clone, Copy)]
enum Caller {
    None,
    Timer,
    Service,
    Person,
}

fn model_with(membership: bool) -> Outcome<Model> {
    let card_props = [json!({"id": "label", "type": {"kind": "text"}})];
    let worker_props = ["person", "status", "role"]
        .map(|id| json!({"id": id, "type": {"kind": "text"}, "constraints": {"nullable": false}}));
    let mut object_types = norn_cell::kernel_record_types();
    object_types.push(serde_json::from_value(
        json!({"name": CARD, "properties": card_props}),
    )?);
    object_types.push(serde_json::from_value(
        json!({"name": WORKER, "properties": worker_props}),
    )?);
    let membership = membership
        .then(|| {
            serde_json::from_value(json!({
                "membershipVersion": "0.1",
                "objectType": WORKER,
                "subject": "person",
                "status": "status",
                "active": ["active"],
                "timezone": "UTC",
                "keepers": {"property": "role", "anyOf": ["keeper"]},
                "withoutRecord": ["user:ada", "service:bot"]
            }))
        })
        .transpose()?;
    let snapshot = ModelDefinitionSnapshot {
        object_types,
        property_types: Vec::new(),
        interfaces: Vec::new(),
        binding_indexes: Vec::new(),
        law_artifacts: Vec::new(),
        setting_artifacts: Vec::new(),
        membership,
        derived_aggregates: Vec::new(),
        reversals: Vec::new(),
    };
    Ok(Model::from_snapshot(
        &snapshot,
        &StatedMarkings::of_artifacts(&[])?,
    )?)
}

fn commit_card(host: &DevHost<NativeEngine>, t1: u64) -> Outcome<()> {
    let commit = std::thread::scope(|threads| {
        threads
            .spawn(|| -> Result<(), String> {
                let mut cell = host.cell().map_err(|refusal| refusal.explanation)?;
                cell.advance_to(LogicalTime::from_millis(t1));
                let values: RuntimeObject =
                    [("label".to_owned(), "v1".into())].into_iter().collect();
                cell.commit(CellCommit {
                    writes: vec![FactWrite {
                        key: FactKey::new(CARD, "c1"),
                        expected: FactVersion::ABSENT,
                        mutation: FactMutation::Put { values },
                    }],
                    ..CellCommit::empty()
                })
                .map(drop)
                .map_err(|error| format!("{error:?}"))
            })
            .join()
    });
    commit.map_err(|_panic| "writer thread panicked")??;
    Ok(())
}

fn check_admit_at_keeps_up(
    folder: &Path,
    with_membership: bool,
    caller: Caller,
    via_pool: bool,
    (t0, t1): (u64, u64),
) -> Outcome<()> {
    let store = HostStore::open(
        &folder.join("cell.db"),
        model_with(with_membership)?,
        StoreOptions::default(),
    )?;
    let clock = Arc::new(ManualClock::at(t0));
    let host = DevHost::from_store(store, demo_scope(), |_| RuntimeObject::new())
        .map_err(|refusal| refusal.explanation)?
        .with_clock(Arc::clone(&clock));
    let held = clock.hold();
    assert_eq!(clock.now().as_millis(), t0);
    commit_card(&host, t1)?;
    assert_eq!(clock.now().as_millis(), t0);

    let service = LocalActor {
        user_id: "service:bot".to_owned(),
        actor_kind: ActorKind::Service,
        roles: vec!["member".to_owned()],
        represents: None,
        attributes: std::collections::BTreeMap::new(),
        auth_method: Some("api_key".to_owned()),
        responsible: None,
        verified: true,
    };
    let person = LocalActor::owner("user:ada");
    let state_calls = Cell::new(0_usize);
    let mut run = || -> Result<(), crate::refusal::Refusal> {
        if via_pool {
            host.reads().with_store(|_store| Ok(()))
        } else {
            let guard = host.cell.lock().map_err(crate::refusal::Refusal::host)?;
            let cell = guard
                .as_ref()
                .ok_or_else(|| crate::refusal::Refusal::host("missing cell"))?;
            host.door.admit_at(cell.owner(), || {
                state_calls.set(state_calls.get().saturating_add(1));
                StoreState::now(&cell.owner().read())
            })
        }
    };
    match caller {
        Caller::None => with_actor(None, run).map_err(|refusal| refusal.explanation)?,
        Caller::Timer => PolicyEngine::new()
            .with_timer_principal(&mut run)
            .map_err(|refusal| refusal.explanation)?,
        Caller::Service => {
            with_actor(Some(&service), run).map_err(|refusal| refusal.explanation)?;
        }
        Caller::Person => with_actor(Some(&person), run).map_err(|refusal| refusal.explanation)?,
    }
    if with_membership {
        if !via_pool && state_calls.get() > 1 {
            return Err(format!("state closure called {} times", state_calls.get()).into());
        }
        let expected = t0.max(t1);
        if clock.now().as_millis() != expected || host.door.now() != expected {
            return Err(format!(
                "held clock stayed behind commit (membership=true, caller={caller:?}, pool={via_pool}): clock={}, door={}, expected={expected}",
                clock.now().as_millis(),
                host.door.now()
            )
            .into());
        }
    } else {
        if !via_pool && state_calls.get() != 0 {
            return Err(format!(
                "state closure called {} times without membership",
                state_calls.get()
            )
            .into());
        }
        if clock.now().as_millis() != t0 || host.door.now() != t0 {
            return Err(format!(
                "held clock moved without membership (caller={caller:?}, pool={via_pool}): clock={}, door={}, expected={t0}",
                clock.now().as_millis(),
                host.door.now()
            )
            .into());
        }
    }
    drop(held);
    Ok(())
}

#[hegel::test(crate::hegel_cases(60))]
fn the_clock_follows_the_workspace_and_a_read_keeps_its_time(tc: TestCase) {
    let engine = NativeEngine::open_in_memory().expect("open");
    let store = admitted_store_on(engine, &[], |model| Ok::<_, CellError>(model.clone()));
    let mut time = tc.draw(ints(1, 40_u64));
    let clock = Arc::new(ManualClock::at(time));
    let host = DevHost::from_store(store, demo_scope(), |_| RuntimeObject::new())
        .map(|host| host.with_clock(Arc::clone(&clock)));
    let host = host.map_err(|refusal| refusal.explanation).expect("host");
    let mut held = None;
    for _ in 0..tc.draw(ints(1, 12_usize)) {
        if tc.draw(gs::booleans()) {
            held = if held.is_some() {
                None
            } else {
                Some((clock.hold(), time))
            };
        }
        let moves = gs::sampled_from(vec![Moves::Clock, Moves::Workspace, Moves::Observed]);
        let (moves, to) = (tc.draw(moves), tc.draw(ints(0, 90_u64)));
        let at = LogicalTime::from_millis(to);
        time = time.max(to);
        let wanted = held.as_ref().map_or(time, |(_held, began)| *began);
        match moves {
            Moves::Clock => clock.advance_to(to),
            Moves::Workspace => {
                let moved = host.cell().map(|mut cell| {
                    cell.advance_to(at);
                    host.door.now()
                });
                assert_eq!(moved.ok(), Some(wanted), "{to}");
            }
            Moves::Observed => assert!(host.observing_raw(|cell| cell.advance_to(at)).is_ok()),
        }
        assert_eq!(clock.present().as_millis(), time, "{moves:?} {to}");
        let today = host.cell().map(|_cell| host.door.now());
        assert_eq!(today.ok(), Some(wanted), "{moves:?} {to}");
        assert_eq!(clock.now().as_millis(), wanted, "{moves:?} {to}");
    }
}

#[hegel::test(crate::hegel_cases(48))]
fn admit_at_advances_held_clock_with_membership_and_skips_without(tc: TestCase) {
    let with_membership = tc.draw(gs::booleans());
    let caller = tc.draw(gs::sampled_from(vec![
        Caller::None,
        Caller::Timer,
        Caller::Service,
        Caller::Person,
    ]));
    let via_pool = tc.draw(gs::booleans());
    let t0 = tc.draw(ints(1, 1_000_u64));
    let delta = tc.draw(ints(1, 10_000_u64));
    let t1 = t0.saturating_add(delta);
    let checked = tempfile::tempdir().map_err(Into::into).and_then(|folder| {
        check_admit_at_keeps_up(folder.path(), with_membership, caller, via_pool, (t0, t1))
    });
    assert!(checked.is_ok(), "{checked:?}");
}
