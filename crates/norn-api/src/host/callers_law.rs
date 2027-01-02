use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use norn_cell::engine::NativeEngine;
use norn_cell::model::{ModelDefinitionSnapshot, StatedMarkings};
use norn_cell::{HeldTexts, HostStore, Model};
use norn_ir::{RuntimeObject, RuntimeValue};
use norn_kernel::{
    ACTION_CALL_TYPE, CellCommit, CellHost as _, FactKey, FactMutation, FactVersion, FactWrite,
    LogicalTime,
};
use serde_json::json;

use super::DevHost;
use crate::authz::{AccessRequest, Authorizer, read_denied};
use crate::policy::{LocalActor, with_actor};
use crate::refusal::Refusal;
use crate::scope::demo_scope;

pub(super) const NOW_MS: u64 = 1_781_568_000_000;
const TURN: u32 = 40;
const ROUNDS: usize = 12;
const SHOWING: usize = 4;
const ATTEMPTS: usize = 1_000;

pub(super) type Outcome<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

struct Auditor;

impl Authorizer for Auditor {
    fn authorize(&self, _request: &AccessRequest<'_>) -> Result<(), Refusal> {
        Err(read_denied())
    }
    fn audits(&self, _actor: &str) -> bool {
        true
    }
}

fn model(declared: bool) -> Outcome<Model> {
    let declaration = json!({"membershipVersion": "0.1", "objectType": "yard.Worker",
        "subject": "person", "status": "status", "active": ["active"], "timezone": "UTC",
        "keepers": {"property": "role", "anyOf": ["keeper"]}, "withoutRecord": []});
    model_with(declared.then_some(declaration))
}

pub(super) fn model_with(declaration: Option<serde_json::Value>) -> Outcome<Model> {
    let properties =
        ["person", "status", "role"].map(|id| json!({"id": id, "type": {"kind": "text"}}));
    let mut object_types = norn_cell::kernel_record_types();
    for name in ["yard.Worker", "yard.Helper"] {
        object_types.push(serde_json::from_value(
            json!({"name": name, "properties": properties}),
        )?);
    }
    let snapshot = ModelDefinitionSnapshot {
        object_types,
        property_types: Vec::new(),
        interfaces: Vec::new(),
        binding_indexes: Vec::new(),
        law_artifacts: Vec::new(),
        setting_artifacts: Vec::new(),
        membership: declaration.map(serde_json::from_value).transpose()?,
        derived_aggregates: Vec::new(),
        reversals: Vec::new(),
    };
    let stated = StatedMarkings::of_artifacts(&[])?;
    Ok(Model::from_snapshot(&snapshot, &stated)?)
}

pub(super) fn save(
    host: &DevHost<NativeEngine>,
    callers: impl Iterator<Item = String>,
) -> Outcome<()> {
    let writes = callers.map(|caller| {
        let texts = [
            ("actionId", "yard.act"),
            ("actionArtifactId", "yard.act"),
            ("actor", caller.as_str()),
            ("turn", caller.as_str()),
        ];
        let mut values: RuntimeObject = texts
            .into_iter()
            .map(|(name, text)| (name.to_owned(), RuntimeValue::from(text)))
            .collect();
        let input = RuntimeValue::Object(RuntimeObject::new());
        let _new = values.insert("input".to_owned(), input);
        FactWrite {
            key: FactKey::new(ACTION_CALL_TYPE, format!("yard.act/{caller}")),
            expected: FactVersion::ABSENT,
            mutation: FactMutation::Put { values },
        }
    });
    let commit = CellCommit {
        writes: writes.collect(),
        ..CellCommit::empty()
    };
    let mut cell = host.cell().map_err(|refusal| refusal.message)?;
    cell.advance_to(LogicalTime::from_millis(NOW_MS));
    let _saved = cell.commit(commit).map_err(|error| error.to_string())?;
    Ok(())
}

fn read_whole(
    host: &DevHost<NativeEngine>,
    planner: &LocalActor,
    candidate: &Model,
) -> Outcome<bool> {
    let (cell, saved) = with_actor(Some(planner), || {
        host.cell_with_callers(Some(candidate), TURN)
    })
    .map_err(|refusal| refusal.message)?;
    let mut full = HeldTexts::default();
    let actors = (ACTION_CALL_TYPE, "actor");
    let left = cell.owner().read_held_texts(actors, &mut full, u32::MAX)?;
    let missing = full.texts().difference(saved.held.texts()).count();
    let added = saved.held.texts().difference(full.texts()).count();
    if left != 0 || added != 0 || (saved.all && missing != 0) {
        return Err(format!("{left} left, {missing} missing, {added} added").into());
    }
    Ok(saved.all)
}

fn complete_while_calls_are_saved(saved_before: u32) -> Outcome<()> {
    let store = HostStore::open_in_memory(model(false)?)?;
    let host = DevHost::from_store(store, demo_scope(), |command| command.payload.clone())
        .map_err(|refusal| refusal.message)?
        .with_authorizer(Auditor);
    save(&host, (0..saved_before).map(|at| format!("user:{at}")))?;
    let (candidate, planner) = (model(true)?, LocalActor::new("user:planner", Vec::new()));
    let (done, saves) = (AtomicBool::new(false), AtomicU64::new(0));
    let save_once_in_every_pause = || -> Outcome<()> {
        let mut at = 0_u64;
        loop {
            let _others = host.waiting.fetch_add(1, Ordering::AcqRel);
            let told = save(&host, std::iter::once(format!("user:late-{at}")));
            at = saves.fetch_add(1, Ordering::AcqRel).saturating_add(1);
            let _others = host.waiting.fetch_sub(1, Ordering::AcqRel);
            told?;
            while host.cell.try_lock().is_ok() {
                if done.load(Ordering::Acquire) {
                    return Ok(());
                }
                std::thread::yield_now();
            }
        }
    };
    let read = || -> Outcome<[usize; 3]> {
        let [mut attempts, mut rounds, mut complete] = [0_usize; 3];
        while attempts < ATTEMPTS && rounds < ROUNDS {
            let before = saves.load(Ordering::Acquire);
            let whole = read_whole(&host, &planner, &candidate)?;
            let saved_meanwhile = saves.load(Ordering::Acquire) > before;
            attempts = attempts.saturating_add(1);
            rounds = rounds.saturating_add(usize::from(saved_meanwhile));
            complete = complete.saturating_add(usize::from(whole && saved_meanwhile));
        }
        Ok([attempts, rounds, complete])
    };
    let [attempts, rounds, complete] = std::thread::scope(|scope| -> Outcome<[usize; 3]> {
        let saver = scope.spawn(save_once_in_every_pause);
        while saves.load(Ordering::Acquire) == 0 && !saver.is_finished() {
            std::thread::yield_now();
        }
        let told = read();
        done.store(true, Ordering::Release);
        saver.join().map_err(|_panic| "the saver stopped")??;
        told
    })?;
    if complete < SHOWING {
        return Err(format!(
            "{saved_before}: {complete} of {rounds} complete while calls were saved, {attempts} read"
        )
        .into());
    }
    if !read_whole(&host, &planner, &candidate)? {
        return Err(format!("{saved_before}: incomplete although nothing is saved").into());
    }
    Ok(())
}

#[test]
fn callers_come_complete_with_the_cell_they_were_read_under() -> Outcome<()> {
    for saved_before in [
        0,
        TURN.saturating_sub(1),
        TURN,
        TURN.saturating_add(1),
        TURN.saturating_mul(5).saturating_add(1),
    ] {
        complete_while_calls_are_saved(saved_before)?;
    }
    Ok(())
}
