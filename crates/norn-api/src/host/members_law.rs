use std::collections::BTreeSet;

use norn_cell::engine::NativeEngine;
use norn_cell::{HeldTexts, HostReader, HostStore, MAIN_WORLD, Model};
use norn_ir::RuntimeValue;
use norn_kernel::{
    ACTION_CALL_TYPE, CellCommit, CellHost as _, FactKey, FactMutation, FactWrite, LogicalTime,
};
use serde_json::{Value, json};

use super::DevHost;
use super::callers_law::{NOW_MS, Outcome, model_with, save};
use super::door::{Losing, Members, SavedCallers};
use crate::authz::{AccessRequest, Authorizer, ReadCapability, ReadRequest, read_denied};
use crate::policy::{LocalActor, with_actor};
use crate::refusal::Refusal;
use crate::scope::demo_scope;

const WORKER: &str = "yard.Worker";
const HELPER: &str = "yard.Helper";
const PLANNER: &str = "user:planner";
const PEOPLE: [&str; 4] = [PLANNER, "user:mover", "user:packer", "user:driver"];
const STATUSES: [&str; 2] = ["active", "ended"];
const ROLES: [&str; 3] = ["keeper", "lead", "clerk"];
const WORKERS: usize = 9;
const HIDDEN: &str = "w8";
const A_TURN: usize = 3;

#[derive(Debug, Clone, Copy)]
struct Auditor {
    refused: ReadCapability,
    everyone: Option<bool>,
}

impl Auditor {
    fn hides(self, id: &str) -> bool {
        self.everyone.unwrap_or(id == HIDDEN)
    }
}

impl Authorizer for Auditor {
    fn authorize(&self, _request: &AccessRequest<'_>) -> Result<(), Refusal> {
        Err(read_denied())
    }
    fn audits(&self, _actor: &str) -> bool {
        true
    }
    fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
        let of = request.access.resource();
        let withheld = self.hides(&of.id);
        if [WORKER, HELPER].contains(&of.object_type.as_str())
            && request.capability == self.refused
            && withheld
        {
            return Err(read_denied());
        }
        Ok(())
    }
    fn read_is_row_independent(&self, _object_type: &str) -> bool {
        self.everyone.is_some()
    }
}

fn declaration(of: &str, keepers: &str, without: &[&str]) -> Value {
    json!({"membershipVersion": "0.1", "objectType": of,
        "subject": "person", "status": "status", "active": ["active"], "timezone": "UTC",
        "keepers": {"property": "role", "anyOf": [keepers]}, "withoutRecord": without})
}

type Worker = (&'static str, usize, Option<[&'static str; 3]>);

fn change(host: &DevHost<NativeEngine>, (of, at, worker): Worker) -> Outcome<()> {
    let mut cell = host.cell().map_err(|refusal| refusal.message)?;
    let key = FactKey::new(of, format!("w{at}"));
    let held = cell.load(&key).map_err(|error| error.to_string())?;
    let mutation = match worker {
        Some(texts) => FactMutation::Put {
            values: ["person", "status", "role"]
                .into_iter()
                .zip(texts)
                .map(|(name, text)| (name.to_owned(), RuntimeValue::from(text)))
                .collect(),
        },
        None if held.values.is_none() => return Ok(()),
        None => FactMutation::Delete,
    };
    cell.advance_to(LogicalTime::from_millis(NOW_MS));
    let _refused_for_the_last_keeper = cell.commit(CellCommit {
        writes: vec![FactWrite {
            key,
            expected: held.version,
            mutation,
        }],
        ..CellCommit::empty()
    });
    Ok(())
}

fn held_as_expected(
    members: &Members,
    reader: &HostReader<'_, NativeEngine>,
    auditor: Auditor,
    (changed, once_withheld): (&BTreeSet<String>, &BTreeSet<&str>),
) -> Outcome<()> {
    let held = members.held_whole(reader);
    for of in [WORKER, HELPER] {
        let withheld = reader.any_of_type(MAIN_WORLD, of, |record| auditor.hides(&record.id))?;
        let (needed, is_held) = (changed.contains(of), held.contains(&of));
        let right = if needed && !withheld {
            is_held || once_withheld.contains(of)
        } else {
            !is_held
        };
        if !right {
            return Err(
                format!("{of} needed {needed}, withheld {withheld}, held {is_held}").into(),
            );
        }
    }
    Ok(())
}

fn told(
    host: &DevHost<NativeEngine>,
    candidate: &Model,
    saved: &SavedCallers,
) -> Outcome<Result<Losing, (String, String)>> {
    let cell = host.cell().map_err(|refusal| refusal.message)?;
    Ok(host
        .admit_declaration(&cell, candidate, saved)
        .map_err(|refusal| (refusal.code, refusal.explanation)))
}

