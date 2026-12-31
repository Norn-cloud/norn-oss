use std::collections::BTreeMap;
use std::error::Error;
use std::path::{Path, PathBuf};

use crate::hegel_support::{Gen, TestCase, cases, draw, gs};
use norn_cell::engine::{NativeEngine, SqlEngine as _, SqlValue};
use norn_cell::test_door::TestCommit as _;
use norn_cell::{
    ActionSight, CellError, CompanionKey, GivenVersion, HostStore, Model, RecordSight,
    RestoreError, RestoreReport, RestoreSights, RestoreTrial, SightGap, StoreOptions,
    WithoutSights,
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

#[derive(Debug, Clone, Copy)]
enum Damage {
    Nothing,
    ReceiptKey,
    Gaps,
    SightOfWrongType(u64),
    SightWithBrokenText(u64),
    SightWithoutCall(u64),
    LostHistory(u64),
    UnreadableHistory(u64),
}

impl Damage {
    fn apply(self, path: &Path) -> Checked {
        let (statement, at) = match self {
            Self::Nothing => return Ok(()),
            Self::ReceiptKey => (
                r#"UPDATE "_norn_meta" SET "value"='zz' WHERE "key"='private:receipt-handle:v1'"#,
                None,
            ),
            Self::Gaps => (
                r#"INSERT INTO "_norn_meta" ("key","value") VALUES ('restore:action_sight_gaps','{')"#,
                None,
            ),
            Self::SightOfWrongType(at) => (
                r#"UPDATE "_norn_action_sight" SET "body"=x'00' WHERE "commit_seq"=?1"#,
                Some(at),
            ),
            Self::SightWithBrokenText(at) => (
                r#"UPDATE "_norn_action_sight" SET "body"=CAST(x'ff' AS TEXT) WHERE "commit_seq"=?1"#,
                Some(at),
            ),
            Self::SightWithoutCall(at) => (
                r#"UPDATE "_norn_action_sight" SET "call"='act/absent' WHERE "commit_seq"=?1"#,
                Some(at),
            ),
            Self::LostHistory(at) => (
                r#"DELETE FROM "_norn_export_journal" WHERE "commit_seq">=?1"#,
                Some(at),
            ),
            Self::UnreadableHistory(at) => (
                r#"UPDATE "_norn_export_journal" SET "record"='{' WHERE "commit_seq"=?1"#,
                Some(at),
            ),
        };
        let values = at
            .map(|at| i64::try_from(at).map(SqlValue::Integer))
            .transpose()?;
        NativeEngine::open(path, StoreOptions::default())?.execute(statement, values.as_slice())?;
        Ok(())
    }

    const fn sight(self) -> Option<u64> {
        match self {
            Self::SightOfWrongType(at)
            | Self::SightWithBrokenText(at)
            | Self::SightWithoutCall(at) => Some(at),
            Self::Nothing
            | Self::ReceiptKey
            | Self::Gaps
            | Self::LostHistory(_)
            | Self::UnreadableHistory(_) => None,
        }
    }

    const fn restorable(self, commits: u64, without: Option<WithoutSights>) -> u64 {
        match self {
            Self::Nothing => commits,
            Self::Gaps
            | Self::SightOfWrongType(_)
            | Self::SightWithBrokenText(_)
            | Self::SightWithoutCall(_)
                if without.is_some() =>
            {
                commits
            }
            Self::ReceiptKey | Self::Gaps | Self::UnreadableHistory(_) => 0,
            Self::SightOfWrongType(at)
            | Self::SightWithBrokenText(at)
            | Self::SightWithoutCall(at)
            | Self::LostHistory(at) => at.saturating_sub(1),
        }
    }
}

fn receipt_key(path: &Path, fresh: fn(&mut [u8]) -> Result<(), CellError>) -> Checked<[u8; 32]> {
    let store = HostStore::open(path, model()?, StoreOptions::default())?;
    Ok(*store.receipt_handle_key(|bytes| fresh(bytes))?)
}

const FRESH: fn(&mut [u8]) -> Result<(), CellError> = |bytes| {
    bytes.fill(9);
    Ok(())
};

fn trial_agrees(commits: u64, damage: Damage, without: Option<WithoutSights>) -> Checked {
    let place = Place(tempfile::tempdir()?);
    let source = place.at("source");
    let calls: Vec<_> = (1..=commits).map(|at| Step::Call(Some(at))).collect();
    append(&source, &calls, 1)?;
    let kept = receipt_key(&source, VARIED)?;
    damage.apply(&source)?;

    let scratch = place.at("scratch");
    std::fs::create_dir(&scratch)?;
    let tried = HostStore::diagnose_and_try_sync(&source, None, &scratch, without)
        .map_err(RestoreError::from)
        .and_then(|(_, tried)| tried);
    ensure(
        std::fs::read_dir(&scratch)?.count() == 0,
        "a trial leaves nothing behind",
    )?;
    let restore = |name: &str, through| {
        HostStore::restore_proven_prefix_sync(
            &source,
            &place.at(name),
            &place.at(&format!("{name}-staging")),
            through,
            StoreOptions::default(),
            without,
        )
    };
    let last = damage.restorable(commits, without);
    let works = tried.as_ref().is_ok_and(RestoreTrial::works);
    ensure(
        works == restore("whole", None).is_ok() && works == (last == commits),
        "a trial works exactly when the restore does",
    )?;
    if works {
        ensure(
            receipt_key(&place.at("whole"), FRESH)? == kept,
            "a restore from the cell file keeps the receipt key",
        )?;
    }
    if let Some(at) = damage.sight().filter(|_| without.is_none()) {
        let trial = tried?;
        ensure(
            trial.stopped.is_some_and(|stop| stop.commit == Some(at))
                && trial.restorable_through == Some(last).filter(|last| *last > 0),
            "a trial names the damaged commit and the last one before it",
        )?;
    }
    for cut in 1..=commits {
        ensure(
            restore(&format!("cut-{cut}"), Some(cut)).is_ok() == (cut <= last),
            "a cut restores exactly when the damage is after it",
        )?;
    }
    if matches!(damage, Damage::ReceiptKey) {
        let sealing = key(7)?;
        let companion = place.backup("source", "export", &sealing)?;
        place.restore("export", "from-export", Some(sealed(&companion, &sealing)))?;
        ensure(
            receipt_key(&place.at("from-export"), FRESH)? == [9; 32],
            "a restore from a backup directory works without the key and gets a new one",
        )?;
    }
    Ok(())
}

fn trials_agree(without: Option<WithoutSights>) -> Checked {
    for commits in 1..=3 {
        let placed = (1..=commits).flat_map(|at| {
            [
                Damage::SightOfWrongType(at),
                Damage::SightWithBrokenText(at),
                Damage::SightWithoutCall(at),
                Damage::LostHistory(at),
                Damage::UnreadableHistory(at),
            ]
        });
        for damage in [Damage::Nothing, Damage::ReceiptKey, Damage::Gaps]
            .into_iter()
            .chain(placed)
        {
            trial_agrees(commits, damage, without)
                .map_err(|error| format!("{error} for {damage:?} in {commits}"))?;
        }
    }
    Ok(())
}

#[test]
fn a_tried_restore_agrees_with_the_restore_from_the_cell_file() {
    let law = trials_agree(None);
    assert!(law.is_ok(), "{law:?}");
}

#[test]
fn a_tried_restore_without_version_records_agrees_with_that_restore() {
    let law = trials_agree(Some(WithoutSights { restored_at: None }));
    assert!(law.is_ok(), "{law:?}");
}
