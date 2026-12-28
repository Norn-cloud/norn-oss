use std::collections::BTreeMap;
use std::error::Error;
use std::path::{Path, PathBuf};

use crate::hegel_support::{Gen, TestCase, cases, draw, gs};
use norn_cell::engine::{NativeEngine, SqlEngine as _, SqlValue};
use norn_cell::test_door::TestCommit as _;
use norn_cell::{
    ActionSight, CellError, CompanionKey, GivenVersion, HostStore, Model, RecordSight,
    RestoreError, RestoreReport, RestoreSights, SightGap, StoreOptions, WithoutSights,
};
use norn_ir::RuntimeValue;
use serde_json::json;

use super::builders::{put_row, writes_batch};

type Checked<T = ()> = Result<T, Box<dyn Error>>;

const SCOPE: &str = "org_demo/dev";
const SIGHTS: &str = "_norn_action_sight";
const HEADER_AND_FIRST_BLOCK: usize = 512;

#[derive(Debug, Clone, Copy)]
enum Step {
    Plain,
    Call(Option<u64>),
}

fn ensure(holds: bool, law: &str) -> Checked {
    holds.then_some(()).ok_or_else(|| law.into())
}

fn model() -> Checked<Model> {
    let item = serde_json::from_value(json!({
        "name": "companion.Item", "properties": [{"id": "name", "type": {"kind": "text"}}]
    }))?;
    Ok(Model::from_definitions(
        &[item, super::common::action_call_type()],
        &[],
    )?)
}

fn append(path: &Path, steps: &[Step], from: u64) -> Checked {
    let mut store = HostStore::open(path, model()?, StoreOptions::default())?;
    store.bind("scope", SCOPE)?;
    for (seq, step) in (from..).zip(steps) {
        let row = match step {
            Step::Plain => put_row(
                "companion.Item",
                format!("i-{seq}"),
                BTreeMap::from([("name".to_owned(), RuntimeValue::from(format!("n-{seq}")))]),
            ),
            Step::Call(_) => put_row(
                "norn.ActionCall",
                format!("act/{seq}"),
                ["actionId", "actor", "turn", "transition", "from", "to"]
                    .map(|field| (field.to_owned(), RuntimeValue::from("x".to_owned())))
                    .into(),
            ),
        };
        let kept = match step {
            Step::Plain => None,
            Step::Call(given) => Some(store.keep_sight(ActionSight {
                call: format!("act/{seq}"),
                records: Ok(BTreeMap::from([(
                    "item".to_owned(),
                    RecordSight {
                        object_type: "companion.Item".to_owned(),
                        object_id: format!("i-{seq}"),
                        given: given.map_or(GivenVersion::NotGiven, GivenVersion::Version),
                        acted_on: seq,
                        written: BTreeMap::from([("name".to_owned(), true)]),
                        opened: BTreeMap::new(),
                    },
                )])),
            })?),
        };
        store.commit(&writes_batch(
            SCOPE,
            1_000_u64.saturating_add(seq),
            vec![row],
        ))?;
        drop(kept);
    }
    Ok(())
}

fn sights(path: &Path) -> Checked<Vec<String>> {
    let store = HostStore::open(path, model()?, StoreOptions::default())?;
    let image = store.read().dump()?;
    image.get(SIGHTS).cloned().ok_or_else(|| SIGHTS.into())
}

fn key(byte: u8) -> Checked<CompanionKey> {
    Ok(CompanionKey::read([byte; 32].as_slice())?)
}

const VARIED: fn(&mut [u8]) -> Result<(), CellError> = |bytes| {
    for (byte, value) in bytes.iter_mut().zip(1_u8..) {
        *byte = value;
    }
    Ok(())
};

fn exported(dir: &Path) -> Checked<BTreeMap<PathBuf, Vec<u8>>> {
    let mut files = BTreeMap::new();
    let mut waiting = vec![dir.to_owned()];
    while let Some(next) = waiting.pop() {
        for entry in std::fs::read_dir(next)? {
            let path = entry?.path();
            if path.is_dir() {
                waiting.push(path);
            } else {
                files.insert(path.strip_prefix(dir)?.to_owned(), std::fs::read(&path)?);
            }
        }
    }
    Ok(files)
}

const fn sealed<'a>(file: &'a [u8], key: &'a CompanionKey) -> RestoreSights<'a> {
    RestoreSights::Companion { file, key }
}

struct Place(tempfile::TempDir);

