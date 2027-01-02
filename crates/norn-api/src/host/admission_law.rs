use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use norn_cell::engine::NativeEngine;
use norn_cell::model::{ModelDefinitionSnapshot, StatedMarkings};
use norn_cell::{HostStore, Model, StoreOptions, day_in};
use norn_ir::RuntimeObject;
use norn_kernel::{
    CellCommit, CellHost as _, FactKey, FactMutation, FactVersion, FactWrite, LogicalTime,
};
use serde_json::json;

use super::DevHost;
use crate::clock::ManualClock;
use crate::policy::{LocalActor, with_actor};
use crate::refusal::{Refusal, codes};
use crate::scope::demo_scope;
use crate::signed_in::SignedIn;

const WORKER: &str = "yard.Worker";
const NOW_MS: u64 = 1_781_568_000_000;
const DAY_MS: u64 = 86_400_000;
const PEOPLE: [&str; 2] = ["user:reader-1", "user:reader-2"];

type Outcome<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Debug, Clone, Copy)]
enum Step {
    Save(usize, bool, Option<u64>),
    ClockTo(u64),
    CellTo(u64),
}

fn model() -> Outcome<Model> {
    let properties = ["person", "status", "role", "ends"].map(
        |id| json!({"id": id, "type": {"kind": "text"}, "constraints": {"nullable": id == "ends"}}),
    );
    let mut object_types = norn_cell::kernel_record_types();
    object_types.push(serde_json::from_value(
        json!({"name": WORKER, "properties": properties}),
    )?);
    let membership = json!({"membershipVersion": "0.1", "objectType": WORKER,
        "subject": "person", "status": "status", "active": ["active"], "until": "ends",
        "timezone": "UTC", "keepers": {"property": "role", "anyOf": ["keeper"]}});
    let snapshot = ModelDefinitionSnapshot {
        object_types,
        property_types: Vec::new(),
        interfaces: Vec::new(),
        binding_indexes: Vec::new(),
        law_artifacts: Vec::new(),
        setting_artifacts: Vec::new(),
        membership: Some(serde_json::from_value(membership)?),
        derived_aggregates: Vec::new(),
        reversals: Vec::new(),
    };
    Ok(Model::from_snapshot(
        &snapshot,
        &StatedMarkings::of_artifacts(&[])?,
    )?)
}

fn save(
    host: &DevHost<NativeEngine>,
    versions: &mut BTreeMap<String, FactVersion>,
    (person, role): (&str, &str),
    (active, ends): (bool, Option<u64>),
) -> Outcome<()> {
    let status = if active { "active" } else { "suspended" };
    let mut texts = vec![
        ("person", person.to_owned()),
        ("role", role.to_owned()),
        ("status", status.to_owned()),
    ];
    if let Some(day) = ends {
        texts.push(("ends", day_in(at(day), "UTC")?));
    }
    let values: RuntimeObject = texts
        .into_iter()
        .map(|(name, text)| (name.to_owned(), text.as_str().into()))
        .collect();
    let commit = CellCommit {
        writes: vec![FactWrite {
            key: FactKey::new(WORKER, person),
            expected: versions.get(person).copied().unwrap_or(FactVersion::ABSENT),
            mutation: FactMutation::Put { values },
        }],
        ..CellCommit::empty()
    };
    let receipt = with_actor(None, || -> Outcome<_> {
        let mut cell = host.cell().map_err(|refusal| refusal.message)?;
        cell.advance_to(LogicalTime::from_millis(NOW_MS));
        Ok(cell.commit(commit).map_err(|error| format!("{error:?}"))?)
    })?;
    for written in receipt.written {
        versions.insert(person.to_owned(), written.version);
    }
    Ok(())
}

const fn at(day: u64) -> u64 {
    NOW_MS.saturating_add(day.saturating_mul(DAY_MS))
}

fn let_in(answer: Result<(), Refusal>) -> Outcome<bool> {
    match answer {
        Ok(()) => Ok(true),
        Err(refusal) if refusal.code == codes::NO_ACTIVE_ACCESS => Ok(false),
        Err(refusal) => Err(format!("{refusal:?}").into()),
    }
}

