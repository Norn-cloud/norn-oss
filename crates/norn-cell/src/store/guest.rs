use norn_ir::RuntimeValue;

use super::{CommitBatch, CommitOrigin};
use crate::CellError;

pub(crate) const EVENT: &str = "norn.guest/1";

fn is_guest_record(event: &RuntimeValue) -> bool {
    match event.get("type").and_then(RuntimeValue::as_str) {
        Some(EVENT) => true,
        Some("definitions.installed") => event
            .get("diff")
            .is_some_and(|diff| diff.get("guestPublication").is_some()),
        _ => false,
    }
}

pub(super) fn check_origin(
    origin: CommitOrigin<'_>,
    batch: &CommitBatch,
    input: Option<&super::InstalledDefinitionInput>,
) -> Result<(), CellError> {
    #[cfg(test)]
    if crate::test_door::earlier_guest_records() {
        return Ok(());
    }
    let named = input.is_some_and(|input| input.diff.get("guestPublication").is_some())
        || batch.events.iter().any(is_guest_record);
    if named && !matches!(origin, CommitOrigin::Retained(_)) {
        return Err(CellError::ComputeRefused("guest.reserved"));
    }
    Ok(())
}

#[cfg(all(test, feature = "native"))]
mod tests {
    use std::path::Path;

    use norn_ir::RuntimeValue;

    use super::{CellError, CommitBatch, CommitOrigin, EVENT, check_origin};
    use crate::hegel_support::{TestCase, cases, draw};
    use crate::store::{CommitOutcome, InstalledDefinitionInput, MAIN_WORLD};
    use crate::{
        HostStore, Model, RestoreSights, SqliteCell, StoreOptions, WithoutSights,
        engine::NativeEngine,
    };

    const SCOPE: &str = "alpha/staging";

    #[test]
    fn provisioning_cannot_supply_a_publication_receipt() -> Result<(), CellError> {
        let input = InstalledDefinitionInput {
            canonical_set: "[]".into(),
            registry: vec![],
            receipt_sha256: String::new(),
            admission_receipt: None,
            readmission: None,
            diff: serde_json::json!({"guestPublication":{"scope":"alpha/staging","data":{"kind":"published"}}}),
            installed_at: 1,
            layout: None,
        };
        let result = HostStore::provision_definitions(
            NativeEngine::open_in_memory()?,
            Model::from_definitions(&[], &[])?,
            &input,
            "alpha/staging",
        );
        assert!(matches!(
            result,
            Err(CellError::ComputeRefused("guest.reserved"))
        ));
        Ok(())
    }

    fn guest_record(tc: &TestCase) -> RuntimeValue {
        let kind = draw(tc, "change|evidence|proposed|published");
        let record = norn_ir::runtime_object! {
            "type" => EVENT, "scope" => SCOPE, "data" => norn_ir::runtime_object! {"kind" => kind}
        };
        if draw(tc, 0_u8..=1) == 0 {
            return record;
        }
        norn_ir::runtime_object! {
            "type" => "definitions.installed",
            "diff" => norn_ir::runtime_object! {"guestPublication" => record}
        }
    }

    fn batch(events: Vec<RuntimeValue>, at: u64) -> CommitBatch {
        CommitBatch {
            scope: SCOPE.to_owned(),
            world: MAIN_WORLD.to_owned(),
            logical_time: at,
            events,
            ..CommitBatch::default()
        }
    }

    fn note(at: u64) -> RuntimeValue {
        norn_ir::runtime_object! {"type" => "note.kept", "at" => at}
    }

    #[hegel::test(cases(64))]
    fn new_work_never_writes_a_guest_record(tc: TestCase) {
        let before = draw(&tc, 0_u64..3);
        let after = draw(&tc, 0_u64..3);
        let mut events: Vec<_> = (0..before).map(note).collect();
        assert!(check_origin(CommitOrigin::Current, &batch(events.clone(), 1), None).is_ok());
        events.push(guest_record(&tc));
        events.extend((0..after).map(note));
        let written = batch(events, 1);
        for origin in [
            CommitOrigin::Current,
            CommitOrigin::Host {
                settlement: None,
                auto_fence: false,
                link_reads: &[],
            },
        ] {
            assert!(matches!(
                check_origin(origin, &written, None),
                Err(CellError::ComputeRefused("guest.reserved"))
            ));
        }
        let refused = Model::from_definitions(&[], &[])
            .and_then(HostStore::open_in_memory)
            .and_then(|mut store| store.commit_probed_unchecked(&written, &mut |_| Ok(())));
        assert!(matches!(
            refused,
            Err(CellError::ComputeRefused("guest.reserved"))
        ));
        let kind = draw(&tc, "change|evidence|proposed|published");
        let named =
            serde_json::json!({"guestPublication": {"scope": SCOPE, "data": {"kind": kind}}});
        for (diff, taken) in [(named, false), (serde_json::json!({}), true)] {
            let installed = Model::from_definitions(&[], &[]).and_then(|model| {
                let mut store = HostStore::provision_definitions(
                    NativeEngine::open_in_memory()?,
                    model.clone(),
                    &definitions(1, serde_json::json!({})),
                    SCOPE,
                )?;
                store.install_definitions(model, definitions(2, diff), None, SCOPE)
            });
            if taken {
                assert!(installed.is_ok());
            } else {
                assert!(matches!(
                    installed,
                    Err(CellError::ComputeRefused("guest.reserved"))
                ));
            }
        }
    }