impl Place {
    fn at(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn backup(&self, source: &str, out: &str, key: &CompanionKey) -> Checked<Vec<u8>> {
        let file = self.at(&format!("{out}.sealed"));
        HostStore::backup_proven_prefix_sync(
            &self.at(source),
            &self.at(out),
            Some((&file, key)),
            VARIED,
            None,
        )?;
        Ok(std::fs::read(file)?)
    }

    fn restore(
        &self,
        export: &str,
        target: &str,
        sights: Option<RestoreSights<'_>>,
    ) -> Result<RestoreReport, RestoreError> {
        HostStore::restore_export_sync(
            &self.at(export),
            &self.at(target),
            None,
            StoreOptions::default(),
            sights,
        )
    }

    fn refused(&self, export: &str, file: &[u8], key: &CompanionKey, case: &str) -> Checked {
        let answer = self.restore(export, "refused", Some(sealed(file, key)));
        ensure(matches!(answer, Err(RestoreError::CompanionRefused)), case)?;
        ensure(!self.at("refused").exists(), "a refusal leaves no store")
    }
}

fn round_trip(steps: &[Step], later: &[Step], flip: usize, bit: u8) -> Checked {
    let place = Place(tempfile::tempdir()?);
    let next = u64::try_from(steps.len())?.saturating_add(1);
    let (right, wrong) = (key(7)?, key(8)?);
    append(&place.at("source"), steps, 1)?;
    append(&place.at("stranger"), steps, 1)?;
    let companion = place.backup("source", "export", &right)?;
    let manifest = HostStore::backup_proven_prefix_sync(
        &place.at("source"),
        &place.at("plain"),
        None,
        VARIED,
        None,
    )?
    .manifest;
    ensure(
        exported(&place.at("export"))? == exported(&place.at("plain"))?,
        "the export is the same with and without a companion",
    )?;
    let whole = place.restore("export", "restored", Some(sealed(&companion, &right)))?;
    ensure(whole.sight_gaps.is_empty(), "nothing is missing")?;
    ensure(
        sights(&place.at("restored"))? == sights(&place.at("source"))?,
        "every entry comes back",
    )?;

    ensure(
        matches!(
            place.restore("export", "refused", None),
            Err(RestoreError::CompanionMissing)
        ) && !place.at("refused").exists(),
        "an export alone is refused",
    )?;
    let mut changed = companion.clone();
    let reach = changed.len().min(HEADER_AND_FIRST_BLOCK);
    let at = flip.checked_rem(reach).ok_or("an empty companion")?;
    *changed.get_mut(at).ok_or("a byte")? ^= bit;
    place.refused("export", &changed, &right, "a changed companion")?;
    let cut = companion.get(..at).ok_or("a prefix")?;
    place.refused("export", cut, &right, "a cut companion")?;
    place.refused("export", &companion, &wrong, "another key")?;
    let foreign = place.backup("stranger", "foreign", &right)?;
    place.refused("export", &foreign, &right, "another store's companion")?;

    append(&place.at("source"), later, next)?;
    let newer = place.backup("source", "newer", &right)?;
    ensure(newer != companion, "another point in the history")?;
    place.refused("newer", &companion, &right, "an older companion")?;
    let before = exported(&place.at("export"))?;
    for unusable in ["export.sealed", "export*.sealed", "absent/export.sealed"] {
        let file = place.at(unusable);
        let answer = HostStore::backup_proven_prefix_sync(
            &place.at("source"),
            &place.at("export"),
            Some((&file, &right)),
            VARIED,
            None,
        );
        ensure(
            matches!(answer, Err(RestoreError::CompanionUnwritten(..)))
                && exported(&place.at("export"))? == before
                && std::fs::read(place.at("export.sealed"))? == companion,
            "a refused backup leaves the export and its companion as they were",
        )?;
    }

    let chosen = WithoutSights {
        restored_at: Some(5),
    };
    let without = place.restore("export", "without", Some(RestoreSights::Without(chosen)))?;
    ensure(
        sights(&place.at("without"))?.is_empty()
            && without.sight_gaps.len() == 1
            && without.sight_gaps.iter().all(|gap| {
                gap.from_commit == 1
                    && gap.through_commit == manifest.head_commit_seq
                    && gap.head_hash == manifest.head_hash
                    && gap.restored_at == Some(5)
            }),
        "going on without entries is recorded",
    )?;
    append(&place.at("without"), later, next)?;
    let again = place.backup("without", "again", &right)?;
    let kept = place.restore("again", "kept", Some(sealed(&again, &right)))?;
    ensure(
        kept.sight_gaps == without.sight_gaps
            && HostStore::recorded_sight_gaps(&place.at("kept"))? == without.sight_gaps
            && sights(&place.at("kept"))? == sights(&place.at("without"))?,
        "a recorded gap and later entries survive the next restore",
    )?;
    carries_up_to_its_cut(
        &place,
        &without.sight_gaps,
        steps.len().saturating_add(later.len()),
    )
}

fn carries_up_to_its_cut(place: &Place, gaps: &[SightGap], commits: usize) -> Checked {
    let held = sights(&place.at("without"))?;
    let beyond = i64::try_from(commits.saturating_add(1))?;
    NativeEngine::open(&place.at("without"), StoreOptions::default())?.execute(
        r#"INSERT INTO "_norn_action_sight" ("commit_seq","call","body") VALUES (?1,?2,?3)"#,
        &[
            SqlValue::Integer(beyond),
            SqlValue::Text("act/beyond".to_owned()),
            SqlValue::Blob(vec![0]),
        ],
    )?;
    let carried = HostStore::restore_proven_prefix_sync(
        &place.at("without"),
        &place.at("carried"),
        &place.at("staging"),
        None,
        StoreOptions::default(),
        None,
    )?;
    ensure(
        carried.report.sight_gaps == gaps && sights(&place.at("carried"))? == held,
        "a restore from the store itself carries everything up to its cut",
    )
}

fn steps(tc: &TestCase) -> Vec<Step> {
    (0..draw(tc, 1_usize..4))
        .map(|_| {
            if !draw(tc, Gen(gs::booleans())) {
                Step::Plain
            } else if draw(tc, Gen(gs::booleans())) {
                Step::Call(Some(draw(tc, 0_u64..u64::MAX)))
            } else {
                Step::Call(None)
            }
        })
        .collect()
}

#[hegel::test(cases(12))]
fn a_companion_restores_every_entry_or_is_refused(tc: TestCase) {
    let (first, later) = (steps(&tc), steps(&tc));
    let (flip, bit) = (draw(&tc, 0_usize..4_096), draw(&tc, 0_u32..8));
    let law = round_trip(&first, &later, flip, 1_u8.rotate_left(bit));
    assert!(law.is_ok(), "{law:?} for {first:?} then {later:?}");
}