fn answers_during_a_save(folder: &Path, steps: &[Step]) -> Outcome<()> {
    let store = HostStore::open(&folder.join("cell.db"), model()?, StoreOptions::default())?;
    let clock = Arc::new(ManualClock::at(NOW_MS));
    let host = DevHost::from_store(store, demo_scope(), |command| command.payload.clone())
        .map_err(|refusal| refusal.message)?
        .with_clock(Arc::clone(&clock));
    let mut versions = BTreeMap::new();
    save(
        &host,
        &mut versions,
        ("user:keeper", "keeper"),
        (true, None),
    )?;
    let mut held: [(bool, Option<u64>); 2] = [(false, None); 2];
    let mut today = 0_u64;
    let people = PEOPLE.map(|person| LocalActor::new(person, vec!["owner".to_owned()]));
    for step in steps {
        match *step {
            Step::Save(who, active, ends) => {
                let person = PEOPLE.get(who).ok_or("nobody")?;
                save(&host, &mut versions, (person, "clerk"), (active, ends))?;
                *held.get_mut(who).ok_or("nobody")? = (active, ends);
            }
            Step::ClockTo(day) => {
                clock.advance_to(at(day));
                today = today.max(day);
            }
            Step::CellTo(day) => {
                let mut cell = host.cell().map_err(|refusal| refusal.message)?;
                cell.advance_to(LogicalTime::from_millis(at(day)));
                today = today.max(day);
            }
        }
        for (person, (active, ends)) in people.iter().zip(held) {
            let expected = active && ends.is_none_or(|last| today <= last);
            let saving = host.cell.lock().map_err(|_poisoned| "the cell is lost")?;
            let reads = host.reads();
            let request = with_actor(Some(person), || host.admit_during_a_save())
                .ok_or("the request waits for the save")?;
            let read = with_actor(Some(person), || reads.with_store(|_store| Ok(())));
            let pinned = with_actor(Some(person), || {
                reads.with_store_to_pin(|store, admit| {
                    admit(crate::object_routes::StoreState::now(&store.read())?)
                })
            });
            drop(saving);
            if host.definitions.try_write().is_ok() {
                return Err("a read keeps a connection but not its definitions".into());
            }
            let alone = with_actor(Some(person), || host.cell().map(drop));
            let reads = [
                let_in(request)?,
                let_in(read)?,
                let_in(pinned)?,
                let_in(alone)?,
            ];
            if reads != [expected; 4] {
                let person = &person.user_id;
                return Err(format!("{person} after {step:?}: {reads:?}, not {expected}").into());
            }
        }
    }
    let [person, _] = &people;
    let id = person.user_id.as_str();
    save(&host, &mut versions, (id, "clerk"), (true, None))?;
    let other = HostStore::open(&folder.join("cell.db"), model()?, StoreOptions::default())?;
    let other = DevHost::from_store(other, demo_scope(), |command| command.payload.clone())
        .map_err(|refusal| refusal.message)?;
    let answers = with_actor(Some(person), || -> Outcome<_> {
        let before = let_in(host.cell().map(drop))?;
        if let Some(pool) = &host.readers {
            pool.close_idle(true);
        }
        save(&other, &mut versions, (id, "clerk"), (false, None))?;
        let after = host.reads().with_store(|_store| Ok(()));
        Ok((before, let_in(after)?))
    })?;
    if answers != (true, false) {
        return Err(format!("{id} after another store ended the access: {answers:?}").into());
    }
    Ok(())
}