    #[derive(serde::Deserialize)]
    struct Note {
        at: u64,
    }

    type Outcome<T> = Result<T, Box<dyn std::error::Error>>;

    fn definitions(at: u64, diff: serde_json::Value) -> InstalledDefinitionInput {
        InstalledDefinitionInput {
            canonical_set: "[]".into(),
            registry: vec![],
            receipt_sha256: format!("{at:064x}"),
            admission_receipt: None,
            readmission: None,
            diff,
            installed_at: at,
            layout: None,
        }
    }

    fn written_by_an_earlier_version(tc: &TestCase, path: &Path) -> Outcome<Vec<u64>> {
        let model = Model::from_definitions(&[], &[])?;
        let mut store = HostStore::provision_definitions(
            NativeEngine::open(path, StoreOptions::default())?,
            model.clone(),
            &definitions(1, serde_json::json!({})),
            SCOPE,
        )?;
        let mut notes = Vec::new();
        for step in 0..draw(tc, 2_u64..7) {
            let at = step.saturating_add(2);
            let kind = match draw(tc, 0_u8..=2) {
                0 => {
                    let written = batch(vec![note(at)], at);
                    store.commit_probed_unchecked(&written, &mut |_| Ok(()))?;
                    notes.push(at);
                    continue;
                }
                1 => draw(tc, "change|evidence|proposed"),
                _ => "published".to_owned(),
            };
            let grant = serde_json::json!({"grantId": "review-1", "generation": 1, "revision": at});
            let data = serde_json::json!({"kind": kind, "grant": grant});
            crate::test_door::with_earlier_guest_records(|| -> Outcome<()> {
                if kind == "published" {
                    let diff =
                        serde_json::json!({"guestPublication": {"scope": SCOPE, "data": data}});
                    store.install_definitions(model.clone(), definitions(at, diff), None, SCOPE)?;
                } else {
                    let event = RuntimeValue::from_json(
                        serde_json::json!({"type": EVENT, "scope": SCOPE, "data": data}),
                    )?;
                    store.commit_probed_unchecked(&batch(vec![event], at), &mut |_| Ok(()))?;
                }
                Ok(())
            })?;
        }
        Ok(notes)
    }

    #[hegel::test(cases(24))]
    fn a_store_with_guest_records_reopens_restores_and_takes_new_work(tc: TestCase) {
        let run = || -> Outcome<()> {
            let dir = tempfile::tempdir()?;
            let at = |name: &str| dir.path().join(name);
            let notes = written_by_an_earlier_version(&tc, &at("original"))?;
            HostStore::backup_proven_prefix_sync(
                &at("original"),
                &at("backup"),
                None,
                |_| Ok(()),
                None,
            )?;
            HostStore::restore_export_sync(
                &at("backup"),
                &at("restored"),
                None,
                StoreOptions::default(),
                Some(RestoreSights::Without(WithoutSights { restored_at: None })),
            )?;
            let mut heads = Vec::new();
            for name in ["original", "restored"] {
                let model = Model::from_definitions(&[], &[])?;
                let store = HostStore::open(&at(name), model, StoreOptions::default())?;
                let mut cell = SqliteCell::<Note, (), ()>::new(store, SCOPE, |_| ())?;
                let read: Vec<u64> = cell
                    .commits()?
                    .into_iter()
                    .flat_map(|commit| commit.events)
                    .map(|note| note.at)
                    .collect();
                assert_eq!(read, notes);
                let before = cell.store.read().verify_ledger()?;
                let outcome = cell
                    .store
                    .commit_probed_unchecked(&batch(vec![note(9)], 9), &mut |_| Ok(()))?;
                assert!(matches!(outcome, CommitOutcome::Committed(_)));
                heads.push((before, cell.store.read().verify_ledger()?));
            }
            let [original, restored] = heads.as_slice() else {
                panic!("two stores were read");
            };
            assert_eq!(original, restored);
            Ok(())
        };
        run().unwrap_or_else(|error| panic!("{error}"));
    }
}