fn the_same_answer(
    models: (Option<Value>, Option<Value>),
    (before, meanwhile): (&[Worker], &[Worker]),
    (role, auditor): (Option<&'static str>, Auditor),
) -> Outcome<()> {
    let mut changed = BTreeSet::new();
    if models.0 != models.1 && models.1.is_some() {
        let roots = [&models.0, &models.1].into_iter().flatten();
        let types = roots.filter_map(|root| root.get("objectType")?.as_str());
        changed.extend(types.map(str::to_owned));
    }
    let saved_types: &[&'static str] = if role.is_some() {
        &[WORKER, HELPER]
    } else {
        &[HELPER]
    };
    let [before, meanwhile] = [before, meanwhile].map(|workers| {
        let saved = workers.iter().filter(|(of, ..)| saved_types.contains(of));
        saved.copied().collect::<Vec<Worker>>()
    });
    let mut once_withheld: BTreeSet<&str> = meanwhile
        .iter()
        .filter(|(_of, at, worker)| worker.is_some() && auditor.hides(&format!("w{at}")))
        .map(|(of, _at, _worker)| *of)
        .collect();
    let has_door = models.0.is_some();
    let store = HostStore::open_in_memory(model_with(models.0)?)?;
    let host = DevHost::from_store(store, demo_scope(), |command| command.payload.clone())
        .map_err(|refusal| refusal.message)?
        .with_authorizer(auditor);
    save(&host, PEOPLE.into_iter().map(str::to_owned))?;
    if has_door {
        for of in saved_types {
            change(&host, (*of, WORKERS, Some([PLANNER, "active", "keeper"])))?;
        }
    }
    for worker in &before {
        change(&host, *worker)?;
    }
    if has_door {
        for of in saved_types {
            let role = role.unwrap_or("keeper");
            change(&host, (*of, WORKERS, Some([PLANNER, "active", role])))?;
        }
    }
    let candidate = model_with(models.1)?;
    let mut changes = meanwhile.iter();
    let planner = LocalActor::new(PLANNER, vec!["owner".to_owned()]).attested();
    with_actor(Some(&planner), || -> Outcome<()> {
        let cell = host.cell().map_err(|refusal| refusal.message)?;
        let mut members = host.door.members_needed(&cell, &candidate);
        let keeper = cell
            .owner()
            .read()
            .any_of_type(MAIN_WORLD, WORKER, |record| {
                [
                    ("person", PLANNER),
                    ("status", "active"),
                    ("role", "keeper"),
                ]
                .iter()
                .all(|(name, text)| record.values.get(*name) == Some(&RuntimeValue::from(*text)))
            })?;
        if has_door && role.is_some() && !keeper {
            changed.retain(|of| of == WORKER);
        }
        for of in [WORKER, HELPER] {
            let reader = cell.owner().read();
            if reader.any_of_type(MAIN_WORLD, of, |record| auditor.hides(&record.id))? {
                let _new = once_withheld.insert(of);
            }
        }
        drop(cell);
        loop {
            let cell = host.cell().map_err(|refusal| refusal.message)?;
            let whole = members.read_on(&host, cell.owner(), A_TURN);
            drop(cell);
            match changes.next() {
                Some(worker) => change(&host, *worker)?,
                None if whole => break,
                None => {}
            }
        }
        let cell = host.cell().map_err(|refusal| refusal.message)?;
        let _caught_up = members.read_on(&host, cell.owner(), 0);
        held_as_expected(
            &members,
            &cell.owner().read(),
            auditor,
            (&changed, &once_withheld),
        )?;
        let actors = (ACTION_CALL_TYPE, "actor");
        let [mut one, mut other] = [HeldTexts::default(), HeldTexts::default()];
        for held in [&mut one, &mut other] {
            let _none = cell.owner().read_held_texts(actors, held, u32::MAX)?;
        }
        drop(cell);
        let saved = |held, members| SavedCallers {
            held,
            all: true,
            members,
        };
        let with = told(&host, &candidate, &saved(one, members))?;
        let without = told(&host, &candidate, &saved(other, Members::default()))?;
        if with != without {
            return Err(format!("{with:?} instead of {without:?}").into());
        }
        Ok(())
    })
}

#[hegel::test(crate::hegel_cases(150))]
fn members_read_ahead_give_the_answer_of_a_full_read(tc: hegel::TestCase) {
    let pick = |most: usize| tc.draw(crate::ints(0_usize, most.saturating_sub(1)));
    let workers = |most: usize| -> Vec<Worker> {
        (0..pick(most))
            .map(|_| {
                let texts = [&PEOPLE[..], &STATUSES[..], &ROLES[..]]
                    .map(|of| of.get(pick(of.len())).copied().unwrap_or_default());
                let of = if pick(2) == 0 { WORKER } else { HELPER };
                (of, pick(WORKERS), (pick(5) > 0).then_some(texts))
            })
            .collect()
    };
    let (before, meanwhile) = (workers(20), workers(8));
    let role = ROLES.get(pick(ROLES.len().saturating_add(1))).copied();
    let auditor = Auditor {
        refused: [ReadCapability::Population, ReadCapability::Values]
            .get(pick(2))
            .copied()
            .unwrap_or(ReadCapability::Values),
        everyone: [None, Some(false), Some(true)]
            .get(pick(3))
            .copied()
            .flatten(),
    };
    let installed = [None, Some(declaration(WORKER, "keeper", &[]))];
    let candidates = [
        None,
        Some(declaration(WORKER, "lead", &[])),
        Some(declaration(WORKER, "keeper", &["user:mover"])),
        Some(declaration(WORKER, "keeper", &[])),
        Some(declaration(HELPER, "keeper", &[])),
    ];
    for installed in &installed {
        for candidate in &candidates {
            let models = (installed.clone(), candidate.clone());
            let outcome = the_same_answer(models, (&before, &meanwhile), (role, auditor));
            assert!(
                outcome.is_ok(),
                "{installed:?} {candidate:?} {before:?} {meanwhile:?} {role:?} {auditor:?} {outcome:?}"
            );
        }
    }
}