#[hegel::test(crate::hegel_cases(48))]
fn a_read_beside_a_save_lets_in_exactly_whom_the_save_side_lets_in(tc: hegel::TestCase) {
    let drawn = tc.draw(
        hegel::generators::vecs(norn_testkit::hegel::tuples!(
            crate::ints::<u8>(0, 5),
            crate::ints::<usize>(0, 1),
            crate::ints::<u64>(0, 5)
        ))
        .min_size(1)
        .max_size(16),
    );
    let steps: Vec<Step> = drawn
        .into_iter()
        .map(|(kind, who, day)| match kind {
            0 => Step::ClockTo(day),
            1 => Step::CellTo(day),
            2 => Step::Save(who, false, None),
            3 => Step::Save(who, true, None),
            _ => Step::Save(who, true, Some(day)),
        })
        .collect();
    let told = tempfile::tempdir()
        .map_err(Into::into)
        .and_then(|folder| answers_during_a_save(folder.path(), &steps));
    assert!(told.is_ok(), "{told:?}");
}

fn signed_in(answer: Result<(), Refusal>) -> Outcome<bool> {
    match answer {
        Ok(()) => Ok(true),
        Err(refusal) if refusal.code == codes::UNAUTHENTICATED => Ok(false),
        Err(refusal) => Err(format!("{refusal:?}").into()),
    }
}

const fn stands(ended: u64, issued: u64) -> bool {
    ended == 0 || issued > ended
}

fn answers_after_an_end(folder: &Path, steps: &[(u8, usize, u64)]) -> Outcome<()> {
    let store = HostStore::open(&folder.join("cell.db"), model()?, StoreOptions::default())?;
    let mut host = DevHost::from_store(store, demo_scope(), |command| command.payload.clone())
        .map_err(|refusal| refusal.message)?;
    let pool = host.readers.as_mut().and_then(Arc::get_mut);
    pool.ok_or("the store has no readers of its own")?.most = 2;
    let asks = |reads: &super::Reads<'_, NativeEngine>, who: usize, issued: u64| {
        let person = PEOPLE.get(who).ok_or("nobody")?;
        let sign_in = SignedIn::new(Some(LocalActor::new(*person, Vec::new())), issued);
        signed_in(sign_in.ask(|_actor| reads.with_store(|_store| Ok(()))))
    };
    let mut epochs = [0_u64; 2];
    let mut open = None;
    for (kind, who, at) in steps.iter().copied().chain([(3, 0, 0), (3, 1, 0)]) {
        let now = *epochs.get(who).ok_or("nobody")?;
        match kind {
            0 => {
                let reads = host.reads();
                reads
                    .to_admit(|_store| Ok(()))
                    .map_err(|refusal| refusal.message)?;
                open = Some((reads, epochs));
            }
            1 => {
                let person = PEOPLE.get(who).ok_or("nobody")?;
                let ended = host
                    .end_sign_ins((person, "operator", "left"), at)
                    .map_err(|refusal| refusal.message)?;
                *epochs.get_mut(who).ok_or("nobody")? = ended.revocation_epoch;
            }
            2 => {
                let Some((reads, began)) = &open else {
                    continue;
                };
                let before = *began.get(who).ok_or("nobody")?;
                for issued in [before, now, now.saturating_add(1)] {
                    let told = asks(reads, who, issued)?;
                    if (told && !stands(before, issued)) || (!told && stands(now, issued)) {
                        return Err(format!("an open read: {issued}, {before} to {now}").into());
                    }
                }
            }
            _ => {
                for issued in [now, now.saturating_add(1)] {
                    if asks(&host.reads(), who, issued)? != stands(now, issued) {
                        return Err(format!("a new read: {issued}, ended through {now}").into());
                    }
                }
            }
        }
    }
    Ok(())
}

#[hegel::test(crate::hegel_cases(64))]
fn an_open_read_never_brings_an_ended_sign_in_back(tc: hegel::TestCase) {
    let steps = tc.draw(
        hegel::generators::vecs(norn_testkit::hegel::tuples!(
            crate::ints::<u8>(0, 3),
            crate::ints::<usize>(0, 1),
            crate::ints::<u64>(1, 200)
        ))
        .min_size(3)
        .max_size(16),
    );
    let told = tempfile::tempdir()
        .map_err(Into::into)
        .and_then(|folder| answers_after_an_end(folder.path(), &steps));
    assert!(told.is_ok(), "{steps:?}: {told:?}");
}
